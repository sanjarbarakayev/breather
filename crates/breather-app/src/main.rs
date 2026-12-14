use gpui_kit::*;

use breather_app::{
    bench::BenchView, disk::module::DiskModule, inbox::module::InboxModule,
    machine::module::MachineModule, shell::Shell,
};

struct Root {
    bench: Entity<BenchView>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.bench.clone())
    }
}

fn window_options() -> WindowOptions {
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("Breather".into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// `BREATHER_BENCH_FLOAT=1`: a 900x600 window above all others in the bottom-right corner, without
/// taking focus, so the chart load is measured on screen while you keep working.
fn floating_options(cx: &App) -> WindowOptions {
    let size = size(px(900.0), px(600.0));
    let origin = cx
        .primary_display()
        .map(|d| {
            let b = d.bounds();
            point(
                b.origin.x + b.size.width - size.width - px(16.0),
                b.origin.y + b.size.height - size.height - px(16.0),
            )
        })
        .unwrap_or(point(px(16.0), px(40.0)));
    WindowOptions {
        kind: WindowKind::PopUp,
        focus: false,
        window_bounds: Some(WindowBounds::Windowed(Bounds { origin, size })),
        ..window_options()
    }
}

fn main() {
    let bench = std::env::args().any(|a| a == "--bench");
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let float = bench && std::env::var_os("BREATHER_BENCH_FLOAT").is_some();
            let options = if float {
                floating_options(cx)
            } else {
                window_options()
            };
            breather_app::shell::init(cx);
            if bench {
                gpui_kit::open_window(options, cx, |_, cx| {
                    let bench = cx.new(BenchView::new);
                    cx.new(|_| Root { bench })
                })
                .detach_and_log_err(cx);
            } else {
                // No HOME means no socket path: Machine then only shows the disconnected banner.
                let (inbox, machine, disk) = match breather::client::socket_path() {
                    Ok(sock) => {
                        let machine = MachineModule::start(sock.clone(), cx);
                        let inbox = InboxModule::start(sock.clone(), machine.machine().clone(), cx);
                        (inbox, machine, DiskModule::start(sock, cx))
                    }
                    Err(_) => {
                        let machine = MachineModule::disconnected(cx);
                        let inbox = InboxModule::disconnected(machine.machine().clone(), cx);
                        (inbox, machine, DiskModule::disconnected(cx))
                    }
                };
                let handle = machine.machine().clone();
                let notifications = breather_app::notify::init(cx);
                let modules = breather_app::registry::modules(inbox, machine, disk);
                breather_app::menubar::init(cx);
                let opened =
                    gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Shell::new(modules)));
                cx.spawn(async move |cx| match opened.await {
                    Ok((window, shell)) => {
                        cx.update(|cx| {
                            breather_app::notify::install(
                                notifications,
                                handle.clone(),
                                shell.clone(),
                                window,
                                cx,
                            );
                            breather_app::menubar::install(handle, shell, window, cx);
                        });
                    }
                    Err(e) => eprintln!("breather-app: cannot open the window: {e:#}"),
                })
                .detach();
            }
        });
}
