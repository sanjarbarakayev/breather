use std::collections::{HashMap, VecDeque};

const PER_SESSION: usize = 10;
const MAX_AGE_MS: i64 = 3_600_000;

/// Texts waiting for a Claude session's next hook call.
#[derive(Default)]
pub struct Notices {
    by_session: HashMap<String, VecDeque<(i64, String)>>,
}

impl Notices {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, session: &str, now_ms: i64, text: String) {
        // Sessions that never ask again would otherwise keep their texts forever.
        self.by_session.retain(|_, q| {
            q.retain(|(at, _)| fresh(*at, now_ms));
            !q.is_empty()
        });
        let q = self.by_session.entry(session.to_owned()).or_default();
        q.push_back((now_ms, text));
        while q.len() > PER_SESSION {
            q.pop_front();
        }
    }

    /// Puts back drained texts that never reached the session, ahead of any newer ones.
    pub fn requeue(&mut self, session: &str, now_ms: i64, texts: Vec<String>) {
        let q = self.by_session.entry(session.to_owned()).or_default();
        for text in texts.into_iter().rev() {
            q.push_front((now_ms, text));
        }
        while q.len() > PER_SESSION {
            q.pop_front();
        }
    }

    /// Takes back one text the session has not drained yet; false when it was already delivered.
    pub fn withdraw(&mut self, session: &str, text: &str) -> bool {
        let Some(q) = self.by_session.get_mut(session) else {
            return false;
        };
        let Some(i) = q.iter().position(|(_, t)| t == text) else {
            return false;
        };
        q.remove(i);
        if q.is_empty() {
            self.by_session.remove(session);
        }
        true
    }

    pub fn drain(&mut self, session: &str, now_ms: i64) -> Vec<String> {
        self.by_session
            .remove(session)
            .unwrap_or_default()
            .into_iter()
            .filter(|(at, _)| fresh(*at, now_ms))
            .map(|(_, text)| text)
            .collect()
    }
}

fn fresh(at_ms: i64, now_ms: i64) -> bool {
    now_ms - at_ms < MAX_AGE_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requeued_texts_come_back_first() {
        let mut n = Notices::new();
        n.push("s1", 0, "c".into());
        n.requeue("s1", 1, vec!["a".into(), "b".into()]);
        assert_eq!(n.drain("s1", 2), ["a", "b", "c"]);
    }

    #[test]
    fn drain_returns_pushed_texts_once() {
        let mut n = Notices::new();
        n.push("s1", 0, "a".into());
        n.push("s1", 1, "b".into());
        n.push("s2", 1, "other".into());
        assert_eq!(n.drain("s1", 2), ["a", "b"]);
        assert!(n.drain("s1", 3).is_empty());
        assert_eq!(n.drain("s2", 3), ["other"]);
    }

    #[test]
    fn eleventh_push_drops_the_oldest() {
        let mut n = Notices::new();
        for i in 0..11 {
            n.push("s", i, format!("t{i}"));
        }
        let got = n.drain("s", 20);
        assert_eq!(got.len(), 10);
        assert_eq!(got[0], "t1");
        assert_eq!(got[9], "t10");
    }

    #[test]
    fn entries_older_than_an_hour_are_not_returned() {
        let mut n = Notices::new();
        n.push("s", 0, "old".into());
        n.push("s", 1_000_000, "new".into());
        assert_eq!(n.drain("s", MAX_AGE_MS + 1), ["new"]);
    }

    #[test]
    fn withdraw_removes_one_undelivered_text() {
        let mut n = Notices::new();
        n.push("s1", 0, "a".into());
        n.push("s1", 1, "b".into());
        n.push("s1", 2, "a".into());
        n.push("s2", 2, "a".into());
        assert!(n.withdraw("s1", "a"));
        assert_eq!(n.drain("s1", 3), ["b", "a"]);
        assert_eq!(n.drain("s2", 3), ["a"]);
    }

    #[test]
    fn withdraw_after_delivery_finds_nothing() {
        let mut n = Notices::new();
        n.push("s1", 0, "a".into());
        assert_eq!(n.drain("s1", 1), ["a"]);
        assert!(!n.withdraw("s1", "a"));
        assert!(!n.withdraw("nobody", "a"));
    }

    #[test]
    fn withdrawing_the_last_text_drops_the_session() {
        let mut n = Notices::new();
        n.push("s1", 0, "a".into());
        assert!(n.withdraw("s1", "a"));
        assert!(!n.by_session.contains_key("s1"));
    }

    #[test]
    fn expired_sessions_are_pruned_on_push() {
        let mut n = Notices::new();
        n.push("gone", 0, "old".into());
        n.push("s", MAX_AGE_MS, "new".into());
        assert!(!n.by_session.contains_key("gone"));
    }
}
