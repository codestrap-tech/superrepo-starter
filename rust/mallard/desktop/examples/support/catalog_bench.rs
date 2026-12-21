use std::{
    fmt::Write as _,
    net::TcpListener,
    time::{Duration, Instant},
};

use gpui_kit::{Keystroke, base::test_support::texts, test::TestWindowExt as _};
use mallard_desktop::{app::CatalogState, app::keys};

use super::{grid, support};

pub fn run() {
    let mut ddl =
        String::from("USE memory; DETACH lake; ATTACH ':memory:' AS lake; USE lake; BEGIN;");
    let metrics = (0..50)
        .map(|c| format!("metric_{c:02} INTEGER"))
        .collect::<Vec<_>>();
    write!(
        ddl,
        "CREATE TABLE load_progress (pipeline VARCHAR, completed_at TIMESTAMPTZ, {});",
        metrics[2..].join(",")
    )
    .unwrap();
    let columns = metrics.join(",");
    for schema in 0..20 {
        let name = if schema == 0 {
            String::from("main")
        } else {
            format!("region_{schema:02}")
        };
        if schema > 0 {
            write!(ddl, "CREATE SCHEMA {name};").unwrap();
        }
        for t in (schema * 100).max(1)..(schema + 1) * 100 {
            write!(ddl, "CREATE TABLE {name}.station_{t:04} ({columns});").unwrap();
        }
    }
    ddl.push_str("COMMIT;");
    let url = support::start_with(TcpListener::bind("127.0.0.1:0").unwrap(), &ddl).url;
    let (mut cx, handle, view) = grid::open(url);
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if view.read_with(&cx, |v, _| match &v.catalog {
            CatalogState::Ready(catalog) => {
                assert_eq!(catalog.tables.len(), 2000);
                assert!(catalog.tables.values().all(|t| t.columns.len() == 50));
                true
            }
            CatalogState::Failed(e) => panic!("{e}"),
            CatalogState::Loading => false,
        }) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "catalog did not load"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    cx.capture_screenshot(handle).expect("warm up the renderer");
    let os = cx.update(|cx| cx.platform_info().os);
    let mut all = Vec::new();
    for (query, expected) in [
        ("metric_49", "metric_49"),
        ("station_1987", "station_1987"),
        ("missing", "No matches"),
    ] {
        let mut times = Vec::new();
        for _ in 0..10 {
            cx.update_window(handle, |_, w, cx| w.press(keys::SEARCH_CATALOG, cx))
                .unwrap();
            for (i, ch) in query.char_indices() {
                let s = ch.to_string();
                let mut key = Keystroke::parse_with_os(&s, os).unwrap();
                key.key_char = Some(s);
                let start = Instant::now();
                cx.update_window(handle, |_, w, cx| w.dispatch_keystroke(key, cx))
                    .unwrap();
                times.push(start.elapsed());
                cx.update_window(handle, |_, w, _| {
                    assert_eq!(
                        w.find("catalog-search").value(),
                        Some(&query[..i + ch.len_utf8()])
                    );
                })
                .unwrap();
            }
            cx.update_window(handle, |_, w, cx| {
                let result = w.find("catalog-results");
                assert!(
                    texts(w).iter().any(|t| t.visible()
                        && t.path().starts_with(result.path())
                        && t.text() == expected),
                    "expected painted result {expected}"
                );
                w.press("escape", cx);
            })
            .unwrap();
        }
        all.extend(&times);
        report(query, &mut times);
    }
    report("all keystrokes", &mut all);
}

fn report(name: &str, times: &mut [Duration]) {
    times.sort_unstable();
    let ms = |d: Duration| d.as_secs_f64() * 1000.;
    println!(
        "{name} ({} keys): median {:.2} ms, p95 {:.2} ms, worst {:.2} ms",
        times.len(),
        ms(times[times.len() / 2]),
        ms(times[(times.len() * 95).div_ceil(100) - 1]),
        ms(*times.last().unwrap())
    );
}
