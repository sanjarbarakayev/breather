//! Inbox pages: one per waiting session or PR, plus the seen group, the GitHub line and the
//! empty state. The only actions open a PR, mark a row seen, or hide (and show again) a repo's
//! PRs.

use breather_proto::inbox::{InboxRow, PrRow, SessionRow, SessionState};
use gpui_kit::{component::ActiveTheme, prelude::*, *};

use super::model::{GITHUB_KEY, HIDDEN_KEY, InboxModel, SEEN_KEY, age, reason_text, state_text};
use super::module::Inbox;
use super::open;
use crate::format::when;
use crate::strings;
use crate::theme::{self, Colors};

const FACT_LABEL_W: Pixels = px(160.0);
const NOTE_MAX_W: Pixels = px(560.0);

pub fn page(inbox: &Inbox, row: &str, cx: &mut App) -> AnyElement {
    let cx: &App = cx;
    let state = inbox.state();
    let model = state.model();
    let c = theme::colors(cx);
    let body = match model.find(row) {
        Some(found) => match found.row {
            InboxRow::Session(s) => session(inbox, model, s, found.seen, &c),
            InboxRow::Pr(p) => pr(inbox, model, p, found.seen, &c),
        },
        None if row == SEEN_KEY => {
            note_page(strings::SEC_SEEN, Some(strings::SEEN_NOTE.to_string()), &c)
        }
        None if row == HIDDEN_KEY => hidden_repos(inbox, model, &c),
        None if row == GITHUB_KEY => note_page(
            strings::GITHUB_OFF,
            Some(strings::GITHUB_OFF_SUB.to_string()),
            &c,
        ),
        None if model.connected() => note_page(strings::INBOX_EMPTY, None, &c),
        None => div().into_any_element(),
    };
    div()
        .id("inbox-page")
        .text_size(px(13.0))
        .w_full()
        .min_h_full()
        .flex()
        .flex_col()
        .children((!model.connected()).then(|| banner(cx)))
        .child(div().px(px(32.0)).pt(px(22.0)).pb(px(22.0)).child(body))
        .into_any_element()
}

fn banner(cx: &App) -> AnyElement {
    let theme = cx.theme();
    div()
        .id("inbox-banner")
        .px_4()
        .py_2()
        .bg(theme.danger)
        .text_sm()
        .child(theme::text(
            strings::BREATHERD_DOWN,
            theme.danger_foreground,
        ))
        .into_any_element()
}

fn muted(text: impl Into<SharedString>, c: &Colors) -> AnyElement {
    theme::text(text, c.text_muted).into_any_element()
}

fn heading(text: impl Into<SharedString>, c: &Colors) -> AnyElement {
    div()
        .mt(px(2.0))
        .mb(px(6.0))
        .text_size(px(22.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(theme::text(text, c.text))
        .into_any_element()
}

fn note_page(title: &'static str, note: Option<String>, c: &Colors) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .child(heading(title, c))
        .children(note.map(|n| div().max_w(NOTE_MAX_W).child(muted(n, c))))
        .into_any_element()
}

fn fact(label: &'static str, value: String, c: &Colors) -> AnyElement {
    div()
        .flex()
        .gap(px(20.0))
        .child(div().w(FACT_LABEL_W).flex_none().child(muted(label, c)))
        .child(div().flex_1().min_w_0().child(theme::text(value, c.text)))
        .into_any_element()
}

fn home_relative(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) => under_home(path, &home),
        Err(_) => path.to_string(),
    }
}

/// `path` with `home` shown as `~`, only at a folder boundary (`/Users/a2` is not under `/Users/a`).
fn under_home(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    match path.strip_prefix(home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => path.to_string(),
    }
}

/// "12 min, today 10:40".
fn since_text(since_ms: i64, model: &InboxModel) -> String {
    format!(
        "{}, {}",
        age(since_ms, model.now_ms()),
        when(since_ms, model.now_ms())
    )
}

/// A borderless muted button, quieter than `theme::quiet_button`.
fn ghost(
    id: impl Into<ElementId>,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    c: &Colors,
) -> AnyElement {
    let hover = c.sel;
    div()
        .id(id)
        .test_support()
        .px_3()
        .py_1p5()
        .rounded(px(6.0))
        .cursor_pointer()
        .hover(move |d| d.bg(hover))
        .on_click(on_click)
        .child(muted(label, c))
        .into_any_element()
}

/// The primary action first, then "Mark as seen" unless the row is already seen, then `extra`.
fn actions(
    inbox: &Inbox,
    key: &str,
    seen: bool,
    primary: Option<AnyElement>,
    extra: Option<AnyElement>,
    c: &Colors,
) -> Option<AnyElement> {
    let mark = (!seen).then(|| {
        let (inbox, key) = (inbox.clone(), key.to_string());
        ghost(
            "inbox-seen",
            strings::SEEN_MARK,
            move |_, _, _| inbox.mark_seen(&key),
            c,
        )
    });
    if primary.is_none() && mark.is_none() && extra.is_none() {
        return None;
    }
    Some(
        div()
            .mt(px(18.0))
            .flex()
            .flex_wrap()
            .gap(px(10.0))
            .children(primary)
            .children(mark)
            .children(extra)
            .into_any_element(),
    )
}

fn session(
    inbox: &Inbox,
    model: &InboxModel,
    s: &SessionRow,
    seen: bool,
    c: &Colors,
) -> AnyElement {
    let state_color = match s.state {
        SessionState::NeedsPermission | SessionState::Asks if !seen => c.warning,
        _ => c.text_muted,
    };
    let mut facts = Vec::new();
    if let Some(project) = &s.project {
        facts.push(fact(strings::D_PROJECT, project.clone(), c));
    }
    // Every listed session runs in a terminal: the folder says where to look.
    facts.push(fact(strings::D_FOLDER, home_relative(&s.cwd), c));
    facts.push(fact(strings::D_SINCE, since_text(s.since_ms, model), c));
    div()
        .flex()
        .flex_col()
        .children(s.project.clone().map(|p| muted(p, c)))
        .child(heading(s.title.clone(), c))
        .child(theme::text(state_text(s), state_color))
        .children(actions(inbox, &s.key, seen, None, None, c))
        .child(
            div()
                .mt(px(22.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .children(facts),
        )
        .into_any_element()
}

fn pr(inbox: &Inbox, model: &InboxModel, p: &PrRow, seen: bool, c: &Colors) -> AnyElement {
    let open_pr = open::is_pr_url(&p.url).then(|| {
        let url = p.url.clone();
        theme::quiet_button(
            "inbox-open-pr",
            strings::OPEN_PR,
            c.series[0],
            move |_, _, cx| cx.open_url(&url),
        )
    });
    let hide = {
        let (inbox, repo) = (inbox.clone(), p.repo.clone());
        ghost(
            "inbox-hide-repo",
            strings::HIDE_REPO,
            move |_, _, _| inbox.hide_repo(&repo, true),
            c,
        )
    };
    div()
        .flex()
        .flex_col()
        .child(muted(format!("{}#{}", p.repo, p.number), c))
        .child(heading(p.title.clone(), c))
        .child(theme::text(
            reason_text(p.reason),
            if seen { c.text_muted } else { c.text },
        ))
        .children(actions(inbox, &p.key, seen, open_pr, Some(hide), c))
        .child(
            div()
                .mt(px(22.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(fact(strings::D_SINCE, since_text(p.since_ms, model), c)),
        )
        .into_any_element()
}

/// Every hidden repo, each with its own "Restore".
fn hidden_repos(inbox: &Inbox, model: &InboxModel, c: &Colors) -> AnyElement {
    let rows = model.hidden_repos().iter().enumerate().map(|(i, repo)| {
        let (inbox, name) = (inbox.clone(), repo.clone());
        div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .child(div().min_w_0().child(theme::text(repo.clone(), c.text)))
            .child(ghost(
                ("inbox-unhide", i),
                strings::UNHIDE_REPO,
                move |_, _, _| inbox.hide_repo(&name, false),
                c,
            ))
            .into_any_element()
    });
    div()
        .flex()
        .flex_col()
        .child(heading(strings::HIDDEN_REPOS, c))
        .child(
            div()
                .max_w(NOTE_MAX_W)
                .child(muted(strings::HIDDEN_NOTE, c)),
        )
        .child(
            div()
                .mt(px(18.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .children(rows),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::under_home;

    #[test]
    fn home_is_shortened_only_at_a_folder_boundary() {
        assert_eq!(
            under_home("/Users/a/dev/breather", "/Users/a"),
            "~/dev/breather"
        );
        assert_eq!(under_home("/Users/a", "/Users/a"), "~");
        assert_eq!(under_home("/Users/a/x", "/Users/a/"), "~/x");
        assert_eq!(under_home("/Users/a2/dev", "/Users/a"), "/Users/a2/dev");
        assert_eq!(under_home("/w/app", ""), "/w/app");
        assert_eq!(under_home("/w/app", "/"), "/w/app");
    }
}
