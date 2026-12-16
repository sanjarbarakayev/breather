//! One cache category: what it is, which of its entries may be removed, and the bulk pick
//! of entries untouched 14 days.

use breather_proto::storage::{CategoryEntry, CategoryKind, REMOVE_MAX, STALE_DAYS};

use crate::format::size;
use crate::strings::{self, disk_actions as t, fill};

const DAY_MS: i64 = 86_400_000;

/// Categories breatherd removes entries of on request (`remove_kind_arg` in breatherd).
pub fn removable(kind: CategoryKind) -> bool {
    matches!(
        kind,
        CategoryKind::BuildOutput | CategoryKind::LibraryCaches | CategoryKind::DerivedData
    )
}

/// The automatic cleanup has a step for every category but app caches.
pub fn has_auto(kind: CategoryKind) -> bool {
    kind != CategoryKind::LibraryCaches
}

/// Categories whose automatic step only takes what is untouched 14 days.
pub fn has_day_rule(kind: CategoryKind) -> bool {
    matches!(
        kind,
        CategoryKind::BuildOutput | CategoryKind::DerivedData | CategoryKind::StremioCache
    )
}

/// One plain sentence: what the category is and what removing it costs.
pub fn explain(kind: CategoryKind) -> &'static str {
    match kind {
        CategoryKind::Worktrees => t::EX_WORKTREES(),
        CategoryKind::PnpmStore => t::EX_PNPM(),
        CategoryKind::NpmCache => t::EX_NPM(),
        CategoryKind::Docker => t::EX_DOCKER(),
        CategoryKind::DerivedData => t::EX_DERIVED(),
        CategoryKind::LibraryCaches => t::EX_LIBRARY(),
        CategoryKind::BuildOutput => t::EX_BUILD(),
        CategoryKind::UvCache => t::EX_UV(),
        CategoryKind::PlaywrightBrowsers => t::EX_PLAYWRIGHT(),
        CategoryKind::StremioCache => t::EX_STREMIO(),
    }
}

pub fn days_untouched(e: &CategoryEntry, now_ms: i64) -> Option<i64> {
    e.touched_ms.map(|ms| ((now_ms - ms) / DAY_MS).max(0))
}

/// "untouched 21 days", "used today"; empty when unknown.
pub fn untouched_text(e: &CategoryEntry, now_ms: i64) -> String {
    match days_untouched(e, now_ms) {
        Some(0) => t::ENTRY_USED_TODAY().to_string(),
        Some(days) => fill(t::ENTRY_UNTOUCHED(), "days", strings::days(days)),
        None => String::new(),
    }
}

/// A column of the entry list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Name,
    Untouched,
    Size,
}

/// How the entry list is ordered. Each column starts in its useful direction: names A to Z,
/// the longest untouched first, the largest first; `reversed` flips it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    pub column: Column,
    pub reversed: bool,
}

impl Default for Sort {
    fn default() -> Sort {
        Sort {
            column: Column::Size,
            reversed: false,
        }
    }
}

impl Sort {
    /// A click on `column`: the same column again flips, another starts fresh.
    pub fn clicked(self, column: Column) -> Sort {
        Sort {
            column,
            reversed: self.column == column && !self.reversed,
        }
    }
}

/// `entries` in display order; one without the sorted value goes last either way.
pub fn sorted(entries: &[CategoryEntry], sort: Sort) -> Vec<&CategoryEntry> {
    use std::cmp::Ordering;
    let flip = |o: Ordering| if sort.reversed { o.reverse() } else { o };
    let mut out: Vec<&CategoryEntry> = entries.iter().collect();
    out.sort_by(|a, b| {
        let by = match sort.column {
            Column::Name => flip(a.label.to_lowercase().cmp(&b.label.to_lowercase())),
            // Oldest touch first: the smallest time.
            Column::Untouched => match (a.touched_ms, b.touched_ms) {
                (Some(x), Some(y)) => flip(x.cmp(&y)),
                (x, y) => x.is_none().cmp(&y.is_none()),
            },
            Column::Size => match (a.size, b.size) {
                (Some(x), Some(y)) => flip(y.cmp(&x)),
                (x, y) => x.is_none().cmp(&y.is_none()),
            },
        };
        by.then_with(|| a.path.cmp(&b.path))
    });
    out
}

/// The app offers a remove control: breatherd would try it and nothing known blocks it.
pub fn offered(e: &CategoryEntry) -> bool {
    e.removable && e.blocked.is_none()
}

/// The entries the bulk action sends, largest first, at most `REMOVE_MAX`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bulk {
    pub kind: CategoryKind,
    pub paths: Vec<String>,
    /// Scanned size of the paths sent that were measured.
    pub bytes: u64,
    /// Paths sent whose size was not measured: the total is then a floor.
    pub unmeasured: usize,
    /// How many qualified before the cap.
    pub qualifying: usize,
    /// The report left entries out: only the listed ones are covered.
    pub listed_only: bool,
}

impl Bulk {
    pub fn count(&self) -> usize {
        self.paths.len()
    }

    pub fn capped(&self) -> bool {
        self.qualifying > self.paths.len()
    }

    /// "8.4 GB", or "kamida 8.4 GB" when some sizes are unknown.
    fn size_text(&self) -> String {
        let s = size(self.bytes);
        if self.unmeasured > 0 {
            fill(t::AT_LEAST(), "size", s)
        } else {
            s
        }
    }

    fn filled(&self, template: &str) -> String {
        fill(&fill(template, "n", self.count()), "size", self.size_text())
    }

    /// "Remove everything untouched 14+ days (12, 8.4 GB)", or the listed ones only.
    pub fn label(&self) -> String {
        self.filled(if self.listed_only {
            t::BULK_LISTED()
        } else {
            t::BULK()
        })
    }

    /// The confirm states exactly what is sent, and the cap when it cut the list.
    pub fn question(&self) -> String {
        let ask = self.filled(if self.listed_only {
            t::BULK_CONFIRM_LISTED()
        } else {
            t::BULK_CONFIRM()
        });
        if !self.capped() {
            return ask;
        }
        let cap = fill(
            &fill(t::BULK_CAPPED(), "total", self.qualifying),
            "n",
            self.count(),
        );
        format!("{ask} {cap}")
    }
}

/// Offered entries untouched `STALE_DAYS` or more; `None` when there are none. `more` is
/// how many entries the report left out.
pub fn bulk(kind: CategoryKind, entries: &[CategoryEntry], more: u32, now_ms: i64) -> Option<Bulk> {
    let mut stale: Vec<&CategoryEntry> = entries
        .iter()
        .filter(|e| offered(e) && days_untouched(e, now_ms).is_some_and(|d| d >= STALE_DAYS))
        .collect();
    if stale.is_empty() {
        return None;
    }
    // Unmeasured entries go last: the cap keeps the ones known to be large.
    stale.sort_by(|a, b| b.size.cmp(&a.size).then(a.path.cmp(&b.path)));
    let qualifying = stale.len();
    stale.truncate(REMOVE_MAX);
    Some(Bulk {
        kind,
        paths: stale.iter().map(|e| e.path.clone()).collect(),
        bytes: stale.iter().filter_map(|e| e.size).sum(),
        unmeasured: stale.iter().filter(|e| e.size.is_none()).count(),
        qualifying,
        listed_only: more > 0,
    })
}

#[cfg(test)]
mod tests {
    use breather_proto::storage::{CategoryEntry, CategoryKind, REMOVE_MAX, Skip};

    use super::{bulk, untouched_text};

    const NOW: i64 = 1_765_000_000_000;
    const DAY: i64 = 86_400_000;
    const GB: u64 = 1_000_000_000;

    fn entry(name: &str, gb: u64, days: i64) -> CategoryEntry {
        CategoryEntry {
            path: format!("/Users/me/dev/{name}/node_modules"),
            label: format!("{name}/node_modules"),
            size: Some(gb * GB),
            touched_ms: Some(NOW - days * DAY),
            removable: true,
            blocked: None,
        }
    }

    #[test]
    fn bulk_takes_offered_entries_untouched_14_days_largest_first() {
        let mut blocked = entry("busy", 9, 40);
        blocked.blocked = Some(Skip::InUse);
        let mut tracked = entry("kept", 8, 40);
        tracked.removable = false;
        let mut unknown = entry("unknown", 7, 0);
        unknown.touched_ms = None;
        let entries = [
            entry("fresh", 5, 13),
            entry("small", 1, 20),
            entry("big", 3, 14),
            blocked,
            tracked,
            unknown,
        ];
        let b = bulk(CategoryKind::BuildOutput, &entries, 0, NOW).expect("two qualify");
        assert_eq!(
            b.paths,
            [
                "/Users/me/dev/big/node_modules",
                "/Users/me/dev/small/node_modules"
            ]
        );
        assert_eq!(b.bytes, 4 * GB);
        assert!(!b.capped());
        assert_eq!(
            b.label(),
            "Remove everything untouched 14+ days (2, 4.0 GB)"
        );
        assert_eq!(
            b.question(),
            "Remove 2 folders untouched 14+ days, 4.0 GB in total?"
        );
        assert_eq!(bulk(CategoryKind::BuildOutput, &entries[..1], 0, NOW), None);
    }

    #[test]
    fn bulk_is_capped_and_says_so() {
        let entries: Vec<CategoryEntry> = (0..REMOVE_MAX as u64 + 20)
            .map(|i| entry(&format!("r{i:03}"), i + 1, 30))
            .collect();
        let b = bulk(CategoryKind::BuildOutput, &entries, 0, NOW).expect("all qualify");
        assert_eq!(b.count(), REMOVE_MAX);
        assert_eq!(b.qualifying, REMOVE_MAX + 20);
        assert!(
            b.paths
                .contains(&"/Users/me/dev/r119/node_modules".to_string())
        );
        assert!(
            !b.paths
                .contains(&"/Users/me/dev/r000/node_modules".to_string())
        );
        assert!(
            b.question()
                .ends_with("120 qualify: the 100 largest are taken at once.")
        );
    }

    #[test]
    fn a_partial_list_says_so_and_an_unknown_size_is_a_floor() {
        let mut unknown = entry("unknown", 0, 30);
        unknown.size = None;
        let entries = [entry("big", 3, 30), unknown];
        let b = bulk(CategoryKind::BuildOutput, &entries, 7, NOW).expect("both qualify");
        assert_eq!(
            b.paths.last().map(String::as_str),
            Some("/Users/me/dev/unknown/node_modules")
        );
        assert_eq!(
            b.label(),
            "Remove the listed folders untouched 14+ days (2, at least 3.0 GB)"
        );
        assert!(b.question().starts_with(
            "Remove the 2 listed folders untouched 14+ days, at least 3.0 GB in total?"
        ));
    }

    #[test]
    fn each_column_sorts_both_ways_with_missing_values_last() {
        use super::{Column, Sort, sorted};
        let mut no_size = entry("c-nosize", 0, 5);
        no_size.size = None;
        let mut no_touch = entry("d-notouch", 2, 0);
        no_touch.touched_ms = None;
        let entries = [
            entry("b", 1, 30),
            entry("a", 3, 10),
            no_size,
            no_touch,
            entry("e", 5, 50),
        ];
        let names = |sort: Sort| -> Vec<String> {
            sorted(&entries, sort)
                .iter()
                .map(|e| e.label.trim_end_matches("/node_modules").to_string())
                .collect()
        };
        let size = Sort::default();
        assert_eq!(names(size), ["e", "a", "d-notouch", "b", "c-nosize"]);
        let small_first = size.clicked(Column::Size);
        assert!(small_first.reversed);
        assert_eq!(names(small_first), ["b", "d-notouch", "a", "e", "c-nosize"]);
        let oldest = size.clicked(Column::Untouched);
        assert!(!oldest.reversed);
        assert_eq!(names(oldest), ["e", "b", "a", "c-nosize", "d-notouch"]);
        assert_eq!(
            names(oldest.clicked(Column::Untouched)),
            ["c-nosize", "a", "b", "e", "d-notouch"]
        );
        let by_name = oldest.clicked(Column::Name);
        assert_eq!(names(by_name), ["a", "b", "c-nosize", "d-notouch", "e"]);
        assert_eq!(
            names(by_name.clicked(Column::Name)),
            ["e", "d-notouch", "c-nosize", "b", "a"]
        );
    }

    #[test]
    fn the_bulk_pick_does_not_follow_the_display_sort() {
        let entries = [entry("a", 1, 30), entry("b", 3, 40), entry("c", 2, 20)];
        let picked = bulk(CategoryKind::BuildOutput, &entries, 0, NOW).expect("all qualify");
        let mut reordered = entries.clone();
        reordered.reverse();
        let again = bulk(CategoryKind::BuildOutput, &reordered, 0, NOW).expect("all qualify");
        assert_eq!(picked, again);
        assert_eq!(
            picked.paths,
            [
                "/Users/me/dev/b/node_modules",
                "/Users/me/dev/c/node_modules",
                "/Users/me/dev/a/node_modules"
            ]
        );
    }

    #[test]
    fn untouched_days_read_plainly() {
        assert_eq!(untouched_text(&entry("a", 1, 21), NOW), "untouched 21 days");
        assert_eq!(untouched_text(&entry("a", 1, 1), NOW), "untouched 1 day");
        assert_eq!(untouched_text(&entry("a", 1, 0), NOW), "used today");
        crate::strings::set_language(crate::settings::Language::Uzbek);
        let uz = crate::strings::fill(
            crate::strings::disk_actions::ENTRY_UNTOUCHED(),
            "days",
            crate::strings::days(1),
        );
        assert_eq!(untouched_text(&entry("a", 1, 1), NOW), uz);
        assert_ne!(uz, "untouched 1 day");
        crate::strings::set_language(crate::settings::Language::English);
        let mut none = entry("a", 1, 0);
        none.touched_ms = None;
        assert_eq!(untouched_text(&none, NOW), "");
    }
}
