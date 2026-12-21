use super::*;
use journeys::wait_for;

#[gpui_kit::test]
fn a_stale_save_keeps_the_edit_until_it_is_saved_over_the_new_version(cx: &mut TestAppContext) {
    let service = support::start();
    let (window, view) = start(Some(service.url.clone()), Store::none(), cx);
    wait_for_catalog(&view, cx);
    command(window, "Go to Transforms", cx);
    assert_eq!(cx.update(|cx| view.read(cx).page), Page::Transforms);
    wait_for(window, "project-line", "clean is failing", cx);

    click(window, ("transform-project", 1usize), cx);
    click(window, ("transform-node", 1usize), cx);
    tab(window, 1, cx);
    shown(window, "edit-sql", cx);
    click(window, "edit-sql", cx);
    type_text(window, " -- mine", cx);
    tab(window, 2, cx);
    tab(window, 1, cx);
    service.transforms.bump(support::transforms::ORDERS);
    click(window, "save-sql", cx);
    wait_for(window, "transform-problem", "is at version 2, not 1", cx);
    assert!(
        !service
            .transforms
            .sql(support::transforms::ORDERS)
            .contains("mine")
    );

    click(window, "reload-transform", cx);
    wait_for(window, "transform-notice", "Loaded version 2", cx);
    click(window, "save-sql", cx);
    settle(cx, |_| {
        service
            .transforms
            .sql(support::transforms::ORDERS)
            .contains("-- mine")
    });
    shown(window, "edit-sql", cx);
}

fn shown(window: WindowHandle<Root>, id: &'static str, cx: &mut TestAppContext) {
    settle(cx, |cx| {
        cx.update_window(window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.try_find(id).is_some_and(|e| e.visible())
        })
        .unwrap()
    });
}

#[gpui_kit::test]
fn without_run_access_the_runs_tab_says_so(cx: &mut TestAppContext) {
    let service = support::start();
    service.transforms.hide_runs();
    let (window, view) = start(Some(service.url.clone()), Store::none(), cx);
    wait_for_catalog(&view, cx);
    command(window, "Go to Transforms", cx);
    wait_for(window, "project-line", "clean is failing", cx);
    click(window, ("transform-project", 1usize), cx);
    click(window, ("transform-node", 1usize), cx);
    tab(window, 3, cx);
    wait_for(window, "runs-hidden", "Ask an admin for run access", cx);
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("runs-error").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn selecting_a_load_shows_its_source_schema_and_copy_targets(cx: &mut TestAppContext) {
    let service = support::start();
    let (window, view) = start(Some(service.url.clone()), Store::none(), cx);
    wait_for_catalog(&view, cx);
    command(window, "Go to Transforms", cx);
    wait_for(window, "project-line", "clean is failing", cx);
    click(window, ("transform-project", 1usize), cx);
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        for (ix, label) in [
            (3usize, "Source Cloudflare R2"),
            (4, "Copy target Cloudflare R2 Data Catalog"),
            (5, "Copy target AWS Glue"),
        ] {
            let node = w.find(("transform-node", ix));
            assert!(node.label().unwrap().starts_with(label));
            assert_eq!(node.disabled(), Some(true));
        }
    })
    .unwrap();
    click(window, ("transform-node", 0usize), cx);
    wait_for(window, "transform-detail", "east / retail", cx);
    let rows = journeys::painted(window, "transform-detail", cx);
    for value in [
        "Source",
        "Cloudflare R2 · shop-inbox",
        "Cloudflare R2 Data Catalog · east / retail",
        "AWS Glue · order_history",
        "Iceberg tables on S3",
        "orders/",
        "returns/",
        "exchanges/",
        "3-day lookback",
        "lake.shop.orders_load",
        "Copies to",
    ] {
        assert!(
            rows.iter().any(|text| text.contains(value)),
            "{value} missing from {rows:?}"
        );
    }
    assert!(rows.iter().any(|text| text.contains("retail.orders_load")));
    click(window, ("transform-node", 1usize), cx);
    let rows = journeys::painted(window, "transform-detail", cx);
    assert!(rows.iter().any(|text| text == "lake.shop.orders"));
    assert!(
        !rows
            .iter()
            .any(|text| text == "Source" || text.contains("AWS Glue"))
    );
}

fn tab(window: WindowHandle<Root>, ix: usize, cx: &mut TestAppContext) {
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.within("transform-tabs").click(ix, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_listing_timeout_explains_why_checks_did_not_run(cx: &mut TestAppContext) {
    let service = support::start();
    service.transforms.failed_order_load(false);
    let (window, view) = start(Some(service.url.clone()), Store::none(), cx);
    wait_for_catalog(&view, cx);
    command(window, "Go to Transforms", cx);
    wait_for(window, "project-line", "orders_load is failing", cx);
    click(window, ("transform-node", 0usize), cx);
    wait_for(window, "transform-note", "timed out while listing", cx);
    wait_for(window, "transform-note", "External copies are paused", cx);
    click(window, "toggle-error", cx);
    wait_for(window, "transform-note", "retries exhausted", cx);
    tab(window, 2, cx);
    wait_for(window, ("transform-check", 0usize), "No result", cx);
}

#[gpui_kit::test]
fn a_recovered_listing_shows_the_unresolved_check(cx: &mut TestAppContext) {
    let service = support::start();
    service.transforms.failed_order_load(true);
    let (window, view) = start(Some(service.url.clone()), Store::none(), cx);
    wait_for_catalog(&view, cx);
    command(window, "Go to Transforms", cx);
    wait_for(window, "project-line", "orders_load is failing", cx);
    click(window, ("transform-node", 0usize), cx);
    wait_for(window, "transform-note", "The ids check returned rows", cx);
    wait_for(window, "transform-note", "External copies are paused", cx);
    click(window, "inspect-checks", cx);
    wait_for(window, ("transform-check", 0usize), "Failed", cx);
}

#[gpui_kit::test]
fn inspect_a_failed_check_without_editing_sql(cx: &mut TestAppContext) {
    let service = support::start();
    let (window, view) = start(Some(service.url.clone()), Store::none(), cx);
    wait_for_catalog(&view, cx);
    command(window, "Go to Transforms", cx);
    wait_for(window, "project-line", "clean is failing", cx);
    click(window, ("transform-node", 0usize), cx);
    wait_for(window, "transform-note", "rolled back", cx);
    wait_for(window, "transform-note", "sessions", cx);
    click(window, "inspect-checks", cx);
    wait_for(window, ("transform-check", 0usize), "Failed", cx);
    click(window, ("check-sql", 0usize), cx);
    shown(window, "check-editor", cx);
    click(window, ("check-sql", 0usize), cx);
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("check-editor").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn switching_outputs_shows_only_the_selected_tables_targets(cx: &mut TestAppContext) {
    let service = support::start();
    let (window, view) = start(Some(service.url.clone()), Store::none(), cx);
    wait_for_catalog(&view, cx);
    command(window, "Go to Transforms", cx);
    wait_for(window, "project-line", "clean is failing", cx);
    click(window, ("transform-project", 1usize), cx);
    click(window, ("transform-node", 2usize), cx);
    wait_for(window, "output-tables", "shop.weekly_totals", cx);
    wait_for(
        window,
        "transform-detail",
        "order_history · 1 of 2 tables",
        cx,
    );
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("transform-preview").is_none());
        assert_eq!(
            w.find(("transform-node", 2usize)).label(),
            Some("totals, 2 tables")
        );
        assert!(
            w.find(("select-output", 0usize))
                .label()
                .unwrap()
                .contains("AWS Glue")
        );
        assert!(
            !w.find(("select-output", 1usize))
                .label()
                .unwrap()
                .contains("AWS Glue")
        );
    })
    .unwrap();
    click(window, ("select-output", 0usize), cx);
    wait_for(window, "transform-detail", "order_history.daily_totals", cx);
    click(window, "back-to-outputs", cx);
    click(window, ("select-output", 1usize), cx);
    wait_for(window, "transform-detail", "lake.shop.weekly_totals", cx);
    wait_for(
        window,
        "transform-detail",
        "No external copy configured",
        cx,
    );
}

#[gpui_kit::test]
fn a_warning_keeps_the_commit_and_links_to_its_result(cx: &mut TestAppContext) {
    let service = support::start();
    service.transforms.warn_on_ids();
    let (window, view) = start(Some(service.url.clone()), Store::none(), cx);
    wait_for_catalog(&view, cx);
    command(window, "Go to Transforms", cx);
    wait_for(window, "project-line", "clean is failing", cx);
    click(window, ("transform-project", 1usize), cx);
    click(window, ("transform-node", 1usize), cx);
    wait_for(window, "transform-note", "ids check returned rows", cx);
    assert!(
        !journeys::painted(window, "transform-note", cx)
            .iter()
            .any(|s| s.contains("rolled back"))
    );
    click(window, "inspect-checks", cx);
    wait_for(window, ("transform-check", 0usize), "Warning", cx);
}

#[gpui_kit::test]
fn filtering_a_large_group_preserves_the_search_when_leaving_the_preview(cx: &mut TestAppContext) {
    let service = support::start();
    service.transforms.add_archive();
    let (window, view) = start(Some(service.url.clone()), Store::none(), cx);
    wait_for_catalog(&view, cx);
    command(window, "Go to Transforms", cx);
    wait_for(window, "project-line", "clean is failing", cx);
    click(window, ("transform-project", 2usize), cx);
    wait_for(window, "output-tables", "support.archive_01", cx);
    click(window, "close-transform", cx);
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("output-tables").is_none());
    })
    .unwrap();
    click(window, ("transform-node", 0usize), cx);
    wait_for(window, "output-tables", "support.archive_01", cx);
    click(window, "filter-outputs", cx);
    type_text(window, "doesnotexist", cx);
    wait_for(window, "output-tables", "No matching tables.", cx);
    key(
        window,
        if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        },
        cx,
    );
    type_text(window, "ArChive_5", cx);
    wait_for(window, "output-tables", "support.archive_50", cx);
    key(window, "down", cx);
    key(window, "enter", cx);
    wait_for(window, "transform-detail", "lake.support.archive_51", cx);
    shown(window, "open-in-explore", cx);
    key(window, "escape", cx);
    wait_for(window, "output-tables", "support.archive_50", cx);
    assert!(
        !journeys::painted(window, "output-tables", cx)
            .iter()
            .any(|s| s == "support.archive_01")
    );
    click(window, ("select-output", 49usize), cx);
    click(window, "open-in-explore", cx);
    assert_eq!(cx.update(|cx| view.read(cx).page), Page::Explore);
}
