//! What the automatic cleanup asks to delete, and the user's answer to it.

use breather_proto::storage::Unit;
use gpui_kit::App;

use super::{Disk, DiskState};
use crate::disk::source::Ask;

impl DiskState {
    /// The newest dry run's units, with that run's time, while any of them is not approved.
    /// All of them are listed: a yes covers the whole run, approved ones for another 7 days.
    pub fn waiting(&self) -> Option<(i64, Vec<&Unit>)> {
        let pending = self.data.pending.as_ref()?;
        let asks = pending
            .units
            .iter()
            .any(|u| !self.data.approved.contains(u));
        asks.then(|| (pending.dry_run_ms, pending.units.iter().collect()))
    }

    /// The dry run the open question was asked about.
    pub fn confirm_approve(&self) -> Option<i64> {
        self.confirm_approve
    }

    pub fn approval_open(&self) -> bool {
        self.approval_open
    }

    /// A question about a list that is no longer the one waiting is dropped.
    pub(super) fn drop_stale_approval(&mut self) {
        let waiting = self.waiting().map(|(at, _)| at);
        if self.confirm_approve != waiting {
            self.confirm_approve = None;
        }
    }
}

impl Disk {
    pub fn toggle_approval(&self, cx: &mut App) {
        {
            let mut state = self.state.borrow_mut();
            state.approval_open = !state.approval_open;
        }
        self.changed(cx);
    }

    /// `dry_run_ms` is the run whose list was on screen at the click.
    pub fn ask_approve(&self, dry_run_ms: i64, cx: &mut App) {
        self.state.borrow_mut().confirm_approve = Some(dry_run_ms);
        self.changed(cx);
    }

    pub fn approve_yes(&self, cx: &mut App) {
        let asked = self.state.borrow_mut().confirm_approve.take();
        if let Some(dry_run_ms) = asked {
            self.ask(Ask::Approve { dry_run_ms }, cx);
        }
        self.changed(cx);
    }

    pub fn approve_no(&self, cx: &mut App) {
        self.state.borrow_mut().confirm_approve = None;
        self.changed(cx);
    }
}
