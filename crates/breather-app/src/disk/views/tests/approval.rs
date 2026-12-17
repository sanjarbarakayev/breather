//! What the automatic cleanup asks to delete: listed until approved, sent only after a yes.

use std::time::Duration;

use breather_proto::Request;
use breather_proto::storage::{Pending, Unit};
use gpui_kit::{TestAppContext, px, size};

use super::{Approval, Rig, open};
use crate::strings::{self, disk_actions as t, fill};

const DRY_RUN: i64 = 4_000;

fn unit(name: &str, ino: u64) -> Unit {
    Unit {
        path: format!("/Users/me/dev/{name}/target"),
        dev: 1,
        ino,
    }
}

fn pending(dry_run_ms: i64, units: Vec<Unit>) -> Option<Pending> {
    Some(Pending { dry_run_ms, units })
}

fn with(approval: Approval) -> Rig {
    let rig = Rig::new();
    *rig.approval.lock().expect("lock") = approval;
    rig
}

/// Two units wait, a third is already approved.
fn two_waiting() -> Rig {
    with(Approval {
        approved: vec![unit("done", 3)],
        pending: pending(
            DRY_RUN,
            vec![unit("alpha", 1), unit("beta", 2), unit("done", 3)],
        ),
        refuse: None,
    })
}

fn title(n: usize) -> String {
    fill(t::APPROVAL_TITLE(), "n", n)
}

fn question(n: usize) -> String {
    fill(t::APPROVE_CONFIRM(), "n", n)
}

fn path(name: &str) -> String {
    format!("/Users/me/dev/{name}/target")
}

fn sent(rig: &Rig) -> Vec<Option<i64>> {
    rig.fake
        .requests()
        .into_iter()
        .filter_map(|r| match r {
            Request::StorageReviewed {
                reviewed: Some(true),
                dry_run_ms,
            } => Some(dry_run_ms),
            _ => None,
        })
        .collect()
}

fn settle(cx: &mut TestAppContext) {
    std::thread::sleep(Duration::from_millis(100));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn the_section_lists_what_waits_for_approval(cx: &mut TestAppContext) {
    let rig = two_waiting();
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, &title(3)));
    assert!(app.shows(cx, &path("alpha")));
    assert!(app.shows(cx, &path("beta")));
    // The yes renews it for another 7 days, so it is on screen too.
    assert!(app.shows(cx, &path("done")));
    assert!(app.has_id(cx, "disk-approve"));
}

#[gpui_kit::test]
fn a_replaced_folder_at_an_approved_path_waits_again(cx: &mut TestAppContext) {
    let rig = with(Approval {
        approved: vec![unit("done", 3)],
        pending: pending(DRY_RUN, vec![unit("done", 9)]),
        refuse: None,
    });
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, &title(1)));
    assert!(app.shows(cx, &path("done")));
}

#[gpui_kit::test]
fn the_section_is_hidden_when_all_are_approved(cx: &mut TestAppContext) {
    let rig = with(Approval {
        approved: vec![unit("alpha", 1)],
        pending: pending(DRY_RUN, vec![unit("alpha", 1)]),
        refuse: None,
    });
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, "46 GB"));
    assert!(!app.has_id(cx, "disk-approve"));
    assert!(!app.shows(cx, &path("alpha")));
}

#[gpui_kit::test]
fn nothing_is_sent_before_the_yes_and_the_yes_names_the_dry_run(cx: &mut TestAppContext) {
    let rig = two_waiting();
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.has_id(cx, "disk-approve"));
    app.click(cx, "disk-approve");
    assert!(app.shows(cx, &question(3)));
    settle(cx);
    assert!(sent(&rig).is_empty(), "nothing sent before the yes");

    app.click(cx, "approve-yes");
    rig.wait(cx, |_| !sent(&rig).is_empty());
    assert_eq!(sent(&rig), [Some(DRY_RUN)]);
    rig.wait(cx, |cx| app.shows(cx, t::APPROVED()));
    rig.wait(cx, |cx| !app.has_id(cx, "disk-approve"));
    assert!(!app.shows(cx, &question(3)));
}

#[gpui_kit::test]
fn cancel_sends_nothing(cx: &mut TestAppContext) {
    let rig = two_waiting();
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.has_id(cx, "disk-approve"));
    app.click(cx, "disk-approve");
    app.click(cx, "approve-no");
    settle(cx);
    assert!(sent(&rig).is_empty());
    assert!(!app.shows(cx, &question(3)));
    assert!(app.has_id(cx, "disk-approve"));
}

#[gpui_kit::test]
fn a_newer_dry_run_drops_the_open_question(cx: &mut TestAppContext) {
    let rig = two_waiting();
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.has_id(cx, "disk-approve"));
    app.click(cx, "disk-approve");

    rig.approval.lock().expect("lock").pending =
        pending(DRY_RUN + 1, vec![unit("alpha", 1), unit("gamma", 7)]);
    // Any action makes the worker read again.
    cx.update(|cx| app.disk.stop_run(cx));
    rig.wait(cx, |cx| app.shows(cx, &path("gamma")));
    assert!(!app.has_id(cx, "approve-yes"), "asked about the older list");
    assert!(sent(&rig).is_empty());

    app.click(cx, "disk-approve");
    app.click(cx, "approve-yes");
    rig.wait(cx, |_| !sent(&rig).is_empty());
    assert_eq!(sent(&rig), [Some(DRY_RUN + 1)]);
}

#[gpui_kit::test]
fn a_refused_approval_is_shown(cx: &mut TestAppContext) {
    let rig = two_waiting();
    rig.approval.lock().expect("lock").refuse = Some("not the newest dry run".into());
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.has_id(cx, "disk-approve"));
    app.click(cx, "disk-approve");
    app.click(cx, "approve-yes");
    let refused = fill(strings::REFUSED(), "msg", "not the newest dry run");
    rig.wait(cx, |cx| app.shows(cx, &refused));
    assert!(app.has_id(cx, "disk-approve"), "still waiting");
}

#[gpui_kit::test]
fn a_long_list_folds_and_opens_in_full_before_the_question(cx: &mut TestAppContext) {
    let units = (0..12).map(|i| unit(&format!("p{i:02}"), i)).collect();
    let rig = with(Approval {
        approved: vec![],
        pending: pending(DRY_RUN, units),
        refuse: None,
    });
    let app = open(cx, &rig);
    // Tall enough that the fold row is in view: the page scrolls in the app.
    cx.simulate_window_resize(app.window.into(), size(px(1200.0), px(2000.0)));
    rig.wait(cx, |cx| app.shows(cx, &title(12)));
    let more = fill(strings::MORE_ITEMS(), "n", 6);
    assert!(app.shows(cx, &path("p05")));
    assert!(!app.shows(cx, &path("p06")));
    assert!(app.shows(cx, &more));

    app.click(cx, "disk-approval-more");
    assert!(app.shows(cx, &path("p11")));
    assert!(app.shows(cx, strings::SHOW_LESS()));
    app.click(cx, "disk-approval-more");
    assert!(!app.shows(cx, &path("p11")));

    // Every path being approved is listed while the question is open.
    app.click(cx, "disk-approve");
    for i in 0..12 {
        assert!(app.shows(cx, &path(&format!("p{i:02}"))), "p{i:02}");
    }
    assert!(
        !app.has_id(cx, "disk-approval-more"),
        "cannot fold them away"
    );
}
