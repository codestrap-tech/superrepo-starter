use super::{Shots, grid, journeys, recovery, support};
use gpui_kit::{
    ElementId, HeadlessAppContext, SharedString, component::Theme, point, px, size,
    test::TestWindowExt as _,
};
use mallard_desktop::{app::Sidebar, app::keys, app::saved::Store, workbench::tab::ResultView};
use mallard_sources::Location;
use std::{net::TcpListener, path::Path, process::Command};

#[derive(Clone, Copy)]
pub(super) struct Layout {
    width: u32,
    height: u32,
    wide: bool,
    tall: bool,
}

pub(super) fn matrix() {
    let output = std::env::args_os().nth(2).expect("--layouts <directory>");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/support/layout_sheets.py");
    assert!(
        Command::new("python3")
            .arg(script)
            .arg(std::env::current_exe().unwrap())
            .arg(output)
            .status()
            .expect("run Python with Pillow")
            .success()
    );
}

pub(super) fn cell() {
    let mut args = std::env::args().skip(2);
    let dir = args.next().expect("output directory");
    let width = args.next().unwrap().parse().unwrap();
    let height = args.next().unwrap().parse().unwrap();
    let (wide, tall) = match args.next().as_deref() {
        Some("narrow-tall") => (false, true),
        Some("wide-short") => (true, false),
        Some("narrow-short") => (false, false),
        Some("wide-tall") => (true, true),
        _ => panic!("expected a sidebar width and editor height"),
    };
    let layout = Layout {
        width,
        height,
        wide,
        tall,
    };
    std::fs::create_dir_all(&dir).unwrap();
    capture(&dir, layout);
    recovery::capture(&dir, Some(layout));
    journeys::capture(&dir, Some(layout));
}

impl Shots {
    pub(super) fn open(
        dir: &str,
        url: String,
        store: Store,
        layout: Option<Layout>,
    ) -> (Self, HeadlessAppContext) {
        let (mut cx, handle, view) = grid::open_with_store(url, store);
        let shots = Shots {
            dir: dir.to_owned(),
            layout,
            handle,
            view,
        };
        if let Some(layout) = layout {
            cx.update_window(handle, |_, w, _| {
                w.resize(size(px(layout.width as f32), px(layout.height as f32)))
            })
            .unwrap();
            cx.simulate_window_scale_factor_change(handle, 1.);
            shots.frame(&mut cx);
            shots.split(&mut cx);
        }
        (shots, cx)
    }

    fn frame(&self, cx: &mut HeadlessAppContext) {
        cx.run_until_parked();
        cx.update_window(self.handle, |_, w, cx| w.render_frame(cx))
            .unwrap();
    }

    pub(super) fn split(&self, cx: &mut HeadlessAppContext) {
        let Some(layout) = self.layout else { return };
        self.frame(cx);
        cx.update_window(self.handle, |_, w, cx| {
            let sidebar = w.find("sidebar").bounds();
            let handle = point(sidebar.right(), sidebar.center().y);
            w.drag(
                handle,
                point(px(if layout.wide { 550. } else { 210. }), handle.y),
                cx,
            );
            w.render_frame(cx);
            let grid = w.find("results").bounds();
            let handle = point(grid.center().x, grid.top() - px(1.));
            let height = if layout.tall {
                layout.height as f32 * 0.62
            } else {
                105.
            };
            let tabs_bottom = w.within("queries").find(0usize).bounds().bottom();
            w.drag(handle, point(handle.x, tabs_bottom + px(height)), cx);
            w.render_frame(cx);
            println!(
                "Panel bounds: sidebar {:?}, results {:?}",
                w.find("sidebar").bounds(),
                w.find("results").bounds()
            );
        })
        .unwrap();
    }

    pub(super) fn themes(&self, cx: &mut HeadlessAppContext, scene: &str) {
        self.capture_themes(cx, scene, None);
    }

    pub(super) fn capture_themes(
        &self,
        cx: &mut HeadlessAppContext,
        scene: &str,
        control: Option<ElementId>,
    ) {
        let scales: &[u32] = if self.layout.is_some() { &[1, 2] } else { &[2] };
        for &scale in scales {
            cx.simulate_window_scale_factor_change(self.handle, scale as f32);
            for (mode, theme) in super::THEMES {
                cx.update(|cx| Theme::change(mode, None, cx));
                self.frame(cx);
                if let Some(control) = &control {
                    cx.update_window(self.handle, |_, w, _| {
                        assert!(
                            w.find(control.clone()).visible(),
                            "{scene} missing {control:?}"
                        );
                    })
                    .unwrap();
                }
                let suffix = if self.layout.is_some() {
                    format!("-{scale}x")
                } else {
                    String::new()
                };
                self.save(cx, &format!("{scene}-{theme}{suffix}"));
            }
        }
    }

    fn layout_menu(&self, cx: &mut HeadlessAppContext, id: impl Into<ElementId>, name: &str) {
        cx.update_window(self.handle, |_, w, cx| w.right_click(id, cx))
            .unwrap();
        self.frame(cx);
        cx.update_window(self.handle, |_, w, _| {
            assert!(w.find("popup-menu").visible())
        })
        .unwrap();
        self.themes(cx, name);
        self.key(cx, "escape");
    }
}

const TABLE: &str = "observatory_daily_observations_grouped_by_station_and_instrument";
const COLUMN: &str = "observatory_temperature_celsius_after_instrument_calibration";
const SERVER: &str = "https://observatory-archive-for-calibrated-instrument-observations.example.test/regional/measurements";

fn capture(dir: &str, layout: Layout) {
    let sql = format!(
        "CREATE TABLE {TABLE} AS SELECT i AS station, i * 0.25 AS {COLUMN} FROM range(80) s(i)"
    );
    let service = support::start_with(TcpListener::bind("127.0.0.1:0").unwrap(), &sql);
    let (shots, mut cx) = Shots::open(dir, service.url, Store::none(), Some(layout));
    let handle = shots.handle;
    cx.update_window(handle, |_, w, cx| {
        shots.view.update(cx, |app, cx| {
            for n in 2..=15 {
                app.new_tab("", w, cx);
                app.active_tab().clone().update(cx, |tab, cx| {
                    tab.title = SharedString::from(format!(
                        "{n:02} — Calibrated observations by station and instrument.sql"
                    ));
                    cx.notify();
                });
            }
            app.source_picker.update(cx, |picker, _| {
                picker.sources.push(Location::Lake(SERVER.to_owned()));
                picker.sources.extend(
                    (1..=12)
                        .map(|n| Location::Lake(format!("https://station-{n:02}.example.test"))),
                );
            });
        })
    })
    .unwrap();
    shots.split(&mut cx);
    shots.themes(&mut cx, "empty-tabs");
    let picker = cx
        .update_window(handle, |_, w, cx| {
            let mut bar = w.within("queries");
            if bar.try_find("more").is_some_and(|button| button.visible()) {
                bar.click("more", cx);
                true
            } else {
                false
            }
        })
        .unwrap();
    shots.frame(&mut cx);
    shots.themes(&mut cx, "tab-picker");
    if picker {
        shots.key(&mut cx, "escape");
    }

    let resize = |cx: &mut HeadlessAppContext, extra: f32| {
        cx.update_window(handle, |_, w, _| {
            w.resize(size(
                px(layout.width as f32 + extra),
                px(layout.height as f32 + extra),
            ))
        })
        .unwrap();
        cx.simulate_window_scale_factor_change(handle, 1.);
        shots.frame(cx);
    };
    resize(&mut cx, 240.);
    shots.split(&mut cx);
    resize(&mut cx, 0.);
    shots.themes(&mut cx, "resized");
    shots.split(&mut cx);
    shots.run(&mut cx, &format!("SELECT station, {COLUMN}\nFROM {TABLE}"));
    shots.themes(&mut cx, "result");
    shots.layout_menu(&mut cx, ("col-header", 0usize), "header-menu");
    let row = cx
        .update_window(handle, |_, w, _| {
            let grid = w.find("results").bounds();
            (0..80u64)
                .rev()
                .find(|row| {
                    w.try_find(("table-cell", row << 32)).is_some_and(|cell| {
                        cell.visible()
                            && cell.bounds().is_contained_within(&grid)
                            && cell.bounds().bottom() <= grid.bottom() - px(24.)
                    })
                })
                .unwrap()
        })
        .unwrap();
    shots.layout_menu(&mut cx, ("table-cell", row << 32), "cell-menu");
    shots.show_view(&mut cx, ResultView::Summary);
    shots.settle(&mut cx);
    shots.themes(&mut cx, "summary");
    shots.show_view(&mut cx, ResultView::Rows);
    let table = shots
        .tab(&mut cx)
        .read_with(&cx, |tab, _| tab.table.clone());
    cx.update(|cx| table.update(cx, |t, cx| t.set_selected_cell(0, 1, cx)));
    shots.settle(&mut cx);
    shots.themes(&mut cx, "inspector");
    shots.key(&mut cx, "escape");
    shots.key(&mut cx, keys::SEARCH_CATALOG);
    shots.input(&mut cx, "observatory");
    shots.themes(&mut cx, "catalog-search");
    shots.layout_menu(&mut cx, ("catalog", 1usize), "table-menu");
    shots.layout_menu(&mut cx, ("catalog", 2usize), "column-menu");
    shots.key(&mut cx, "escape");
    for (history, name, id) in [
        (true, "history", "history"),
        (false, "saved-queries", "saved-query"),
    ] {
        cx.update(|cx| {
            shots.view.update(cx, |app, cx| {
                if history {
                    app.open_history();
                } else {
                    app.close_history();
                    app.sidebar = Sidebar::SavedQueries;
                }
                cx.notify();
            })
        });
        shots.frame(&mut cx);
        shots.themes(&mut cx, name);
        shots.layout_menu(&mut cx, (id, 0usize), &format!("{name}-menu"));
    }
    shots.key(&mut cx, keys::PALETTE);
    shots.input(&mut cx, "calibrated");
    shots.themes(&mut cx, "palette");
    shots.key(&mut cx, "escape");
    cx.update_window(handle, |_, w, cx| w.click("source", cx))
        .unwrap();
    shots.frame(&mut cx);
    shots.themes(&mut cx, "servers");
    shots.key(&mut cx, "escape");
    shots.type_sql(&mut cx, "SELECT $1, $2, $3, $4, $5, $6, $7, $8");
    shots.themes(&mut cx, "parameters");
    cx.update(|cx| shots.view.update(cx, |app, cx| app.shut_down(cx)));
}
