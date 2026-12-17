//! Category page actions: removing entries one by one or in bulk, always after a second
//! click, and the caches card folding open in place.

use breather_proto::StorageVerb;
use breather_proto::storage::CategoryKind;
use gpui_kit::App;

use super::Disk;
use crate::disk::category::{self, Column};
use crate::disk::reveal;
use crate::strings::disk_actions as t;

impl Disk {
    /// A click on a column title of `kind`'s entry list.
    pub fn sort_by(&self, kind: CategoryKind, column: Column, cx: &mut App) {
        {
            let mut state = self.state.borrow_mut();
            let next = state.sort(kind).clicked(column);
            state.sorts.retain(|(k, _)| *k != kind);
            state.sorts.push((kind, next));
        }
        self.changed(cx);
    }

    /// Shows `path` in Finder; a folder that is gone opens its parent and says so.
    pub fn reveal(&self, path: &str, cx: &mut App) {
        let Some(plan) = reveal::plan(std::path::Path::new(path), |p| p.exists()) else {
            return;
        };
        let gone = plan.gone;
        reveal::run(plan);
        if gone {
            self.show_toast(t::REVEAL_GONE().to_string(), cx);
        }
    }

    pub fn toggle_caches(&self, cx: &mut App) {
        {
            let mut state = self.state.borrow_mut();
            state.caches_open = !state.caches_open;
        }
        self.changed(cx);
    }

    /// The first click on an entry's remove: its row asks for a yes.
    pub fn ask_remove(&self, path: &str, cx: &mut App) {
        let mut state = self.state.borrow_mut();
        state.confirm_entry = Some(path.to_string());
        state.confirm_bulk = None;
        drop(state);
        self.changed(cx);
    }

    /// Sends exactly the entry the row asked about.
    pub fn remove_yes(&self, kind: CategoryKind, cx: &mut App) {
        let path = self.state.borrow_mut().confirm_entry.take();
        if let Some(path) = path {
            self.send(
                StorageVerb::Remove {
                    kind,
                    paths: vec![path],
                    bulk: false,
                },
                cx,
            );
        }
        self.changed(cx);
    }

    pub fn remove_no(&self, cx: &mut App) {
        self.state.borrow_mut().confirm_entry = None;
        self.changed(cx);
    }

    /// Fixes the bulk pick now, so the yes sends what the question stated.
    pub fn ask_bulk(&self, kind: CategoryKind, cx: &mut App) {
        let mut state = self.state.borrow_mut();
        let now_ms = state.now_ms();
        let bulk = state
            .model
            .cache(kind)
            .and_then(|c| category::bulk(kind, &c.entries, c.entries_more, now_ms));
        state.confirm_bulk = bulk;
        state.confirm_entry = None;
        drop(state);
        self.changed(cx);
    }

    pub fn bulk_yes(&self, cx: &mut App) {
        let bulk = self.state.borrow_mut().confirm_bulk.take();
        if let Some(b) = bulk {
            self.send(
                StorageVerb::Remove {
                    kind: b.kind,
                    paths: b.paths,
                    bulk: true,
                },
                cx,
            );
        }
        self.changed(cx);
    }

    pub fn bulk_no(&self, cx: &mut App) {
        self.state.borrow_mut().confirm_bulk = None;
        self.changed(cx);
    }

    /// A question asked on a page does not outlive the page.
    pub(super) fn leave_category(&self, cx: &mut App) {
        let mut state = self.state.borrow_mut();
        let had = state.confirm_entry.take().is_some()
            | state.confirm_bulk.take().is_some()
            | state.confirm_approve.take().is_some();
        drop(state);
        if had {
            self.changed(cx);
        }
    }
}
