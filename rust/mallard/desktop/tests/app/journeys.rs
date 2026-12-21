use super::*;
use gpui_kit::{ElementId, base::test_support};
use serde_json::{Value, json};
use std::{
    net::TcpListener,
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) fn painted(
    window: WindowHandle<Root>,
    id: impl Into<ElementId>,
    cx: &mut TestAppContext,
) -> Vec<String> {
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        let Some(region) = w.try_find(id) else {
            return vec![];
        };
        test_support::texts(w)
            .iter()
            .filter(|t| t.visible() && t.path().starts_with(region.path()))
            .map(|t| t.text().to_owned())
            .collect()
    })
    .unwrap()
}

pub(super) fn ask_view(window: WindowHandle<Root>, ix: usize, cx: &mut TestAppContext) {
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.within("ask-views").click(ix, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

pub(super) fn wait_for(
    window: WindowHandle<Root>,
    id: impl Into<ElementId>,
    expected: &str,
    cx: &mut TestAppContext,
) {
    let id = id.into();
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        let texts = painted(window, id.clone(), cx);
        if texts.iter().any(|text| text.contains(expected)) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "{expected:?} missing in {id:?}: {texts:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[gpui_kit::test]
fn journeys_arrive_and_fill_in_live_and_citations_run_the_cited_sql(cx: &mut TestAppContext) {
    let service = Arc::new(support::start());
    service.journey("Earlier question", None);
    let (w, app, _) = open_at(service.url.clone(), Store::none(), cx);
    command(w, &format!("Show {NOTEBOOK}"), cx);
    wait_for(w, ("journey", 0usize), "Earlier question", cx);
    let id = service.journey("Which values were sampled?", Some("Sampler"));
    wait_for(w, ("journey", 0usize), "Which values", cx);
    let row = painted(w, ("journey", 0usize), cx);
    assert!(
        row.iter()
            .any(|s| s.contains("Sampler") && s.contains("analyst"))
    );
    assert!(row.iter().any(|s| s.contains("UTC")));
    assert!(row.iter().any(|s| s == "Unanswered"));
    click(w, ("journey", 0usize), cx);
    wait_for(w, "journey-detail", "No steps recorded yet.", cx);
    let sql = "SELECT $1 AS sample, 106 AS sample";
    let release = service.hold_next_step();
    let thread = std::thread::spawn({
        let service = service.clone();
        let id = id.clone();
        move || service.step(&id, sql, json!(["42"]))
    });
    wait_for(w, ("journey-step", 1usize), "Running…", cx);
    wait_for(w, ("journey-step", 1usize), sql, cx);
    drop(release);
    let first = thread.join().unwrap();
    wait_for(w, ("first-rows", 1usize), "42", cx);
    wait_for(w, ("first-rows", 1usize), "106", cx);
    wait_for(w, ("first-rows", 1usize), "VARCHAR", cx);
    wait_for(w, ("first-rows", 1usize), "INTEGER", cx);
    assert_eq!(
        painted(w, ("first-rows", 1usize), cx)
            .iter()
            .filter(|v| v.as_str() == "sample")
            .count(),
        2
    );
    wait_for(w, ("journey-step", 1usize), "1 row ·", cx);
    let second = service.step(&id, "SELECT 27 AS other", json!([]));
    wait_for(w, ("first-rows", 2usize), "27", cx);
    service.answer(&id, "Two values were sampled.", &[&second, &first]);
    wait_for(w, "journey-answer", "Two values were sampled.", cx);
    cx.update_window(w.into(), |_, w, _| {
        let answer = w.within("journey-answer");
        let cited = |n| answer.find(("citation", n)).bounds().left();
        assert!(cited(2usize) < cited(1usize));
    })
    .unwrap();

    click(w, "back-to-journeys", cx);
    item_menu::right_click(w, ("journey", 0usize), cx);
    item_menu::choose(w, "Copy answer", cx);
    assert_eq!(item_menu::clipboard(cx), "Two values were sampled.");
    click(w, ("journey", 0usize), cx);
    item_menu::right_click(w, ("journey-step", 1usize), cx);
    item_menu::choose(w, "Copy SQL", cx);
    assert_eq!(item_menu::clipboard(cx), sql);
    click(w, ("citation", 1usize), cx);
    wait_for(w, "run-status", "latest snapshot", cx);
    let tab = cx.update(|cx| app.read(cx).active_tab().clone());
    assert_eq!(cells(&tab, cx).1, [["42", "106"]]);
    cx.update(|cx| {
        assert_eq!(app.read(cx).tabs.len(), 2);
        assert_eq!(tab.read(cx).sql(cx), sql);
        assert_eq!(
            app.read(cx).history[0].params,
            json!(["42"]).as_array().unwrap().as_slice()
        );
    });
    wait_for(w, ("first-rows", 2usize), "27", cx);
    item_menu::right_click(w, ("journey-step", 2usize), cx);
    item_menu::choose(w, "Open step in new tab", cx);
    wait_for(w, "run-status", "latest snapshot", cx);
    let tab = cx.update(|cx| app.read(cx).active_tab().clone());
    assert_eq!(cells(&tab, cx).1, [["27"]]);
    let detail: Value = ureq::get(format!("{}/journeys/{id}", service.url))
        .call()
        .unwrap()
        .body_mut()
        .read_json()
        .unwrap();
    assert_eq!(detail["steps"].as_array().unwrap().len(), 2);
}

#[gpui_kit::test]
fn a_journey_from_an_unknown_kind_of_owner_does_not_hide_the_others(cx: &mut TestAppContext) {
    let service = support::start();
    service.journey("Earlier question", None);
    service.journey_started_by("Asked by a robot", json!({"kind":"robot","serial":"R2"}));
    let (w, _, _) = open_at(service.url.clone(), Store::none(), cx);
    command(w, &format!("Show {NOTEBOOK}"), cx);
    wait_for(w, ("journey", 0usize), "Asked by a robot", cx);
    wait_for(w, ("journey", 1usize), "Earlier question", cx);
    service.journey_started_by("Another robot question", json!({"kind":"robot"}));
    wait_for(w, ("journey", 0usize), "Another robot question", cx);
    service.journey("Later question", None);
    wait_for(w, ("journey", 0usize), "Later question", cx);
}

#[gpui_kit::test]
fn journeys_refetch_list_and_open_detail_on_resync_and_reconnect(cx: &mut TestAppContext) {
    let service = support::start();
    let id = service.journey("Open question", None);
    let (w, app, _) = open_at(service.url.clone(), Store::none(), cx);
    click(w, "open-ask", cx);
    ask_view(w, 1, cx);
    wait_for(w, ("journey", 0usize), "Open question", cx);
    key(w, "enter", cx);
    wait_for(w, "journey-detail", "No steps recorded yet.", cx);
    let control = |cmd| {
        ureq::post(format!("{}/journeys-control/{cmd}", service.url))
            .send_empty()
            .unwrap();
    };
    control("pause");
    let first = service.step(&id, "SELECT 31 AS first", json!([]));
    service.journey("Arrived while lagging", None);
    control("resync");
    wait_for(w, ("first-rows", 1usize), "31", cx);
    key(w, "escape", cx);
    wait_for(w, ("journey", 0usize), "Arrived while lagging", cx);
    control("pause");
    service.answer(
        &id,
        &format!("[{first}] Recovered after disconnect."),
        &[&first],
    );
    service.journey("Arrived while disconnected", Some("Observer"));
    control("disconnect");
    wait_for(w, ("journey", 0usize), "Arrived while disconnected", cx);
    click(w, ("journey", 2usize), cx);
    wait_for(w, "journey-answer", "Recovered after disconnect.", cx);

    cx.update_window(w.into(), |_, window, cx| {
        window.click_at("answer-text", gpui_kit::point(px(7.), px(9.)), cx)
    })
    .unwrap();
    wait_for(w, "run-status", "latest snapshot", cx);
    assert_eq!(
        cells(&cx.update(|cx| app.read(cx).active_tab().clone()), cx).1,
        [["31"]]
    );

    let other = support::start();
    other.journey("Question on another server", None);
    cx.update_window(w.into(), |_, window, cx| {
        app.update(cx, |a, cx| {
            a.switch_source(&Location::Lake(other.url.clone()), window, cx)
        })
    })
    .unwrap();
    service.journey("Old server event", None);
    command(w, &format!("Show {NOTEBOOK}"), cx);
    wait_for(w, ("journey", 0usize), "Question on another server", cx);
    assert!(painted(w, ("journey", 1usize), cx).is_empty());
}

#[gpui_kit::test]
fn journey_step_replays_at_the_recorded_ducklake_snapshot(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let attach = format!(
        "ATTACH 'ducklake:{}/meta.db' AS lake (DATA_PATH '{}/data')",
        temp.path().display(),
        temp.path().display()
    );
    let writer = duckdb::Connection::open_in_memory().unwrap();
    writer.execute_batch(&format!("LOAD ducklake; {attach}; USE lake; CREATE TABLE samples(n INTEGER); INSERT INTO samples VALUES (7)")).unwrap();
    let service = support::serve_lake(
        TcpListener::bind("127.0.0.1:0").unwrap(),
        writer.try_clone().unwrap(),
        |_| {},
    );
    let id = service.journey("Which samples existed?", None);
    let sql = "WITH input AS (SELECT n FROM lake.main.samples) SELECT n FROM input WHERE n >= $1 ORDER BY n";
    service.step(&id, sql, json!([1]));
    writer
        .execute_batch("INSERT INTO lake.main.samples VALUES (8)")
        .unwrap();
    let (w, app, _) = open_at(service.url.clone(), Store::none(), cx);
    command(w, &format!("Show {NOTEBOOK}"), cx);
    wait_for(w, ("journey", 0usize), "Which samples existed?", cx);
    click(w, ("journey", 0usize), cx);
    wait_for(w, ("first-rows", 1usize), "7", cx);
    click(w, ("journey-step", 1usize), cx);
    wait_for(w, "run-status", "recorded snapshot", cx);
    let tab = cx.update(|cx| app.read(cx).active_tab().clone());
    assert_eq!(cells(&tab, cx).1, [["7"]]);
    key(w, keys::RUN, cx);
    wait_for(w, "run-status", "2 rows", cx);
    assert_eq!(cells(&tab, cx).1, [["7"], ["8"]]);
    let durable: Value = ureq::get(format!("{}/journeys/{id}", service.url))
        .call()
        .unwrap()
        .body_mut()
        .read_json()
        .unwrap();
    assert_eq!(durable["steps"].as_array().unwrap().len(), 1);
}

#[gpui_kit::test]
fn an_answer_shows_the_tables_it_read_and_the_columns_that_join_them(cx: &mut TestAppContext) {
    let service = support::start();
    let id = service.journey("How many lines does each channel bill?", None);
    let step = service.step(
        &id,
        "SELECT g.channel, count(*) AS lines FROM invoices g \
         JOIN invoice_lines m ON m.invoice_id = g.invoice_id GROUP BY g.channel",
        json!([]),
    );
    service.answer(&id, "About 5,000 each [1].", &[&step]);
    let (w, _, _) = open_at(service.url.clone(), Store::none(), cx);
    command(w, &format!("Show {NOTEBOOK}"), cx);
    wait_for(w, ("journey", 0usize), "How many lines", cx);
    click(w, ("journey", 0usize), cx);
    wait_for(w, ("query-table", 0usize), "invoices", cx);
    wait_for(w, ("query-table", 1usize), "invoice_lines", cx);
    let graph = painted(w, "query-graph", cx);
    let edge = [
        "invoices.",
        "invoice_id",
        "=",
        "invoice_lines.",
        "invoice_id",
    ];
    assert!(
        graph.windows(edge.len()).any(|w| w == edge),
        "no join edge in {graph:?}"
    );
}

#[gpui_kit::test]
fn journey_answers_only_open_web_links(cx: &mut TestAppContext) {
    let service = support::start();
    let id = service.journey("Links", None);
    service.answer(
        &id,
        "[Local](file:///tmp/example) [Website](https://example.com/)",
        &[],
    );
    let (w, _, _) = open_at(service.url.clone(), Store::none(), cx);
    command(w, &format!("Show {NOTEBOOK}"), cx);
    wait_for(w, ("journey", 0usize), "Links", cx);
    click(w, ("journey", 0usize), cx);
    wait_for(w, "answer-text", "Website", cx);
    for (x, expected) in [(7., None), (52., Some("https://example.com/"))] {
        cx.update_window(w.into(), |_, window, cx| {
            window.click_at("answer-text", gpui_kit::point(px(x), px(9.)), cx)
        })
        .unwrap();
        assert_eq!(cx.opened_url().as_deref(), expected);
    }
}
