//! The Inbox list breatherd serves, turned into folder rows: grouped by urgency, oldest first.

use breather_proto::inbox::{
    GithubStatus, InboxList, InboxRow, PrReason, SessionRow, SessionState,
};

use crate::module::{ListRow, Tone};
use crate::strings::{self, fill};

/// The collapsed row that stands for every seen row.
pub const SEEN_KEY: &str = "seen";
/// The collapsed row that stands for every hidden repo; its page lists them.
pub const HIDDEN_KEY: &str = "hidden-repos";
/// The muted "GitHub ulanmagan" row.
pub const GITHUB_KEY: &str = "github";
/// The quiet line shown when nothing waits.
pub const EMPTY_KEY: &str = "empty";

const MIN_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MIN_MS;
const DAY_MS: i64 = 24 * HOUR_MS;

/// One row breatherd listed, and whether it sits in the seen group.
pub struct Found<'a> {
    pub row: &'a InboxRow,
    pub seen: bool,
}

pub struct InboxModel {
    /// Grouped by section, oldest first inside each.
    rows: Vec<InboxRow>,
    seen: Vec<InboxRow>,
    github: GithubStatus,
    hidden_repos: Vec<String>,
    connected: bool,
    now_ms: i64,
    expanded: bool,
}

/// Section order is the urgency order.
fn rank(row: &InboxRow) -> Option<u8> {
    match row {
        InboxRow::Session(s) => match s.state {
            SessionState::NeedsPermission => Some(0),
            SessionState::Asks => Some(1),
            // Claude Desktop shows these itself; breatherd no longer lists them.
            SessionState::YourTurn | SessionState::Working => None,
        },
        InboxRow::Pr(_) => Some(2),
    }
}

fn since(row: &InboxRow) -> i64 {
    match row {
        InboxRow::Session(s) => s.since_ms,
        InboxRow::Pr(p) => p.since_ms,
    }
}

/// Working and your-turn sessions are not rows; the rest by section, then oldest first.
fn ordered(rows: &[InboxRow]) -> Vec<InboxRow> {
    let mut out: Vec<InboxRow> = rows.iter().filter(|r| rank(r).is_some()).cloned().collect();
    out.sort_by_key(|r| (rank(r), since(r)));
    out
}

/// "now", "12 min", "3 h", "2 days".
pub fn age(since_ms: i64, now_ms: i64) -> String {
    let ms = (now_ms - since_ms).max(0);
    if ms < MIN_MS {
        strings::AXIS_NOW.to_string()
    } else if ms < HOUR_MS {
        format!("{} {}", ms / MIN_MS, strings::UNIT_MIN)
    } else if ms < DAY_MS {
        format!("{} {}", ms / HOUR_MS, strings::UNIT_HOUR)
    } else {
        strings::days(ms / DAY_MS)
    }
}

pub fn state_text(s: &SessionRow) -> String {
    match s.state {
        SessionState::NeedsPermission => s.tool.as_deref().map_or_else(
            || strings::SUB_PERMISSION_ANY.to_string(),
            |tool| fill(strings::SUB_PERMISSION, "tool", tool),
        ),
        SessionState::Asks => strings::SUB_ASKS.to_string(),
        SessionState::YourTurn | SessionState::Working => String::new(),
    }
}

pub fn reason_text(reason: PrReason) -> &'static str {
    match reason {
        PrReason::ReviewRequested => strings::PR_REVIEW,
        PrReason::ChangesRequested => strings::PR_CHANGES,
    }
}

impl InboxModel {
    pub fn new(list: &InboxList, connected: bool, now_ms: i64) -> InboxModel {
        InboxModel {
            rows: ordered(&list.rows),
            seen: ordered(&list.seen),
            github: list.github.clone(),
            hidden_repos: list.hidden_repos.clone(),
            connected,
            now_ms,
            expanded: false,
        }
    }

    /// Lists every seen row, under their own heading, below the "Seen (n)" row.
    pub fn with_expanded(self, expanded: bool) -> InboxModel {
        InboxModel { expanded, ..self }
    }

    pub fn connected(&self) -> bool {
        self.connected
    }

    pub fn now_ms(&self) -> i64 {
        self.now_ms
    }

    pub fn seen_count(&self) -> usize {
        self.seen.len()
    }

    pub fn hidden_repos(&self) -> &[String] {
        &self.hidden_repos
    }

    pub fn find<'a>(&'a self, key: &str) -> Option<Found<'a>> {
        let hit = |rows: &'a [InboxRow]| rows.iter().find(|r| r.key() == key);
        hit(&self.rows)
            .map(|row| Found { row, seen: false })
            .or_else(|| hit(&self.seen).map(|row| Found { row, seen: true }))
    }

    pub fn is_seen(&self, key: &str) -> bool {
        self.seen.iter().any(|r| r.key() == key)
    }

    pub fn rows(&self) -> Vec<ListRow> {
        let mut out: Vec<ListRow> = Vec::with_capacity(self.rows.len() + 2);
        if self.rows.is_empty() {
            out.push(ListRow {
                key: EMPTY_KEY.to_string(),
                section: None,
                // Offline with no list: nothing is known, so the line must not say "nothing waits".
                title: if self.connected {
                    strings::INBOX_EMPTY
                } else {
                    strings::BREATHERD_DOWN
                }
                .to_string(),
                subtitle: String::new(),
                trailing: String::new(),
                tone: Tone::Muted,
                muted: false,
            });
        }
        for r in &self.rows {
            out.push(self.row(r, None));
        }
        out.extend(self.github_row());
        if !self.seen.is_empty() {
            // No heading of its own: collapsed, this row is the group's only label.
            out.push(ListRow {
                key: SEEN_KEY.to_string(),
                section: None,
                title: format!("{} ({})", strings::SEEN, self.seen.len()),
                subtitle: String::new(),
                trailing: String::new(),
                tone: Tone::Muted,
                muted: true,
            });
            if self.expanded {
                out.extend(
                    self.seen
                        .iter()
                        .map(|r| self.row(r, Some(strings::SEC_SEEN))),
                );
            }
        }
        if !self.hidden_repos.is_empty() {
            out.push(ListRow {
                key: HIDDEN_KEY.to_string(),
                section: None,
                title: format!("{} ({})", strings::HIDDEN_REPOS, self.hidden_repos.len()),
                subtitle: String::new(),
                trailing: String::new(),
                tone: Tone::Muted,
                muted: true,
            });
        }
        out
    }

    fn github_row(&self) -> Option<ListRow> {
        (self.github == GithubStatus::NotConnected).then(|| ListRow {
            key: GITHUB_KEY.to_string(),
            section: Some(strings::SEC_GITHUB),
            title: strings::GITHUB_OFF.to_string(),
            subtitle: strings::GITHUB_OFF_SUB.to_string(),
            trailing: String::new(),
            tone: Tone::Muted,
            muted: false,
        })
    }

    /// `seen_in` puts a seen row in the seen group, quiet whatever its state.
    fn row(&self, r: &InboxRow, seen_in: Option<&'static str>) -> ListRow {
        let (section, title, subtitle, tone) = match r {
            InboxRow::Session(s) => {
                let section = match s.state {
                    SessionState::NeedsPermission => strings::SEC_PERMISSION,
                    _ => strings::SEC_ASKS,
                };
                let tone = Tone::Warn;
                (section, s.title.clone(), state_text(s), tone)
            }
            InboxRow::Pr(p) => (
                strings::SEC_GITHUB,
                format!("{}#{}", p.repo, p.number),
                p.title.clone(),
                Tone::Normal,
            ),
        };
        ListRow {
            key: r.key().to_string(),
            section: Some(seen_in.unwrap_or(section)),
            title,
            subtitle,
            trailing: age(since(r), self.now_ms),
            tone: if seen_in.is_some() { Tone::Muted } else { tone },
            muted: seen_in.is_some(),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
