use std::sync::Arc;

use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, HeadlessAppContext, WindowBounds,
    WindowOptions, px, size,
};
use mallard_desktop::{app::MallardWindow, app::saved::Store};

pub fn open(url: String) -> (HeadlessAppContext, AnyWindowHandle, Entity<MallardWindow>) {
    open_with_store(url, Store::none())
}

pub fn open_with_store(
    url: String,
    store: Store,
) -> (HeadlessAppContext, AnyWindowHandle, Entity<MallardWindow>) {
    let (mut cx, window, view) = launch(Some(url), store);
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |app, cx| {
            app.show_page(mallard_desktop::app::Page::Explore, window, cx)
        })
    })
    .unwrap();
    (cx, window, view)
}

pub fn launch(
    url: Option<String>,
    store: Store,
) -> (HeadlessAppContext, AnyWindowHandle, Entity<MallardWindow>) {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(mallard_desktop::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        mallard_desktop::app::init(cx);
    });
    cx.allow_parking();
    let (window, view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    focus: true,
                    show: false,
                    ..mallard_desktop::app::window_options(WindowBounds::Windowed(Bounds {
                        origin: Default::default(),
                        size: size(px(1400.), px(900.)),
                    }))
                },
                cx,
                |window, cx| {
                    cx.new(|cx| MallardWindow::open(url, "http://127.0.0.1:1", store, window, cx))
                },
            )
        })
        .unwrap();
    (cx, window, view)
}

pub const ROWS: usize = 100_000;
pub const COLUMNS: usize = 12;
pub const SQL: &str = "SELECT i + 1 AS sample, 'station-' || lpad(((i * 7919) % 100000)::VARCHAR, 5, '0') AS station,
    ((i * 3571) % 100000)::INTEGER AS reading, TIMESTAMP '2026-01-01' + to_minutes(i) AS recorded_at,
    ['north', 'east', 'south', 'west'][1 + i % 4] AS region, i % 7 = 0 AS verified,
    ((i % 997) / 100.0)::DECIMAL(8,2) AS calibration, DATE '2026-01-01' + (i // 1440)::INT AS day,
    CASE WHEN i % 11 <> 0 THEN i % 43 END AS retries, 'run_' || (i // 16) AS run_id,
    CASE WHEN i % 19 = 0 THEN repeat('Field observation · ', 48) ELSE 'Routine reading ' || i END AS note,
    to_json({'sample': i, 'sensor': {'channel': i % 13, 'valid': i % 7 = 0}}) AS detail
FROM range(100000) AS samples(i)";
