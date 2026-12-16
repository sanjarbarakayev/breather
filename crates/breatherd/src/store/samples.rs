//! Sample rows in `samples_10s` and `samples_1m`.

use anyhow::Result;
use breather_proto::{Sample, Zone, ZoneReason};
use rusqlite::params;

use super::{SampleTable, Store, enum_from_text, enum_to_text};
use crate::zone_history::MinuteRow;

fn reasons_to_text(reasons: &[ZoneReason]) -> Result<String> {
    Ok(reasons
        .iter()
        .map(enum_to_text)
        .collect::<Result<Vec<_>>>()?
        .join(","))
}

/// Names this binary does not know (written by a newer one) read as `Unknown`.
fn reasons_from_text(text: &str) -> Vec<ZoneReason> {
    text.split(',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| enum_from_text(s).ok())
        .collect()
}

impl Store {
    pub fn insert_sample(&self, table: SampleTable, s: &Sample) -> Result<()> {
        let sql = format!(
            "INSERT OR REPLACE INTO {} (ts_ms, mem_total, mem_used, mem_available, mem_compressed, \
             swap_used, pressure, cpu_p, cpu_e, load1, disk_free, zone, swapin_rate, \
             decompression_rate, swapin_avg, zone_reasons) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
            table.name()
        );
        self.conn()?.execute(
            &sql,
            params![
                s.ts_ms,
                s.mem_total as i64,
                s.mem_used as i64,
                s.mem_available as i64,
                s.mem_compressed as i64,
                s.swap_used as i64,
                enum_to_text(&s.pressure)?,
                f64::from(s.cpu_p),
                f64::from(s.cpu_e),
                f64::from(s.load1),
                s.disk_free as i64,
                enum_to_text(&s.zone)?,
                s.swapin_rate.map(f64::from),
                s.decompression_rate.map(f64::from),
                s.swapin_avg.map(f64::from),
                reasons_to_text(&s.zone_reasons)?,
            ],
        )?;
        Ok(())
    }

    /// One-minute rows at or after `since_ms`, oldest first.
    pub fn minute_rows(&self, since_ms: i64) -> Result<Vec<MinuteRow>> {
        let mut out = Vec::new();
        self.for_each_minute_row(since_ms, |row| out.push(row))?;
        Ok(out)
    }

    /// Streams the rows of `minute_rows` so a caller can aggregate without holding them all.
    pub fn for_each_minute_row(
        &self,
        since_ms: i64,
        mut each: impl FnMut(MinuteRow),
    ) -> Result<()> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT ts_ms, zone, zone_reasons FROM samples_1m WHERE ts_ms >= ?1 ORDER BY ts_ms",
        )?;
        let rows = stmt.query_map(params![since_ms], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })?;
        for row in rows {
            let (ts_ms, zone, reasons) = row?;
            each(MinuteRow {
                ts_ms,
                zone: enum_from_text::<Zone>(&zone)?,
                reasons: reasons.as_deref().map(reasons_from_text),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::migrate::tests::{phase1_db, user_version};
    use super::super::migrate::{SCHEMA_VERSION, migrate_v2, migrate_v3, migrate_v4};
    use super::super::tests::count;
    use super::*;
    use breather_proto::Pressure;
    use rusqlite::Connection;

    fn sample_columns(store: &Store, table: &str) -> Vec<String> {
        let conn = store.conn().unwrap();
        let mut stmt = conn
            .prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn fresh_db_has_new_columns_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("breatherd.db");
        for _ in 0..2 {
            let store = Store::open(&path).unwrap();
            assert_eq!(user_version(&store), SCHEMA_VERSION);
            for table in ["samples_10s", "samples_1m"] {
                let cols = sample_columns(&store, table);
                for col in [
                    "swapin_rate",
                    "decompression_rate",
                    "swapin_avg",
                    "zone_reasons",
                ] {
                    assert!(cols.iter().any(|c| c == col), "{table} lacks {col}");
                }
            }
        }
    }

    #[test]
    fn migrates_v4_db_keeping_samples() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("breatherd.db");
        phase1_db(&path);
        {
            let mut conn = Connection::open(&path).unwrap();
            let tx = conn.transaction().unwrap();
            migrate_v2(&tx).unwrap();
            migrate_v3(&tx).unwrap();
            migrate_v4(&tx).unwrap();
            tx.pragma_update(None, "user_version", 4).unwrap();
            tx.execute_batch(
                "INSERT INTO settings (key, value) VALUES ('k', 'v');
                 INSERT INTO storage_reports (started_ms, finished_ms, json) VALUES (1, 2, '{}');
                 INSERT INTO samples_10s VALUES (60000, 1, 1, 1, 1, 0, 'warn', 1, 1, 1, 1, 'yellow');
                 INSERT INTO samples_1m VALUES (60000, 1, 1, 1, 1, 0, 'warn', 1, 1, 1, 1, 'yellow');",
            )
            .unwrap();
            tx.commit().unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(user_version(&store), SCHEMA_VERSION);
        assert_eq!(
            store.minute_rows(0).unwrap(),
            vec![MinuteRow {
                ts_ms: 60_000,
                zone: Zone::Yellow,
                reasons: None,
            }]
        );
        assert_eq!(count(&store, "samples_10s"), 1);
        for table in ["samples_10s", "samples_1m"] {
            assert!(sample_columns(&store, table).contains(&"swapin_avg".to_owned()));
        }
        assert_eq!(count(&store, "storage_reports"), 1);
        assert_eq!(store.recent_runs(10).unwrap().len(), 1);
        assert_eq!(store.setting("k").unwrap().as_deref(), Some("v"));
    }

    #[test]
    fn older_binary_still_writes_samples() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("breatherd.db");
        drop(Store::open(&path).unwrap());
        // The column list a v4 binary inserts with; the new columns stay NULL.
        Connection::open(&path)
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO samples_1m (ts_ms, mem_total, mem_used, mem_available, \
                 mem_compressed, swap_used, pressure, cpu_p, cpu_e, load1, disk_free, zone) \
                 VALUES (5, 1, 1, 1, 1, 0, 'normal', 1, 1, 1, 1, 'green')",
                [],
            )
            .unwrap();
        let store = Store::open(&path).unwrap();
        assert_eq!(store.minute_rows(0).unwrap()[0].reasons, None);
    }

    #[test]
    fn reasons_from_a_newer_binary_read_as_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
        store
            .insert_sample(SampleTable::OneMinute, &sample(60_000, vec![]))
            .unwrap();
        store
            .conn()
            .unwrap()
            .execute("UPDATE samples_1m SET zone_reasons = 'swapins,thermal'", [])
            .unwrap();
        assert_eq!(
            store.minute_rows(0).unwrap()[0].reasons,
            Some(vec![ZoneReason::Swapins, ZoneReason::Unknown])
        );
    }

    fn sample(ts_ms: i64, reasons: Vec<ZoneReason>) -> Sample {
        Sample {
            ts_ms,
            mem_total: 16 << 30,
            mem_used: 8 << 30,
            mem_available: 1 << 30,
            mem_compressed: 1 << 30,
            swap_used: 0,
            pressure: Pressure::Normal,
            cpu_p: 1.0,
            cpu_e: 1.0,
            load1: 1.0,
            disk_free: 100 << 30,
            zone: Zone::Red,
            swapin_rate: Some(900.0),
            decompression_rate: Some(4000.0),
            swapin_avg: Some(700.0),
            zone_reasons: reasons,
        }
    }

    #[test]
    fn streamed_store_rows_tally_like_the_slice() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
        for (i, (zone, reasons)) in [
            (Zone::Red, vec![ZoneReason::Swapins]),
            (Zone::Red, vec![]),
            (Zone::Green, vec![]),
            (Zone::Yellow, vec![ZoneReason::AvailableYellow]),
        ]
        .into_iter()
        .enumerate()
        {
            let mut s = sample(
                60_000 * (i as i64 + 1) + 86_400_000 * (i as i64 / 2),
                reasons,
            );
            s.zone = zone;
            store.insert_sample(SampleTable::OneMinute, &s).unwrap();
        }
        let day_of = |ts: i64| ts.div_euclid(86_400_000);
        let mut tally = crate::zone_history::ZoneTally::new(7, 1, &day_of);
        store
            .for_each_minute_row(0, |row| tally.push(&row))
            .unwrap();
        let rows = store.minute_rows(0).unwrap();
        let streamed = tally.finish();
        assert_eq!(streamed, crate::zone_history::days(&rows, 7, 1, &day_of));
        assert_eq!(streamed.len(), 2);
        assert_eq!(streamed[0].unrecorded_min, 1);
    }

    #[test]
    fn sample_round_trips_rates_and_reasons() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
        let reasons = vec![ZoneReason::Swapins, ZoneReason::AvailableRed];
        store
            .insert_sample(SampleTable::OneMinute, &sample(60_000, reasons.clone()))
            .unwrap();
        let mut none = sample(120_000, vec![]);
        none.zone = Zone::Green;
        store.insert_sample(SampleTable::OneMinute, &none).unwrap();
        store
            .insert_sample(SampleTable::TenSeconds, &sample(10_000, vec![]))
            .unwrap();

        assert_eq!(
            store.minute_rows(0).unwrap(),
            vec![
                MinuteRow {
                    ts_ms: 60_000,
                    zone: Zone::Red,
                    reasons: Some(reasons),
                },
                MinuteRow {
                    ts_ms: 120_000,
                    zone: Zone::Green,
                    reasons: Some(vec![]),
                },
            ]
        );
        assert_eq!(store.minute_rows(100_000).unwrap().len(), 1);
        let mut streamed = Vec::new();
        store
            .for_each_minute_row(0, |row| streamed.push(row.ts_ms))
            .unwrap();
        assert_eq!(streamed, vec![60_000, 120_000]);

        let read = |table: &str| -> (String, f64, f64, f64) {
            store
                .conn()
                .unwrap()
                .query_row(
                    &format!(
                        "SELECT zone_reasons, swapin_rate, decompression_rate, swapin_avg \
                         FROM {table} ORDER BY ts_ms LIMIT 1"
                    ),
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .unwrap()
        };
        assert_eq!(
            read("samples_1m"),
            ("swapins,available_red".into(), 900.0, 4000.0, 700.0)
        );
        assert_eq!(read("samples_10s"), (String::new(), 900.0, 4000.0, 700.0));
    }
}
