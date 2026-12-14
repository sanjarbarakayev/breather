use breather_proto::inbox::{
    GithubStatus, InboxList, InboxRow, PrReason, PrRow, SessionOrigin, SessionRow, SessionState,
};

use super::{GITHUB_KEY, HIDDEN_KEY, InboxModel, SEEN_KEY};
use crate::module::{ListRow, Tone};
use crate::strings;

pub(crate) const NOW: i64 = 1_765_000_000_000;
const MIN: i64 = 60_000;

pub(crate) fn session(id: &str, state: SessionState, mins_ago: i64) -> InboxRow {
    InboxRow::Session(SessionRow {
        key: format!("s:{id}"),
        session_id: id.to_string(),
        state,
        since_ms: NOW - mins_ago * MIN,
        title: format!("title {id}"),
        project: Some("breather".into()),
        cwd: format!("/Users/me/dev/breather/{id}"),
        origin: Some(SessionOrigin::Terminal),
        tool: None,
    })
}

pub(crate) fn pr(number: u64, reason: PrReason, mins_ago: i64) -> InboxRow {
    InboxRow::Pr(PrRow {
        key: format!("pr:me/breather#{number}"),
        repo: "me/breather".into(),
        number,
        title: format!("pr {number}"),
        url: format!("https://github.com/me/breather/pull/{number}"),
        reason,
        since_ms: NOW - mins_ago * MIN,
    })
}

fn list(rows: Vec<InboxRow>, seen: Vec<InboxRow>, github: GithubStatus) -> InboxList {
    InboxList {
        rows,
        seen,
        github,
        hidden_repos: vec![],
    }
}

fn ok() -> GithubStatus {
    GithubStatus::Ok { fetched_ms: NOW }
}

fn keys(rows: &[ListRow]) -> Vec<&str> {
    rows.iter().map(|r| r.key.as_str()).collect()
}

#[test]
fn sections_follow_urgency() {
    let model = InboxModel::new(
        &list(
            vec![
                pr(7, PrReason::ReviewRequested, 90),
                session("ask", SessionState::Asks, 3),
                session("perm-new", SessionState::NeedsPermission, 2),
                session("perm-old", SessionState::NeedsPermission, 9),
            ],
            vec![],
            ok(),
        ),
        true,
        NOW,
    );
    let rows = model.rows();
    assert_eq!(
        keys(&rows),
        ["s:perm-old", "s:perm-new", "s:ask", "pr:me/breather#7"]
    );
    let sections: Vec<_> = rows.iter().map(|r| r.section).collect();
    assert_eq!(
        sections,
        [
            Some(strings::SEC_PERMISSION),
            Some(strings::SEC_PERMISSION),
            Some(strings::SEC_ASKS),
            Some(strings::SEC_GITHUB),
        ]
    );
    assert_eq!(rows[0].trailing, "9 min");
    assert_eq!(rows[0].tone, Tone::Warn);
    assert_eq!(rows[2].tone, Tone::Warn);
    assert_eq!(rows[2].subtitle, strings::SUB_ASKS);
    assert_eq!(rows[3].title, "me/breather#7");
    assert_eq!(rows[3].subtitle, "pr 7");
    assert_eq!(rows[3].trailing, "1 h");
}

#[test]
fn your_turn_sessions_are_never_rows() {
    let model = InboxModel::new(
        &list(
            vec![
                session("turn", SessionState::YourTurn, 4),
                pr(1, PrReason::ChangesRequested, 4),
                session("ask", SessionState::Asks, 1),
            ],
            vec![session("turn2", SessionState::YourTurn, 4)],
            ok(),
        ),
        true,
        NOW,
    );
    assert_eq!(keys(&model.rows()), ["s:ask", "pr:me/breather#1"]);
    assert!(model.find("s:turn").is_none());
    assert!(model.find("s:turn2").is_none());
    assert_eq!(model.seen_count(), 0);
}

#[test]
fn seen_rows_collapse_into_one_row_and_expand() {
    let l = list(
        vec![session("ask", SessionState::Asks, 1)],
        vec![
            session("old", SessionState::NeedsPermission, 20),
            pr(3, PrReason::ReviewRequested, 60),
        ],
        ok(),
    );
    let model = InboxModel::new(&l, true, NOW);
    let rows = model.rows();
    assert_eq!(keys(&rows), ["s:ask", SEEN_KEY]);
    let seen = rows.last().expect("the seen row");
    assert_eq!(seen.title, "Seen (2)");
    // Collapsed, the row is its own label: no heading above it.
    assert_eq!(seen.section, None);
    assert_eq!(seen.tone, Tone::Muted);
    assert!(!rows[0].muted);

    let open = InboxModel::new(&l, true, NOW).with_expanded(true);
    let rows = open.rows();
    assert_eq!(
        keys(&rows),
        ["s:ask", SEEN_KEY, "s:old", "pr:me/breather#3"]
    );
    assert_eq!(rows[1].section, None);
    // The heading sits over the expanded rows only, and their titles are quiet.
    assert!(
        rows[2..]
            .iter()
            .all(|r| r.section == Some(strings::SEC_SEEN) && r.muted && r.tone == Tone::Muted)
    );
    assert!(open.find("s:old").is_some_and(|f| f.seen));
    assert!(open.find("s:ask").is_some_and(|f| !f.seen));
}

#[test]
fn github_not_connected_is_one_muted_row() {
    let model = InboxModel::new(
        &list(
            vec![session("ask", SessionState::Asks, 1)],
            vec![],
            GithubStatus::NotConnected,
        ),
        true,
        NOW,
    );
    let rows = model.rows();
    assert_eq!(keys(&rows), ["s:ask", GITHUB_KEY]);
    let gh = &rows[1];
    assert_eq!(gh.title, strings::GITHUB_OFF);
    assert_eq!(gh.subtitle, strings::GITHUB_OFF_SUB);
    assert_eq!(gh.section, Some(strings::SEC_GITHUB));
    assert_eq!(gh.tone, Tone::Muted);

    for status in [GithubStatus::Off, ok()] {
        let model = InboxModel::new(&list(vec![], vec![], status), true, NOW);
        assert!(model.rows().iter().all(|r| r.key != GITHUB_KEY));
    }
}

#[test]
fn permission_subtitle_names_the_tool() {
    let mut with_tool = session("p", SessionState::NeedsPermission, 1);
    if let InboxRow::Session(s) = &mut with_tool {
        s.tool = Some("Bash".into());
    }
    let model = InboxModel::new(
        &list(
            vec![with_tool, session("q", SessionState::NeedsPermission, 0)],
            vec![],
            ok(),
        ),
        true,
        NOW,
    );
    let rows = model.rows();
    assert_eq!(rows[0].subtitle, "Permission for Bash");
    assert_eq!(rows[1].subtitle, strings::SUB_PERMISSION_ANY);
}

#[test]
fn nothing_waiting_shows_one_quiet_line() {
    let model = InboxModel::new(&list(vec![], vec![], ok()), true, NOW);
    let rows = model.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title, strings::INBOX_EMPTY);
    assert_eq!(rows[0].tone, Tone::Muted);
}

#[test]
fn working_sessions_are_not_rows() {
    let model = InboxModel::new(
        &list(vec![session("w", SessionState::Working, 1)], vec![], ok()),
        true,
        NOW,
    );
    assert!(model.find("s:w").is_none());
}

#[test]
fn hidden_repos_are_one_quiet_row_at_the_very_bottom() {
    let l = InboxList {
        hidden_repos: vec!["Acme/Shop".into(), "o/r".into()],
        ..list(
            vec![pr(1, PrReason::ReviewRequested, 4)],
            vec![session("old", SessionState::Asks, 20)],
            GithubStatus::NotConnected,
        )
    };
    for expanded in [false, true] {
        let model = InboxModel::new(&l, true, NOW).with_expanded(expanded);
        let rows = model.rows();
        let last = rows.last().expect("the hidden row");
        assert_eq!(last.key, HIDDEN_KEY);
        assert_eq!(last.title, "Hidden repos (2)");
        assert_eq!(last.section, None);
        assert_eq!(last.tone, Tone::Muted);
        // Collapsed for good: the repos are listed on its page, never as rows.
        assert_eq!(
            rows.iter().filter(|r| r.key.contains("Acme/Shop")).count(),
            0
        );
        assert!(model.find(HIDDEN_KEY).is_none());
        assert_eq!(model.hidden_repos(), ["Acme/Shop", "o/r"]);
    }
    let rows = InboxModel::new(&l, true, NOW).rows();
    assert_eq!(
        keys(&rows),
        ["pr:me/breather#1", GITHUB_KEY, SEEN_KEY, HIDDEN_KEY]
    );
    // Counted nowhere: the badge is breatherd's, which drops hidden PRs, and the seen group leaves it out.
    assert_eq!(InboxModel::new(&l, true, NOW).seen_count(), 1);

    let none = InboxModel::new(&list(vec![], vec![], ok()), true, NOW);
    assert!(none.rows().iter().all(|r| r.key != HIDDEN_KEY));
    assert!(none.hidden_repos().is_empty());
}
