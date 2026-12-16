extern crate gpui_kit as gpui;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gpui_kit::{
    AnyElement, App, AppContext, Entity, IntoElement, TestAppContext, VisualTestContext, Window,
    WindowHandle,
    base::{Root, test_support},
    component::label::Label,
    px, size,
    test::TestWindowExt,
};

use super::Shell;
use crate::module::{Command, FolderEntry, FolderIcon, ListRow, Module, Tone};

struct Stub {
    id: &'static str,
    label: &'static str,
    icon: &'static str,
    pinned: bool,
    overview: Option<&'static str>,
    order: Rc<RefCell<Vec<&'static str>>>,
    ran: Rc<Cell<u32>>,
    shown: Rc<RefCell<Vec<(&'static str, bool)>>>,
}

impl Stub {
    fn new(id: &'static str, label: &'static str, icon: &'static str) -> Self {
        Self {
            id,
            label,
            icon,
            pinned: false,
            overview: None,
            order: Rc::new(RefCell::new(vec!["a", "b", "c"])),
            ran: Rc::new(Cell::new(0)),
            shown: Rc::new(RefCell::new(Vec::new())),
        }
    }
}

impl Module for Stub {
    fn folder(&self) -> FolderEntry {
        FolderEntry {
            id: self.id,
            label: self.label,
            icon: FolderIcon::Text(self.icon),
            badge: None,
            badge_tone: Tone::Normal,
            status: None,
            footer: None,
            value: None,
            pinned_bottom: self.pinned,
        }
    }

    fn rows(&self) -> Vec<ListRow> {
        self.order
            .borrow()
            .iter()
            .map(|k| ListRow {
                key: (*k).to_string(),
                section: None,
                title: format!("title-{k}"),
                subtitle: String::new(),
                trailing: String::new(),
                tone: Tone::Normal,
                muted: false,
            })
            .collect()
    }

    fn detail(&self, row: &str, _: &mut Window, _: &mut App) -> AnyElement {
        Label::new(format!("{}:{row}", self.id)).into_any_element()
    }

    fn overview_key(&self) -> Option<&'static str> {
        self.overview
    }

    fn shown(&self, on: bool, _: &mut App) {
        self.shown.borrow_mut().push((self.id, on));
    }

    fn commands(&self) -> Vec<Command> {
        let ran = self.ran.clone();
        vec![Command {
            label: "Launch".to_string(),
            alias: "launch".to_string(),
            row: None,
            run: Box::new(move |_| ran.set(ran.get() + 1)),
        }]
    }
}

fn open(
    cx: &mut TestAppContext,
    width: f32,
    modules: Vec<Box<dyn Module>>,
) -> (WindowHandle<Root>, Entity<Shell>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::init(cx);
    });
    let mut content = None;
    let window = cx.open_window(size(px(width), px(600.0)), |window, cx| {
        let shell = cx.new(|_| Shell::new(modules));
        content = Some(shell.clone());
        Root::new(shell, window, cx)
    });
    let shell = content.expect("the window ran its builder");
    // The first frame creates the focus handle and the theme subscription.
    cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
        .expect("window is open");
    (window, shell)
}

fn texts(window: &Window) -> Vec<String> {
    test_support::texts(window)
        .iter()
        .map(|t| t.text().to_string())
        .collect()
}

fn has(texts: &[String], wanted: &str) -> bool {
    texts.iter().any(|t| t == wanted)
}

fn press(cx: &mut TestAppContext, window: WindowHandle<Root>, key: &str) {
    cx.update_window(window.into(), |_, window, cx| window.press(key, cx))
        .expect("window is open");
}

fn two() -> Vec<Box<dyn Module>> {
    vec![
        Box::new(Stub::new("one", "First", "B")),
        Box::new(Stub::new("two", "Second", "I")),
    ]
}

#[gpui_kit::test]
fn cmd_1_selects_first_folder(cx: &mut TestAppContext) {
    let (window, shell) = open(cx, 1200.0, two());
    press(cx, window, "cmd-2");
    cx.update(|cx| assert_eq!(shell.read(cx).selected_folder(), 1));
    press(cx, window, "cmd-1");
    cx.update(|cx| assert_eq!(shell.read(cx).selected_folder(), 0));
    cx.update_window(window.into(), |_, window, _| {
        assert!(has(&texts(window), "one:a"));
    })
    .expect("window is open");
}

#[gpui_kit::test]
fn arrow_down_moves_selection_and_updates_detail(cx: &mut TestAppContext) {
    let (window, shell) = open(cx, 1200.0, two());
    cx.update_window(window.into(), |_, window, _| {
        assert!(has(&texts(window), "one:a"));
    })
    .expect("window is open");
    press(cx, window, "down");
    cx.update(|cx| assert_eq!(shell.read(cx).selected_row().as_deref(), Some("b")));
    cx.update_window(window.into(), |_, window, _| {
        assert!(has(&texts(window), "one:b"));
    })
    .expect("window is open");
    press(cx, window, "up");
    press(cx, window, "up");
    cx.update(|cx| assert_eq!(shell.read(cx).selected_row().as_deref(), Some("a")));
}

#[gpui_kit::test]
fn folder_hidden_without_module(cx: &mut TestAppContext) {
    let (window, _) = open(cx, 1200.0, vec![Box::new(Stub::new("one", "First", "B"))]);
    cx.update_window(window.into(), |_, window, _| {
        let texts = texts(window);
        // A lone folder shows as an icon rail, even in a wide window.
        assert!(!has(&texts, "First"));
        assert!(has(&texts, "B"));
        assert!(!has(&texts, "Third"));
        assert!(window.try_find("folder-one").is_some());
        assert!(window.try_find("folder-third").is_none());
    })
    .expect("window is open");
}

#[gpui_kit::test]
fn narrow_window_collapses_folders(cx: &mut TestAppContext) {
    let (window, _) = open(cx, 1200.0, two());
    cx.update_window(window.into(), |_, window, _| {
        assert!(has(&texts(window), "First"));
    })
    .expect("window is open");

    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_resize(size(px(800.0), px(600.0)));
    visual.update(|window, cx| window.render_frame(cx));
    visual.update(|window, _| {
        let texts = texts(window);
        assert!(!has(&texts, "First"));
        assert!(!has(&texts, "Second"));
        assert!(has(&texts, "B"));
        assert!(has(&texts, "I"));
    });
}

#[gpui_kit::test]
fn selection_is_kept_by_key_across_refresh(cx: &mut TestAppContext) {
    let stub = Stub::new("one", "First", "B");
    let order = stub.order.clone();
    let (window, shell) = open(cx, 1200.0, vec![Box::new(stub)]);
    press(cx, window, "down");
    *order.borrow_mut() = vec!["c", "b", "a"];
    cx.update(|cx| shell.update(cx, |_, cx| cx.notify()));
    cx.update(|cx| assert_eq!(shell.read(cx).selected_row().as_deref(), Some("b")));
    *order.borrow_mut() = vec!["c", "a"];
    cx.update(|cx| shell.update(cx, |_, cx| cx.notify()));
    cx.update(|cx| assert_eq!(shell.read(cx).selected_row().as_deref(), Some("c")));
}

#[gpui_kit::test]
fn esc_closes_the_overlay(cx: &mut TestAppContext) {
    let (window, shell) = open(cx, 1200.0, two());
    cx.update_window(window.into(), |_, _, cx| {
        shell.update(cx, |shell, cx| {
            shell.open_overlay(cx.new(|_| Overlay).into(), cx)
        });
    })
    .expect("window is open");
    cx.update(|cx| assert!(shell.read(cx).has_overlay()));
    press(cx, window, "escape");
    cx.update(|cx| assert!(!shell.read(cx).has_overlay()));
}

struct Overlay;

impl gpui_kit::Render for Overlay {
    fn render(&mut self, _: &mut Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        gpui_kit::div()
    }
}

#[gpui_kit::test]
fn cmd_k_opens_enter_runs_esc_closes(cx: &mut TestAppContext) {
    let stub = Stub::new("one", "First", "B");
    let ran = stub.ran.clone();
    let (window, shell) = open(cx, 1200.0, vec![Box::new(stub)]);
    cx.update(|cx| assert!(!shell.read(cx).has_overlay()));

    press(cx, window, "cmd-k");
    cx.update(|cx| assert!(shell.read(cx).has_overlay()));
    press(cx, window, "escape");
    cx.update(|cx| assert!(!shell.read(cx).has_overlay()));
    assert_eq!(ran.get(), 0);

    press(cx, window, "cmd-k");
    cx.update_window(window.into(), |_, window, cx| window.input("launch", cx))
        .expect("window is open");
    press(cx, window, "enter");
    cx.update(|cx| assert!(!shell.read(cx).has_overlay()));
    assert_eq!(ran.get(), 1);
}

#[gpui_kit::test]
fn palette_jumps_to_a_folder_and_a_row(cx: &mut TestAppContext) {
    let (window, shell) = open(cx, 1200.0, two());
    press(cx, window, "cmd-k");
    cx.update_window(window.into(), |_, window, cx| window.input("second", cx))
        .expect("window is open");
    press(cx, window, "enter");
    cx.update(|cx| assert_eq!(shell.read(cx).selected_folder(), 1));

    press(cx, window, "cmd-k");
    cx.update_window(window.into(), |_, window, cx| window.input("title-c", cx))
        .expect("window is open");
    press(cx, window, "enter");
    cx.update(|cx| assert_eq!(shell.read(cx).selected_row().as_deref(), Some("c")));
}

#[gpui_kit::test]
fn palette_rows_sit_under_the_shown_folder_when_a_pinned_one_comes_first(cx: &mut TestAppContext) {
    let mut pinned = Stub::new("pin", "Pastda", "P");
    pinned.pinned = true;
    let modules: Vec<Box<dyn Module>> =
        vec![Box::new(pinned), Box::new(Stub::new("one", "First", "F"))];
    let (_, shell) = open(cx, 1200.0, modules);
    cx.update(|cx| {
        let shell = shell.read(cx);
        assert_eq!(shell.selected_folder_id(), Some("one"));
        let rows: Vec<_> = shell
            .palette_entries()
            .into_iter()
            .filter(|e| e.item.key.starts_with("row:"))
            .map(|e| e.group)
            .collect();
        assert_eq!(rows, ["First"; 3]);
    });
}

#[gpui_kit::test]
fn empty_query_puts_the_last_run_item_first(cx: &mut TestAppContext) {
    let stub = Stub::new("one", "First", "B");
    let ran = stub.ran.clone();
    let (window, _) = open(cx, 1200.0, vec![Box::new(stub)]);
    press(cx, window, "cmd-k");
    cx.update_window(window.into(), |_, window, cx| window.input("launch", cx))
        .expect("window is open");
    press(cx, window, "enter");
    assert_eq!(ran.get(), 1);

    press(cx, window, "cmd-k");
    press(cx, window, "enter");
    assert_eq!(ran.get(), 2);
}

#[gpui_kit::test]
fn arrows_move_the_palette_selection_not_the_rows(cx: &mut TestAppContext) {
    let (window, shell) = open(cx, 1200.0, two());
    press(cx, window, "cmd-k");
    press(cx, window, "down");
    press(cx, window, "enter");
    // Empty query lists folders in order; the second item is the second folder.
    cx.update(|cx| assert_eq!(shell.read(cx).selected_folder(), 1));
}

#[gpui_kit::test]
fn show_row_selects_folder_and_row_by_id(cx: &mut TestAppContext) {
    let (_, shell) = open(cx, 1200.0, two());
    cx.update(|cx| {
        shell.update(cx, |s, cx| {
            assert!(s.show_row("two", "c".to_string(), cx));
            assert!(!s.show_row("nope", "a".to_string(), cx));
        });
        assert_eq!(shell.read(cx).selected_folder(), 1);
        assert_eq!(shell.read(cx).selected_row().as_deref(), Some("c"));
    });
}

#[gpui_kit::test]
fn shown_follows_folder_and_visibility(cx: &mut TestAppContext) {
    let log = Rc::new(RefCell::new(Vec::new()));
    let stub = |id, label, icon| {
        let mut s = Stub::new(id, label, icon);
        s.shown = log.clone();
        Box::new(s) as Box<dyn Module>
    };
    let modules = vec![stub("one", "First", "F"), stub("two", "Second", "S")];
    let (window, shell) = open(cx, 1200.0, modules);
    assert_eq!(
        *log.borrow(),
        [("one", true)],
        "the first frame shows the default folder"
    );

    log.borrow_mut().clear();
    press(cx, window, "cmd-2");
    assert_eq!(*log.borrow(), [("one", false), ("two", true)]);

    log.borrow_mut().clear();
    press(cx, window, "cmd-2");
    cx.update(|cx| shell.update(cx, |s, cx| s.set_visible(false, cx)));
    assert_eq!(
        *log.borrow(),
        [("two", false)],
        "reselecting is not a change"
    );

    log.borrow_mut().clear();
    press(cx, window, "cmd-1");
    assert!(log.borrow().is_empty(), "a hidden window shows nothing");
    cx.update(|cx| shell.update(cx, |s, cx| s.set_visible(true, cx)));
    cx.update(|cx| shell.update(cx, |s, cx| s.set_visible(true, cx)));
    assert_eq!(*log.borrow(), [("one", true)]);
}

#[gpui_kit::test]
fn palette_lists_every_theme_and_switches(cx: &mut TestAppContext) {
    let (window, shell) = open(cx, 1200.0, two());
    let labels: Vec<String> = cx.update(|cx| {
        shell
            .read(cx)
            .palette_entries()
            .into_iter()
            .map(|e| e.item.label)
            .filter(|l| l.starts_with("Theme: "))
            .collect()
    });
    assert_eq!(labels.len(), crate::theme::themes::ALL.len());

    press(cx, window, "cmd-k");
    cx.update_window(window.into(), |_, window, cx| {
        window.input("theme kobalt", cx)
    })
    .expect("window is open");
    press(cx, window, "enter");
    cx.update(|cx| assert_eq!(crate::theme::active::current(cx), "kobalt"));
    cx.update(|cx| assert_eq!(shell.read(cx).selected_folder(), 0));
}

#[gpui_kit::test]
fn a_folder_opens_on_its_overview_and_esc_comes_back(cx: &mut TestAppContext) {
    let mut first = Stub::new("one", "First", "F");
    first.overview = Some("a");
    let modules: Vec<Box<dyn Module>> =
        vec![Box::new(first), Box::new(Stub::new("two", "Second", "S"))];
    let (window, shell) = open(cx, 1200.0, modules);
    cx.update(|cx| assert_eq!(shell.read(cx).selected_row().as_deref(), Some("a")));
    cx.update(|cx| assert!(shell.read(cx).overview_shown()));
    cx.update_window(window.into(), |_, window, _| {
        assert!(has(&texts(window), "one:a"));
        assert!(window.try_find("shell-back").is_none());
    })
    .expect("window is open");

    press(cx, window, "down");
    cx.update(|cx| assert_eq!(shell.read(cx).selected_row().as_deref(), Some("b")));
    // A row's page: its cards are not drawn.
    cx.update(|cx| assert!(!shell.read(cx).overview_shown()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("shell-back").is_some());
    })
    .expect("window is open");

    press(cx, window, "escape");
    cx.update(|cx| assert_eq!(shell.read(cx).selected_row().as_deref(), Some("a")));
}

#[gpui_kit::test]
fn down_from_an_overview_that_is_not_a_row_enters_the_first_row(cx: &mut TestAppContext) {
    let mut first = Stub::new("one", "First", "F");
    first.overview = Some("overview");
    let (window, shell) = open(cx, 1200.0, vec![Box::new(first)]);
    cx.update(|cx| assert!(shell.read(cx).overview_shown()));
    press(cx, window, "up");
    cx.update(|cx| assert!(shell.read(cx).overview_shown()));
    press(cx, window, "down");
    cx.update(|cx| assert_eq!(shell.read(cx).selected_row().as_deref(), Some("a")));
}

#[gpui_kit::test]
fn arrows_on_an_overview_without_rows_do_nothing(cx: &mut TestAppContext) {
    let mut first = Stub::new("one", "First", "F");
    first.overview = Some("overview");
    first.order.borrow_mut().clear();
    let (window, shell) = open(cx, 1200.0, vec![Box::new(first)]);
    press(cx, window, "down");
    press(cx, window, "up");
    cx.update(|cx| assert!(shell.read(cx).overview_shown()));
}

#[gpui_kit::test]
fn switching_the_language_relabels_the_page(cx: &mut TestAppContext) {
    use crate::{disk::module::DiskModule, machine::module::MachineModule, settings::Language};
    let modules = cx.update(|cx| {
        vec![
            Box::new(MachineModule::disconnected(cx)) as Box<dyn Module>,
            Box::new(DiskModule::disconnected(cx)),
        ]
    });
    let (window, _shell) = open(cx, 1200.0, modules);
    let shown = |cx: &mut TestAppContext, label: &str| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            has(&texts(window), label)
        })
        .expect("window is open")
    };
    let (en, uz) = (
        crate::strings::en::BREATHERD_DOWN,
        crate::strings::uz::BREATHERD_DOWN,
    );
    assert!(shown(cx, en));

    cx.update(|cx| crate::settings::update(cx, |s| s.language = Language::Uzbek));
    assert!(shown(cx, uz), "no restart needed");
    assert!(!shown(cx, en));

    cx.update(|cx| crate::settings::update(cx, |s| s.language = Language::English));
    assert!(shown(cx, en));
}

#[gpui_kit::test]
fn the_toggle_folds_the_sidebar_to_icons_and_back(cx: &mut TestAppContext) {
    let modules: Vec<Box<dyn Module>> = vec![
        Box::new(Stub::new("one", "First", "F")),
        Box::new(Stub::new("two", "Second", "S")),
    ];
    let (window, _shell) = open(cx, 1200.0, modules);
    let labels_shown = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            has(&texts(window), "Second")
        })
        .expect("window is open")
    };
    assert!(labels_shown(cx));
    press(cx, window, "cmd-\\");
    assert!(!labels_shown(cx), "the folded sidebar shows icons only");
    press(cx, window, "cmd-\\");
    assert!(labels_shown(cx));
}
