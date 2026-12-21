use gpui_kit::*;
use mallard_desktop::app::{self, MallardWindow};

#[cfg(target_os = "macos")]
mod dock;

fn main() {
    mallard_desktop::ask::login_path::warm();
    gpui_kit::application()
        .with_assets(mallard_desktop::assets::Assets)
        .run(|cx| {
            #[cfg(target_os = "macos")]
            dock::set_unbundled_icon();
            gpui_kit::init(cx);
            app::init(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let options = WindowOptions {
                app_id: Some("mallard-desktop".into()),
                #[cfg(target_os = "linux")]
                icon: (cx.compositor_name() == "X11").then(|| {
                    image::load_from_memory_with_format(
                        include_bytes!("../icon/icon-512.png"),
                        image::ImageFormat::Png,
                    )
                    .expect("bundled Mallard icon")
                    .into_rgba8()
                    .into()
                }),
                ..app::window_options(WindowBounds::centered(None, size(px(1400.), px(900.)), cx))
            };
            if let Err(e) = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| MallardWindow::new(window, cx))
            }) {
                eprintln!("Couldn’t open the Mallard window. Check your graphical session and reopen Mallard. {e:#}");
                cx.quit();
            }
        });
}
