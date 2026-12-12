//! One short message at a time that goes away by itself.

use std::time::Duration;

use gpui_kit::{prelude::*, *};

pub const LIFETIME: Duration = Duration::from_secs(4);

#[derive(Debug, Default)]
pub struct Toasts {
    current: Option<(u64, String)>,
    next_id: u64,
}

impl Toasts {
    /// Replaces the shown message; the id tells `expire` which one it may remove.
    pub fn push(&mut self, text: String) -> u64 {
        self.next_id += 1;
        self.current = Some((self.next_id, text));
        self.next_id
    }

    /// Removes the message only when it is still the one `push` returned `id` for.
    pub fn expire(&mut self, id: u64) -> bool {
        let same = self.current.as_ref().is_some_and(|(i, _)| *i == id);
        if same {
            self.current = None;
        }
        same
    }

    pub fn current(&self) -> Option<&str> {
        self.current.as_ref().map(|(_, t)| t.as_str())
    }
}

pub fn render(text: &str, cx: &App) -> AnyElement {
    let c = crate::theme::colors(cx);
    div()
        .id("toast")
        .test_support()
        .px_3()
        .py_2()
        .rounded_lg()
        .border_1()
        .border_color(c.line)
        .bg(c.tip_bg)
        .shadow_md()
        .text_sm()
        .child(crate::theme::text(text.to_string(), c.text))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::Toasts;

    #[test]
    fn a_newer_toast_is_not_removed_by_an_older_timer() {
        let mut t = Toasts::default();
        let first = t.push("one".into());
        let second = t.push("two".into());
        assert!(!t.expire(first));
        assert_eq!(t.current(), Some("two"));
        assert!(t.expire(second));
        assert_eq!(t.current(), None);
    }
}
