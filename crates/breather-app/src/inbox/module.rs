//! The Inbox folder: what waits on the user, fetched only while the folder is in view.

use std::cell::{Ref, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};

use breather_proto::inbox::InboxList;
use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use gpui_kit::{AnyElement, App, AppContext, Context, Entity, Subscription, Window};

use super::model::{InboxModel, SEEN_KEY};
use super::source::{Ask, Data, Event, Source};
use super::views;
use crate::machine::module::Machine;
use crate::machine::source::{Clock, RealClock};
use crate::module::{Command, FolderEntry, FolderIcon, ListRow, Module, Tone};
use crate::shell::Shell;
use crate::strings;

// An inbox tray, stroked in the text colour.
const INBOX_ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M22 12h-6l-2 3h-4l-2-3H2"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z"/></svg>"#;

pub struct InboxState {
    tx: Sender<Ask>,
    clock: Arc<dyn Clock>,
    /// The badge comes from its snapshot: the Inbox list is fetched only while the folder is in view.
    machine: Machine,
    /// `None` until breatherd has been asked once.
    data: Option<Data>,
    model: InboxModel,
    /// The seen rows are listed under "Seen (n)".
    expanded: bool,
}

fn empty_list() -> InboxList {
    InboxList {
        rows: Vec::new(),
        seen: Vec::new(),
        github: Default::default(),
        hidden_repos: Vec::new(),
    }
}

impl InboxState {
    fn new(tx: Sender<Ask>, clock: Arc<dyn Clock>, machine: Machine) -> InboxState {
        InboxState {
            model: InboxModel::new(&empty_list(), false, clock.now_ms()),
            tx,
            clock,
            machine,
            data: None,
            expanded: false,
        }
    }

    pub fn model(&self) -> &InboxModel {
        &self.model
    }

    /// Rows that wait on the user, from the Machine snapshot so it is fresh while the folder is hidden.
    pub fn badge(&self) -> Option<u32> {
        Some(self.machine.state().model().inbox().action).filter(|n| *n > 0)
    }

    pub fn loaded(&self) -> bool {
        self.data.is_some()
    }

    pub fn rows(&self) -> Vec<ListRow> {
        if self.loaded() {
            self.model.rows()
        } else {
            Vec::new()
        }
    }

    fn rebuild(&mut self) {
        let (list, connected) = match &self.data {
            Some(Data {
                list: Some(list),
                connected,
            }) => (list.clone(), *connected),
            Some(Data { list: None, .. }) | None => (empty_list(), false),
        };
        self.model =
            InboxModel::new(&list, connected, self.clock.now_ms()).with_expanded(self.expanded);
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::Data(data) => self.data = Some(data),
        }
        if self.model.seen_count() == 0 {
            self.expanded = false;
        }
        self.rebuild();
    }
}

/// Cheap handle to the Inbox state; `pulse` carries the change notifications.
#[derive(Clone)]
pub struct Inbox {
    state: Rc<RefCell<InboxState>>,
    pulse: Entity<Pulse>,
}

pub struct Pulse;

impl Inbox {
    pub fn state(&self) -> Ref<'_, InboxState> {
        self.state.borrow()
    }

    fn changed(&self, cx: &mut App) {
        self.pulse.update(cx, |_, cx| cx.notify());
    }

    fn apply(&self, event: Event, cx: &mut App) {
        self.state.borrow_mut().apply(event);
        self.changed(cx);
    }

    fn ask(&self, ask: Ask) {
        // A closed channel means no socket path: the page already says breatherd is not there.
        let _ = self.state.borrow().tx.send(ask);
    }

    /// Moves the row to the seen group until its state changes; breatherd keeps the mark.
    pub fn mark_seen(&self, key: &str) {
        self.ask(Ask::Seen(key.to_string()));
    }

    /// Hides (or shows again) every PR of `repo`; breatherd stores the list, GitHub is untouched.
    pub fn hide_repo(&self, repo: &str, hidden: bool) {
        self.ask(Ask::HideRepo {
            repo: repo.to_string(),
            hidden,
        });
    }

    fn set_expanded(&self, on: bool, cx: &mut App) {
        let changed = {
            let mut s = self.state.borrow_mut();
            let was = std::mem::replace(&mut s.expanded, on);
            if was != on {
                s.rebuild();
            }
            was != on
        };
        if changed {
            self.changed(cx);
        }
    }
}

pub struct InboxModule {
    inbox: Inbox,
}

impl InboxModule {
    pub fn start(sock: PathBuf, machine: Machine, cx: &mut App) -> InboxModule {
        Self::start_with(sock, Arc::new(RealClock), machine, cx)
    }

    pub fn start_with(
        sock: PathBuf,
        clock: Arc<dyn Clock>,
        machine: Machine,
        cx: &mut App,
    ) -> InboxModule {
        let (tx, rx) = Source::spawn(sock, clock.clone());
        Self::attach(tx, rx, clock, machine, cx)
    }

    /// No socket path (no HOME): nothing to ask.
    pub fn disconnected(machine: Machine, cx: &mut App) -> InboxModule {
        let (tx, _rx) = channel();
        let module = Self::build(tx, Arc::new(RealClock), machine, cx);
        // Shown as offline at once, not as an empty folder waiting for a first answer.
        module.inbox.apply(
            Event::Data(Data {
                list: None,
                connected: false,
            }),
            cx,
        );
        module
    }

    fn build(
        tx: Sender<Ask>,
        clock: Arc<dyn Clock>,
        machine: Machine,
        cx: &mut App,
    ) -> InboxModule {
        let inbox = Inbox {
            state: Rc::new(RefCell::new(InboxState::new(tx, clock, machine.clone()))),
            pulse: cx.new(|_| Pulse),
        };
        // A Machine snapshot can change the badge while the folder is hidden.
        let watcher = inbox.clone();
        machine
            .observe(cx, move |_, cx| watcher.changed(cx))
            .detach();
        InboxModule { inbox }
    }

    fn attach(
        tx: Sender<Ask>,
        mut rx: UnboundedReceiver<Event>,
        clock: Arc<dyn Clock>,
        machine: Machine,
        cx: &mut App,
    ) -> InboxModule {
        let module = Self::build(tx, clock, machine, cx);
        let inbox = module.inbox.clone();
        cx.spawn(async move |cx| {
            while let Some(event) = rx.next().await {
                cx.update(|cx| inbox.apply(event, cx));
            }
        })
        .detach();
        module
    }

    pub fn inbox(&self) -> &Inbox {
        &self.inbox
    }
}

impl Module for InboxModule {
    fn folder(&self) -> FolderEntry {
        FolderEntry {
            id: "inbox",
            label: strings::FOLDER_INBOX,
            icon: FolderIcon::Svg(INBOX_ICON),
            badge: self.inbox.state().badge(),
            badge_tone: Tone::Warn,
            status: None,
            footer: None,
            pinned_bottom: false,
        }
    }

    fn rows(&self) -> Vec<ListRow> {
        self.inbox.state().rows()
    }

    fn detail(&self, row: &str, _window: &mut Window, cx: &mut App) -> AnyElement {
        views::page(&self.inbox, row, cx)
    }

    fn commands(&self) -> Vec<Command> {
        Vec::new()
    }

    fn subscribe(&self, cx: &mut Context<Shell>) -> Option<Subscription> {
        Some(cx.observe(&self.inbox.pulse, |shell, _, cx| shell.module_changed(cx)))
    }

    /// The list is fetched only while Inbox is selected and the window is shown.
    fn shown(&self, on: bool, _cx: &mut App) {
        self.inbox.ask(Ask::Active(on));
    }

    /// The seen group opens on its row and folds once the selection leaves it.
    fn row_selected(&self, row: &str, cx: &mut App) {
        let open = row == SEEN_KEY || self.inbox.state().model().is_seen(row);
        self.inbox.set_expanded(open, cx);
    }
}

#[cfg(test)]
mod tests {
    extern crate gpui_kit as gpui;

    use std::sync::Arc;
    use std::sync::mpsc::channel;

    use breather_proto::inbox::{GithubStatus, InboxList, PrReason, SessionState};
    use gpui_kit::TestAppContext;

    use futures::channel::mpsc::UnboundedSender;

    use super::{Ask, Data, Event, InboxModule};
    use crate::inbox::model::SEEN_KEY;
    use crate::inbox::model::tests::{NOW, pr, session};
    use crate::machine::module::MachineModule;
    use crate::machine::source::{Event as MachineEvent, Link, Snapshot};
    use crate::module::Module;
    use crate::testing::manual_clock::ManualClock;

    type Events = UnboundedSender<MachineEvent>;

    /// An Inbox module over a Machine that the returned sender feeds.
    fn module_with_machine(
        cx: &mut TestAppContext,
    ) -> (InboxModule, std::sync::mpsc::Receiver<Ask>, Events) {
        let (tx, rx) = channel();
        let (_etx, erx) = futures::channel::mpsc::unbounded();
        let (action_tx, _actions) = channel();
        let (event_tx, event_rx) = futures::channel::mpsc::unbounded();
        let clock = Arc::new(ManualClock::new(NOW));
        let m = cx.update(|cx| {
            let machine = MachineModule::attach(action_tx, event_rx, clock.clone(), cx);
            InboxModule::attach(tx, erx, clock, machine.machine().clone(), cx)
        });
        (m, rx, event_tx)
    }

    fn module(cx: &mut TestAppContext) -> (InboxModule, std::sync::mpsc::Receiver<Ask>) {
        let (m, rx, _events) = module_with_machine(cx);
        (m, rx)
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            samples: Arc::default(),
            jobs: Vec::new(),
            queue: Default::default(),
            recent: Vec::new(),
            costs: Vec::new(),
            freeze_enabled: None,
            inbox: Default::default(),
            link: Link::Connected,
        }
    }

    fn data() -> Event {
        Event::Data(Data {
            list: Some(InboxList {
                rows: vec![
                    session("a", SessionState::NeedsPermission, 3),
                    session("t", SessionState::Asks, 3),
                ],
                seen: vec![pr(4, PrReason::ReviewRequested, 30)],
                github: GithubStatus::Off,
                hidden_repos: vec![],
            }),
            connected: true,
        })
    }

    #[gpui_kit::test]
    fn shown_toggles_polling_and_seen_asks_breatherd(cx: &mut TestAppContext) {
        let (m, rx) = module(cx);
        cx.update(|cx| {
            m.shown(true, cx);
            m.shown(false, cx);
        });
        m.inbox().mark_seen("s:a");
        let asks: Vec<Ask> = rx.try_iter().collect();
        assert_eq!(
            asks,
            [
                Ask::Active(true),
                Ask::Active(false),
                Ask::Seen("s:a".into())
            ]
        );
    }

    #[gpui_kit::test]
    fn rows_wait_for_the_first_answer_then_the_seen_group_opens(cx: &mut TestAppContext) {
        let (m, _rx) = module(cx);
        assert!(m.rows().is_empty());
        cx.update(|cx| m.inbox().apply(data(), cx));
        let keys = |m: &InboxModule| m.rows().into_iter().map(|r| r.key).collect::<Vec<_>>();
        assert_eq!(keys(&m), ["s:a", "s:t", SEEN_KEY]);
        assert_eq!(m.folder().id, "inbox");
        assert!(!m.folder().pinned_bottom);

        cx.update(|cx| m.row_selected(SEEN_KEY, cx));
        assert_eq!(keys(&m), ["s:a", "s:t", SEEN_KEY, "pr:me/breather#4"]);
        cx.update(|cx| m.row_selected("pr:me/breather#4", cx));
        assert_eq!(keys(&m).len(), 4, "a seen row keeps the group open");
        cx.update(|cx| m.row_selected("s:a", cx));
        assert_eq!(keys(&m), ["s:a", "s:t", SEEN_KEY]);
    }

    #[gpui_kit::test]
    fn folder_badge_counts_action_rows_while_closed(cx: &mut TestAppContext) {
        let (m, _rx, events) = module_with_machine(cx);
        assert_eq!(m.folder().badge, None);
        let mut snap = snapshot();
        snap.inbox.action = 3;
        events
            .unbounded_send(MachineEvent::Snapshot(snap))
            .expect("the app listens");
        cx.run_until_parked();
        assert!(!m.inbox().state().loaded(), "the folder never opened");
        assert_eq!(m.folder().badge, Some(3));
    }

    #[gpui_kit::test]
    fn disconnected_is_offline_at_once(cx: &mut TestAppContext) {
        let m = cx.update(|cx| {
            let machine = MachineModule::disconnected(cx);
            InboxModule::disconnected(machine.machine().clone(), cx)
        });
        assert!(!m.inbox().state().model().connected());
        let rows = m.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].title,
            crate::strings::BREATHERD_DOWN,
            "never claims nothing waits"
        );
    }
}
