//! What Breather.app sees of breatherd's storage run: its verb and where its queue entry stands.

use breather_proto::{StorageNow, StorageRunState, StorageVerb};

use crate::queue::{Queue, Typical};

/// The run breatherd spawned: verb, spawn time and the `breather run` child's pid.
#[derive(Debug, Clone, PartialEq)]
pub struct Current {
    pub verb: StorageVerb,
    pub since_ms: i64,
    pub pid: Option<i32>,
}

/// `breather run` enqueues with its own pid, which is the pid breatherd spawned: that ties
/// the run to its queue entry. No entry yet means it has not enqueued.
pub fn storage_now(cur: &Current, queue: &Queue, now_ms: i64, typical: Typical) -> StorageNow {
    let queue_id = cur.pid.and_then(|pid| queue.by_client(pid));
    let state = match queue_id.and_then(|id| queue.entry(id).map(|e| (id, e.started_ms))) {
        None => StorageRunState::Starting,
        Some((_, Some(started_ms))) => StorageRunState::Running { started_ms },
        Some((id, None)) => match queue.placement(id, now_ms, typical) {
            Some(p) => StorageRunState::Queued {
                position: p.position,
                eta_ms: p.eta_ms,
            },
            None => StorageRunState::Starting,
        },
    };
    StorageNow {
        verb: cur.verb.clone(),
        since_ms: cur.since_ms,
        queue_id,
        state,
    }
}

#[cfg(test)]
mod tests {
    use breather_proto::storage::Action;
    use breather_proto::{RunContext, Zone};

    use super::*;
    use crate::admission::MemoryNow;
    use crate::queue::NewJob;

    fn job(kind: &str) -> NewJob {
        NewJob {
            kind: kind.into(),
            project: None,
            command: format!("{kind} job"),
            argv: vec![kind.into()],
            cwd: "/x".into(),
            session: None,
            context: RunContext::Headless,
            release: false,
            cost: 300 << 20,
            max_wait_ms: None,
        }
    }

    fn no_history(_: &str, _: Option<&str>) -> Option<u64> {
        None
    }

    #[test]
    fn storage_now_follows_the_runs_queue_entry() {
        let cur = Current {
            verb: StorageVerb::Act {
                path: "/w".into(),
                action: Action::Delete,
            },
            since_ms: 10,
            pid: Some(4242),
        };
        let mut q = Queue::new();
        let ahead = q.enqueue(1, job("build"));
        q.set_client(ahead, 1111);

        let now = storage_now(&cur, &q, 20, &no_history);
        assert_eq!(now.state, StorageRunState::Starting);
        assert_eq!(now.queue_id, None);
        assert_eq!(now.since_ms, 10);

        let id = q.enqueue(5, job("storage"));
        q.set_client(id, 4242);
        let now = storage_now(&cur, &q, 20, &no_history);
        assert_eq!(now.queue_id, Some(id));
        assert_eq!(
            now.state,
            StorageRunState::Queued {
                position: 2,
                eta_ms: None
            }
        );

        let plenty = MemoryNow {
            zone: Zone::Green,
            available: 64 << 30,
            heavy_running: false,
        };
        q.finish(ahead);
        q.admit(30, &plenty);
        let now = storage_now(&cur, &q, 40, &no_history);
        assert_eq!(now.state, StorageRunState::Running { started_ms: 30 });
        assert_eq!(now.verb, cur.verb);
    }
}
