#[path = "../tests/support/mod.rs"]
mod support;

#[path = "support/mod.rs"]
mod grid;

#[path = "support/catalog_bench.rs"]
mod catalog_bench;

#[path = "support/ask.rs"]
mod ask;

#[path = "support/journeys.rs"]
mod journeys;

#[path = "support/layouts.rs"]
mod layouts;

#[path = "support/recovery.rs"]
mod recovery;

use std::time::Duration;

use gpui_kit::{
    AnyWindowHandle, ElementId, Entity, HeadlessAppContext,
    component::{Theme, ThemeMode, table::ColumnSort},
    test::TestWindowExt as _,
};
use mallard_desktop::{
    app::{MallardWindow, Page, Sidebar},
    workbench::tab::{QueryTab, ResultView, RunState},
};

const BY_CHANNEL: &str = "SELECT channel, count(*) AS invoices, sum(fee_usd) AS fees\nFROM invoices\nGROUP BY ALL\nORDER BY invoices DESC";

const RECENT: &str = "SELECT issued_at, channel, subtotal_cents, tax_cents, status,\n    fee_usd::DECIMAL(8,2) AS fee\nFROM invoices\nWHERE NOT is_paid\nORDER BY issued_at DESC\nLIMIT 500";

const THEMES: [(ThemeMode, &str); 2] = [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")];

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    if dir == "--layouts" {
        return layouts::matrix();
    }
    if dir == "--layout-cell" {
        return layouts::cell();
    }
    if dir == "--catalog-bench" {
        return catalog_bench::run();
    }
    if dir == "--first-run" {
        let dir = std::env::args().nth(2).unwrap_or_else(|| ".".into());
        std::fs::create_dir_all(&dir).unwrap();
        mallard_desktop::sources::keychain::use_memory_for_tests();
        let (stack, _) = support::foundry::start();
        let (mut cx, handle, view) = grid::launch(None, mallard_desktop::app::saved::Store::none());
        let shots = Shots {
            dir,
            handle,
            view,
            layout: None,
        };
        shots.pair(&mut cx, "first-launch", "connect-foundry");
        cx.update_window(handle, |_, w, cx| w.click("connect-foundry", cx))
            .unwrap();
        shots.settle(&mut cx);
        shots.input(&mut cx, &stack);
        shots.key(&mut cx, "enter");
        shots.input(&mut cx, support::foundry::TOKEN);
        shots.key(&mut cx, "enter");
        cx.update_window(handle, |_, w, cx| {
            assert_eq!(shots.view.read(cx).page, Page::Explore);
            w.click("nav-home", cx)
        })
        .unwrap();
        shots.pair(&mut cx, "foundry-only", ("home-tile", 0usize));
        cx.update(|cx| shots.view.update(cx, |e, cx| e.shut_down(cx)));
        return;
    }
    if dir == "--foundry" {
        let dir = std::env::args().nth(2).unwrap_or_else(|| ".".into());
        std::fs::create_dir_all(&dir).unwrap();
        let (mut cx, handle, view) = grid::open(support::start().url);
        let shots = Shots {
            dir,
            handle,
            view,
            layout: None,
        };
        shots.settle(&mut cx);
        shots.foundry(&mut cx);
        cx.update(|cx| shots.view.update(cx, |e, cx| e.shut_down(cx)));
        return;
    }
    if dir == "--readme" {
        let dir = std::env::args().nth(2).unwrap_or_else(|| ".".into());
        std::fs::create_dir_all(&dir).unwrap();
        let service = support::start();
        let (mut cx, handle, view) = grid::open(service.url.clone());
        let shots = Shots {
            dir,
            handle,
            view,
            layout: None,
        };
        shots.settle(&mut cx);
        shots.readme(&mut cx);
        cx.update(|cx| shots.view.update(cx, |e, cx| e.shut_down(cx)));
        return;
    }
    if dir == "--transforms" {
        let dir = std::env::args().nth(2).unwrap_or_else(|| ".".into());
        std::fs::create_dir_all(&dir).unwrap();
        let service = std::env::var("MALLARD_URL").is_err().then(support::start);
        if let Some(service) = &service {
            service.transforms.add_archive();
        }
        let url =
            std::env::var("MALLARD_URL").unwrap_or_else(|_| service.as_ref().unwrap().url.clone());
        let (mut cx, handle, view) = grid::open(url);
        let shots = Shots {
            dir,
            handle,
            view,
            layout: None,
        };
        shots.settle(&mut cx);
        shots.transforms(&mut cx);
        if let Some(service) = &service {
            shots.transform_conflict(&mut cx, &service.transforms);
        }
        cx.update(|cx| shots.view.update(cx, |e, cx| e.shut_down(cx)));
        return;
    }
    std::fs::create_dir_all(&dir).unwrap();
    ask::capture(&dir);
    journeys::capture(&dir, None);
    recovery::capture(&dir, None);
    let url = std::env::var("MALLARD_URL").unwrap_or_else(|_| support::start().url);
    let (mut cx, handle, view) = grid::open(url);
    let shots = Shots {
        dir,
        handle,
        view,
        layout: None,
    };

    shots.type_sql(&mut cx, BY_CHANNEL);
    cx.update(|cx| {
        shots.view.update(cx, |e, cx| {
            e.tree.update(cx, |tree, cx| {
                let ix = (0..)
                    .map_while(|i| tree.entry(i))
                    .position(|entry| entry.item().label == "invoices");
                tree.set_selected_index(ix, cx);
            });
            cx.notify();
        })
    });
    shots.settle(&mut cx);
    shots.save(&mut cx, "01-catalog");

    shots.key(&mut cx, mallard_desktop::app::keys::NEW_QUERY);
    for (theme, name) in THEMES.into_iter().rev() {
        cx.update(|cx| Theme::change(theme, None, cx));
        shots.settle(&mut cx);
        shots.save(&mut cx, &format!("empty-tab-{name}"));
    }
    shots.key(&mut cx, mallard_desktop::app::keys::CLOSE_QUERY);

    shots.type_sql(
        &mut cx,
        "SELECT invoice_id, chanel, getenv('HOME')\nFROM invoices\nWHERE fee_usd > 0.01",
    );
    shots.save(&mut cx, "01b-problems-underlined");
    shots.type_sql(
        &mut cx,
        "SELECT \nFROM invoices g\nJOIN invoice_lines m USING (invoice_id)",
    );
    cx.update_window(shots.handle, |_, window, cx| {
        let tab = shots.view.read(cx).active_tab().clone();
        tab.update(cx, |e, cx| {
            e.editor.update(cx, |s, cx| s.set_selected_range(7..7, cx))
        });
        window.input("g.mo", cx);
    })
    .unwrap();
    shots.settle(&mut cx);
    shots.save(&mut cx, "01c-completion");

    shots.run(&mut cx, BY_CHANNEL);
    shots.save(&mut cx, "02-result");
    let table = shots.tab(&mut cx).read_with(&cx, |e, _| e.table.clone());
    for (theme, name) in THEMES {
        cx.update(|cx| {
            Theme::change(theme, None, cx);
            table.update(cx, |t, cx| {
                t.delegate_mut().running = true;
                cx.notify();
            });
        });
        shots.save(&mut cx, &format!("grid-running-{name}"));
    }
    cx.update(|cx| {
        Theme::change(ThemeMode::Light, None, cx);
        table.update(cx, |t, cx| {
            t.delegate_mut().running = false;
            cx.notify();
        });
    });
    shots.query_files(&mut cx);
    for (theme, name) in THEMES {
        cx.update(|cx| Theme::change(theme, None, cx));
        shots.key(&mut cx, mallard_desktop::app::keys::PALETTE);
        shots.save(&mut cx, &format!("palette-{name}-open"));
        shots.input(&mut cx, "export");
        shots.save(&mut cx, &format!("palette-{name}-filtered"));
        shots.key(&mut cx, "secondary-a");
        shots.input(&mut cx, "print");
        shots.save(&mut cx, &format!("palette-{name}-empty"));
        shots.key(&mut cx, "escape");
    }
    cx.update(|cx| Theme::change(ThemeMode::Light, None, cx));

    shots.sort(&mut cx, 2, ColumnSort::Descending);
    shots.save(&mut cx, "03-sorted");

    shots.run(
        &mut cx,
        "SELECT customer_id, invoice_id, channel,\n    to_json({'channel': channel, 'cents': {'subtotal': subtotal_cents, 'tax': tax_cents}}) AS detail\nFROM invoices\nORDER BY invoice_id",
    );
    for (theme, name) in THEMES {
        cx.update(|cx| Theme::change(theme, None, cx));
        shots.menu(
            &mut cx,
            ("table-cell", 2u64 << 32),
            &format!("menu-cell-{name}"),
        );
        shots.menu(
            &mut cx,
            ("col-header", 2usize),
            &format!("menu-header-{name}"),
        );
    }
    cx.update(|cx| Theme::change(ThemeMode::Light, None, cx));
    let table = shots.tab(&mut cx).read_with(&cx, |e, _| e.table.clone());
    cx.update(|cx| table.update(cx, |t, cx| t.set_selected_cell(2, 3, cx)));
    shots.settle(&mut cx);
    shots.save(&mut cx, "03b-inspector");
    shots.show_view(&mut cx, ResultView::Summary);
    shots.settle(&mut cx);
    shots.save(&mut cx, "03c-summary");
    shots.show_view(&mut cx, ResultView::Rows);

    shots.run(&mut cx, "SELECT invoice_id, chanel FROM invoices");
    shots.save(&mut cx, "04-refused");

    shots.run(&mut cx, "SELECT * FROM invoice_lines, range(30) t(i)");
    shots.save(&mut cx, "05-cut-at-the-limit");
    shots.run(&mut cx, grid::SQL);
    let table = shots
        .tab(&mut cx)
        .read_with(&cx, |tab, _| tab.table.clone());
    for (theme, name) in THEMES {
        cx.update(|cx| {
            Theme::change(theme, None, cx);
            table.update(cx, |t, cx| t.scroll_to_row(grid::ROWS / 2, cx));
        });
        shots.settle(&mut cx);
        table.read_with(&cx, |t, _| {
            let result = t.delegate().result.as_ref().unwrap();
            assert_eq!(result.rows(), grid::ROWS);
            assert_eq!(result.schema.fields().len(), grid::COLUMNS);
            assert!(t.visible_range().rows().contains(&(grid::ROWS / 2)));
        });
        shots.save(&mut cx, &format!("grid-middle-{name}"));
        let selected = shots
            .view
            .read_with(&cx, |app, cx| app.tree.read(cx).selected_index().unwrap());
        shots.menu(
            &mut cx,
            ("catalog", selected),
            &format!("menu-table-{name}"),
        );
        for (kind, query) in [
            ("column", "reason"),
            ("table", "ress"),
            ("empty", "observatory"),
        ] {
            shots.key(&mut cx, mallard_desktop::app::keys::SEARCH_CATALOG);
            shots.input(&mut cx, query);
            shots.save(&mut cx, &format!("catalog-{kind}-{name}"));
            shots.key(&mut cx, "escape");
        }
    }
    cx.update(|cx| Theme::change(ThemeMode::Light, None, cx));

    cx.update_window(shots.handle, |_, window, cx| {
        shots.view.update(cx, |e, cx| {
            e.new_tab(
                "SELECT count(*) AS payments\nFROM finance.finance_payments",
                window,
                cx,
            );
        })
    })
    .unwrap();
    shots.run(
        &mut cx,
        "SELECT count(*) AS payments\nFROM finance.finance_payments",
    );
    cx.update(|cx| {
        shots.view.update(cx, |e, cx| {
            e.open_history();
            cx.notify();
        })
    });
    shots.settle(&mut cx);
    shots.save(&mut cx, "07-second-tab-and-history");
    cx.update(|cx| {
        shots.view.update(cx, |e, cx| {
            e.close_history();
            e.sidebar = Sidebar::SavedQueries;
            cx.notify();
        })
    });
    shots.settle(&mut cx);
    shots.save(&mut cx, "08-saved-queries");

    cx.update(|cx| {
        let picker = shots.view.read(cx).source_picker.clone();
        picker.update(cx, |picker, cx| {
            picker.sources.push(mallard_sources::Location::Lake(
                "http://localhost:8080".into(),
            ));
            picker.open = true;
            cx.notify();
        })
    });
    shots.settle(&mut cx);
    shots.save(&mut cx, "10-source-menu");
    shots.try_to_add(&mut cx, "http://localhost:9");
    shots.save(&mut cx, "10b-server-refused");
    cx.update(|cx| {
        let picker = shots.view.read(cx).source_picker.clone();
        picker.update(cx, |picker, cx| picker.close(cx))
    });

    cx.update(|cx| {
        Theme::change(ThemeMode::Dark, None, cx);
        shots.view.update(cx, |e, cx| {
            e.sidebar = Sidebar::Catalog;
            cx.notify();
        })
    });
    shots.type_sql(
        &mut cx,
        "SELECT invoice_id, chanel, getenv('HOME')\nFROM invoices\nWHERE fee_usd > 0.01",
    );
    shots.save(&mut cx, "09-dark-problems-underlined");
    shots.run(
        &mut cx,
        "SELECT customer_id, invoice_id, channel,\n    to_json({'channel': channel, 'cents': {'subtotal': subtotal_cents, 'tax': tax_cents}}) AS detail\nFROM invoices\nORDER BY invoice_id",
    );
    let table = shots.tab(&mut cx).read_with(&cx, |e, _| e.table.clone());
    cx.update(|cx| table.update(cx, |t, cx| t.set_selected_cell(2, 3, cx)));
    shots.settle(&mut cx);
    shots.save(&mut cx, "09b-dark-inspector");
    shots.show_view(&mut cx, ResultView::Summary);
    shots.settle(&mut cx);
    shots.save(&mut cx, "09c-dark-summary");
    cx.update(|cx| {
        let picker = shots.view.read(cx).source_picker.clone();
        picker.update(cx, |picker, cx| {
            picker.open = true;
            cx.notify();
        })
    });
    shots.settle(&mut cx);
    shots.save(&mut cx, "11-dark-source-menu");
    shots.try_to_add(&mut cx, "http://localhost:9");
    shots.save(&mut cx, "11b-dark-server-refused");
    cx.update(|cx| {
        let picker = shots.view.read(cx).source_picker.clone();
        picker.update(cx, |picker, cx| picker.close(cx))
    });
    shots.duckdb_file(&mut cx);
    shots.foundry(&mut cx);
    cx.update(|cx| shots.view.update(cx, |e, cx| e.shut_down(cx)));
}

const SHOP: &str = "
CREATE TABLE orders AS
SELECT i AS order_id,
    ['North', 'South', 'East', 'West'][i % 4 + 1] AS region,
    DATE '2026-11-01' + (i % 30)::INTEGER AS ordered_on,
    round(12.5 + (i * 37) % 400 + (i % 7) * 0.25, 2)::DECIMAL(10, 2) AS total
FROM range(1, 2401) t(i);
CREATE VIEW daily AS SELECT ordered_on, count(*) AS orders FROM orders GROUP BY ALL;
";

struct Shots {
    dir: String,
    layout: Option<layouts::Layout>,
    handle: AnyWindowHandle,
    view: Entity<MallardWindow>,
}

impl Shots {
    fn pair(&self, cx: &mut HeadlessAppContext, name: &str, control: impl Into<ElementId>) {
        self.settle(cx);
        self.capture_themes(cx, name, Some(control.into()));
    }

    fn hovered(&self, cx: &mut HeadlessAppContext, name: &str, target: impl Into<ElementId>) {
        let target = target.into();
        for (mode, theme) in THEMES {
            cx.update(|cx| Theme::change(mode, None, cx));
            cx.update_window(self.handle, |_, w, cx| w.hover(target.clone(), cx))
                .unwrap();
            cx.run_until_parked();
            cx.advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
            cx.update_window(self.handle, |_, w, cx| w.render_frame(cx))
                .unwrap();
            self.save(cx, &format!("{name}-{theme}"));
        }
    }

    fn tab(&self, cx: &mut HeadlessAppContext) -> Entity<QueryTab> {
        self.view.read_with(cx, |e, _| e.active_tab().clone())
    }

    fn settle(&self, cx: &mut HeadlessAppContext) {
        for _ in 0..40 {
            cx.advance_clock(Duration::from_millis(100));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(25));
            if !self.tab(cx).read_with(cx, |e, _| e.is_running()) {
                cx.run_until_parked();
            }
        }
        cx.update_window(self.handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    fn save(&self, cx: &mut HeadlessAppContext, name: &str) {
        let image = cx
            .capture_screenshot(self.handle)
            .expect("offscreen renderer");
        image.save(format!("{}/{name}.png", self.dir)).unwrap();
        let status = self.tab(cx).read_with(cx, |e, _| match &e.run_state {
            RunState::Done {
                rows,
                took,
                truncated,
                ..
            } => format!("{rows} rows in {took:.0?}, truncated {truncated}"),
            RunState::Failed(why) => format!("failed: {why}"),
            RunState::Running { .. } => "still running".into(),
            _ => "".into(),
        });
        println!("{name}: {status}");
    }

    fn duckdb_file(&self, cx: &mut HeadlessAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shop.duckdb");
        duckdb::Connection::open(&path)
            .unwrap()
            .execute_batch(SHOP)
            .unwrap();
        cx.update(|cx| {
            let picker = self.view.read(cx).source_picker.clone();
            picker.update(cx, |picker, cx| picker.open_file(path.clone(), cx))
        });
        self.settle(cx);
        self.run(
            cx,
            "SELECT region, count(*) AS orders, sum(total) AS revenue\nFROM orders\nGROUP BY ALL\nORDER BY revenue DESC",
        );
        self.show_view(cx, ResultView::Rows);
        for (theme, name) in THEMES {
            cx.update(|cx| Theme::change(theme, None, cx));
            self.settle(cx);
            self.save(cx, &format!("12-duckdb-file-{name}"));
            cx.update(|cx| {
                let picker = self.view.read(cx).source_picker.clone();
                picker.update(cx, |picker, cx| {
                    picker.open = true;
                    cx.notify();
                })
            });
            self.settle(cx);
            self.save(cx, &format!("13-source-menu-{name}"));
            cx.update(|cx| {
                let picker = self.view.read(cx).source_picker.clone();
                picker.update(cx, |picker, cx| picker.close(cx))
            });
        }
    }

    fn expand(&self, cx: &mut HeadlessAppContext, label: &str) {
        cx.update(|cx| {
            self.view.update(cx, |e, cx| {
                e.tree.update(cx, |tree, cx| {
                    let ix = (0..)
                        .map_while(|i| tree.entry(i))
                        .position(|entry| entry.item().label == label)
                        .unwrap_or_else(|| panic!("Missing catalog entry {label}"));
                    tree.set_selected_index(Some(ix), cx);
                });
            })
        });
        cx.update_window(self.handle, |_, window, cx| {
            let tree = self.view.read(cx).tree.clone();
            tree.update(cx, |tree, cx| tree.focus(window, cx));
            window.press("right", cx);
        })
        .unwrap();
        for _ in 0..200 {
            cx.run_until_parked();
            let loading = self.view.read_with(cx, |app, cx| {
                let tree = app.tree.read(cx);
                (0..)
                    .map_while(|i| tree.entry(i))
                    .any(|entry| entry.item().label == "Loading…")
            });
            if !loading {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        panic!("Catalog did not finish loading {label}");
    }

    fn readme(&self, cx: &mut HeadlessAppContext) {
        let show = |page: Page, cx: &mut HeadlessAppContext| {
            cx.update_window(self.handle, |_, window, cx| {
                self.view.update(cx, |e, cx| e.show_page(page, window, cx))
            })
            .unwrap();
            self.settle(cx);
        };
        let both = |name: &str, cx: &mut HeadlessAppContext| {
            for (theme, mode) in THEMES {
                cx.update(|cx| Theme::change(theme, None, cx));
                self.settle(cx);
                self.save(cx, &format!("{name}-{mode}"));
            }
        };
        show(Page::Explore, cx);
        self.run(cx, RECENT);
        cx.update(|cx| {
            self.view.update(cx, |e, cx| {
                e.tree.update(cx, |tree, cx| {
                    let ix = (0..)
                        .map_while(|i| tree.entry(i))
                        .position(|entry| entry.item().label == "invoices");
                    tree.set_selected_index(ix, cx);
                });
                cx.notify();
            })
        });
        both("explore", cx);
        show(Page::Transforms, cx);
        let transforms = self.view.read_with(cx, |e, _| e.transforms.clone());
        cx.update(|cx| transforms.update(cx, |t, cx| t.select_project("shop", cx)));
        self.settle(cx);
        both("transforms", cx);
    }

    fn transforms(&self, cx: &mut HeadlessAppContext) {
        let transforms = self.view.read_with(cx, |e, _| e.transforms.clone());
        cx.update_window(self.handle, |_, window, cx| {
            self.view
                .update(cx, |e, cx| e.show_page(Page::Transforms, window, cx))
        })
        .unwrap();
        self.settle(cx);
        let both = |name: &str, cx: &mut HeadlessAppContext| {
            for (theme, mode) in THEMES {
                cx.update(|cx| Theme::change(theme, None, cx));
                self.settle(cx);
                self.save(cx, &format!("transforms-{name}-{mode}"));
            }
        };
        let open = |project: &str, cx: &mut HeadlessAppContext| {
            cx.update(|cx| transforms.update(cx, |t, cx| t.select_project(project, cx)));
            self.settle(cx);
        };
        let select = |table: &str, cx: &mut HeadlessAppContext| {
            cx.update_window(self.handle, |_, window, cx| {
                transforms.update(cx, |t, cx| t.select(table, window, cx))
            })
            .unwrap();
            self.settle(cx);
        };
        if std::env::var("MALLARD_URL").is_err() {
            open("support", cx);
            both("outputs", cx);
            cx.update_window(self.handle, |_, w, cx| {
                w.click(("select-output", 0usize), cx)
            })
            .unwrap();
            both("table", cx);
        }
        let project = std::env::var("SHOTS_SMALL").unwrap_or_else(|_| "shop".into());
        open(&project, cx);
        both("small", cx);
        cx.update(|cx| transforms.update(cx, |t, cx| t.zoom_by(1.6, None, cx)));
        both("small-zoomed", cx);
        let large = std::env::var("SHOTS_LARGE").unwrap_or_else(|_| "events".into());
        open(&large, cx);
        both("large", cx);
        cx.update(|cx| transforms.update(cx, |t, cx| t.zoom_by(0.45, None, cx)));
        self.settle(cx);
        if let Ok(target) = std::env::var("SHOTS_HOVER") {
            let ix: usize = target.parse().unwrap();
            self.hovered(cx, "transforms-large-far", ("transform-node", ix));
        } else {
            both("large-far", cx);
        }
        if let Ok(table) = std::env::var("SHOTS_PREVIEW") {
            cx.update(|cx| transforms.update(cx, |t, cx| t.fit(cx)));
            select(&table, cx);
            both("preview", cx);
        }
        let failing = std::env::var("SHOTS_FAILING").unwrap_or_else(|_| "events.clean".into());
        select(&failing, cx);
        both("failing", cx);
        if std::env::var("MALLARD_URL").is_err() {
            cx.update_window(self.handle, |_, w, cx| {
                w.within("transform-tabs").click(2usize, cx)
            })
            .unwrap();
            self.settle(cx);
            cx.update_window(self.handle, |_, w, cx| w.click(("check-sql", 0usize), cx))
                .unwrap();
            both("checks", cx);
        }
        if let Ok(table) = std::env::var("SHOTS_BLOCKED") {
            select(&table, cx);
            both("blocked", cx);
        }
        if let Ok(table) = std::env::var("SHOTS_RUN") {
            select(&table, cx);
            cx.update_window(self.handle, |_, w, cx| w.click("run-transform", cx))
                .unwrap();
            both("running", cx);
            cx.update_window(self.handle, |_, w, cx| {
                w.within("transform-schedule").click(1usize, cx)
            })
            .unwrap();
            both("every", cx);
        }
        if let Ok(table) = std::env::var("SHOTS_CHECK") {
            select(&table, cx);
            cx.update_window(self.handle, |_, w, cx| {
                w.within("transform-tabs").click(2usize, cx)
            })
            .unwrap();
            self.settle(cx);
            cx.update_window(self.handle, |_, w, cx| {
                w.within(("check-severity", 0usize)).click(1usize, cx)
            })
            .unwrap();
            both("warn", cx);
            cx.update_window(self.handle, |_, w, cx| w.click("open-in-explore", cx))
                .unwrap();
            both("explore", cx);
            cx.update_window(self.handle, |_, window, cx| {
                self.view
                    .update(cx, |e, cx| e.show_page(Page::Home, window, cx))
            })
            .unwrap();
            both("home", cx);
        }
    }

    fn transform_conflict(&self, cx: &mut HeadlessAppContext, fake: &support::transforms::Fake) {
        let click = |id: &'static str, cx: &mut HeadlessAppContext| {
            cx.update_window(self.handle, |_, w, cx| w.click(id, cx))
                .unwrap();
            self.settle(cx);
        };
        let transforms = self.view.read_with(cx, |e, _| e.transforms.clone());
        cx.update_window(self.handle, |_, window, cx| {
            transforms.update(cx, |t, cx| t.select("shop.orders", window, cx))
        })
        .unwrap();
        self.settle(cx);
        cx.update_window(self.handle, |_, w, cx| {
            w.within("transform-tabs").click(1usize, cx)
        })
        .unwrap();
        self.settle(cx);
        click("edit-sql", cx);
        self.input(cx, " -- mine");
        fake.bump(support::transforms::ORDERS);
        click("save-sql", cx);
        self.pair(cx, "transforms-conflict", "transform-problem");
        click("reload-transform", cx);
        self.pair(cx, "transforms-conflict-reloaded", "transform-notice");
        click("save-sql", cx);
        assert!(fake.sql(support::transforms::ORDERS).contains("-- mine"));
        fake.hide_runs();
        cx.update(|cx| transforms.update(cx, |t, cx| t.close(cx)));
        cx.update(|cx| transforms.update(cx, |t, cx| t.load(cx)));
        self.settle(cx);
        cx.update_window(self.handle, |_, window, cx| {
            transforms.update(cx, |t, cx| t.select("shop.orders", window, cx))
        })
        .unwrap();
        self.settle(cx);
        cx.update_window(self.handle, |_, w, cx| {
            w.within("transform-tabs").click(3usize, cx)
        })
        .unwrap();
        self.pair(cx, "transforms-runs-hidden", "runs-hidden");
    }

    fn foundry(&self, cx: &mut HeadlessAppContext) {
        mallard_desktop::sources::keychain::use_memory_for_tests();
        let (stack, _) = support::foundry::start();
        cx.update_window(self.handle, |_, window, cx| {
            self.view.update(cx, |app, cx| app.new_tab("", window, cx));
            let picker = self.view.read(cx).source_picker.clone();
            picker.update(cx, |picker, cx| picker.connect_foundry(None, window, cx));
            let form = picker.read(cx).connecting.as_ref().unwrap();
            let (url, token) = (form.url.clone(), form.token.clone());
            url.update(cx, |input, cx| {
                input.set_value("https://stack.example.com", window, cx)
            });
            token.update(cx, |input, cx| {
                input.set_value(support::foundry::TOKEN, window, cx)
            });
        })
        .unwrap();
        for (theme, name) in THEMES {
            cx.update(|cx| Theme::change(theme, None, cx));
            self.settle(cx);
            self.save(cx, &format!("14-connect-foundry-{name}"));
        }
        cx.update_window(self.handle, |_, window, cx| {
            let picker = self.view.read(cx).source_picker.clone();
            let url = picker.read(cx).connecting.as_ref().unwrap().url.clone();
            url.update(cx, |input, cx| input.set_value(&stack, window, cx));
            picker.update(cx, |picker, cx| picker.save_foundry(window, cx));
        })
        .unwrap();
        self.settle(cx);
        for label in [
            "Datasets",
            "Demo",
            "Shop",
            "Load more",
            "raw",
            "returns",
            "Ontology",
            "Commerce",
            "Customer",
            "orders",
        ] {
            self.expand(cx, label);
        }
        cx.update_window(self.handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("Preview", cx);
        })
        .unwrap();
        self.settle(cx);
        self.show_view(cx, ResultView::Rows);
        for (theme, name) in THEMES {
            cx.update(|cx| Theme::change(theme, None, cx));
            self.settle(cx);
            self.save(cx, &format!("15-foundry-tab-{name}"));
            cx.update(|cx| {
                let picker = self.view.read(cx).source_picker.clone();
                picker.update(cx, |picker, cx| {
                    picker.open = true;
                    cx.notify();
                })
            });
            self.settle(cx);
            self.save(cx, &format!("16-source-menu-foundry-{name}"));
            cx.update(|cx| {
                let picker = self.view.read(cx).source_picker.clone();
                picker.update(cx, |picker, cx| picker.close(cx))
            });
        }
    }

    fn query_files(&self, cx: &mut HeadlessAppContext) {
        use mallard_desktop::app::keys;

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("invoices-by-channel.sql");
        self.key(cx, keys::NEW_QUERY);
        self.run(cx, BY_CHANNEL);
        cx.update_window(self.handle, |_, window, cx| {
            self.view.update(cx, |app, cx| {
                app.save_query_to(&app.active_tab().clone(), &file, window, cx);
            });
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), BY_CHANNEL);
        self.pair(cx, "query-saved", "new-query");
        self.key(cx, "secondary-a");
        self.input(
            cx,
            &format!("-- Compare invoice counts and fees by channel.\n{BY_CHANNEL}"),
        );
        self.pair(cx, "query-edited", ("unsaved", 1usize));
        self.key(cx, keys::RENAME_QUERY);
        self.input(cx, "channel-fees.sql");
        self.pair(cx, "query-rename", "tab-rename");
        self.key(cx, "escape");
        cx.update_window(self.handle, |_, window, cx| {
            window.within("queries").right_click(1usize, cx);
        })
        .unwrap();
        self.pair(cx, "query-menu", "popup-menu");
        self.key(cx, "escape");
        self.key(cx, keys::CLOSE_QUERY);
    }

    fn show_view(&self, cx: &mut HeadlessAppContext, view: ResultView) {
        let tab = self.tab(cx);
        cx.update_window(self.handle, |_, window, cx| {
            tab.update(cx, |tab, cx| tab.show_view(view, window, cx))
        })
        .unwrap();
    }

    fn menu(&self, cx: &mut HeadlessAppContext, id: impl Into<ElementId>, name: &str) {
        cx.update_window(self.handle, |_, w, cx| {
            w.render_frame(cx);
            w.right_click(id, cx);
        })
        .unwrap();
        self.settle(cx);
        cx.update_window(self.handle, |_, w, _| {
            w.find("popup-menu");
        })
        .unwrap();
        self.save(cx, name);
        self.key(cx, "escape");
    }

    fn key(&self, cx: &mut HeadlessAppContext, key: &str) {
        cx.update_window(self.handle, |_, window, cx| window.press(key, cx))
            .unwrap();
        self.settle(cx);
    }

    fn input(&self, cx: &mut HeadlessAppContext, text: &str) {
        cx.update_window(self.handle, |_, window, cx| window.input(text, cx))
            .unwrap();
        self.settle(cx);
    }

    fn run(&self, cx: &mut HeadlessAppContext, sql: &str) {
        let sql = sql.to_owned();
        let tab = self.tab(cx);
        cx.update_window(self.handle, |_, window, cx| {
            tab.update(cx, |e, cx| {
                e.editor
                    .update(cx, |state, cx| state.set_value(sql, window, cx));
                e.schedule_check(Duration::ZERO, cx);
                e.run(cx);
            });
        })
        .unwrap();
        self.settle(cx);
    }

    fn type_sql(&self, cx: &mut HeadlessAppContext, sql: &str) {
        let sql = sql.to_owned();
        let tab = self.tab(cx);
        cx.update_window(self.handle, |_, window, cx| {
            tab.update(cx, |e, cx| {
                e.editor.update(cx, |state, cx| {
                    state.set_value(sql, window, cx);
                    state.focus(window, cx);
                });
                e.schedule_check(Duration::ZERO, cx);
            });
        })
        .unwrap();
        self.settle(cx);
    }

    fn try_to_add(&self, cx: &mut HeadlessAppContext, url: &str) {
        let url = url.to_owned();
        cx.update_window(self.handle, |_, window, cx| {
            let picker = self.view.read(cx).source_picker.clone();
            picker.update(cx, |picker, cx| {
                picker.start_adding(window, cx);
                let input = picker.adding.as_ref().unwrap().input.clone();
                input.update(cx, |input, cx| input.set_value(url, window, cx));
                picker.add_server(window, cx);
            })
        })
        .unwrap();
        self.settle(cx);
    }

    fn sort(&self, cx: &mut HeadlessAppContext, col: usize, sort: ColumnSort) {
        let table = self.tab(cx).read_with(cx, |e, _| e.table.clone());
        cx.update_window(self.handle, |_, window, cx| {
            table.update(cx, |table, cx| {
                use gpui_kit::component::table::TableDelegate as _;
                table.delegate_mut().perform_sort(col, sort, window, cx);
            });
        })
        .unwrap();
        self.settle(cx);
    }
}
