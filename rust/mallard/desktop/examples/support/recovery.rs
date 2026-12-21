use super::{Shots, layouts::Layout, support};
use gpui_kit::test::TestWindowExt as _;
use mallard_desktop::{
    app::keys, app::saved::Store, workbench::local::Export, workbench::tab::ResultView,
};

pub fn capture(dir: &str, layout: Option<Layout>) {
    let service = support::start();
    let files = tempfile::tempdir().unwrap();
    let state = files.path().join("session.json");
    std::fs::write(&state, "incomplete session").unwrap();
    let (shots, mut cx) = Shots::open(dir, service.url.clone(), Store::at(&state), layout);
    let handle = shots.handle;
    shots.settle(&mut cx);
    shots.pair(&mut cx, "restore", "session-error");
    cx.update_window(handle, |_, w, cx| w.click("recover-session", cx))
        .unwrap();

    shots.run(
        &mut cx,
        "SELECT channel, count(*) AS invoices\nFROM invoices\nGROUP BY channel\nORDER BY invoices DESC",
    );
    cx.update_window(handle, |_, w, cx| {
        w.click(("catalog", 2usize), cx);
    })
    .unwrap();
    shots.pair(&mut cx, "catalog-actions", "Changes");
    let tab = shots.tab(&mut cx);
    cx.update(|cx| {
        tab.update(cx, |t, cx| {
            t.export_to(files.path().join("report.csv"), Export::Csv, cx)
        })
    });
    shots.settle(&mut cx);
    cx.update_window(handle, |_, w, cx| w.click("export-csv", cx))
        .unwrap();
    shots.settle(&mut cx);
    assert!(files.path().join("query-1.csv").is_file());
    cx.update_window(handle, |_, w, cx| w.click("export-options", cx))
        .unwrap();
    shots.pair(&mut cx, "export-options", "popup-menu");
    shots.key(&mut cx, "escape");

    shots.key(&mut cx, keys::PALETTE);
    shots.input(&mut cx, "run last query");
    shots.pair(&mut cx, "last-query", "command");
    shots.key(&mut cx, "escape");

    let refused = "The snapshot is being published.\nRetry when the current load finishes.";
    service.refuse("mallard-desktop", 504, refused);
    shots.run(
        &mut cx,
        "SELECT channel, count(*) AS invoices\nFROM invoices\nGROUP BY channel\nORDER BY invoices DESC",
    );
    shots.pair(&mut cx, "query-refused", "query-error");
    service.refuse_text("mallard-desktop", 413, support::TOO_LARGE);
    shots.key(&mut cx, keys::RUN);
    shots.pair(&mut cx, "request-too-large", "query-error");
    service.recover("mallard-desktop");
    shots.key(&mut cx, keys::RUN);

    shots.key(&mut cx, keys::SEARCH_CATALOG);
    shots.input(&mut cx, "is_paid");
    shots.key(&mut cx, keys::CATALOG_ACTION);
    shots.input(&mut cx, "true");
    shots.split(&mut cx);
    shots.pair(&mut cx, "column-filter", "results");
    shots.key(&mut cx, keys::RUN);
    shots.key(&mut cx, keys::SEARCH_CATALOG);
    shots.key(&mut cx, "escape");

    service.refuse(
        "/transforms",
        503,
        "Load timestamps are temporarily unavailable.",
    );
    cx.update(|cx| shots.view.update(cx, |app, cx| app.load_freshness(cx)));
    shots.pair(&mut cx, "freshness-error", "freshness-error");
    service.recover("/transforms");
    cx.update(|cx| shots.view.update(cx, |app, cx| app.load_freshness(cx)));
    service.refuse(
        "mallard-desktop catalog",
        503,
        "The catalog is being rebuilt.",
    );
    cx.update(|cx| shots.view.update(cx, |app, cx| app.load_catalog(cx)));
    shots.pair(&mut cx, "catalog-error", "catalog-error");
    service.recover("mallard-desktop catalog");
    cx.update(|cx| shots.view.update(cx, |app, cx| app.load_catalog(cx)));

    let blocked = files.path().join("read-only-folder");
    std::fs::write(&blocked, "occupied").unwrap();
    let tab = shots.tab(&mut cx);
    cx.update(|cx| {
        tab.update(cx, |t, cx| {
            t.export_to(blocked.join("rows.csv"), Export::Csv, cx)
        })
    });
    shots.pair(&mut cx, "export-error", "export-error");

    shots.run(&mut cx, "SELECT [INTERVAL '1 day'] AS intervals");
    shots.show_view(&mut cx, ResultView::Summary);
    shots.pair(&mut cx, "summary-error", "grid-error");
    shots.show_view(&mut cx, ResultView::Rows);
    shots.run(
        &mut cx,
        "SELECT channel, count(*) AS invoices\nFROM invoices\nGROUP BY channel",
    );

    let temporary = state.with_extension("json.tmp");
    std::fs::create_dir(&temporary).unwrap();
    shots.type_sql(&mut cx, "SELECT channel FROM invoices LIMIT 10");
    shots.input(&mut cx, " ");
    shots.pair(&mut cx, "session-save", "session-error");
    shots.key(&mut cx, keys::QUIT);
    shots.pair(&mut cx, "session-close", "discard-session");
    std::fs::remove_dir(&temporary).unwrap();

    cx.update(|cx| shots.view.update(cx, |app, cx| app.shut_down(cx)));
    drop(cx);
    let (shots, mut cx) = Shots::open(dir, "http://127.0.0.1:9".into(), Store::none(), layout);
    shots.run(&mut cx, "SELECT channel FROM invoices LIMIT 10");
    shots.pair(&mut cx, "connection-error", "query-error");
    shots.try_to_add(&mut cx, "http://localhost:9");
    shots.pair(&mut cx, "add-server-error", "add-server-error");
    cx.update(|cx| shots.view.update(cx, |app, cx| app.shut_down(cx)));
}
