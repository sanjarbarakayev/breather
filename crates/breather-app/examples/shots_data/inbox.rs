//! The Inbox for the Inbox screenshots: two permission waits, one question, two PRs, two
//! finished turns, one seen row and one hidden repo, aged against today's clock.

use breather_proto::inbox::{
    GithubStatus, InboxList, InboxRow, PrReason, PrRow, SessionOrigin, SessionRow, SessionState,
};

const MIN: i64 = 60_000;

struct S {
    id: &'static str,
    state: SessionState,
    mins: i64,
    title: &'static str,
    project: &'static str,
    dir: &'static str,
    origin: SessionOrigin,
    tool: Option<&'static str>,
}

fn session(s: S, now: i64) -> InboxRow {
    InboxRow::Session(SessionRow {
        key: format!("s:{}", s.id),
        session_id: s.id.to_string(),
        state: s.state,
        since_ms: now - s.mins * MIN,
        title: s.title.to_string(),
        project: Some(s.project.to_string()),
        cwd: format!("/Users/dev/dev/{}", s.dir),
        origin: Some(s.origin),
        tool: s.tool.map(str::to_string),
    })
}

fn pr(number: u64, repo: &str, title: &str, reason: PrReason, mins: i64, now: i64) -> InboxRow {
    InboxRow::Pr(PrRow {
        key: format!("pr:{repo}#{number}"),
        repo: repo.to_string(),
        number,
        title: title.to_string(),
        url: format!("https://github.com/{repo}/pull/{number}"),
        reason,
        since_ms: now - mins * MIN,
    })
}

pub fn list(now: i64) -> InboxList {
    use SessionOrigin::Terminal;
    use SessionState::{Asks, NeedsPermission};
    InboxList {
        rows: vec![
            session(
                S {
                    id: "7f3a",
                    state: NeedsPermission,
                    mins: 6,
                    title: "Inbox folder in Breather.app",
                    project: "breather",
                    dir: "breather",
                    origin: Terminal,
                    tool: Some("Bash"),
                },
                now,
            ),
            session(
                S {
                    id: "c21e",
                    state: NeedsPermission,
                    mins: 2,
                    title: "Login redirect after SSO",
                    project: "sx-frontend",
                    dir: "sx-frontend",
                    origin: Terminal,
                    tool: None,
                },
                now,
            ),
            session(
                S {
                    id: "9b04",
                    state: Asks,
                    mins: 11,
                    title: "Pick the chart palette",
                    project: "sanjar.me",
                    dir: "sanjar.me",
                    origin: Terminal,
                    tool: None,
                },
                now,
            ),
            pr(
                212,
                "acme/ui",
                "Table: keep the header sticky on scroll",
                PrReason::ReviewRequested,
                95,
                now,
            ),
            pr(
                12,
                "acme/api",
                "Disk: show the space a clean freed",
                PrReason::ChangesRequested,
                26 * 60,
                now,
            ),
        ],
        seen: vec![pr(
            205,
            "acme/ui",
            "Select: close on Escape",
            PrReason::ReviewRequested,
            3 * 60,
            now,
        )],
        github: GithubStatus::Ok { fetched_ms: now },
        hidden_repos: vec!["AcmeLabs/legacy_frontend".to_string()],
    }
}
