//! Inbox sessions kept across restarts, one JSON row per session.

use std::sync::{Arc, mpsc};
use std::thread;

use anyhow::Result;
use rusqlite::params;

use super::Store;
use crate::inbox::{Persist, Session};
use crate::log::RateLimitedLog;

impl Store {
    pub fn save_inbox_session(&self, s: &Session) -> Result<()> {
        self.conn()?.execute(
            "INSERT INTO inbox_sessions (session_id, json) VALUES (?1, ?2) \
             ON CONFLICT(session_id) DO UPDATE SET json = excluded.json",
            params![s.id, serde_json::to_string(s)?],
        )?;
        Ok(())
    }

    pub fn delete_inbox_session(&self, id: &str) -> Result<()> {
        self.conn()?.execute(
            "DELETE FROM inbox_sessions WHERE session_id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Rows that no longer parse (an older or damaged shape) are skipped, not fatal.
    pub fn inbox_sessions(&self) -> Result<Vec<Session>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare("SELECT json FROM inbox_sessions")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for json in rows {
            if let Ok(s) = serde_json::from_str(&json?) {
                out.push(s);
            }
        }
        Ok(out)
    }
}

enum Write {
    Ops(Vec<Persist>),
    Flush(mpsc::Sender<()>),
}

/// The one thread that writes inbox sessions. Ops are queued under the hub lock, so the store
/// sees them in the order memory changed, whichever thread made the change.
pub struct InboxWriter {
    tx: mpsc::Sender<Write>,
}

impl InboxWriter {
    /// The thread ends once the writer is dropped and its queue is drained.
    pub fn spawn(store: Arc<Store>) -> Self {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut log = RateLimitedLog::new();
            for w in rx {
                match w {
                    Write::Ops(ops) => apply_persist(&store, &ops, &mut log),
                    Write::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        });
        Self { tx }
    }

    /// Never blocks: call it while still holding the hub lock.
    pub fn queue(&self, ops: Vec<Persist>) {
        if !ops.is_empty() {
            let _ = self.tx.send(Write::Ops(ops));
        }
    }

    /// Waits until everything queued before it is written.
    pub fn flush(&self) {
        let (done, wait) = mpsc::channel();
        if self.tx.send(Write::Flush(done)).is_ok() {
            let _ = wait.recv();
        }
    }
}

/// Writes ops directly; only for start-up, before any other thread can change the inbox.
pub fn apply_persist(store: &Store, ops: &[Persist], log: &mut RateLimitedLog) {
    for op in ops {
        let done = match op {
            Persist::Save(s) => store.save_inbox_session(s),
            Persist::Delete(id) => store.delete_inbox_session(id),
        };
        if let Err(e) = done {
            log.log("storing an inbox session failed", &e);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use breather_proto::inbox::{HookEvent, InboxEvent};

    fn session(id: &str) -> Session {
        let ev = InboxEvent {
            event: HookEvent::Stop,
            session_id: id.into(),
            cwd: "/w".into(),
            agent_id: None,
            notification_type: None,
            tool_name: None,
            pid: None,
            parent_pid: None,
            keys: vec![],
        };
        Session::new(&ev, 1)
    }

    #[test]
    fn writer_applies_ops_in_queue_order() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&dir.path().join("breatherd.db")).unwrap());
        let writer = InboxWriter::spawn(Arc::clone(&store));
        writer.queue(vec![Persist::Save(Box::new(session("a")))]);
        writer.queue(vec![Persist::Delete("a".into())]);
        writer.queue(vec![Persist::Delete("b".into())]);
        writer.queue(vec![Persist::Save(Box::new(session("b")))]);
        writer.flush();
        let ids: Vec<String> = store
            .inbox_sessions()
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, vec!["b"]);
    }
}
