//! The NSStatusItem and its menu. Thin objc2 glue: all decisions live in `menu_model`.

use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSCellImagePosition, NSColor, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol, NSString, ns_string};

use breather_proto::JobRef;

use super::{DotColor, MenuAction, MenuModel};
use crate::strings;

/// What a clicked menu item asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    Job(MenuAction),
    Open,
    Inbox,
    Quit,
}

impl Click {
    /// What an item carries: the job itself, so a menu left open while snapshots arrive
    /// still runs the entry the user saw.
    pub fn encode(&self) -> String {
        match self {
            Click::Job(MenuAction::Allow(id)) => format!("allow:{id}"),
            Click::Job(MenuAction::Stop(JobRef::Queue(id))) => format!("stop:q:{id}"),
            Click::Job(MenuAction::Stop(JobRef::Pid(pid))) => format!("stop:pid:{pid}"),
            Click::Open => "open".to_string(),
            Click::Inbox => "inbox".to_string(),
            Click::Quit => "quit".to_string(),
        }
    }

    pub fn decode(text: &str) -> Option<Click> {
        let parts: Vec<&str> = text.split(':').collect();
        match parts.as_slice() {
            ["open"] => Some(Click::Open),
            ["inbox"] => Some(Click::Inbox),
            ["quit"] => Some(Click::Quit),
            ["allow", id] => Some(Click::Job(MenuAction::Allow(id.parse().ok()?))),
            ["stop", "q", id] => Some(Click::Job(MenuAction::Stop(JobRef::Queue(
                id.parse().ok()?,
            )))),
            ["stop", "pid", pid] => {
                Some(Click::Job(MenuAction::Stop(JobRef::Pid(pid.parse().ok()?))))
            }
            _ => None,
        }
    }
}

pub struct Ivars {
    on_click: Rc<dyn Fn(Click)>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and the class has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "BreatherMenuTarget"]
    #[ivars = Ivars]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(fire:))]
        fn fire(&self, sender: &NSMenuItem) {
            let click = sender
                .representedObject()
                .and_then(|o| o.downcast::<NSString>().ok())
                .and_then(|s| Click::decode(&s.to_string()));
            if let Some(click) = click {
                (self.ivars().on_click)(click);
            }
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker, on_click: Rc<dyn Fn(Click)>) -> Retained<Target> {
        let this = mtm.alloc::<Target>().set_ivars(Ivars { on_click });
        // SAFETY: NSObject's init takes no arguments.
        unsafe { msg_send![super(this), init] }
    }
}

pub struct StatusItem {
    mtm: MainThreadMarker,
    item: Retained<NSStatusItem>,
    target: Retained<Target>,
}

impl StatusItem {
    pub fn new(mtm: MainThreadMarker, on_click: Rc<dyn Fn(Click)>) -> StatusItem {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        StatusItem {
            mtm,
            item,
            target: Target::new(mtm, on_click),
        }
    }

    pub fn update(&self, model: &MenuModel) {
        if let Some(button) = self.item.button(self.mtm) {
            button.setTitle(&NSString::from_str(&model.title));
            let dot = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                ns_string!("circle.fill"),
                None,
            );
            button.setImage(dot.as_deref());
            button.setContentTintColor(Some(&color(model.dot)));
            button.setImagePosition(NSCellImagePosition::ImageLeft);
        }
        self.item.setMenu(Some(&self.menu(model)));
    }

    fn menu(&self, model: &MenuModel) -> Retained<NSMenu> {
        let mtm = self.mtm;
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        menu.addItem(&self.label(&model.zone_line));
        if let Some(n) = model.inbox {
            let text = strings::MENU_INBOX.replace("{n}", &n.to_string());
            menu.addItem(&self.action(&text, Click::Inbox, true));
        }
        if !model.jobs.is_empty() {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
        }
        for job in &model.jobs {
            menu.addItem(&self.action(&job.label, Click::Job(job.action), model.actions_enabled));
        }
        if let Some(n) = model.more {
            menu.addItem(&self.label(&strings::more_jobs(n)));
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&self.action(strings::OPEN_BREATHER, Click::Open, true));
        menu.addItem(&self.action(strings::QUIT, Click::Quit, true));
        menu
    }

    fn label(&self, text: &str) -> Retained<NSMenuItem> {
        let item = self.entry(text);
        item.setEnabled(false);
        item
    }

    fn action(&self, text: &str, click: Click, enabled: bool) -> Retained<NSMenuItem> {
        let item = self.entry(text);
        item.setEnabled(enabled);
        // SAFETY: the object is an NSString, read back by `fire:`.
        unsafe { item.setRepresentedObject(Some(&NSString::from_str(&click.encode()))) };
        // SAFETY: `fire:` takes the menu item, as declared on `Target`.
        unsafe {
            item.setTarget(Some(&*(Retained::as_ptr(&self.target) as *const AnyObject)));
            item.setAction(Some(sel!(fire:)));
        }
        item
    }

    fn entry(&self, text: &str) -> Retained<NSMenuItem> {
        // SAFETY: a null action is allowed; `action` sets it when the item is clickable.
        unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                self.mtm.alloc::<NSMenuItem>(),
                &NSString::from_str(text),
                None,
                ns_string!(""),
            )
        }
    }

    /// For the debug log: the button title and the number of menu items as AppKit sees them.
    pub fn readback(&self) -> (String, isize) {
        let title = self
            .item
            .button(self.mtm)
            .map(|b| b.title().to_string())
            .unwrap_or_default();
        let items = self.item.menu(self.mtm).map_or(0, |m| m.numberOfItems());
        (title, items)
    }
}

fn color(dot: DotColor) -> Retained<NSColor> {
    match dot {
        DotColor::Green => NSColor::systemGreenColor(),
        DotColor::Yellow => NSColor::systemYellowColor(),
        DotColor::Red => NSColor::systemRedColor(),
        DotColor::Grey => NSColor::systemGrayColor(),
    }
}
