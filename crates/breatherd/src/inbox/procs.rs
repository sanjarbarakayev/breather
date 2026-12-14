//! Ties an inbox session to its `claude` process: pid, start time and where it runs.

use std::collections::HashMap;

use breather_proto::inbox::SessionOrigin;

use crate::jobs::{Proc, ancestors};

use super::Session;

/// Fills pid, its start time and origin from this scan's processes by pid; true when any changed.
pub fn resolve(s: &mut Session, by_pid: &HashMap<i32, &Proc>) -> bool {
    let needs_pid = s.pid.is_none() && s.parent_pid.is_some();
    let needs_start = s.pid.is_some() && s.pid_started_ms.is_none();
    if !needs_pid && !needs_start && s.origin.is_some() {
        return false;
    }
    let before = (s.pid, s.pid_started_ms, s.origin);
    if needs_pid && let Some(parent) = s.parent_pid.and_then(|p| by_pid.get(&p).copied()) {
        s.pid = std::iter::once(parent)
            .chain(ancestors(parent, by_pid))
            .find(|p| p.name == "claude")
            .map(|p| p.pid);
    }
    if let Some(claude) = s.pid.and_then(|p| by_pid.get(&p).copied()) {
        s.pid_started_ms = s.pid_started_ms.or(Some(claude.started_ms));
        // A title match already proved Desktop; the process tree only fills a missing origin.
        if s.origin.is_none() {
            s.origin = Some(origin_of(claude, by_pid));
        }
    }
    before != (s.pid, s.pid_started_ms, s.origin)
}

fn origin_of(claude: &Proc, by_pid: &HashMap<i32, &Proc>) -> SessionOrigin {
    let desktop = ancestors(claude, by_pid)
        .any(|a| a.name == "Claude" || a.name.starts_with("Claude Helper"));
    if desktop {
        SessionOrigin::Desktop
    } else {
        SessionOrigin::Terminal
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use breather_proto::inbox::{HookEvent, InboxEvent};

    fn proc(pid: i32, ppid: i32, name: &str, started_ms: i64) -> Proc {
        Proc {
            pid,
            ppid,
            name: name.into(),
            argv: vec![],
            cwd: None,
            footprint: 0,
            cpu_ns: 0,
            disk_written: 0,
            out_bytes: None,
            started_ms,
            has_tty: false,
        }
    }

    fn session(pid: Option<i32>, parent_pid: Option<i32>) -> Session {
        let ev = InboxEvent {
            event: HookEvent::Stop,
            session_id: "s1".into(),
            cwd: "/w/app".into(),
            agent_id: None,
            notification_type: None,
            tool_name: None,
            pid,
            parent_pid,
            keys: vec![],
        };
        Session::new(&ev, 1)
    }

    fn run(s: &mut Session, procs: &[Proc]) -> bool {
        let by_pid: HashMap<i32, &Proc> = procs.iter().map(|p| (p.pid, p)).collect();
        resolve(s, &by_pid)
    }

    fn terminal_tree() -> Vec<Proc> {
        vec![
            proc(1, 0, "launchd", 0),
            proc(10, 1, "Ghostty", 5),
            proc(20, 10, "zsh", 6),
            proc(30, 20, "claude", 700),
            proc(40, 30, "zsh", 800),
        ]
    }

    #[test]
    fn pid_found_from_parent_through_claude_ancestor() {
        let mut s = session(None, Some(40));
        assert!(run(&mut s, &terminal_tree()));
        assert_eq!(s.pid, Some(30));
        assert_eq!(s.pid_started_ms, Some(700));
        // The hook's parent may be claude itself.
        let mut direct = session(None, Some(30));
        run(&mut direct, &terminal_tree());
        assert_eq!(direct.pid, Some(30));
        // No claude above the parent: nothing to tie it to.
        let mut lost = session(None, Some(20));
        assert!(!run(&mut lost, &terminal_tree()));
        assert_eq!(
            (lost.pid, lost.pid_started_ms, lost.origin),
            (None, None, None)
        );
        // A pid from the event keeps its start time from first sight.
        let mut known = session(Some(30), None);
        run(&mut known, &terminal_tree());
        assert_eq!(known.pid_started_ms, Some(700));
        let mut reused = terminal_tree();
        reused[3].started_ms = 999;
        assert!(!run(&mut known, &reused));
        assert_eq!(known.pid_started_ms, Some(700));
    }

    #[test]
    fn desktop_and_terminal_origins() {
        let mut t = session(Some(30), None);
        run(&mut t, &terminal_tree());
        assert_eq!(t.origin, Some(SessionOrigin::Terminal));

        let helper = vec![
            proc(1, 0, "launchd", 0),
            proc(10, 1, "Claude", 5),
            proc(11, 10, "Claude Helper (Renderer)", 6),
            proc(30, 11, "claude", 700),
        ];
        let mut d = session(Some(30), None);
        run(&mut d, &helper);
        assert_eq!(d.origin, Some(SessionOrigin::Desktop));

        let app_only = vec![proc(10, 1, "Claude", 5), proc(30, 10, "claude", 700)];
        let mut a = session(Some(30), None);
        run(&mut a, &app_only);
        assert_eq!(a.origin, Some(SessionOrigin::Desktop));

        // A Desktop origin from a title match is never turned back into Terminal.
        let mut titled = session(Some(30), None);
        titled.origin = Some(SessionOrigin::Desktop);
        run(&mut titled, &terminal_tree());
        assert_eq!(titled.origin, Some(SessionOrigin::Desktop));
    }
}
