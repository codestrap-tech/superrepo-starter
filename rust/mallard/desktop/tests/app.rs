#[path = "app/agent_registry.rs"]
mod agent_registry;
#[path = "app/ask.rs"]
mod ask;
#[path = "app/bill.rs"]
mod bill;
#[path = "app/errors_and_flows.rs"]
mod errors_and_flows;
#[path = "app/home.rs"]
mod home;
#[path = "app/item_menu.rs"]
mod item_menu;
#[path = "app/journeys.rs"]
mod journeys;
#[path = "app/keyboard_lists.rs"]
mod keyboard_lists;
#[path = "app/layouts.rs"]
mod layouts;
#[cfg(target_os = "macos")]
#[path = "app/menus.rs"]
mod menus;
#[path = "app/sources.rs"]
mod sources;
mod support;
#[path = "app/transforms.rs"]
mod transforms;

use gpui_kit::{
    AppContext as _, Bounds, Entity, Focusable as _, TestAppContext, WindowBounds, WindowHandle,
    base::Root, component::table::ColumnSort, px, size, test::TestWindowExt as _,
};
use mallard_desktop::{
    app::keys,
    app::saved::{RanOutcome, Store},
    app::{ASK_BILL, CatalogState, MallardWindow, NOTEBOOK, Page, Sidebar},
    workbench::check::{Outcome, Span},
    workbench::local::Export,
    workbench::tab::{QueryTab, ResultView, RunState, Tone},
};

use mallard_sources::Location;

type Opened = (WindowHandle<Root>, Entity<MallardWindow>, Entity<QueryTab>);

fn open(cx: &mut TestAppContext) -> Opened {
    open_with(Store::none(), cx)
}

fn open_with(store: Store, cx: &mut TestAppContext) -> Opened {
    open_at(support::start().url, store, cx)
}

fn open_at(url: String, store: Store, cx: &mut TestAppContext) -> Opened {
    launch(Some(url), store, cx)
}

fn launch(url: Option<String>, store: Store, cx: &mut TestAppContext) -> Opened {
    let (window, view) = start(url, store, cx);
    explore(window, &view, cx);
    wait_for_catalog(&view, cx);
    let tab = cx.update(|cx| view.read(cx).active_tab().clone());
    (window, view, tab)
}

fn start(
    url: Option<String>,
    store: Store,
    cx: &mut TestAppContext,
) -> (WindowHandle<Root>, Entity<MallardWindow>) {
    start_with_default(url, "http://127.0.0.1:1", store, cx)
}

fn start_with_default(
    url: Option<String>,
    default_url: &str,
    store: Store,
    cx: &mut TestAppContext,
) -> (WindowHandle<Root>, Entity<MallardWindow>) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        mallard_desktop::app::init(cx);
    });
    let (window, view) = cx.update(|cx| {
        gpui_kit::open_window(
            mallard_desktop::app::window_options(WindowBounds::Windowed(Bounds {
                origin: Default::default(),
                size: size(px(1280.), px(820.)),
            })),
            cx,
            |window, cx| cx.new(|cx| MallardWindow::open(url, default_url, store, window, cx)),
        )
        .unwrap()
    });
    (window.downcast::<Root>().unwrap(), view)
}

fn explore(window: WindowHandle<Root>, view: &Entity<MallardWindow>, cx: &mut TestAppContext) {
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |this, cx| this.show_page(Page::Explore, window, cx))
    })
    .unwrap();
}

#[track_caller]
fn settle(cx: &mut TestAppContext, mut ready: impl FnMut(&mut TestAppContext) -> bool) {
    let start = std::time::Instant::now();
    loop {
        cx.run_until_parked();
        if ready(cx) {
            return;
        }
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "app did not settle"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn wait_for_catalog(view: &Entity<MallardWindow>, cx: &mut TestAppContext) {
    settle(cx, |cx| {
        cx.update(|cx| !matches!(view.read(cx).catalog, CatalogState::Loading))
    });
}

fn loaded(view: &Entity<MallardWindow>, cx: &mut TestAppContext) -> Vec<String> {
    cx.update(|cx| {
        let Some(graph) = view.read(cx).transforms.read(cx).graph() else {
            return Vec::new();
        };
        graph
            .transforms
            .iter()
            .filter(|t| t.source.is_some() && t.last_success_at.is_some())
            .flat_map(|t| t.outputs.clone())
            .collect()
    })
}

fn wait_for_query(tab: &Entity<QueryTab>, cx: &mut TestAppContext) {
    settle(cx, |cx| !cx.update(|cx| tab.read(cx).is_running()));
}

fn wait_for_active_query(view: &Entity<MallardWindow>, cx: &mut TestAppContext) {
    settle(cx, |cx| {
        cx.update(|cx| !view.read(cx).active_tab().read(cx).is_running())
    });
}

fn run(sql: &str, window: WindowHandle<Root>, tab: &Entity<QueryTab>, cx: &mut TestAppContext) {
    cx.update_window(window.into(), |_, window, cx| {
        tab.update(cx, |this, cx| {
            this.editor.update(cx, |editor, cx| {
                editor.set_value(sql.to_owned(), window, cx)
            });
            this.run(cx);
        })
    })
    .unwrap();
}

fn run_to_completion(
    sql: &str,
    window: WindowHandle<Root>,
    tab: &Entity<QueryTab>,
    cx: &mut TestAppContext,
) {
    run(sql, window, tab, cx);
    wait_for_query(tab, cx);
}

fn cells(tab: &Entity<QueryTab>, cx: &mut TestAppContext) -> (Vec<String>, Vec<Vec<String>>) {
    cx.update(|cx| {
        if let RunState::Failed(why) = &tab.read(cx).run_state {
            eprintln!("the run failed: {why}");
        }
    });
    cx.update(|cx| tab.read(cx).table.read(cx).dump(cx))
}

fn click(window: WindowHandle<Root>, id: impl Into<gpui_kit::ElementId>, cx: &mut TestAppContext) {
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(id, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn key(window: WindowHandle<Root>, key: &str, cx: &mut TestAppContext) {
    cx.update_window(window.into(), |_, window, cx| window.press(key, cx))
        .unwrap();
    cx.run_until_parked();
}

fn type_text(window: WindowHandle<Root>, text: &str, cx: &mut TestAppContext) {
    cx.update_window(window.into(), |_, window, cx| window.input(text, cx))
        .unwrap();
    cx.run_until_parked();
}

fn command(window: WindowHandle<Root>, query: &str, cx: &mut TestAppContext) {
    key(window, keys::PALETTE, cx);
    type_text(window, query, cx);
    key(window, "enter", cx);
}

#[gpui_kit::test]
fn a_zero_row_result_replaces_the_fresh_tab_mark(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    let mark_visible = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window
                .within("results")
                .try_find("bottoms-up")
                .is_some_and(|mark| mark.visible())
        })
        .unwrap()
    };
    assert!(mark_visible(cx));
    run_to_completion("SELECT 1 WHERE false", window, &tab, cx);
    cx.update(|cx| {
        assert!(matches!(
            tab.read(cx).run_state,
            RunState::Done { rows: 0, .. }
        ))
    });
    assert!(!mark_visible(cx));
}

#[track_caller]
fn assert_dot(window: WindowHandle<Root>, tab: usize, visible: bool, cx: &mut TestAppContext) {
    let dot = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find(("unsaved", tab))
                .is_some_and(|dot| dot.visible())
        })
        .unwrap();
    assert_eq!(dot, visible, "unsaved dot on tab {tab}");
}

fn mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn new_file_mode(dir: &std::path::Path) -> u32 {
    let probe = dir.join("probe");
    std::fs::write(&probe, "").unwrap();
    let mode = mode(&probe);
    std::fs::remove_file(probe).unwrap();
    mode
}

#[gpui_kit::test]
fn query_files_save_as_reopen_and_restore_without_losing_edits(cx: &mut TestAppContext) {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let store = Store::at(root.join("state.json"));
    let first = root.join("counts.sql");
    let copy = root.join("totals.sql");
    let other = root.join("other.SQL");
    fs::write(&other, "SELECT 10").unwrap();
    let (window, view, _) = open_with(store.clone(), cx);
    assert_dot(window, 0, false, cx);
    key(window, keys::NEW_QUERY, cx);
    assert_dot(window, 1, false, cx);
    type_text(window, "SELECT 1", cx);
    assert_dot(window, 1, false, cx);

    key(window, keys::SAVE_QUERY, cx);
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|_| Some(root.join("counts")));
    cx.run_until_parked();
    assert_eq!(fs::read_to_string(&first).unwrap(), "SELECT 1");
    assert_eq!(mode(&first), new_file_mode(&root));
    assert_dot(window, 1, false, cx);
    key(window, "backspace", cx);
    assert_dot(window, 1, true, cx);
    key(window, "secondary-z", cx);
    cx.update(|cx| assert_eq!(view.read(cx).active_tab().read(cx).sql(cx), "SELECT 1"));
    assert_dot(window, 1, false, cx);
    type_text(window, "3", cx);
    key(window, keys::SAVE_QUERY, cx);
    assert!(!cx.did_prompt_for_new_path());
    assert_eq!(fs::read_to_string(&first).unwrap(), "SELECT 13");

    type_text(window, "4", cx);
    key(window, keys::SAVE_QUERY_AS, cx);
    cx.simulate_new_path_selection(|_| Some(copy.clone()));
    cx.run_until_parked();
    assert_dot(window, 1, false, cx);
    assert_eq!(fs::read_to_string(&first).unwrap(), "SELECT 13");
    assert_eq!(fs::read_to_string(&copy).unwrap(), "SELECT 134");
    type_text(window, "5", cx);

    key(window, keys::SAVE_QUERY_AS, cx);
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    assert_dot(window, 1, true, cx);

    key(window, keys::OPEN_QUERY, cx);
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && options.multiple && !options.directories);
        Some(vec![
            first.clone(),
            other.clone(),
            root.join("./totals.sql"),
        ])
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let app = view.read(cx);
        let titles: Vec<_> = app
            .tabs
            .iter()
            .map(|tab| tab.read(cx).title.as_ref())
            .collect();
        assert_eq!(titles, ["Query 1", "totals.sql", "counts.sql", "other.SQL"]);
        assert_eq!(app.active, 1);
        assert_eq!(app.active_tab().read(cx).sql(cx), "SELECT 1345");
    });
    assert_dot(window, 1, true, cx);
    assert_dot(window, 2, false, cx);
    assert!(gpui_kit::VisualTestContext::from_window(window.into(), cx).simulate_close());
    assert_eq!(
        store.restore().0.tabs[1].path.as_deref(),
        Some(copy.as_path())
    );
    let (window, _, tab) = open_with(store, cx);
    assert_dot(window, 0, false, cx);
    assert_dot(window, 1, true, cx);
    cx.update(|cx| assert_eq!(tab.read(cx).sql(cx), "SELECT 1345"));
    key(window, keys::SAVE_QUERY, cx);
    assert_dot(window, 1, false, cx);
    assert_eq!(fs::read_to_string(copy).unwrap(), "SELECT 1345");
    key(window, keys::SAVE_QUERY_AS, cx);
    cx.simulate_new_path_selection(|_| Some(first.clone()));
    cx.run_until_parked();
    assert_eq!(fs::read_to_string(first).unwrap(), "SELECT 13");
    cx.update(|cx| assert_eq!(tab.read(cx).title, "totals.sql"));
}

#[gpui_kit::test]
fn query_file_rename_refuses_a_taken_name_and_preserves_unsaved_sql(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("draft.sql");
    let taken = dir.path().join("taken.sql");
    let renamed = dir.path().join("daily.sql");
    fs::write(&from, "SELECT 1").unwrap();
    fs::write(&taken, "SELECT 2").unwrap();
    let (window, _, _) = open(cx);
    command(window, "Open SQL files", cx);
    cx.simulate_path_prompt_response(|_| Some(vec![from.clone()]));
    cx.run_until_parked();
    key(window, "secondary-a", cx);
    type_text(window, "SELECT 3", cx);

    key(window, keys::RENAME_QUERY, cx);
    type_text(window, "unused", cx);
    key(window, "escape", cx);
    assert!(from.exists());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("tab-rename").is_none());
        window.within("queries").double_click(1usize, cx);
    })
    .unwrap();
    cx.run_until_parked();
    type_text(window, "taken.sql", cx);
    key(window, "enter", cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("tab-rename").visible());
        assert_eq!(window.notifications(cx).len(), 1);
    })
    .unwrap();
    assert_eq!(fs::read_to_string(&from).unwrap(), "SELECT 1");
    assert_eq!(fs::read_to_string(taken).unwrap(), "SELECT 2");
    key(window, "secondary-a", cx);
    type_text(window, "daily", cx);
    key(window, "enter", cx);
    assert!(!from.exists());
    assert_eq!(fs::read_to_string(&renamed).unwrap(), "SELECT 1");
    assert_dot(window, 1, true, cx);
    key(window, keys::SAVE_QUERY, cx);
    assert_eq!(fs::read_to_string(renamed).unwrap(), "SELECT 3");
    assert_dot(window, 1, false, cx);
}

#[gpui_kit::test]
fn query_tab_menu_targets_the_clicked_tab_and_displays_its_shortcuts(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("original.sql");
    let (window, view, first) = open(cx);
    key(window, keys::SAVE_QUERY, cx);
    cx.simulate_new_path_selection(|_| Some(file.clone()));
    cx.run_until_parked();
    key(window, keys::NEW_QUERY, cx);
    let menu = |cx: &mut TestAppContext, ix: usize| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.within("queries").right_click(ix, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    menu(cx, 0);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        for (ix, (label, shortcut)) in [
            ("Rename", keys::RENAME_QUERY),
            ("Save", keys::SAVE_QUERY),
            ("Save as…", keys::SAVE_QUERY_AS),
            ("Duplicate", keys::DUPLICATE_QUERY),
            ("Close", keys::CLOSE_QUERY),
            ("Close others", keys::CLOSE_OTHERS),
        ]
        .into_iter()
        .enumerate()
        {
            let row = window.within("popup-menu").find(ix);
            assert_eq!(row.label(), Some(label));
            assert!(
                texts.iter().any(|t| {
                    t.visible()
                        && t.text() == keys::label(shortcut)
                        && row.bounds().contains(&t.bounds().center())
                }),
                "missing shortcut on {label}"
            );
        }
        window.within("popup-menu").click(3usize, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let app = view.read(cx);
        assert_eq!(app.tabs.len(), 3);
        assert_ne!(app.active_tab(), &first);
        assert_eq!(app.active_tab().read(cx).sql(cx), first.read(cx).sql(cx));
        assert!(app.saved(cx).tabs[app.active].path.is_none());
    });
    command(window, "Rename tab", cx);
    type_text(window, "Notes", cx);
    key(window, "enter", cx);
    cx.update(|cx| assert_eq!(view.read(cx).active_tab().read(cx).title, "Notes"));
    menu(cx, 0);
    key(window, keys::CLOSE_OTHERS, cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
        let app = view.read(cx);
        assert_eq!(app.tabs.as_slice(), std::slice::from_ref(&first));
        assert_eq!(first.read(cx).title, "original.sql");
    })
    .unwrap();
    menu(cx, 0);
    cx.update_window(window.into(), |_, window, _| {
        assert_eq!(
            window.within("popup-menu").find(5usize).disabled(),
            Some(true)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_title_bar_shows_the_palette_shortcut_and_opens_it(cx: &mut TestAppContext) {
    use gpui_kit::component::{Theme, ThemeMode};

    let (window, _, _) = open(cx);
    let shortcut = keys::label(keys::PALETTE);
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        cx.update_window(window.into(), |_, window, cx| {
            Theme::change(mode, Some(window), cx);
            window.render_frame(cx);
            let button = window.find("command-palette");
            assert!(
                gpui_kit::base::test_support::texts(window)
                    .iter()
                    .any(|text| {
                        text.visible()
                            && text.text() == shortcut
                            && text.path().starts_with(button.path())
                            && button.bounds().contains(&text.bounds().center())
                    }),
                "the palette button should paint its shortcut"
            );
            window.click("command-palette", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("command").visible());
        })
        .unwrap();
        key(window, "escape", cx);
    }
}

#[gpui_kit::test]
fn palette_filters_navigates_and_restores_the_original_focus(cx: &mut TestAppContext) {
    let (window, view, tab) = open(cx);
    let editor = cx.update(|cx| tab.read(cx).editor.clone());
    key(window, keys::PALETTE, cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("command").visible());
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.visible() && text.text() == keys::label(keys::RUN))
        );
    })
    .unwrap();
    type_text(window, "no such command", cx);
    key(window, "enter", cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("no-matching-commands").visible());
    })
    .unwrap();
    key(window, "escape", cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command").is_none());
        assert!(editor.focus_handle(cx).is_focused(window));
    })
    .unwrap();
    key(window, keys::PALETTE, cx);
    type_text(window, "show ", cx);
    key(window, "down", cx);
    key(window, "enter", cx);
    cx.update(|cx| {
        assert!(view.read(cx).history_open);
        assert_eq!(tab.read(cx).sql(cx), "");
    });
    command(window, "Select all query text", cx);
    type_text(window, "SELECT 1", cx);
    cx.update(|cx| assert_eq!(tab.read(cx).sql(cx), "SELECT 1"));
}

#[gpui_kit::test]
fn keyboard_commands_follow_the_active_tab_and_selected_result_cell(cx: &mut TestAppContext) {
    let (window, view, first) = open(cx);
    key(window, keys::NEW_QUERY, cx);
    type_text(window, "SELECT 7 AS number, 'duck' AS bird", cx);
    let second = cx.update(|cx| view.read(cx).active_tab().clone());
    cx.update(|cx| {
        assert_eq!(
            second.read(cx).sql(cx),
            "SELECT 7 AS number, 'duck' AS bird"
        )
    });
    key(window, keys::RUN, cx);
    wait_for_query(&second, cx);
    let (columns, rows) = cells(&second, cx);
    assert_eq!(columns, ["number", "bird"]);
    assert_eq!(rows, [["7", "duck"]]);
    key(window, keys::NEXT_TAB, cx);
    cx.update(|cx| assert_eq!(view.read(cx).active_tab(), &first));
    key(window, keys::PREVIOUS_TAB, cx);
    cx.update_window(window.into(), |_, window, cx| {
        assert_eq!(view.read(cx).active_tab(), &second);
        assert!(second.read(cx).editor.focus_handle(cx).is_focused(window));
    })
    .unwrap();
    key(window, keys::INSPECT, cx);
    cx.update(|cx| assert_eq!(second.read(cx).inspector_text(cx), "7"));
    key(window, "right", cx);
    key(window, keys::COPY_VALUE, cx);
    cx.update(|cx| {
        assert_eq!(second.read(cx).inspector_text(cx), "duck");
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("duck")
        );
    });
    key(window, keys::PALETTE, cx);
    type_text(window, "summary", cx);
    key(window, "escape", cx);
    key(window, "left", cx);
    cx.update(|cx| assert_eq!(second.read(cx).inspector_text(cx), "7"));
    command(window, "Focus inspector text", cx);
    key(window, "escape", cx);
    cx.update_window(window.into(), |_, window, cx| {
        let tab = second.read(cx);
        assert!(tab.inspected.is_none());
        assert!(tab.table.focus_handle(cx).is_focused(window));
    })
    .unwrap();
    command(window, "column summary", cx);
    cx.update(|cx| assert_eq!(second.read(cx).view, ResultView::Summary));
    key(window, keys::CLOSE_QUERY, cx);
    cx.update(|cx| assert_eq!(view.read(cx).active_tab(), &first));
}

#[gpui_kit::test]
fn the_palette_reaches_catalog_items_saved_queries_and_parameter_fields(cx: &mut TestAppContext) {
    let (window, view, first) = open(cx);
    command(window, "show catalog", cx);
    key(window, "down", cx);
    key(window, "down", cx);
    command(window, "preview table", cx);
    wait_for_active_query(&view, cx);
    cx.update(|cx| {
        let active = view.read(cx).active_tab();
        assert_ne!(active, &first);
        assert_eq!(
            active.read(cx).sql(cx),
            "SELECT *\nFROM invoices\nLIMIT 100"
        );
    });
    command(window, "open saved query · tables in one schema", cx);
    settle(cx, |cx| {
        cx.update(|cx| view.read(cx).active_tab().read(cx).param_count == 1)
    });
    command(window, "edit parameter $1", cx);
    type_text(window, "2026-12-01", cx);
    key(window, keys::PALETTE, cx);
    type_text(window, "refused", cx);
    key(window, "escape", cx);
    cx.update_window(window.into(), |_, window, cx| {
        let tab = view.read(cx).active_tab().read(cx);
        assert!(tab.params[0].focus_handle(cx).is_focused(window));
        assert_eq!(tab.params[0].read(cx).value(), "2026-12-01");
    })
    .unwrap();
}

fn catalog_names(window: WindowHandle<Root>, cx: &mut TestAppContext) -> Vec<String> {
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(w);
        (0usize..)
            .map_while(|ix| {
                let row = w.try_find(("catalog", ix))?;
                texts
                    .iter()
                    .find(|t| t.visible() && t.path().starts_with(row.path()))
                    .map(|t| t.text().to_string())
            })
            .collect()
    })
    .unwrap()
}

#[gpui_kit::test]
fn catalog_search_shows_matching_names_under_their_parents_and_inserts_them(
    cx: &mut TestAppContext,
) {
    let (window, view, _) = open(cx);
    key(window, keys::NEW_QUERY, cx);
    let tab = cx.update(|cx| view.read(cx).active_tab().clone());
    key(window, keys::HISTORY, cx);
    command(window, "search catalog", cx);
    type_text(window, "TaTuS", cx);
    assert_eq!(
        catalog_names(window, cx),
        [
            "main",
            "invoices",
            "status",
            "finance",
            "finance_payments",
            "approval_status",
        ]
    );
    key(window, "secondary-a", cx);
    type_text(window, "CeNt", cx);
    assert_eq!(
        catalog_names(window, cx),
        ["main", "invoices", "subtotal_cents", "tax_cents"]
    );
    key(window, "down", cx);
    cx.update_window(window.into(), |_, w, _| {
        assert_eq!(w.find("catalog-results").focused(), Some(true))
    })
    .unwrap();
    key(window, "down", cx);
    key(window, "enter", cx);
    assert_eq!(cx.update(|cx| tab.read(cx).sql(cx)), "tax_cents");
    key(window, keys::NEW_QUERY, cx);
    let tab = cx.update(|cx| view.read(cx).active_tab().clone());
    key(window, keys::SEARCH_CATALOG, cx);
    key(window, "secondary-a", cx);
    type_text(window, "cE_pA", cx);
    assert_eq!(catalog_names(window, cx), ["finance", "finance_payments"]);
    key(window, "enter", cx);
    assert_eq!(
        cx.update(|cx| tab.read(cx).sql(cx)),
        "finance.finance_payments"
    );
}

#[gpui_kit::test]
fn catalog_search_finds_schema_qualified_names(cx: &mut TestAppContext) {
    let service = support::start_with(
        std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
        "CREATE TABLE finance.invoices (channel VARCHAR)",
    );
    let (window, view, _) = open_at(service.url, Store::none(), cx);
    key(window, keys::NEW_QUERY, cx);
    key(window, keys::SEARCH_CATALOG, cx);
    type_text(window, "invoices", cx);
    assert_eq!(
        catalog_names(window, cx),
        ["main", "invoices", "finance", "invoices"]
    );
    key(window, "secondary-a", cx);
    type_text(window, "FINANCE.invoi", cx);
    assert_eq!(catalog_names(window, cx), ["finance", "invoices"]);
    key(window, "secondary-a", cx);
    type_text(window, "finance.", cx);
    assert_eq!(
        catalog_names(window, cx),
        ["finance", "finance_payments", "invoices"]
    );
    key(window, "secondary-a", cx);
    type_text(window, "finance.invoices", cx);
    key(window, "enter", cx);
    assert_eq!(
        cx.update(|cx| view.read(cx).active_tab().read(cx).sql(cx)),
        "finance.invoices"
    );
}

#[gpui_kit::test]
fn catalog_search_keeps_the_spelling_of_quoted_unicode_names(cx: &mut TestAppContext) {
    let service = support::start_with(
        std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
        r#"CREATE TABLE finance."Ångström_Kit" ("Ångström_Kind" INTEGER, other INTEGER)"#,
    );
    let (window, view, _) = open_at(service.url, Store::none(), cx);
    key(window, keys::NEW_QUERY, cx);
    key(window, keys::SEARCH_CATALOG, cx);
    type_text(window, "TrÖM_ki", cx);
    assert_eq!(
        catalog_names(window, cx),
        ["finance", "Ångström_Kit", "Ångström_Kind"]
    );
    key(window, "down", cx);
    key(window, "enter", cx);
    assert_eq!(
        cx.update(|cx| view.read(cx).active_tab().read(cx).sql(cx)),
        r#"finance."Ångström_Kit""#
    );
}

#[gpui_kit::test]
fn clearing_catalog_search_restores_the_tree_and_escape_returns_focus(cx: &mut TestAppContext) {
    let (window, view, tab) = open(cx);
    cx.update_window(window.into(), |_, w, cx| w.click(("catalog", 2usize), cx))
        .unwrap();
    key(window, "down", cx);
    let before = catalog_names(window, cx);
    let selected = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            view.read(cx)
                .tree
                .read(cx)
                .selected_item()
                .unwrap()
                .label
                .clone()
        })
    };
    assert_eq!(selected(cx), "invoice_id");
    cx.update_window(window.into(), |_, w, cx| w.click("catalog-search", cx))
        .unwrap();
    type_text(window, "obseRvatory", cx);
    let empty = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, w, _| {
            let scope = w.find("catalog-results");
            gpui_kit::base::test_support::texts(w)
                .iter()
                .filter(|t| t.visible() && t.path().starts_with(scope.path()))
                .map(|t| t.text().to_string())
                .collect::<Vec<_>>()
        })
        .unwrap()
    };
    assert_eq!(empty(cx), ["No matches"]);
    key(window, "secondary-a", cx);
    key(window, "backspace", cx);
    assert_eq!(catalog_names(window, cx), before);
    assert_eq!(selected(cx), "invoice_id");
    type_text(window, "invoice", cx);
    let matches = [
        "main",
        "invoice_lines",
        "invoice_id",
        "invoices",
        "invoice_id",
    ];
    assert_eq!(catalog_names(window, cx), matches);
    key(window, "down", cx);
    key(window, "left", cx);
    assert_eq!(
        catalog_names(window, cx),
        ["main", "invoice_lines", "invoices", "invoice_id"]
    );
    key(window, "right", cx);
    assert_eq!(catalog_names(window, cx), matches);
    key(window, "escape", cx);
    assert_eq!(catalog_names(window, cx), before);
    assert_eq!(selected(cx), "invoice_id");
    cx.update_window(window.into(), |_, w, cx| {
        assert!(view.read(cx).tree.focus_handle(cx).is_focused(w))
    })
    .unwrap();

    command(window, "focus query editor", cx);
    key(window, keys::SEARCH_CATALOG, cx);
    type_text(window, "none_here", cx);
    assert_eq!(empty(cx), ["No matches"]);
    key(window, "escape", cx);
    cx.update_window(window.into(), |_, w, cx| {
        assert!(tab.read(cx).editor.focus_handle(cx).is_focused(w));
        assert_eq!(w.find("catalog-search").value(), Some(""));
    })
    .unwrap();
    key(window, keys::SEARCH_CATALOG, cx);
    key(window, "down", cx);
    cx.update_window(window.into(), |_, w, cx| {
        assert!(view.read(cx).tree.focus_handle(cx).is_focused(w))
    })
    .unwrap();
    key(window, "escape", cx);
    cx.update_window(window.into(), |_, w, cx| {
        assert!(tab.read(cx).editor.focus_handle(cx).is_focused(w))
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_catalog_lists_schemas_tables_and_columns(cx: &mut TestAppContext) {
    let (_, view, _) = open(cx);
    cx.update(|cx| {
        let this = view.read(cx);
        let CatalogState::Ready(catalog) = &this.catalog else {
            panic!("catalog not loaded")
        };
        assert_eq!(catalog.schemas(), ["main", "finance"]);
        let invoices = &catalog.tables[&("main".into(), "invoices".into())];
        assert_eq!(invoices.rows, Some(4000));
        assert_eq!(
            invoices.columns[2],
            ("fee_usd".into(), "DECIMAL(20,10)".into())
        );
        let tree = this.tree.read(cx);
        let labels: Vec<_> = (0..7)
            .filter_map(|i| tree.entry(i))
            .map(|e| e.item().label.to_string())
            .collect();
        assert_eq!(
            labels,
            [
                "main",
                "invoice_lines",
                "invoices",
                "load_progress",
                "sales_by_channel",
                "select",
                "finance"
            ]
        );
        let view = &catalog.tables[&("main".into(), "sales_by_channel".into())];
        assert_eq!((view.rows, view.columns.len()), (None, 2));
    });
}

#[gpui_kit::test]
fn a_query_runs_and_fills_the_grid_in_its_own_column_order(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    run_to_completion(
        "SELECT 2 AS z, 1 AS z, 'x' AS a, NULL AS n, sum(subtotal_cents)::HUGEINT AS total, \
         TIMESTAMPTZ '2026-12-05 10:00:00+00' AS at FROM invoices",
        window,
        &tab,
        cx,
    );
    let (headers, rows) = cells(&tab, cx);
    assert_eq!(headers, ["z", "z", "a", "n", "total", "at"]);
    let total: i64 = (0..4000).map(|i| 800 + (i * 7919) % 40000).sum();
    assert_eq!(
        rows,
        [[
            "2",
            "1",
            "x",
            "",
            &total.to_string(),
            "2026-12-05 10:00:00+00:00"
        ]]
    );
    cx.update(|cx| match &tab.read(cx).run_state {
        RunState::Done {
            rows,
            snapshot,
            truncated,
            ..
        } => {
            assert_eq!(
                (*rows, *snapshot, *truncated),
                (1, Some(support::SNAPSHOT), false)
            )
        }
        _ => panic!("not done"),
    });
}

#[gpui_kit::test]
fn a_large_result_is_cut_at_the_row_limit_and_says_so(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    run_to_completion("SELECT i FROM range(250000) t(i)", window, &tab, cx);
    cx.update(|cx| {
        let this = tab.read(cx);
        let RunState::Done {
            rows, truncated, ..
        } = &this.run_state
        else {
            panic!("not done")
        };
        assert_eq!((*rows, *truncated), (100_000, true));
        assert_eq!(
            this.table
                .read(cx)
                .delegate()
                .result
                .as_ref()
                .unwrap()
                .rows(),
            100_000
        );
        let (text, tone) = this.status_line(cx);
        assert!(
            text.ends_with("the first 100,000 rows; the result has more"),
            "{text}"
        );
        assert_eq!(tone, Tone::Warning);
    });
}

#[gpui_kit::test]
fn sorting_runs_locally_and_clearing_it_restores_the_order(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    run_to_completion(
        "SELECT channel, tax_cents FROM invoices ORDER BY invoice_id LIMIT 12",
        window,
        &tab,
        cx,
    );
    let (_, original) = cells(&tab, cx);
    command(window, "Select column · tax_cents", cx);
    let width = cx.update(|cx| tab.read(cx).table.read(cx).col_width(1).unwrap());
    command(window, "Widen result column", cx);
    command(window, "Sort column descending", cx);
    let (_, sorted) = cells(&tab, cx);
    let mut want = original.clone();
    want.sort_by_key(|r| std::cmp::Reverse(r[1].parse::<i64>().unwrap_or(i64::MIN)));
    assert_eq!(sorted, want);
    assert_eq!(sorted.last().unwrap()[1], "", "the sample has a NULL");
    cx.update(|cx| assert!(tab.read(cx).table.read(cx).col_width(1).unwrap() > width));
    command(window, "Clear sort", cx);
    assert_eq!(cells(&tab, cx).1, original);
}

#[gpui_kit::test]
fn a_cancelled_run_never_shows_its_result(cx: &mut TestAppContext) {
    let service = support::start();
    let (window, view, tab) = open_at(service.url.clone(), Store::none(), cx);
    let held = service.hold_next_query();
    run("SELECT 42 AS late", window, &tab, cx);
    let mut reply = None;
    settle(cx, |_| {
        reply = held.try_recv().ok();
        reply.is_some()
    });
    let send_reply = reply.unwrap();
    key(window, keys::CANCEL, cx);
    _ = send_reply();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = tab.read(cx);
        assert!(matches!(this.run_state, RunState::Cancelled));
        assert!(this.table.read(cx).delegate().result.is_none());
        assert!(
            view.read(cx).history.is_empty(),
            "cancelled runs aren't kept"
        );
    });
}

#[gpui_kit::test]
fn the_selection_runs_alone(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    cx.update_window(window.into(), |_, window, cx| {
        tab.update(cx, |this, cx| {
            this.editor.update(cx, |editor, cx| {
                editor.set_value("SELECT 1 AS first;\nSELECT 2 AS second", window, cx);
                editor.set_selected_range(19..37, cx);
            });
            this.run(cx);
        })
    })
    .unwrap();
    wait_for_query(&tab, cx);
    assert_eq!(
        cells(&tab, cx),
        (vec!["second".into()], vec![vec!["2".into()]])
    );
}

#[gpui_kit::test]
fn results_live_only_as_long_as_they_are_shown(cx: &mut TestAppContext) {
    let (window, view, tab) = open(cx);
    let local = cx.update(|cx| view.read(cx).local.clone());
    let tables = || {
        local
            .with(|conn| {
                Ok(
                    conn.query_row("SELECT count(*) FROM duckdb_tables()", [], |r| {
                        r.get::<_, i64>(0)
                    })?,
                )
            })
            .unwrap()
    };
    for sql in ["SELECT 1 AS a", "SELECT 2 AS b", "SELECT 3 AS c"] {
        run_to_completion(sql, window, &tab, cx);
    }
    settle(cx, |_| tables() == 1);
    cx.update(|cx| {
        tab.update(cx, |this, cx| {
            this.table.update(cx, |t, cx| {
                t.delegate_mut().clear();
                t.refresh(cx);
            })
        })
    });
    settle(cx, |_| tables() == 0);

    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |this, cx| this.new_tab("SELECT 4 AS d", window, cx))
    })
    .unwrap();
    let second = cx.update(|cx| view.read(cx).active_tab().clone());
    run_to_completion("SELECT 4 AS d", window, &second, cx);
    settle(cx, |_| tables() == 1);
    drop(second);
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |this, cx| this.close_tab(1, window, cx))
    })
    .unwrap();
    settle(cx, |_| tables() == 0);
}

#[gpui_kit::test]
fn long_text_is_cut_for_the_grid_and_bare_nulls_read_as_null(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    run_to_completion(
        "SELECT repeat('é', 5000000) AS big, NULL AS n",
        window,
        &tab,
        cx,
    );
    cx.update(|cx| {
        let table = tab.read(cx).table.read(cx);
        let result = table.delegate().result.as_ref().unwrap();
        let cut = result.text_cut(0, 0, 400).unwrap();
        assert_eq!(cut.chars().count(), 401);
        assert!(cut.ends_with("é…"));
        assert_eq!(result.text(0, 0).unwrap().chars().count(), 5_000_000);
        assert_eq!(result.text(0, 1), None);
    });
}

#[gpui_kit::test]
fn the_editor_repaints_diagnostics_after_scrolling_results(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    run_to_completion("SELECT i FROM range(1000) t(i)", window, &tab, cx);
    cx.update(|cx| {
        tab.read(cx)
            .table
            .clone()
            .update(cx, |t, cx| t.scroll_to_row(500, cx))
    });
    for (sql, has_error) in [
        ("SELECT missing_column FROM invoices", true),
        ("SELECT channel FROM invoices", false),
    ] {
        cx.update_window(window.into(), |_, window, cx| {
            tab.update(cx, |t, cx| {
                t.editor.update(cx, |e, cx| e.set_value(sql, window, cx));
                t.schedule_check(std::time::Duration::ZERO, cx);
            })
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, _| {
            assert_eq!(
                window.painted_underlines().iter().any(|u| u.wavy.as_bool()),
                has_error
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn typing_checks_the_query_against_the_catalog(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    let type_sql = |sql: &str, cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            tab.update(cx, |this, cx| {
                this.editor.update(cx, |editor, cx| {
                    editor.set_value("", window, cx);
                    editor.focus(window, cx);
                })
            });
            window.input(sql, cx);
        })
        .unwrap();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(350));
        cx.run_until_parked();
        cx.update(|cx| tab.read(cx).check.clone().unwrap())
    };
    assert_eq!(
        type_sql("SELECT channel, fee_usd FROM invoices", cx),
        Outcome::Ok(vec![
            ("channel".into(), "VARCHAR".into()),
            ("fee_usd".into(), "DECIMAL(20,10)".into())
        ])
    );
    let reported = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.try_find("check-status").is_some()
        })
        .unwrap()
    };
    assert!(!reported(cx));
    let Outcome::Problems(problems) = type_sql("SELECT 'é', chanel FROM invoices", cx) else {
        panic!("not refused")
    };
    assert!(reported(cx));
    assert_eq!(
        problems[0].span,
        Span::Bytes(13, 19),
        "chanel starts after the two-byte é"
    );
    assert!(problems[0].message.contains("chanel"));
    let underlined = |offset: usize, cx: &mut TestAppContext| {
        cx.update(|cx| {
            let editor = tab.read(cx).editor.read(cx);
            editor
                .diagnostics()
                .is_some_and(|d| d.for_offset(offset).is_some())
        })
    };
    assert!(underlined(15, cx));
    assert!(!underlined(3, cx));
    let Outcome::Problems(problems) = type_sql("SELECT getenv('HOME') FROM invoices", cx) else {
        panic!("not refused")
    };
    assert_eq!(problems[0].message, "getenv can't be called here");
}

#[gpui_kit::test]
fn parameters_get_a_box_each_and_are_sent_typed(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    cx.simulate_window_resize(window.into(), mallard_desktop::app::MIN_WINDOW_SIZE);
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        let sidebar = w.find("sidebar").bounds();
        let handle = gpui_kit::point(sidebar.right(), sidebar.center().y);
        w.drag(handle, gpui_kit::point(px(460.), handle.y), cx);
    })
    .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        tab.update(cx, |this, cx| {
            this.editor.update(cx, |editor, cx| {
                editor.set_value(
                    "SELECT $1 + 1 AS n, $2 AS s, $3 IS NULL AS empty".to_owned(),
                    window,
                    cx,
                )
            });
            this.schedule_check(std::time::Duration::ZERO, cx);
        })
    })
    .unwrap();
    settle(cx, |cx| cx.update(|cx| tab.read(cx).param_count == 3));
    cx.update_window(window.into(), |_, window, _| window.refresh())
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(tab.read(cx).param_count, 3));
    command(window, "Edit parameter $1", cx);
    type_text(window, "41", cx);
    command(window, "Edit parameter $2", cx);
    type_text(window, "x y", cx);
    command(window, "Edit parameter $3", cx);
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        let strip = w.find("query-parameters").bounds();
        let last = w.find(("parameter", 2usize));
        assert!(last.visible());
        assert!(last.bounds().left() >= strip.left() && last.bounds().right() <= strip.right());
        assert!(w.find("run").visible());
    })
    .unwrap();
    key(window, keys::RUN, cx);
    wait_for_query(&tab, cx);
    assert_eq!(cells(&tab, cx).1, [["42", "x y", "true"]]);
}

#[gpui_kit::test]
fn each_tab_keeps_its_own_query_and_result(cx: &mut TestAppContext) {
    let (window, view, first) = open(cx);
    run_to_completion("SELECT 1 AS one", window, &first, cx);
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |this, cx| this.new_tab("SELECT 2 AS two", window, cx))
    })
    .unwrap();
    let second = cx.update(|cx| view.read(cx).active_tab().clone());
    assert_ne!(first, second);
    cx.update(|cx| second.update(cx, |tab, cx| tab.run(cx)));
    wait_for_query(&second, cx);
    assert_eq!(cells(&first, cx).1, [["1"]]);
    assert_eq!(cells(&second, cx).1, [["2"]]);
    cx.update(|cx| {
        let this = view.read(cx);
        let titles: Vec<_> = this
            .tabs
            .iter()
            .map(|t| t.read(cx).title.to_string())
            .collect();
        assert_eq!(titles, ["Query 1", "Query 2"]);
        assert_eq!(this.active, 1);
    });

    let close = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            view.update(cx, |this, cx| this.close_tab(this.active, window, cx))
        })
        .unwrap();
    };
    close(cx);
    cx.update(|cx| assert_eq!(view.read(cx).active_tab(), &first));
    close(cx);
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.tabs.len(), 1);
        assert_eq!(this.active_tab().read(cx).sql(cx), "");
    });
}

#[gpui_kit::test]
fn runs_go_to_the_history_and_reopen_in_a_new_tab(cx: &mut TestAppContext) {
    let (window, view, tab) = open(cx);
    run_to_completion("SELECT 1 AS one", window, &tab, cx);
    run_to_completion("SELECT nope", window, &tab, cx);
    cx.update(|cx| {
        let history = &view.read(cx).history;
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].sql, "SELECT nope");
        assert!(
            matches!(&history[0].outcome, RanOutcome::Failed { error } if error.contains("nope"))
        );
        assert_eq!(history[1].sql, "SELECT 1 AS one");
        assert_eq!(
            history[1].outcome,
            RanOutcome::Rows {
                rows: 1,
                truncated: false
            }
        );
    });
    key(window, keys::HISTORY, cx);
    click(window, ("history", 1usize), cx);
    cx.update(|cx| {
        let this = view.read(cx);
        assert!(!this.history_open);
        assert_eq!(this.tabs.len(), 2);
        assert_eq!(this.active_tab().read(cx).sql(cx), "SELECT 1 AS one");
    });
}

#[gpui_kit::test]
fn the_clock_beside_run_opens_history_and_escape_returns_to_the_editor(cx: &mut TestAppContext) {
    let (window, view, tab) = open(cx);
    run_to_completion("SELECT 1 AS one", window, &tab, cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let viewport = Bounds::new(Default::default(), window.viewport_size());
        let bar = window.within("title-bar");
        let (run, clock) = (bar.find("run"), bar.find("history"));
        assert!(run.visible() && clock.visible());
        assert!(clock.bounds().is_contained_within(&viewport));
        assert!(!clock.bounds().intersects(&run.bounds()));
    })
    .unwrap();
    click(window, "history", cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).history_open);
        assert!(window.find(("history", 0usize)).visible());
    })
    .unwrap();
    key(window, "escape", cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(!view.read(cx).history_open);
        assert!(window.try_find(("history", 0usize)).is_none());
        assert!(tab.read(cx).editor.focus_handle(cx).is_focused(window));
    })
    .unwrap();
}

#[gpui_kit::test]
fn history_shortcut_then_escape_resumes_typing(cx: &mut TestAppContext) {
    let (window, view, _) = open(cx);
    key(window, keys::NEW_QUERY, cx);
    type_text(window, "SELECT ", cx);
    key(window, keys::HISTORY, cx);
    cx.update(|cx| assert!(view.read(cx).history_open));
    key(window, "escape", cx);
    type_text(window, "1", cx);
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(!view.history_open);
        assert_eq!(view.active_tab().read(cx).sql(cx), "SELECT 1");
    });

    key(window, keys::SEARCH_CATALOG, cx);
    key(window, keys::HISTORY, cx);
    key(window, "escape", cx);
    type_text(window, "invoices", cx);
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("catalog-search").value(), Some("invoices"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn closing_ask_preserves_the_unsent_question(cx: &mut TestAppContext) {
    let (window, view, _) = open(cx);
    key(window, keys::ASK, cx);
    for (shortcut, draft) in [(false, "Which tables?"), (true, "How many rows?")] {
        type_text(window, draft, cx);
        if shortcut {
            key(window, keys::CLOSE_QUERY, cx);
        } else {
            click(window, "close-ask", cx);
        }
        cx.update(|cx| assert!(view.read(cx).ask_panel.is_none()));
        key(window, keys::ASK, cx);
        key(window, "secondary-a", cx);
        key(window, keys::COPY, cx);
        assert_eq!(item_menu::clipboard(cx), draft);
    }
}

#[gpui_kit::test]
fn ask_opens_beside_the_query_and_closing_gives_the_space_back(cx: &mut TestAppContext) {
    let (window, _, _) = open(cx);
    let widths = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, w, cx| {
            w.render_frame(cx);
            (
                w.find("sidebar").bounds(),
                w.find("results").bounds(),
                w.try_find("ask-panel").map(|panel| panel.bounds()),
            )
        })
        .unwrap()
    };
    let (sidebar, results, panel) = widths(cx);
    assert!(panel.is_none());
    click(window, "open-ask", cx);
    let (with_ask, beside, panel) = widths(cx);
    let panel = panel.expect("the Ask panel is open");
    assert_eq!(with_ask, sidebar);
    assert!(beside.right() <= panel.left() && beside.size.width < results.size.width);
    assert!(panel.right() <= results.right() + px(1.));
    cx.update_window(window.into(), |_, w, _| {
        assert!(w.find("run").visible());
        assert!(w.find("history").visible());
        assert!(w.within("ask-panel").find("send-ask").visible());
    })
    .unwrap();
    click(window, "close-ask", cx);
    let (_, after, panel) = widths(cx);
    assert!(panel.is_none());
    assert_eq!(after, results);
}

#[gpui_kit::test]
fn tabs_and_history_come_back_on_the_next_launch(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("state.json"));
    let (window, view, tab) = open_with(store.clone(), cx);
    run_to_completion("SELECT 7 AS seven", window, &tab, cx);
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.new_tab("SELECT 'second tab'", window, cx)
        })
    })
    .unwrap();
    assert!(gpui_kit::VisualTestContext::from_window(window.into(), cx).simulate_close());

    let (_, again, _) = open_with(store, cx);
    cx.update(|cx| {
        let this = again.read(cx);
        let sql: Vec<_> = this.tabs.iter().map(|t| t.read(cx).sql(cx)).collect();
        assert_eq!(sql, ["SELECT 7 AS seven", "SELECT 'second tab'"]);
        assert_eq!(this.active, 1);
        assert_eq!(this.history.len(), 1);
        assert_eq!(this.history[0].sql, "SELECT 7 AS seven");
    });
}

#[gpui_kit::test]
fn the_appearance_switch_overrides_the_system_until_told_to_follow_it(cx: &mut TestAppContext) {
    use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("state.json"));
    let (window, _, _) = open_with(store.clone(), cx);
    let dark = |cx: &mut TestAppContext| cx.update(|cx| cx.theme().is_dark());
    let system = dark(cx);
    let (system_mode, switch) = if system {
        (ThemeMode::Dark, "Switch to light appearance")
    } else {
        (ThemeMode::Light, "Switch to dark appearance")
    };
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("appearance").label(), Some(switch));
    })
    .unwrap();
    click(window, "appearance", cx);
    assert_eq!(dark(cx), !system);
    assert!(gpui_kit::VisualTestContext::from_window(window.into(), cx).simulate_close());

    cx.update(|cx| Theme::change(system_mode, None, cx));
    let (window, _, _) = open_with(store.clone(), cx);
    assert_eq!(dark(cx), !system);

    key(window, keys::PALETTE, cx);
    type_text(window, "Follow system appearance", cx);
    key(window, "enter", cx);
    assert_eq!(dark(cx), system);
    assert!(gpui_kit::VisualTestContext::from_window(window.into(), cx).simulate_close());
    assert_eq!(store.restore().0.appearance, None);
}

#[gpui_kit::test]
fn quitting_saves_the_last_edits(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("state.json"));
    let (window, view, _) = open_with(store.clone(), cx);
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.new_tab("SELECT 'edited just now'", window, cx)
        })
    })
    .unwrap();
    cx.quit();
    let sql: Vec<_> = store.restore().0.tabs.into_iter().map(|t| t.sql).collect();
    assert_eq!(
        sql.last().map(String::as_str),
        Some("SELECT 'edited just now'")
    );
}

#[gpui_kit::test]
fn running_closes_the_completion_menu(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    let editor = cx.update(|cx| tab.read(cx).editor.clone());
    let completing =
        |cx: &mut TestAppContext| cx.update(|cx| editor.read(cx).completion_menu_state().open);
    cx.update_window(window.into(), |_, window, cx| {
        editor.update(cx, |editor, cx| {
            editor.set_value("SELECT ".to_owned(), window, cx);
            editor.set_selected_range(7..7, cx);
        });
        window.focus(&editor.focus_handle(cx), cx);
        window.input("SEL", cx);
    })
    .unwrap();
    settle(cx, completing);
    assert!(completing(cx), "typing a word offers completions");
    cx.update_window(window.into(), |_, window, cx| window.press(keys::RUN, cx))
        .unwrap();
    wait_for_query(&tab, cx);
    assert!(!completing(cx), "running the query closes them");
}

#[gpui_kit::test]
fn closing_a_tab_in_the_background_keeps_the_one_in_front(cx: &mut TestAppContext) {
    let (window, view, first) = open(cx);
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.new_tab("SELECT 2", window, cx);
            this.new_tab("SELECT 3", window, cx);
            this.select_tab(0, window, cx);
        })
    })
    .unwrap();
    click(window, ("close", 1usize), cx);
    cx.update(|cx| {
        let this = view.read(cx);
        let sql: Vec<_> = this.tabs.iter().map(|t| t.read(cx).sql(cx)).collect();
        assert_eq!(sql[1], "SELECT 3", "the middle tab closed");
        assert_eq!(this.tabs.len(), 2);
        assert_eq!(this.active_tab(), &first);
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.press(keys::CLOSE_QUERY, cx)
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.tabs.len(), 1);
        assert_eq!(this.active_tab().read(cx).sql(cx), "SELECT 3");
    });
}

#[gpui_kit::test]
fn a_selected_cell_opens_in_the_inspector_with_json_laid_out(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    run_to_completion(
        r#"SELECT '{"a":1,"b":[true,null]}' AS doc, NULL::INT AS gone"#,
        window,
        &tab,
        cx,
    );
    let select = |col: usize, cx: &mut TestAppContext| {
        let table = cx.update(|cx| tab.read(cx).table.clone());
        cx.update(|cx| table.update(cx, |t, cx| t.set_selected_cell(0, col, cx)));
        cx.run_until_parked();
    };
    select(0, cx);
    cx.update(|cx| {
        let this = tab.read(cx);
        let inspected = this.inspected.as_ref().expect("inspector open");
        assert_eq!(inspected.column.as_ref(), "doc");
        assert_eq!(
            inspected.value.as_deref(),
            Some(r#"{"a":1,"b":[true,null]}"#)
        );
        assert_eq!(
            this.inspector_text(cx),
            "{\n  \"a\": 1,\n  \"b\": [\n    true,\n    null\n  ]\n}"
        );
    });
    select(1, cx);
    cx.update(|cx| {
        let this = tab.read(cx);
        assert_eq!(this.inspected.as_ref().unwrap().value, None);
        assert_eq!(this.inspector_text(cx), "NULL");
    });
    run_to_completion(
        r#"SELECT '{"id":123456789012345678901234567890,"tag":1,"tag":2}' AS doc"#,
        window,
        &tab,
        cx,
    );
    select(0, cx);
    cx.update(|cx| {
        assert_eq!(
            tab.read(cx).inspector_text(cx),
            "{\n  \"id\": 123456789012345678901234567890,\n  \"tag\": 1,\n  \"tag\": 2\n}"
        );
    });
    run_to_completion("SELECT 1", window, &tab, cx);
    cx.update(|cx| assert!(tab.read(cx).inspected.is_none()));
}

#[gpui_kit::test]
fn the_summary_describes_each_column_of_the_result(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    run_to_completion(
        "SELECT channel, subtotal_cents FROM invoices",
        window,
        &tab,
        cx,
    );
    command(window, "Show column summary", cx);
    let (headers, rows) = cx.update(|cx| tab.read(cx).summary.read(cx).dump(cx));
    assert_eq!(&headers[..2], ["column_name", "column_type"]);
    let count = headers.iter().position(|h| h == "count").unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!((&rows[0][0][..], &rows[0][count][..]), ("channel", "4000"));
    assert_eq!(
        (&rows[1][0][..], &rows[1][1][..]),
        ("subtotal_cents", "BIGINT")
    );

    run_to_completion("SELECT 1 AS only", window, &tab, cx);
    let (_, rows) = cx.update(|cx| tab.read(cx).summary.read(cx).dump(cx));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][0], "only");
}

#[gpui_kit::test]
fn export_writes_the_rows_in_the_order_shown(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    run_to_completion(
        "SELECT i AS n, 'it''s ' || i AS label FROM range(5) t(i)",
        window,
        &tab,
        cx,
    );
    cx.update_window(window.into(), |_, window, cx| {
        let table = tab.read(cx).table.clone();
        table.update(cx, |table, cx| {
            use gpui_kit::component::table::TableDelegate as _;
            table
                .delegate_mut()
                .perform_sort(0, ColumnSort::Descending, window, cx)
        });
    })
    .unwrap();
    cx.run_until_parked();
    let dir = tempfile::tempdir().unwrap();
    let export = |name: &str, format: Export, cx: &mut TestAppContext| {
        let path = dir.path().join(name);
        cx.update(|cx| tab.update(cx, |this, cx| this.export_to(path.clone(), format, cx)));
        cx.run_until_parked();
        let note = cx.update(|cx| tab.read(cx).export_note.clone().unwrap().unwrap());
        assert_eq!(note.text, format!("Saved 5 rows to {name}"));
        assert_eq!(note.file, Some(path.clone()));
        path
    };
    let shown: Vec<String> = cells(&tab, cx).1.iter().map(|r| r.join(",")).collect();
    assert_eq!(shown[0], "4,it's 4", "the grid is sorted");
    let csv = export("o'brien.csv", Export::Csv, cx);
    assert_eq!(mode(&csv), new_file_mode(dir.path()));
    std::fs::set_permissions(&csv, std::os::unix::fs::PermissionsExt::from_mode(0o640)).unwrap();
    export("o'brien.csv", Export::Csv, cx);
    assert_eq!(mode(&csv), 0o640);
    assert_eq!(
        std::fs::read_to_string(&csv).unwrap(),
        "n,label\n4,it's 4\n3,it's 3\n2,it's 2\n1,it's 1\n0,it's 0\n"
    );
    let written: Vec<String> = std::fs::read_to_string(&csv)
        .unwrap()
        .lines()
        .skip(1)
        .map(str::to_owned)
        .collect();
    assert_eq!(written, shown);
    let parquet = export("rows.parquet", Export::Parquet, cx);
    let conn = duckdb::Connection::open_in_memory().unwrap();
    let read: Vec<String> = conn
        .prepare(&format!(
            "SELECT n || ',' || label FROM '{}'",
            parquet.display()
        ))
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(read, shown);
}

#[gpui_kit::test]
fn export_and_summary_hold_up_against_awkward_column_names(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    run_to_completion(
        "SELECT -i AS rowid, 10 - i AS c0, i AS x, 'v' || i AS x FROM range(3) t(i)",
        window,
        &tab,
        cx,
    );
    let (_, shown) = cells(&tab, cx);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rows.csv");
    cx.update(|cx| tab.update(cx, |this, cx| this.export_to(path.clone(), Export::Csv, cx)));
    cx.run_until_parked();
    let written: Vec<Vec<String>> = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .skip(1)
        .map(|l| l.split(',').map(str::to_owned).collect())
        .collect();
    assert_eq!(written, shown, "the file has the rows as shown");

    command(window, "Show column summary", cx);
    let (headers, rows) = cx.update(|cx| tab.read(cx).summary.read(cx).dump(cx));
    let (min, max) = (
        headers.iter().position(|h| h == "min").unwrap(),
        headers.iter().position(|h| h == "max").unwrap(),
    );
    let names: Vec<_> = rows.iter().map(|r| r[0].as_str()).collect();
    assert_eq!(names, ["rowid", "c0", "x", "x"]);
    assert_eq!(
        (&rows[3][1][..], &rows[3][min][..], &rows[3][max][..]),
        ("VARCHAR", "v0", "v2")
    );
}

#[gpui_kit::test]
fn sorting_closes_the_inspector_rather_than_show_another_row(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    run_to_completion("SELECT i FROM range(3) t(i)", window, &tab, cx);
    let table = cx.update(|cx| tab.read(cx).table.clone());
    cx.update(|cx| table.update(cx, |t, cx| t.set_selected_cell(0, 0, cx)));
    cx.run_until_parked();
    cx.update(|cx| assert!(tab.read(cx).inspected.is_some()));
    cx.update_window(window.into(), |_, window, cx| {
        table.update(cx, |table, cx| {
            use gpui_kit::component::table::TableDelegate as _;
            table
                .delegate_mut()
                .perform_sort(0, ColumnSort::Descending, window, cx)
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(tab.read(cx).inspected.is_none());
        assert_eq!(table.read(cx).selected_cell(), None);
    });
}

#[gpui_kit::test]
fn a_picked_table_previews_and_summarizes_in_new_tabs(cx: &mut TestAppContext) {
    let (window, view, _) = open(cx);
    click(window, ("catalog", 2usize), cx);
    cx.update(|cx| assert_eq!(view.read(cx).picked_table(cx), Some(("main", "invoices"))));
    for (button, sql, rows) in [
        ("Preview", "SELECT *\nFROM invoices\nLIMIT 100", 100),
        ("Summarize", "SELECT *\nFROM (SUMMARIZE invoices)", 9),
    ] {
        let before = cx.update(|cx| view.read(cx).tabs.len());
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(button, cx);
        })
        .unwrap();
        wait_for_active_query(&view, cx);
        let tab = cx.update(|cx| view.read(cx).active_tab().clone());
        cx.update(|cx| assert_eq!(tab.read(cx).sql(cx), sql));
        cx.update(|cx| {
            assert_eq!(
                tab.read(cx).title.as_ref(),
                format!("{button} main.invoices")
            )
        });
        assert_eq!(cells(&tab, cx).1.len(), rows, "{button}");
        cx.update(|cx| assert_eq!(view.read(cx).tabs.len(), before + 1));
    }

    let row = cx.update(|cx| {
        let tree = view.read(cx).tree.read(cx);
        (0..40)
            .find(|&i| {
                tree.entry(i)
                    .is_some_and(|e| e.item().label.as_ref() == "select")
            })
            .unwrap()
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(("catalog", row), cx);
        window.render_frame(cx);
        window.click("Preview", cx);
    })
    .unwrap();
    wait_for_active_query(&view, cx);
    let tab = cx.update(|cx| view.read(cx).active_tab().clone());
    cx.update(|cx| assert_eq!(tab.read(cx).sql(cx), "SELECT *\nFROM \"select\"\nLIMIT 100"));
    assert_eq!(cells(&tab, cx).1, [["1"]]);
}

#[gpui_kit::test]
fn a_saved_query_opens_in_a_new_tab_with_its_parameter_box(cx: &mut TestAppContext) {
    let (window, view, _) = open(cx);
    cx.update(|cx| {
        view.update(cx, |this, cx| {
            this.sidebar = Sidebar::SavedQueries;
            cx.notify();
        })
    });
    click(window, ("saved-query", 0usize), cx);
    settle(cx, |cx| {
        cx.update(|cx| view.read(cx).active_tab().read(cx).param_count == 1)
    });
    let tab = cx.update(|cx| view.read(cx).active_tab().clone());
    cx.update(|cx| {
        let tab = tab.read(cx);
        assert!(tab.sql(cx).starts_with("-- Tables in one schema"));
        assert_eq!(tab.param_count, 1);
        assert!(
            matches!(tab.run_state, RunState::Idle),
            "saved queries wait for their parameters"
        );
    });
}

fn start_other() -> support::FakeService {
    support::start_with(
        std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
        "CREATE TABLE only_here (x INTEGER);",
    )
}

fn host(url: &str) -> &str {
    url.strip_prefix("http://").unwrap()
}

fn wait_for_server_check(view: &Entity<MallardWindow>, cx: &mut TestAppContext) {
    settle(cx, |cx| {
        cx.update(|cx| {
            view.read(cx)
                .source_picker
                .read(cx)
                .adding
                .as_ref()
                .is_none_or(|form| form.error.is_some())
        })
    });
}

fn add_server(
    url: &str,
    window: WindowHandle<Root>,
    view: &Entity<MallardWindow>,
    cx: &mut TestAppContext,
) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("source", cx);
        window.render_frame(cx);
        window.click("add-server", cx);
        window.render_frame(cx);
        window.input(url, cx);
        window.click("add-server-confirm", cx);
    })
    .unwrap();
    wait_for_server_check(view, cx);
}

fn tables(view: &Entity<MallardWindow>, cx: &mut TestAppContext) -> Vec<String> {
    cx.update(|cx| match &view.read(cx).catalog {
        CatalogState::Ready(catalog) => catalog.tables.keys().map(|(_, t)| t.clone()).collect(),
        _ => panic!("catalog not loaded"),
    })
}

#[gpui_kit::test]
fn switching_servers_reloads_the_catalog_and_keeps_the_tabs(cx: &mut TestAppContext) {
    let (first, second) = (support::start(), start_other());
    let (window, view, tab) = open_at(first.url.clone(), Store::none(), cx);
    let label = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find("source").label().map(str::to_owned)
        })
        .unwrap();
    assert_eq!(label.as_deref(), Some(host(&first.url)));
    let title = gpui_kit::VisualTestContext::from_window(window.into(), cx).window_title();
    assert_eq!(title.unwrap(), format!("Mallard — {}", host(&first.url)));
    run_to_completion("SELECT 7 AS seven", window, &tab, cx);
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.new_tab("SELECT x FROM only_here", window, cx)
        })
    })
    .unwrap();
    assert!(!tables(&view, cx).contains(&"only_here".to_owned()));

    settle(cx, |cx| !loaded(&view, cx).is_empty());
    assert_eq!(loaded(&view, cx), ["shop.orders_load"]);
    second.refuse("/transforms", 503, "Load timestamps are unavailable.");
    add_server(&second.url, window, &view, cx);
    wait_for_catalog(&view, cx);
    assert!(tables(&view, cx).contains(&"only_here".to_owned()));
    journeys::wait_for(
        window,
        "freshness-error",
        "Load timestamps are unavailable.",
        cx,
    );
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("freshness-error").visible());
    })
    .unwrap();
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.source(cx).location().address(), second.url);
        assert!(this.transforms.read(cx).graph().is_none());
        assert!(!this.source_picker.read(cx).open);
        let sql: Vec<_> = this.tabs.iter().map(|t| t.read(cx).sql(cx)).collect();
        assert_eq!(sql, ["SELECT 7 AS seven", "SELECT x FROM only_here"]);
        assert_eq!(this.active, 1);
        assert_eq!(this.history.len(), 1);
        assert!(matches!(
            this.tabs[0].read(cx).run_state,
            RunState::Done { .. }
        ));
        assert_eq!(
            this.tabs[0].read(cx).location(),
            Location::Lake(first.url.clone())
        );
    });
    let title = gpui_kit::VisualTestContext::from_window(window.into(), cx).window_title();
    assert_eq!(title.unwrap(), format!("Mallard — {}", host(&second.url)));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("source", cx);
        window.render_frame(cx);
        let ix = view
            .read(cx)
            .source_picker
            .read(cx)
            .sources
            .iter()
            .position(|s| s.address() == first.url)
            .unwrap();
        window.click(("source", ix), cx);
    })
    .unwrap();
    wait_for_catalog(&view, cx);
    assert!(!tables(&view, cx).contains(&"only_here".to_owned()));
}

#[gpui_kit::test]
fn the_servers_and_the_one_in_use_come_back_on_the_next_launch(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("state.json"));
    let (first, second) = (support::start(), start_other());
    let (window, view, _) = open_at(first.url.clone(), store.clone(), cx);
    key(window, keys::SOURCES, cx);
    cx.update(|cx| assert!(view.read(cx).source_picker.read(cx).open));
    command(window, "add server", cx);
    key(window, keys::PALETTE, cx);
    key(window, "escape", cx);
    cx.update_window(window.into(), |_, window, cx| {
        let picker = view.read(cx).source_picker.read(cx);
        let form = picker.adding.as_ref().unwrap();
        assert!(form.input.focus_handle(cx).is_focused(window));
    })
    .unwrap();
    type_text(window, &second.url, cx);
    key(window, "enter", cx);
    wait_for_server_check(&view, cx);
    assert!(gpui_kit::VisualTestContext::from_window(window.into(), cx).simulate_close());

    let (_, again, _) = launch(None, store, cx);
    cx.update(|cx| {
        let this = again.read(cx);
        assert_eq!(this.source(cx).location().address(), second.url);
        assert_eq!(
            this.source_picker.read(cx).sources,
            [
                Location::Lake(first.url.clone()),
                Location::Lake(second.url.clone())
            ]
        );
    });
    assert!(tables(&again, cx).contains(&"only_here".to_owned()));
}

#[gpui_kit::test]
fn an_unreachable_server_is_refused_with_a_message(cx: &mut TestAppContext) {
    let service = support::start();
    let (window, view, _) = open_at(service.url.clone(), Store::none(), cx);
    add_server("http://127.0.0.1:1", window, &view, cx);
    let error = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find("add-server-error").visible()
        })
        .unwrap();
    assert!(error);
    cx.update(|cx| {
        let this = view.read(cx);
        let picker = this.source_picker.read(cx);
        let message = picker.adding.as_ref().unwrap().error.clone().unwrap();
        assert!(
            message.starts_with("Can't reach Mallard at http://127.0.0.1:1"),
            "{message}"
        );
        assert!(picker.open);
        assert_eq!(this.source(cx).location().address(), service.url);
        assert_eq!(picker.sources, [Location::Lake(service.url.clone())]);
    });
}

#[gpui_kit::test]
fn removing_a_source_moves_its_tabs_to_the_active_tabs_source(cx: &mut TestAppContext) {
    let (first, second) = (support::start(), start_other());
    let (window, view, _) = open_at(first.url.clone(), Store::none(), cx);
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |this, cx| this.new_tab("SELECT 1", window, cx))
    })
    .unwrap();
    add_server(&second.url, window, &view, cx);
    wait_for_catalog(&view, cx);
    let removed = Location::Lake(first.url.clone());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("source", cx);
        window.render_frame(cx);
        let ix = view
            .read(cx)
            .source_picker
            .read(cx)
            .sources
            .iter()
            .position(|s| *s == removed)
            .unwrap();
        window.click(("remove-source", ix), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |this, cx| this.select_tab(0, window, cx))
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = view.read(cx);
        let addresses: Vec<_> = this
            .tabs
            .iter()
            .map(|t| t.read(cx).location().address())
            .collect();
        assert_eq!(addresses, [second.url.clone(), second.url.clone()]);
        assert!(!this.source_picker.read(cx).sources.contains(&removed));
    });
}

#[gpui_kit::test]
fn reopening_closed_tabs_restores_them_in_place_newest_first(cx: &mut TestAppContext) {
    let (window, view, _) = open(cx);
    let sqls = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let app = view.read(cx);
            (
                app.tabs
                    .iter()
                    .map(|t| t.read(cx).sql(cx))
                    .collect::<Vec<_>>(),
                app.active,
            )
        })
    };
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |this, cx| {
            this.active_tab().update(cx, |tab, cx| {
                tab.editor
                    .update(cx, |editor, cx| editor.set_value("SELECT 1", window, cx))
            });
            this.new_tab("SELECT 2", window, cx);
            this.new_tab("SELECT 3", window, cx);
            this.new_tab("", window, cx);
            this.close_tab(3, window, cx);
            this.close_tab(0, window, cx);
            this.close_tab(1, window, cx);
        })
    })
    .unwrap();
    assert_eq!(sqls(cx), (vec!["SELECT 2".to_owned()], 0));
    let reopen = |cx: &mut TestAppContext| key(window, keys::REOPEN_QUERY, cx);
    reopen(cx);
    assert_eq!(sqls(cx), (vec!["SELECT 2".into(), "SELECT 3".into()], 1));
    reopen(cx);
    reopen(cx);
    assert_eq!(
        sqls(cx),
        (
            vec!["SELECT 1".into(), "SELECT 2".into(), "SELECT 3".into()],
            0
        )
    );
}
