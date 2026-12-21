use super::*;
use mallard_sources::Source;

#[gpui_kit::test]
fn a_duckdb_file_tab_queries_the_file_while_other_tabs_keep_the_lake(cx: &mut TestAppContext) {
    let files = tempfile::tempdir().unwrap();
    let path = files.path().join("shop.duckdb");
    duckdb::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE orders AS SELECT i AS id, i * 2 AS total FROM range(5) t(i)")
        .unwrap();
    let service = support::start();
    let store = Store::at(files.path().join("state").join("state.json"));
    let (window, view, lake_tab) = open_at(service.url.clone(), store.clone(), cx);
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |app, cx| app.new_tab("", window, cx))
    })
    .unwrap();
    let file_tab = cx.update(|cx| view.read(cx).active_tab().clone());
    cx.update(|cx| {
        let picker = view.read(cx).source_picker.clone();
        picker.update(cx, |picker, cx| picker.open_file(path.clone(), cx))
    });
    settle(cx, |cx| {
        cx.update(|cx| view.read(cx).source_picker.read(cx).opening.is_none())
    });
    wait_for_catalog(&view, cx);

    let file = Location::DuckDbFile(path.clone());
    cx.update(|cx| {
        let app = view.read(cx);
        assert_eq!(app.active_tab(), &file_tab);
        assert_eq!(app.source(cx).location(), file);
        assert_eq!(
            lake_tab.read(cx).location(),
            Location::Lake(service.url.clone())
        );
    });
    assert_eq!(tables(&view, cx), ["orders"]);
    click(window, ("catalog", 1usize), cx);
    click(window, "Preview", cx);
    wait_for_catalog_and_query(&view, cx);
    let preview = cx.update(|cx| view.read(cx).active_tab().clone());
    cx.update(|cx| assert_eq!(preview.read(cx).sql(cx), "SELECT *\nFROM orders\nLIMIT 100"));
    assert_eq!(cells(&preview, cx).1.len(), 5);
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |app, cx| app.close_tab(2, window, cx))
    })
    .unwrap();
    let title = gpui_kit::VisualTestContext::from_window(window.into(), cx).window_title();
    assert_eq!(title.unwrap(), "Mallard — shop.duckdb");

    run_to_completion(
        "SELECT sum(total) AS total FROM orders",
        window,
        &file_tab,
        cx,
    );
    assert_eq!(cells(&file_tab, cx).1, [["20"]]);
    cx.update(|cx| {
        let (status, _) = file_tab.read(cx).status_line(cx);
        assert!(!status.contains("snapshot"), "{status}");
    });
    for location in [Location::Lake(service.url.clone()), file.clone()] {
        cx.update_window(window.into(), |_, window, cx| {
            view.update(cx, |app, cx| app.switch_source(&location, window, cx))
        })
        .unwrap();
        wait_for_catalog(&view, cx);
        cx.update(|cx| {
            let tab = file_tab.read(cx);
            assert!(tab.table.read(cx).delegate().result.is_none());
            assert!(matches!(tab.run_state, RunState::Idle));
        });
    }
    run_to_completion("DELETE FROM orders", window, &file_tab, cx);
    assert!(cx.update(|cx| matches!(file_tab.read(cx).run_state, RunState::Failed(_))));

    key(window, keys::PREVIOUS_TAB, cx);
    wait_for_catalog(&view, cx);
    assert!(tables(&view, cx).contains(&"invoices".to_owned()));
    run_to_completion("SELECT 7 AS seven", window, &lake_tab, cx);
    assert_eq!(cells(&lake_tab, cx).1, [["7"]]);

    assert!(gpui_kit::VisualTestContext::from_window(window.into(), cx).simulate_close());
    assert!(!files.path().join("state").join("journal.json").exists());
    let (_, again, _) = launch(None, store, cx);
    cx.update(|cx| {
        let app = again.read(cx);
        assert_eq!(
            app.source(cx).location(),
            Location::Lake(service.url.clone())
        );
        assert_eq!(app.tabs[1].read(cx).location(), file);
        assert!(app.source_picker.read(cx).sources.contains(&file));
    });
}

fn wait_for_catalog_and_query(view: &Entity<MallardWindow>, cx: &mut TestAppContext) {
    settle(cx, |cx| !shown(view, cx).iter().any(|s| s == "Loading…"));
    wait_for_active_query(view, cx);
}

fn expand(
    window: WindowHandle<Root>,
    view: &Entity<MallardWindow>,
    label: &str,
    cx: &mut TestAppContext,
) {
    let ix = cx.update(|cx| {
        let tree = view.read(cx).tree.read(cx);
        (0..)
            .map_while(|i| tree.entry(i))
            .position(|entry| entry.item().label == label)
            .unwrap_or_else(|| panic!("{label} in the catalog"))
    });
    click(window, ("catalog", ix), cx);
    wait_for_catalog_and_query(view, cx);
}

fn shown(view: &Entity<MallardWindow>, cx: &mut TestAppContext) -> Vec<String> {
    cx.update(|cx| {
        let tree = view.read(cx).tree.read(cx);
        (0..)
            .map_while(|i| tree.entry(i))
            .map(|entry| entry.item().label.to_string())
            .collect()
    })
}

#[gpui_kit::test]
fn a_foundry_tab_connects_with_a_token_browses_on_demand_and_queries_by_path(
    cx: &mut TestAppContext,
) {
    mallard_desktop::sources::keychain::use_memory_for_tests();
    let (foundry, requests) = support::foundry::start();
    let files = tempfile::tempdir().unwrap();
    let store = Store::at(files.path().join("state.json"));
    let service = support::start();
    let (window, view, _) = open_at(service.url.clone(), store.clone(), cx);
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |app, cx| app.new_tab("", window, cx))
    })
    .unwrap();
    let tab = cx.update(|cx| view.read(cx).active_tab().clone());

    command(window, "Show sources", cx);
    click(window, "connect-foundry", cx);
    cx.update_window(window.into(), |_, window, cx| {
        let picker = view.read(cx).source_picker.clone();
        let form = picker.read(cx).connecting.as_ref().unwrap();
        let (url, token) = (form.url.clone(), form.token.clone());
        url.update(cx, |input, cx| input.set_value(&foundry, window, cx));
        token.update(cx, |input, cx| {
            input.set_value(support::foundry::TOKEN, window, cx)
        });
    })
    .unwrap();
    click(window, "connect-foundry-confirm", cx);
    settle(cx, |cx| {
        cx.update(|cx| view.read(cx).source_picker.read(cx).connecting.is_none())
    });
    wait_for_catalog(&view, cx);

    let location = Location::Foundry(foundry);
    cx.update(|cx| assert_eq!(view.read(cx).source(cx).location(), location));
    assert_eq!(shown(&view, cx), ["Datasets", "Ontology"]);
    expand(window, &view, "Datasets", cx);
    assert_eq!(shown(&view, cx), ["Datasets", "Demo", "Ontology"]);
    expand(window, &view, "Demo", cx);
    expand(window, &view, "Shop", cx);
    assert_eq!(
        shown(&view, cx),
        [
            "Datasets",
            "Demo",
            "Shop",
            "returns",
            "Load more",
            "Ontology"
        ]
    );
    expand(window, &view, "Load more", cx);
    assert_eq!(
        shown(&view, cx),
        [
            "Datasets", "Demo", "Shop", "raw", "orders", "returns", "Ontology"
        ]
    );
    assert!(
        !requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.contains("raw/children") || r.contains("ontologies"))
    );
    let index = |name: &str, cx: &mut TestAppContext| {
        shown(&view, cx).iter().position(|n| n == name).unwrap()
    };
    let check_preview = |name: &str, rows: usize, cx: &mut TestAppContext| {
        wait_for_catalog_and_query(&view, cx);
        let preview = cx.update(|cx| view.read(cx).active_tab().clone());
        cx.update(|cx| {
            assert_eq!(preview.read(cx).location(), location);
            assert!(matches!(
                preview.read(cx).run_state,
                RunState::Done {
                    truncated: false,
                    ..
                }
            ));
            assert_eq!(
                preview.read(cx).sql(cx),
                format!("SELECT *\nFROM `{name}`\nLIMIT 100")
            );
        });
        assert_eq!(cells(&preview, cx).1.len(), rows);
    };
    let hold = requests.lock().unwrap();
    let orders = index("orders", cx);
    click(window, ("catalog", orders), cx);
    super::item_menu::right_click(window, ("catalog", orders), cx);
    drop(hold);
    wait_for_catalog_and_query(&view, cx);
    assert_eq!(&shown(&view, cx)[5..8], ["id", "customer", "total"]);
    super::item_menu::choose(window, "Preview", cx);
    check_preview("/Demo/Shop/orders", 12, cx);
    expand(window, &view, "returns", cx);
    assert_eq!(&shown(&view, cx)[8..11], ["returns", "order_id", "reason"]);
    click(window, "Preview", cx);
    check_preview("/Demo/Shop/returns", 4, cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.visible() && text.text() == "virtual table")
        );
    })
    .unwrap();
    let actions = super::journeys::painted(window, "table-actions", cx).join(" ");
    assert!(
        !actions.contains("Summarize") && !actions.contains("Changes"),
        "{actions}"
    );

    key(window, keys::SEARCH_CATALOG, cx);
    type_text(window, "/Demo/Shop/raw/events", cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(350));
    super::journeys::wait_for(window, "catalog-results", "/Demo/Shop/raw/events", cx);
    key(window, "escape", cx);
    expand(window, &view, "raw", cx);
    expand(window, &view, "events", cx);
    click(window, "Preview", cx);
    check_preview("/Demo/Shop/raw/events", 100, cx);
    key(window, keys::SEARCH_CATALOG, cx);
    type_text(window, "raw/events", cx);
    assert_eq!(
        catalog_names(window, cx),
        ["Datasets", "Demo", "Shop", "raw", "events"]
    );
    key(window, "escape", cx);
    super::item_menu::right_click(window, ("catalog", index("archive", cx)), cx);
    super::item_menu::choose(window, "Preview", cx);
    wait_for_catalog_and_query(&view, cx);
    assert!(!super::journeys::painted(window, "query-error", cx).is_empty());
    for label in ["Ontology", "Commerce", "Customer"] {
        expand(window, &view, label, cx);
    }
    let object = index("Customer", cx);
    assert_eq!(&shown(&view, cx)[object..], ["Customer", "id", "name"]);
    click(window, "Preview", cx);
    check_preview("ri.ontology.main.object-type.customer", 100, cx);
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |app, cx| app.select_tab(1, window, cx))
    })
    .unwrap();
    super::item_menu::right_click(window, ("catalog", object), cx);
    super::item_menu::choose(window, "Insert name", cx);
    cx.update(|cx| {
        assert_eq!(
            tab.read(cx).sql(cx),
            "`ri.ontology.main.object-type.customer`"
        )
    });

    run_to_completion(
        "SELECT customer, sum(total) AS total FROM `/Demo/Shop/orders` GROUP BY customer ORDER BY customer",
        window,
        &tab,
        cx,
    );
    assert_eq!(
        cells(&tab, cx).1,
        [["ada", "27.0"], ["alan", "39.0"], ["grace", "33.0"]]
    );
    run_to_completion(
        "SELECT count(*) AS n FROM `/Demo/Shop/returns`",
        window,
        &tab,
        cx,
    );
    assert_eq!(cells(&tab, cx).1, [["4"]]);
    run_to_completion("SELECT missing FROM `/Demo/Shop/orders`", window, &tab, cx);
    assert!(cx.update(|cx| matches!(tab.read(cx).run_state, RunState::Failed(_))));

    assert!(gpui_kit::VisualTestContext::from_window(window.into(), cx).simulate_close());
    let (_, again, _) = launch(None, store, cx);
    cx.update(|cx| {
        let app = again.read(cx);
        assert!(matches!(app.tabs[1].read(cx).source(), Source::Foundry(_)));
        assert_eq!(
            app.tabs[0].read(cx).location(),
            Location::Lake(service.url.clone())
        );
    });
}

#[gpui_kit::test]
#[ignore = "reads a real Foundry stack and calls a real model"]
fn foundry_live_query_and_bill_answer_from_the_local_journal(cx: &mut TestAppContext) {
    use mallard_desktop::{
        app::saved::{Saved, SavedTab},
        ask::{agents::AgentChoice, models},
        sources::accounts::{Account, Kind},
    };
    use std::time::{Duration, Instant};
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let (url, token, dataset) = (
        var("FOUNDRY_URL"),
        var("FOUNDRY_TOKEN"),
        var("FOUNDRY_DATASET"),
    );
    mallard_desktop::sources::keychain::use_memory_for_tests();
    let foundry = Account::foundry(&url).unwrap();
    foundry.store(&token).unwrap();
    let mut accounts = vec![foundry.clone()];
    let kind = match std::env::var("ANTHROPIC_API_KEY") {
        Ok(key) => {
            Account::AnthropicApiKey.store(&key).unwrap();
            accounts.push(Account::AnthropicApiKey);
            Kind::AnthropicApiKey
        }
        Err(_) => Kind::FoundryToken,
    };
    let model = std::env::var("MALLARD_ASK_MODEL").unwrap_or_else(|_| models::default_model(kind));
    let location = Location::Foundry(foundry.stack().unwrap().to_owned());
    let state = tempfile::tempdir().unwrap();
    let store = Store::at(state.path().join("state.json"));
    store
        .save(
            1,
            &Saved {
                tabs: vec![SavedTab {
                    path: None,
                    title: "Foundry".into(),
                    sql: String::new(),
                    source: Some(location.clone()),
                }],
                sources: vec![location.clone()],
                source: Some(location.clone()),
                agent: AgentChoice::Bill {
                    account: kind,
                    model,
                },
                accounts,
                ..Saved::default()
            },
        )
        .unwrap();
    let service = support::start();
    let (w, view, tab) = open_at(service.url.clone(), store, cx);
    cx.update(|cx| assert_eq!(tab.read(cx).location(), location));
    assert!(cx.update(|cx| matches!(view.read(cx).catalog, CatalogState::Ready(_))));
    eprintln!("catalog: {} sections", shown(&view, cx).len());

    let sql = format!("SELECT * FROM `{dataset}` LIMIT 5");
    run(&sql, w, &tab, cx);
    let start = Instant::now();
    while cx.update(|cx| tab.read(cx).is_running()) {
        cx.run_until_parked();
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "query did not finish"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let (columns, rows) = cells(&tab, cx);
    eprintln!(
        "query: {} columns, {} rows in {:.1}s",
        columns.len(),
        rows.len(),
        start.elapsed().as_secs_f64()
    );
    assert!(!rows.is_empty());

    let question = std::env::var("MALLARD_ASK_QUESTION").unwrap_or_else(|_| format!(
        "How many rows does the Foundry dataset at {dataset} have? Run one count query, then record the answer citing its step."
    ));
    key(w, keys::ASK, cx);
    type_text(w, &question, cx);
    key(w, "enter", cx);
    let journal = state.path().join("journal.json");
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        let entries: serde_json::Value = std::fs::read(&journal)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if let Some(entry) = entries.as_array().and_then(|e| e.last())
            && entry["journey"]["answer"].is_string()
        {
            let steps = entry["steps"].as_array().unwrap();
            let cited = entry["journey"]["stepIds"].as_array().unwrap();
            assert!(!cited.is_empty());
            assert!(
                cited
                    .iter()
                    .all(|id| steps.iter().any(|s| &s["id"] == id && s["error"].is_null()))
            );
            assert_eq!(entry["source"]["foundry"], foundry.stack().unwrap());
            command(w, &format!("Show {NOTEBOOK}"), cx);
            super::journeys::wait_for(w, "journey-detail", "Local", cx);
            super::journeys::wait_for(w, "journey-detail", "Answered", cx);
            eprintln!(
                "Bill ({kind:?}): answered in {:.1}s with {} steps, citing {}",
                start.elapsed().as_secs_f64(),
                steps.len(),
                cited.len()
            );
            return;
        }
        let notice = super::journeys::painted(w, "ask-notice", cx);
        assert!(notice.is_empty(), "{}", notice.join(" "));
        assert!(
            start.elapsed() < Duration::from_secs(240),
            "no answer from Bill"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[gpui_kit::test]
fn switching_to_another_stack_requests_its_own_token(cx: &mut TestAppContext) {
    use mallard_desktop::{
        app::saved::Saved,
        sources::{accounts::Account, keychain},
    };

    keychain::use_memory_for_tests();
    let account = Account::foundry("https://first.example").unwrap();
    account.store("synthetic").unwrap();
    let service = support::start();
    let (other, requests) = support::foundry::start();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("state.json"));
    store
        .save(
            1,
            &Saved {
                sources: vec![
                    Location::Lake(service.url.clone()),
                    Location::Foundry(other.clone()),
                ],
                accounts: vec![account],
                ..Saved::default()
            },
        )
        .unwrap();
    let (window, view, _) = open_at(service.url.clone(), store, cx);
    command(window, "Show sources", cx);
    click(window, ("source", 1usize), cx);
    assert!(requests.lock().unwrap().is_empty());
    cx.update(|cx| {
        let app = view.read(cx);
        assert_eq!(
            app.source(cx).location(),
            Location::Lake(service.url.clone())
        );
        let picker = app.source_picker.read(cx);
        assert!(picker.open);
        let form = picker.connecting.as_ref().unwrap();
        assert_eq!(form.url.read(cx).value().to_string(), other);
        assert!(form.token.read(cx).value().is_empty());
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("foundry-form").visible());
        assert!(window.find("connect-foundry-confirm").visible());
    })
    .unwrap();
}
