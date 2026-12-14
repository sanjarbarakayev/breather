//! The Disk module: breatherd's storage reports turned into state, and the on-click actions.

use std::cell::{Ref, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};

use breather_proto::StorageVerb;
use breather_proto::storage::Action;
use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use gpui_kit::{AnyElement, App, AppContext, Context, Entity, Subscription, Window};

use super::inflight;
use super::model::{DiskModel, RowId, key, parse_key};
use super::source::{Ask, Data, Event, Reply, Source, SpaceFn, disk_space};
use super::views;
use crate::machine::source::{Clock, RealClock};
use crate::module::{Command, FolderEntry, FolderIcon, ListRow, Module, Tone};
use crate::shell::Shell;
use crate::strings::{self, fill};
use crate::toast::{self, Toasts};

/// Keep keeps a worktree off the decide list this long.
pub const KEEP_MS: i64 = 30 * 86_400_000;

// A disk: a cylinder with one band, stroked in the text colour.
const DISK_ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><ellipse cx="12" cy="6" rx="7" ry="2.5"/><path d="M5 6v12c0 1.4 3.1 2.5 7 2.5s7-1.1 7-2.5V6"/><path d="M5 12c0 1.4 3.1 2.5 7 2.5s7-1.1 7-2.5"/></svg>"#;

pub struct DiskState {
    tx: Sender<Ask>,
    clock: Arc<dyn Clock>,
    data: Data,
    model: DiskModel,
    /// The worktree path whose deletion waits for a yes.
    confirm: Option<String>,
    /// A real clean waits for a yes.
    confirm_clean: bool,
    toasts: Toasts,
    /// Every Decide row is listed, not only the largest.
    expanded: bool,
    changed: bool,
}

impl DiskState {
    fn new(tx: Sender<Ask>, clock: Arc<dyn Clock>) -> DiskState {
        let data = Data {
            report: None,
            log: Vec::new(),
            auto: None,
            reviewed: None,
            space: None,
            connected: false,
            now: None,
        };
        DiskState {
            model: DiskModel::new(data.report.as_ref(), &data.log, None, clock.now_ms())
                .with_auto(data.auto)
                .with_reviewed(data.reviewed)
                .with_now(data.now.clone()),
            tx,
            clock,
            data,
            confirm: None,
            confirm_clean: false,
            toasts: Toasts::default(),
            expanded: false,
            changed: false,
        }
    }

    pub fn model(&self) -> &DiskModel {
        &self.model
    }

    pub fn connected(&self) -> bool {
        self.data.connected
    }

    pub fn confirm(&self) -> Option<&str> {
        self.confirm.as_deref()
    }

    pub fn confirm_clean(&self) -> bool {
        self.confirm_clean
    }

    pub fn toast(&self) -> Option<&str> {
        self.toasts.current()
    }

    pub fn rows(&self) -> Vec<ListRow> {
        self.model
            .rows(self.expanded)
            .into_iter()
            .map(|r| ListRow {
                key: key(&r.id),
                section: r.section,
                title: r.title,
                subtitle: r.subtitle,
                trailing: r.trailing,
                tone: r.tone,
                muted: false,
            })
            .collect()
    }

    /// Returns the toast text the event calls for, if any.
    fn apply(&mut self, event: Event) -> Option<String> {
        match event {
            Event::Data(data) => {
                self.data = *data;
                self.model = DiskModel::new(
                    self.data.report.as_ref(),
                    &self.data.log,
                    self.data.space,
                    self.clock.now_ms(),
                )
                .with_auto(self.data.auto)
                .with_reviewed(self.data.reviewed)
                .with_now(self.data.now.clone());
                self.changed = true;
                // A yes is for the reviewed state it was asked in.
                if !self.model.reviewed() {
                    self.confirm_clean = false;
                }
                if let Some(path) = &self.confirm
                    && self.model.item(path).is_none()
                {
                    self.confirm = None;
                }
                None
            }
            Event::Reply(verb, reply) => Some(match reply {
                Reply::Started => started_text(&verb).to_string(),
                Reply::Busy => inflight::busy_text(self.model.running()),
                Reply::Refused(msg) => fill(strings::REFUSED, "msg", msg),
                Reply::Down => strings::BREATHERD_DOWN.to_string(),
            }),
            Event::Stopped(reply) => Some(match reply {
                Reply::Started | Reply::Busy => strings::RUN_STOPPED.to_string(),
                Reply::Refused(msg) => fill(strings::REFUSED, "msg", msg),
                Reply::Down => strings::BREATHERD_DOWN.to_string(),
            }),
        }
    }

    /// A selected worktree that is gone falls back to the overview.
    fn follow(&mut self, selected: &str) -> Option<String> {
        if !std::mem::take(&mut self.changed) {
            return None;
        }
        match parse_key(selected) {
            RowId::Item(path) if self.model.item(&path).is_none() => Some(key(&RowId::Overview)),
            RowId::More if self.model.decide().len() <= super::model::TOP_DECIDE => {
                Some(key(&RowId::Overview))
            }
            _ => None,
        }
    }
}

fn started_text(verb: &StorageVerb) -> &'static str {
    match verb {
        StorageVerb::Scan | StorageVerb::Clean => strings::CLEAN_STARTED,
        StorageVerb::DryRun => strings::REVIEW_STARTED,
        StorageVerb::Act { action, .. } => match action {
            Action::Delete => strings::DELETE_STARTED,
            Action::Lighten => strings::LIGHTEN_STARTED,
            Action::Keep { .. } => strings::KEEP_STARTED,
        },
    }
}

/// Cheap handle to the Disk state; `pulse` carries the change notifications.
#[derive(Clone)]
pub struct Disk {
    state: Rc<RefCell<DiskState>>,
    pulse: Entity<Pulse>,
}

pub struct Pulse;

impl Disk {
    pub fn state(&self) -> Ref<'_, DiskState> {
        self.state.borrow()
    }

    fn changed(&self, cx: &mut App) {
        self.pulse.update(cx, |_, cx| cx.notify());
    }

    fn apply(&self, event: Event, cx: &mut App) {
        let toast = self.state.borrow_mut().apply(event);
        if let Some(text) = toast {
            self.show_toast(text, cx);
        }
        self.changed(cx);
    }

    fn show_toast(&self, text: String, cx: &mut App) {
        let id = self.state.borrow_mut().toasts.push(text);
        let this = self.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(toast::LIFETIME).await;
            cx.update(|cx| {
                if this.state.borrow_mut().toasts.expire(id) {
                    this.changed(cx);
                }
            });
        })
        .detach();
    }

    fn send(&self, verb: StorageVerb, cx: &mut App) {
        self.ask(Ask::Run(verb), cx);
    }

    fn ask(&self, ask: Ask, cx: &mut App) {
        if self.state.borrow().tx.send(ask).is_err() {
            self.show_toast(strings::BREATHERD_DOWN.to_string(), cx);
        }
    }

    /// Stops (or takes out of the queue) the storage run breatherd holds now.
    pub fn stop_run(&self, cx: &mut App) {
        self.ask(Ask::Stop, cx);
    }

    fn act(&self, path: &str, action: Action, cx: &mut App) {
        self.send(
            StorageVerb::Act {
                path: path.to_string(),
                action,
            },
            cx,
        );
    }

    /// Asks first: the page then says what is saved before anything is removed.
    pub fn delete(&self, path: &str, cx: &mut App) {
        self.state.borrow_mut().confirm = Some(path.to_string());
        self.changed(cx);
    }

    pub fn confirm_yes(&self, cx: &mut App) {
        let path = self.state.borrow_mut().confirm.take();
        if let Some(path) = path {
            self.act(&path, Action::Delete, cx);
        }
        self.changed(cx);
    }

    pub fn confirm_no(&self, cx: &mut App) {
        self.state.borrow_mut().confirm = None;
        self.changed(cx);
    }

    pub fn lighten(&self, path: &str, cx: &mut App) {
        self.act(path, Action::Lighten, cx);
    }

    pub fn keep(&self, path: &str, cx: &mut App) {
        let until_ms = self.state.borrow().clock.now_ms() + KEEP_MS;
        self.act(path, Action::Keep { until_ms }, cx);
    }

    /// Before a reviewed dry run this starts one; after, a real clean that asks first.
    pub fn clean_now(&self, cx: &mut App) {
        if !self.state.borrow().model.reviewed() {
            self.send(StorageVerb::DryRun, cx);
            return;
        }
        self.state.borrow_mut().confirm_clean = true;
        self.changed(cx);
    }

    pub fn confirm_clean_yes(&self, cx: &mut App) {
        let asked = std::mem::take(&mut self.state.borrow_mut().confirm_clean);
        if asked {
            self.send(StorageVerb::Clean, cx);
        }
        self.changed(cx);
    }

    pub fn confirm_clean_no(&self, cx: &mut App) {
        self.state.borrow_mut().confirm_clean = false;
        self.changed(cx);
    }

    /// Lists every Decide row, so one picked from the "+N more" page can be selected.
    pub fn expand(&self, cx: &mut App) {
        self.set_expanded(true, cx);
    }

    fn set_expanded(&self, on: bool, cx: &mut App) {
        let was = std::mem::replace(&mut self.state.borrow_mut().expanded, on);
        if was != on {
            self.changed(cx);
        }
    }
}

pub struct DiskModule {
    disk: Disk,
}

impl DiskModule {
    /// Polls breatherd's socket; free space is read from the home volume.
    pub fn start(sock: PathBuf, cx: &mut App) -> DiskModule {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let space: SpaceFn = Box::new(move || home.as_deref().and_then(disk_space));
        Self::start_with(sock, Arc::new(RealClock), space, cx)
    }

    pub fn start_with(
        sock: PathBuf,
        clock: Arc<dyn Clock>,
        space: SpaceFn,
        cx: &mut App,
    ) -> DiskModule {
        let (tx, rx) = Source::spawn(sock, space);
        Self::attach(tx, rx, clock, cx)
    }

    /// No socket path (no HOME): nothing to poll.
    pub fn disconnected(cx: &mut App) -> DiskModule {
        let (tx, _rx) = channel();
        Self::build(tx, Arc::new(RealClock), cx)
    }

    fn build(tx: Sender<Ask>, clock: Arc<dyn Clock>, cx: &mut App) -> DiskModule {
        DiskModule {
            disk: Disk {
                state: Rc::new(RefCell::new(DiskState::new(tx, clock))),
                pulse: cx.new(|_| Pulse),
            },
        }
    }

    /// Applies the worker's events as they arrive; nothing runs while it has none.
    fn attach(
        tx: Sender<Ask>,
        mut rx: UnboundedReceiver<Event>,
        clock: Arc<dyn Clock>,
        cx: &mut App,
    ) -> DiskModule {
        let module = Self::build(tx, clock, cx);
        let disk = module.disk.clone();
        cx.spawn(async move |cx| {
            while let Some(event) = rx.next().await {
                cx.update(|cx| disk.apply(event, cx));
            }
        })
        .detach();
        module
    }

    pub fn disk(&self) -> &Disk {
        &self.disk
    }
}

impl Module for DiskModule {
    fn folder(&self) -> FolderEntry {
        FolderEntry {
            id: "disk",
            label: strings::FOLDER_DISK,
            icon: FolderIcon::Svg(DISK_ICON),
            badge: self.disk.state().model().badge(),
            badge_tone: Tone::Warn,
            status: None,
            footer: None,
            pinned_bottom: true,
        }
    }

    fn rows(&self) -> Vec<ListRow> {
        self.disk.state().rows()
    }

    fn detail(&self, row: &str, _window: &mut Window, cx: &mut App) -> AnyElement {
        views::page(&self.disk, row, cx)
    }

    fn commands(&self) -> Vec<Command> {
        let disk = self.disk.clone();
        vec![Command {
            label: self.disk.state().model().clean_label().to_string(),
            alias: "clean disk".to_string(),
            row: Some(key(&RowId::Overview)),
            run: Box::new(move |cx| disk.clean_now(cx)),
        }]
    }

    fn subscribe(&self, cx: &mut Context<Shell>) -> Option<Subscription> {
        Some(cx.observe(&self.disk.pulse, |shell, _, cx| shell.module_changed(cx)))
    }

    /// The full Decide list folds again on "Show less" or once the selection leaves it.
    fn row_selected(&self, row: &str, cx: &mut App) {
        if !matches!(parse_key(row), RowId::Item(_)) {
            self.disk.set_expanded(false, cx);
        }
    }

    fn follow_row(&self, selected: &str) -> Option<String> {
        self.disk.state.borrow_mut().follow(selected)
    }
}
