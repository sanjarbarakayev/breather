//! The modules Breather.app hosts, in folder order. Inbox sits on top and opens first (Cmd-1);
//! Mac and Disk are pinned to the bottom, where registration order holds (Cmd-2, Cmd-3).

use crate::disk::module::DiskModule;
use crate::inbox::module::InboxModule;
use crate::machine::module::MachineModule;
use crate::module::Module;

pub fn modules(
    inbox: InboxModule,
    machine: MachineModule,
    disk: DiskModule,
) -> Vec<Box<dyn Module>> {
    vec![Box::new(inbox), Box::new(machine), Box::new(disk)]
}

#[cfg(test)]
mod tests {
    extern crate gpui_kit as gpui;

    use gpui_kit::{AppContext, TestAppContext, base::Root, px, size, test::TestWindowExt};

    use super::modules;
    use crate::disk::module::DiskModule;
    use crate::inbox::module::InboxModule;
    use crate::machine::module::MachineModule;
    use crate::shell::Shell;

    #[gpui_kit::test]
    fn inbox_is_the_default_then_mac_and_disk(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::shell::init(cx);
        });
        let list = cx.update(|cx| {
            let machine = MachineModule::disconnected(cx);
            let inbox = InboxModule::disconnected(machine.machine().clone(), cx);
            modules(inbox, machine, DiskModule::disconnected(cx))
        });
        let mut shell = None;
        let window = cx.open_window(size(px(1200.0), px(800.0)), |window, cx| {
            let s = cx.new(|_| Shell::new(list));
            shell = Some(s.clone());
            Root::new(s, window, cx)
        });
        let shell = shell.expect("the window ran its builder");
        let render = |cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, w, cx| w.render_frame(cx))
                .expect("window is open")
        };
        render(cx);
        let folder = |cx: &mut TestAppContext| cx.update(|cx| shell.read(cx).selected_folder_id());
        assert_eq!(folder(cx), Some("inbox"));
        for (key, id) in [("cmd-2", "mac"), ("cmd-3", "disk"), ("cmd-1", "inbox")] {
            cx.update_window(window.into(), |_, w, cx| w.press(key, cx))
                .expect("window is open");
            cx.run_until_parked();
            render(cx);
            assert_eq!(folder(cx), Some(id), "{key}");
        }
    }
}
