use super::{Shots, layouts::Layout, support};
use gpui_kit::{ScrollDelta, point, px, test::TestWindowExt as _};
use mallard_desktop::{app::keys, app::saved::Store};
use serde_json::json;

pub(super) fn capture(dir: &str, layout: Option<Layout>) {
    let service = std::sync::Arc::new(support::start());
    let joined = service.journey(
        "Which channels bill the most lines, and how many were paid?",
        Some("Bill (claude-opus-5-5)"),
    );
    let lines = service.step(
        &joined,
        "SELECT g.channel, count(m.line_id) AS lines, count(c.payment_id) AS paid\nFROM invoices g\nJOIN invoice_lines m ON m.invoice_id = g.invoice_id\nLEFT JOIN finance.finance_payments c ON c.payment_id = m.line_id\nGROUP BY g.channel ORDER BY lines DESC",
        json!([]),
    );
    let loaded = service.step(
        &joined,
        "SELECT max(completed_at) AS loaded FROM load_progress",
        json!([]),
    );
    service.answer(
        &joined,
        "Each channel billed about 5,000 lines [1], counted up to the last load [2].",
        &[&lines, &loaded],
    );
    let latest = service.journey(
        "when did the last records come in",
        Some("Bill (claude-opus-5-5)"),
    );
    let wide = service.step(
        &latest,
        "select invoice_id, channel, fee_usd, is_paid, issued_at, subtotal_cents, tax_cents, status, customer_id from invoices where issued_at > (select max(issued_at) - interval 1 hour from invoices) order by issued_at desc limit 5",
        json!([]),
    );
    service.answer(
        &latest,
        "The last records came in at 17:06:03 UTC on December 2 [1].",
        &[&wide],
    );
    let earlier = service.journey("When did the latest load finish?", Some("Load monitor"));
    let first = service.step(
        &earlier,
        "SELECT pipeline, completed_at FROM load_progress\nORDER BY completed_at DESC LIMIT 1",
        json!([]),
    );
    service.answer(
        &earlier,
        "The latest load finished on December 6 at 02:30 UTC.",
        &[&first],
    );
    let answered = service.journey("How many invoices are overdue?", Some("Usage analyst"));
    let total = service.step(
        &answered,
        "SELECT count(*) AS invoices FROM invoices",
        json!([]),
    );
    let overdue = service.step(
        &answered,
        "SELECT count(*) AS invoices FROM invoices\nWHERE status = $1",
        json!(["overdue"]),
    );
    service.answer(
        &answered,
        "1,333 invoices are overdue [2], out of 4,000 invoices overall [1].",
        &[&total, &overdue],
    );
    let running = service.journey("Which channels sent the most invoices?", None);
    service.step(&running, "SELECT channel, count(*) AS invoices\nFROM invoices GROUP BY channel ORDER BY invoices DESC, channel", json!([]));

    let (shots, mut cx) = Shots::open(dir, service.url.clone(), Store::none(), layout);
    let handle = shots.handle;
    shots.run(
        &mut cx,
        "SELECT status, count(*) AS invoices\nFROM invoices GROUP BY status ORDER BY invoices DESC",
    );
    shots.key(&mut cx, keys::PALETTE);
    shots.input(&mut cx, &format!("Show {}", mallard_desktop::app::NOTEBOOK));
    shots.key(&mut cx, "enter");
    shots.pair(&mut cx, "journeys-list", ("journey", 2usize));
    cx.update_window(handle, |_, w, cx| w.click(("journey", 0usize), cx))
        .unwrap();
    let release = service.hold_next_step();
    let reader = std::thread::spawn(move || {
        service.step(&running,
        "SELECT channel, sum(subtotal_cents) AS subtotal_cents\nFROM invoices GROUP BY channel ORDER BY subtotal_cents DESC", json!([]))
    });
    shots.settle(&mut cx);
    cx.update_window(handle, |_, w, cx| {
        w.scroll(
            "journey-detail",
            ScrollDelta::Pixels(point(px(0.), px(-2000.))),
            cx,
        )
    })
    .unwrap();
    shots.pair(&mut cx, "journeys-running", ("open-step", 2usize));
    drop(release);
    reader.join().unwrap();
    cx.update_window(handle, |_, w, cx| {
        w.scroll(
            "journey-detail",
            ScrollDelta::Pixels(point(px(0.), px(2000.))),
            cx,
        );
        w.click("back-to-journeys", cx)
    })
    .unwrap();
    shots.settle(&mut cx);
    cx.update_window(handle, |_, w, cx| w.click(("journey", 1usize), cx))
        .unwrap();
    shots.pair(&mut cx, "journeys-answered", "answer-text");
    cx.update_window(handle, |_, w, cx| w.click("back-to-journeys", cx))
        .unwrap();
    shots.settle(&mut cx);
    cx.update_window(handle, |_, w, cx| w.click(("journey", 3usize), cx))
        .unwrap();
    shots.settle(&mut cx);
    cx.update_window(handle, |_, w, cx| {
        w.scroll(
            "journey-detail",
            ScrollDelta::Pixels(point(px(0.), px(-2000.))),
            cx,
        )
    })
    .unwrap();
    shots.pair(&mut cx, "journeys-wide", ("first-rows", 1usize));
    cx.update_window(handle, |_, w, cx| {
        w.scroll(
            ("first-rows", 1usize),
            ScrollDelta::Lines(point(0., -6.)),
            cx,
        )
    })
    .unwrap();
    shots.pair(&mut cx, "journeys-wide-scrolled", ("first-rows", 1usize));
    cx.update_window(handle, |_, w, cx| {
        w.scroll(
            "journey-detail",
            ScrollDelta::Pixels(point(px(0.), px(2000.))),
            cx,
        );
        w.click("back-to-journeys", cx)
    })
    .unwrap();
    shots.settle(&mut cx);
    cx.update_window(handle, |_, w, cx| w.click(("journey", 4usize), cx))
        .unwrap();
    shots.pair(&mut cx, "journeys-tables", "query-graph");
    shots.hovered(
        &mut cx,
        "journeys-tables-step-hovered",
        ("open-step", 1usize),
    );
    shots.hovered(
        &mut cx,
        "journeys-tables-table-hovered",
        ("query-table", 1usize),
    );
}
