//! The modules Breather.app hosts, in folder order. Both are pinned to the bottom of the folder pane,
//! where registration order holds: Mac first, so the app opens on Mac and Cmd-1 is Mac.

use crate::disk::module::DiskModule;
use crate::machine::module::MachineModule;
use crate::module::Module;

pub fn modules(machine: MachineModule, disk: DiskModule) -> Vec<Box<dyn Module>> {
    vec![Box::new(machine), Box::new(disk)]
}

#[cfg(test)]
mod tests {
    extern crate gpui_kit as gpui;

    use gpui_kit::{AppContext, TestAppContext, base::Root, px, size, test::TestWindowExt};

    use super::modules;
    use crate::disk::module::DiskModule;
    use crate::machine::module::MachineModule;
    use crate::shell::Shell;

    #[gpui_kit::test]
    fn mac_is_the_default_and_cmd_1(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::shell::init(cx);
        });
        let list = cx.update(|cx| {
            modules(
                MachineModule::disconnected(cx),
                DiskModule::disconnected(cx),
            )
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
        assert_eq!(folder(cx), Some("mac"));
        for (key, id) in [("cmd-2", "disk"), ("cmd-1", "mac")] {
            cx.update_window(window.into(), |_, w, cx| w.press(key, cx))
                .expect("window is open");
            cx.run_until_parked();
            render(cx);
            assert_eq!(folder(cx), Some(id), "{key}");
        }
    }
}
