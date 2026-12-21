use super::*;
use gpui_kit::base::test_support;
use mallard_desktop::app::saved::{Ran, Saved, SavedTab};

fn message(
    window: WindowHandle<Root>,
    id: &'static str,
    cx: &mut TestAppContext,
) -> Option<String> {
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        let region = w.try_find(id)?;
        test_support::texts(w)
            .iter()
            .find(|t| t.visible() && t.path().starts_with(region.path()))
            .map(|t| t.text().to_owned())
    })
    .unwrap()
}

#[gpui_kit::test]
fn preview_and_filtered_queries_take_their_catalog_source_and_focus_the_value(
    cx: &mut TestAppContext,
) {
    let (window, view, original) = open(cx);
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        let sidebar = w.find("sidebar").bounds();
        let edge = gpui_kit::point(sidebar.right(), sidebar.center().y);
        w.drag(edge, gpui_kit::point(px(210.), edge.y), cx);
        w.hover(("catalog", 2usize), cx);
        w.render_frame(cx);
        let action = w.find(("catalog-action", 2usize)).bounds();
        assert!(action.is_contained_within(&w.find("sidebar").bounds()));
        w.click(("catalog-action", 2usize), cx);
    })
    .unwrap();
    wait_for_active_query(&view, cx);
    let preview = cx.update(|cx| view.read(cx).active_tab().clone());
    assert_ne!(preview, original);
    assert_eq!(cells(&preview, cx).1.len(), 100);
    key(window, keys::SEARCH_CATALOG, cx);
    type_text(window, "is_paid", cx);
    key(window, keys::CATALOG_ACTION, cx);
    let filter = cx.update(|cx| view.read(cx).active_tab().clone());
    cx.update_window(window.into(), |_, w, cx| {
        assert_eq!(
            filter.read(cx).sql(cx),
            "SELECT *\nFROM invoices\nWHERE is_paid IS NOT DISTINCT FROM $1\nLIMIT 100"
        );
        assert!(filter.read(cx).params[0].focus_handle(cx).is_focused(w));
    })
    .unwrap();
    type_text(window, "true", cx);
    key(window, keys::RUN, cx);
    wait_for_query(&filter, cx);
    let (cols, rows) = cells(&filter, cx);
    let col = cols.iter().position(|s| s == "is_paid").unwrap();
    assert_eq!(rows.len(), 100);
    assert!(rows.iter().all(|r| r[col] == "true"));
}

#[gpui_kit::test]
fn launch_runs_restored_sql_or_the_last_history_entry_and_switches_between_two_servers(
    cx: &mut TestAppContext,
) {
    let first = support::start();
    let second = start_other();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("session.json"));
    let saved = Saved {
        tabs: vec![SavedTab {
            path: None,
            title: "Restored".into(),
            sql: "SELECT 17".into(),
            source: None,
        }],
        history: vec![Ran {
            sql: "SELECT $1 + 1 AS total".into(),
            params: vec![serde_json::json!(41)],
            at: 1,
            took_ms: 1,
            outcome: RanOutcome::Rows {
                rows: 1,
                truncated: false,
            },
        }],
        sources: vec![
            Location::Lake(first.url.clone()),
            Location::Lake(second.url.clone()),
        ],
        source: Some(Location::Lake(first.url.clone())),
        ..Saved::default()
    };
    store.save(1, &saved).unwrap();
    let (window, view, restored) = launch(None, store, cx);
    key(window, keys::LAST_RUN, cx);
    wait_for_active_query(&view, cx);
    let last = cx.update(|cx| view.read(cx).active_tab().clone());
    assert_eq!(cells(&last, cx).1, [["42"]]);
    key(window, keys::PREVIOUS_TAB, cx);
    key(window, keys::RUN, cx);
    wait_for_query(&restored, cx);
    assert_eq!(cells(&restored, cx).1, [["17"]]);
    click(window, "switch-other", cx);
    wait_for_catalog(&view, cx);
    cx.update(|cx| assert_eq!(view.read(cx).source(cx).location().address(), second.url));
    key(window, keys::OTHER_SOURCE, cx);
    wait_for_catalog(&view, cx);
    cx.update(|cx| assert_eq!(view.read(cx).source(cx).location().address(), first.url));
}

#[gpui_kit::test]
fn server_errors_survive_the_http_status_and_retry_uses_the_current_query(cx: &mut TestAppContext) {
    let service = support::start();
    let (window, _, tab) = open_at(service.url.clone(), Store::none(), cx);
    run_to_completion("SELECT 7 AS n", window, &tab, cx);
    let timeout = "A snapshot is busy.\nTry after the load finishes.";
    service.refuse("mallard-desktop", 504, timeout);
    run_to_completion("SELECT 22 AS n", window, &tab, cx);
    assert_eq!(message(window, "query-error", cx).as_deref(), Some(timeout));
    assert_eq!(cells(&tab, cx).1, [["7"]]);
    cx.update(|cx| {
        let (status, tone) = tab.read(cx).status_line(cx);
        assert_eq!(
            (status.as_ref(), tone),
            ("Showing the previous result", Tone::Warning)
        );
    });
    service.recover("mallard-desktop");
    click(window, "recover", cx);
    wait_for_query(&tab, cx);
    assert_eq!(cells(&tab, cx).1, [["22"]]);
    assert_eq!(message(window, "query-error", cx), None);
    service.refuse_text("mallard-desktop", 413, support::TOO_LARGE);
    key(window, keys::RUN, cx);
    wait_for_query(&tab, cx);
    assert_eq!(
        message(window, "query-error", cx).as_deref(),
        Some(support::TOO_LARGE)
    );
    service.refuse("mallard-desktop", 400, "A field name is required.");
    key(window, keys::RUN, cx);
    wait_for_query(&tab, cx);
    assert_eq!(
        message(window, "query-error", cx).as_deref(),
        Some("A field name is required.")
    );
    click(window, "recover", cx);
    cx.update_window(window.into(), |_, w, cx| {
        assert!(tab.read(cx).editor.focus_handle(cx).is_focused(w))
    })
    .unwrap();
}

#[gpui_kit::test]
fn catalog_and_freshness_errors_offer_independent_recovery(cx: &mut TestAppContext) {
    let service = support::start();
    let (window, view, tab) = open_at(service.url.clone(), Store::none(), cx);
    settle(cx, |cx| !loaded(&view, cx).is_empty());
    assert_eq!(loaded(&view, cx), ["shop.orders_load"]);
    service.refuse("/transforms", 503, "Load timestamps are unavailable.");
    run_to_completion("SELECT 1", window, &tab, cx);
    journeys::wait_for(
        window,
        "freshness-error",
        "Load timestamps are unavailable.",
        cx,
    );
    assert_eq!(
        message(window, "freshness-error", cx).as_deref(),
        Some("Load timestamps are unavailable.")
    );
    assert_eq!(loaded(&view, cx), ["shop.orders_load"]);
    service.refuse("mallard-desktop catalog", 503, "Catalog is rebuilding.");
    command(window, "Reload catalog", cx);
    wait_for_catalog(&view, cx);
    assert_eq!(
        message(window, "catalog-error", cx).as_deref(),
        Some("Catalog is rebuilding.")
    );
    service.recover("/transforms");
    click(window, "retry-freshness", cx);
    settle(cx, |cx| message(window, "freshness-error", cx).is_none());
    assert!(message(window, "catalog-error", cx).is_some());
    service.recover("mallard-desktop catalog");
    click(window, "retry-catalog", cx);
    wait_for_catalog(&view, cx);
    assert!(catalog_names(window, cx).contains(&"invoices".to_owned()));
}

#[gpui_kit::test]
fn failed_health_check_can_be_corrected_in_the_add_server_form(cx: &mut TestAppContext) {
    let service = support::start();
    let other = start_other();
    let (window, view, _) = open_at(service.url.clone(), Store::none(), cx);
    other.refuse("/healthz", 403, "Access to this server is restricted.");
    add_server(&other.url, window, &view, cx);
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("add-server-error").visible());
    })
    .unwrap();
    cx.update(|cx| {
        let app = view.read(cx);
        assert_eq!(
            app.source_picker
                .read(cx)
                .adding
                .as_ref()
                .unwrap()
                .error
                .as_deref(),
            Some("Access to this server is restricted.")
        );
        assert_eq!(app.source(cx).location().address(), service.url);
    });
    other.recover("/healthz");
    click(window, "add-server-confirm", cx);
    wait_for_server_check(&view, cx);
    cx.update(|cx| assert_eq!(view.read(cx).source(cx).location().address(), other.url));
}

#[gpui_kit::test]
fn export_recovery_opens_the_picker_and_quick_saves_keep_both_files(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    run_to_completion("SELECT 7 AS n", window, &tab, cx);
    let dir = tempfile::tempdir().unwrap();
    let blocked = dir.path().join("blocked");
    std::fs::write(&blocked, "keep").unwrap();
    click(window, "export-options", cx);
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.within("popup-menu").click(0usize, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|_| Some(blocked.join("rows.csv")));
    cx.run_until_parked();
    assert_eq!(
        message(window, "export-error", cx).unwrap(),
        format!(
            "Couldn’t save rows.csv in {}. Part of the path is a file, not a folder. Choose a writable folder and try again.",
            blocked.display()
        )
    );
    let path = dir.path().join("chosen.csv");
    click(window, "recover", cx);
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|_| Some(path.clone()));
    cx.run_until_parked();
    assert!(message(window, "export-error", cx).is_none());
    for name in ["query-1.csv", "query-1-2.csv"] {
        click(window, "export-csv", cx);
        cx.run_until_parked();
        let file = dir.path().join(name);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "n\n7\n");
        let note = cx.update(|cx| tab.read(cx).export_note.clone().unwrap().unwrap());
        assert_eq!(note.text, format!("Saved 1 row to {name}"));
        assert_eq!(note.file.as_deref(), Some(file.as_path()));
    }
    assert_eq!(std::fs::read_to_string(path).unwrap(), "n\n7\n");
    assert_eq!(std::fs::read_to_string(blocked).unwrap(), "keep");
}

#[gpui_kit::test]
fn state_restore_and_save_errors_reach_the_window_and_preserve_the_last_file(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    std::fs::write(&path, b"broken").unwrap();
    let (window, view, _) = open_with(Store::at(&path), cx);
    assert_eq!(
        message(window, "session-error", cx).unwrap(),
        format!(
            "Couldn’t restore the saved session. The file isn’t valid JSON. A fresh session is open, and the original is at {} for recovery.",
            path.with_extension("json.unreadable").display()
        )
    );
    assert_eq!(
        std::fs::read(path.with_extension("json.unreadable")).unwrap(),
        b"broken"
    );
    click(window, "recover-session", cx);
    let temporary = path.with_extension("json.tmp");
    std::fs::create_dir(&temporary).unwrap();
    type_text(window, " ", cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    settle(cx, |cx| message(window, "session-error", cx).is_some());
    assert!(
        message(window, "session-error", cx)
            .unwrap()
            .starts_with("Couldn’t save this session. A folder already has that name.")
    );
    key(window, keys::QUIT, cx);
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("discard-session").visible());
    })
    .unwrap();
    std::fs::remove_dir(temporary).unwrap();
    click(window, "recover-session", cx);
    assert!(path.is_file());
    assert!(!Store::at(path).restore().0.tabs.is_empty());
    drop(view);
}

#[gpui_kit::test]
fn an_unreachable_query_can_retry_the_same_address_or_choose_a_server(cx: &mut TestAppContext) {
    let address = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let (window, view, tab) = open_at(format!("http://{address}"), Store::none(), cx);
    cx.update(|cx| {
        let view = view.read(cx);
        let CatalogState::Failed(why) = &view.catalog else {
            panic!("the catalog loaded from nothing");
        };
        assert!(why.starts_with("Can't reach Mallard at"), "{why}");
        assert!(view.transforms.read(cx).graph().is_none());
    });
    run_to_completion("SELECT 17", window, &tab, cx);
    let why = message(window, "query-error", cx).unwrap();
    assert!(why.contains(&address.to_string()) && why.contains("network connection"));
    click(window, "recover", cx);
    cx.update(|cx| assert!(view.read(cx).source_picker.read(cx).open));
    key(window, "escape", cx);
    let _service = support::start_on(std::net::TcpListener::bind(address).unwrap());
    click(window, "retry-catalog", cx);
    wait_for_catalog(&view, cx);
    settle(cx, |cx| !loaded(&view, cx).is_empty());
    cx.update(|cx| assert!(matches!(view.read(cx).catalog, CatalogState::Ready(_))));
    click(window, "retry-query", cx);
    wait_for_query(&tab, cx);
    assert_eq!(cells(&tab, cx).1, [["17"]]);
}

#[gpui_kit::test]
fn local_conversion_errors_preserve_the_rows_and_focus_the_query_for_a_cast(
    cx: &mut TestAppContext,
) {
    let (window, _, tab) = open(cx);
    run_to_completion("SELECT [INTERVAL '1 day'] AS intervals", window, &tab, cx);
    click(window, "export-csv", cx);
    let export = message(window, "export-error", cx).unwrap();
    assert!(export.contains("export") && export.contains("cast it to VARCHAR"));
    command(window, "Show column summary", cx);
    let summary = message(window, "grid-error", cx).unwrap();
    assert!(summary.contains("summarize") && summary.contains("intervals"));
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.within("results").try_find("mallard-mark").is_none());
        w.within("grid-error").click("recover", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, w, cx| {
        assert!(tab.read(cx).editor.focus_handle(cx).is_focused(w));
    })
    .unwrap();
    assert_eq!(cells(&tab, cx).1.len(), 1);
}

#[gpui_kit::test]
fn releasing_the_window_closes_its_local_database_before_results_are_dropped(
    cx: &mut TestAppContext,
) {
    let (window, view, tab) = open(cx);
    run_to_completion("SELECT 1", window, &tab, cx);
    let local = cx.update(|cx| view.read(cx).local.clone());
    assert!(local.with(|_| Ok(())).is_ok());
    cx.update_window(window.into(), |_, w, _| w.remove_window())
        .unwrap();
    cx.update(|_| drop(view));
    cx.run_until_parked();
    assert!(local.with(|_| Ok(())).is_err());
    drop(tab);
}
