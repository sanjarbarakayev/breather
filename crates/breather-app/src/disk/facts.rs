//! The facts on a worktree page, reduced to label, value and tone.

use breather_proto::storage::{Reason, Unknown, WorktreeRow};

use super::model::{DiskModel, local_files};
use crate::format::{size, under_home};
use crate::module::Tone;
use crate::strings::{self, fill};

#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    pub label: &'static str,
    pub value: String,
    pub tone: Tone,
}

fn fact(label: &'static str, value: String, tone: Tone) -> Fact {
    Fact { label, value, tone }
}

/// Facts whose absence leaves the commit state unproven.
const COMMIT_FACTS: [Unknown; 5] = [
    Unknown::Head,
    Unknown::Base,
    Unknown::Merge,
    Unknown::Reflog,
    Unknown::Worktree,
];

/// Green "all merged" only when the facts prove it; an unread commit state is unknown.
pub fn commits(r: &WorktreeRow) -> Fact {
    let mut unmerged: Vec<String> = Vec::new();
    let mut files = None;
    let mut unread = false;
    for reason in &r.reasons {
        match reason {
            Reason::Unmerged { .. } | Reason::ReflogOnly { .. } => {
                unmerged.push(strings::reason(reason));
            }
            Reason::Uncommitted { files: n } => files = Some(*n),
            Reason::Unknown { facts } => unread |= facts.iter().any(|f| COMMIT_FACTS.contains(f)),
            _ => {}
        }
    }
    let (mut text, mut tone) = if !unmerged.is_empty() {
        (unmerged.join("; "), Tone::Warn)
    } else if unread {
        (strings::COMMITS_UNKNOWN().to_string(), Tone::Muted)
    } else {
        (strings::COMMITS_MERGED().to_string(), Tone::Good)
    };
    if let Some(n) = files {
        text = format!("{text}, {}", fill(strings::FILES_CHANGED(), "n", n));
        if tone == Tone::Good {
            tone = Tone::Warn;
        }
    }
    fact(strings::F_COMMITS(), text, tone)
}

/// Rows for what `git status` and the merge check cannot see.
fn hidden(r: &WorktreeRow) -> Vec<Fact> {
    r.reasons
        .iter()
        .filter_map(|reason| match reason {
            Reason::HiddenChanges { files } => Some(fact(
                strings::F_HIDDEN(),
                fill(strings::HIDDEN_VALUE(), "n", files),
                Tone::Warn,
            )),
            Reason::Submodules { count } => Some(fact(
                strings::F_SUBMODULES(),
                fill(strings::SUBMODULES_VALUE(), "n", count),
                Tone::Warn,
            )),
            _ => None,
        })
        .collect()
}

fn home_relative(path: &str) -> String {
    shown_from(path, std::env::var("HOME").ok().as_deref())
}

fn shown_from(path: &str, home: Option<&str>) -> String {
    home.map_or_else(|| path.to_string(), |h| under_home(path, h))
}

pub fn facts(model: &DiskModel, r: &WorktreeRow) -> Vec<Fact> {
    let mut out = vec![fact(
        strings::F_SIZE(),
        format!("{}, {}", size(r.size_estimate), strings::ABOUT()),
        Tone::Normal,
    )];
    if let Some(days) = model.days_untouched(r) {
        out.push(fact(
            strings::F_UNTOUCHED(),
            strings::days(days),
            Tone::Normal,
        ));
    }
    out.push(commits(r));
    out.extend(hidden(r));
    out.push(match local_files(r) {
        Some((names, more)) => {
            let mut text = names.join(", ");
            if more > 0 {
                text = format!("{text}, {}", fill(strings::MORE_ITEMS(), "n", more));
            }
            fact(strings::F_LOCAL(), text, Tone::Warn)
        }
        None => fact(strings::F_LOCAL(), strings::NONE().to_string(), Tone::Muted),
    });
    let session = r
        .session_titles
        .first()
        .cloned()
        .unwrap_or_else(|| strings::NO_SESSION().to_string());
    out.push(fact(strings::D_SESSION(), session, Tone::Normal));
    let branch = r
        .branch
        .clone()
        .unwrap_or_else(|| strings::DETACHED().to_string());
    out.push(fact(strings::F_BRANCH(), branch, Tone::Muted));
    out.push(fact(strings::F_PATH(), home_relative(&r.path), Tone::Muted));
    out
}

#[cfg(test)]
mod tests {
    use breather_proto::storage::{Reason, Unknown, Verdict};

    use super::{commits, facts, shown_from};
    use crate::disk::model::DiskModel;
    use crate::disk::model::tests::row;
    use crate::module::Tone;
    use crate::strings;

    fn with(reasons: Vec<Reason>) -> breather_proto::storage::WorktreeRow {
        let mut r = row("w", Verdict::Decide, 1);
        r.reasons = reasons;
        r
    }

    fn commit_fact(reasons: Vec<Reason>) -> (String, Tone) {
        let f = commits(&with(reasons));
        (f.value, f.tone)
    }

    #[test]
    fn path_is_shortened_only_inside_home() {
        let home = Some("/Users/me");
        assert_eq!(shown_from("/Users/me/dev/w", home), "~/dev/w");
        assert_eq!(shown_from("/Users/me2/dev/w", home), "/Users/me2/dev/w");
        assert_eq!(shown_from("/Users/me/dev/w", Some("")), "/Users/me/dev/w");
        assert_eq!(shown_from("/Users/me/dev/w", None), "/Users/me/dev/w");
    }

    #[test]
    fn merged_is_green_only_when_proven() {
        assert_eq!(
            commit_fact(vec![Reason::LocalFiles {
                names: vec![],
                more: 0
            }]),
            (strings::COMMITS_MERGED().to_string(), Tone::Good)
        );
    }

    #[test]
    fn unknown_commit_state_is_muted_unknown() {
        for u in [
            Unknown::Head,
            Unknown::Base,
            Unknown::Merge,
            Unknown::Reflog,
            Unknown::Worktree,
        ] {
            assert_eq!(
                commit_fact(vec![Reason::Unknown { facts: vec![u] }]),
                (strings::COMMITS_UNKNOWN().to_string(), Tone::Muted),
                "{u:?}"
            );
        }
        // A fact that says nothing about commits leaves the proof standing.
        assert_eq!(
            commit_fact(vec![Reason::Unknown {
                facts: vec![Unknown::Sessions]
            }])
            .1,
            Tone::Good
        );
    }

    #[test]
    fn unmerged_and_reflog_only_warn() {
        let (text, tone) = commit_fact(vec![Reason::Unmerged {
            commits: 2,
            on_remote: false,
        }]);
        assert_eq!(tone, Tone::Warn);
        assert!(text.starts_with("2 commits not merged"), "{text}");
        let (text, tone) = commit_fact(vec![Reason::ReflogOnly { commits: 1 }]);
        assert_eq!(
            (text.as_str(), tone),
            ("1 commit only in the reflog", Tone::Warn)
        );
    }

    #[test]
    fn uncommitted_files_warn_after_merged() {
        let (text, tone) = commit_fact(vec![Reason::Uncommitted { files: 6 }]);
        assert_eq!(text, "all merged, but 6 files changed");
        assert_eq!(tone, Tone::Warn);
    }

    fn row_of(reasons: Vec<Reason>, label: &str) -> Option<(String, Tone)> {
        let m = DiskModel::default();
        facts(&m, &with(reasons))
            .into_iter()
            .find(|f| f.label == label)
            .map(|f| (f.value, f.tone))
    }

    #[test]
    fn hidden_changes_have_their_own_row() {
        assert_eq!(
            row_of(
                vec![Reason::HiddenChanges { files: 3 }],
                strings::F_HIDDEN()
            ),
            Some(("3 files not shown by git status".to_string(), Tone::Warn))
        );
        assert_eq!(row_of(vec![], strings::F_HIDDEN()), None);
    }

    #[test]
    fn submodules_have_their_own_row() {
        assert_eq!(
            row_of(
                vec![Reason::Submodules { count: 2 }],
                strings::F_SUBMODULES()
            ),
            Some((
                "2, history stored inside the worktree".to_string(),
                Tone::Warn
            ))
        );
        assert_eq!(row_of(vec![], strings::F_SUBMODULES()), None);
    }
}
