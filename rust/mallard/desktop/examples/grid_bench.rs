#[path = "support/mod.rs"]
mod grid;
#[allow(dead_code)]
#[path = "../tests/support/mod.rs"]
mod service;

use std::{
    io::{BufRead as _, BufReader},
    net::TcpListener,
    process::{Child, Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use gpui_kit::{
    Entity, HeadlessAppContext,
    component::table::{ColumnSort, TableDelegate as _, TableState},
    point, px,
};
use mallard_desktop::{
    app::CatalogState,
    workbench::results::ResultGrid,
    workbench::tab::{ResultView, RunState},
};

struct Service(Child);

impl Drop for Service {
    fn drop(&mut self) {
        _ = self.0.kill();
        _ = self.0.wait();
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--service") {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let service = service::start_observed(listener, "", |sql| {
            if sql == grid::SQL {
                println!(
                    "{}",
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                );
            }
        });
        println!("{}", service.url);
        loop {
            std::thread::park();
        }
    }
    let mut service = Service(
        Command::new(std::env::current_exe().unwrap())
            .arg("--service")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut responses = BufReader::new(service.0.stdout.take().unwrap()).lines();
    let url = responses.next().unwrap().unwrap();
    let (mut cx, window, view) = grid::open(url);
    until(&mut cx, |cx| {
        view.read_with(cx, |v, _| matches!(v.catalog, CatalogState::Ready(_)))
    });
    let tab = view.read_with(&cx, |v, _| v.active_tab().clone());
    let table = tab.read_with(&cx, |t, _| t.table.clone());
    cx.capture_screenshot(window)
        .expect("warm up offscreen renderer");
    cx.update_window(window, |_, w, cx| {
        tab.update(cx, |t, cx| {
            t.editor.update(cx, |e, cx| e.set_value(grid::SQL, w, cx));
            t.run(cx);
        })
    })
    .unwrap();
    until(&mut cx, |cx| {
        tab.read_with(cx, |t, _| match &t.run_state {
            RunState::Done {
                rows, truncated, ..
            } => {
                assert_eq!((*rows, *truncated), (grid::ROWS, false));
                true
            }
            RunState::Failed(error) => panic!("{error}"),
            _ => false,
        })
    });
    let first_paint = SystemTime::now();
    cx.capture_screenshot(window).expect("first result pixels");
    let first_pixels = SystemTime::now();
    let ns: u64 = responses.next().unwrap().unwrap().parse().unwrap();
    let response = UNIX_EPOCH + Duration::from_nanos(ns);
    println!(
        "response to first paint {:.2} ms, to offscreen pixels {:.2} ms",
        ms(first_paint.duration_since(response).unwrap()),
        ms(first_pixels.duration_since(response).unwrap())
    );
    table.read_with(&cx, |t, cx| {
        assert_eq!(t.delegate().columns_count(cx), grid::COLUMNS);
        assert!(t.visible_range().rows().contains(&0));
    });
    println!("app RSS with result {:.1} MiB", rss());
    scroll(&mut cx, &table, true);
    scroll(&mut cx, &table, false);
    for (col, label) in [(1, "text"), (2, "numeric")] {
        let start = Instant::now();
        cx.update_window(window, |_, w, cx| {
            table.update(cx, |t, cx| {
                t.delegate_mut()
                    .perform_sort(col, ColumnSort::Ascending, w, cx);
            })
        })
        .unwrap();
        until(&mut cx, |cx| {
            table.read_with(cx, |t, _| t.delegate().sorted == Some((col, true)))
        });
        println!("{label} sort {:.2} ms", ms(start.elapsed()));
    }
    let start = Instant::now();
    cx.update_window(window, |_, w, cx| {
        tab.update(cx, |t, cx| t.show_view(ResultView::Summary, w, cx))
    })
    .unwrap();
    until(&mut cx, |cx| {
        tab.read_with(cx, |t, cx| {
            t.summary.read(cx).delegate().rows_count(cx) == grid::COLUMNS
        })
    });
    println!("open column summary {:.2} ms", ms(start.elapsed()));
    println!("app RSS after summary {:.1} MiB", rss());
    view.read_with(&cx, |v, _| v.local.close());
}

fn until(cx: &mut HeadlessAppContext, ready: impl Fn(&HeadlessAppContext) -> bool) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if ready(cx) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "window did not settle"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn scroll(cx: &mut HeadlessAppContext, table: &Entity<TableState<ResultGrid>>, vertical: bool) {
    const HALF: usize = 300;
    let right = cx.update(|cx| {
        table.update(cx, |t, cx| {
            t.scroll_to_col(grid::COLUMNS - 1, cx);
            let right = t.horizontal_scroll_handle.offset().x;
            t.scroll_to_col(0, cx);
            right
        })
    });
    assert!(right < px(0.));
    let mut frames = Vec::with_capacity(2 * HALF);
    for step in 1..=2 * HALF {
        let pos = HALF - step.abs_diff(HALF);
        let start = Instant::now();
        cx.update(|cx| {
            table.update(cx, |t, cx| {
                if vertical {
                    t.scroll_to_row((grid::ROWS - 1) * pos / HALF, cx);
                } else {
                    t.horizontal_scroll_handle
                        .set_offset(point(right * (pos as f32 / HALF as f32), px(0.)));
                    cx.notify();
                }
            })
        });
        frames.push(start.elapsed());
        if step == HALF || step == 2 * HALF {
            table.read_with(cx, |t, _| {
                let (range, last) = if vertical {
                    (t.visible_range().rows(), grid::ROWS - 1)
                } else {
                    (t.visible_range().cols(), grid::COLUMNS - 1)
                };
                assert!(
                    range.contains(&if pos == 0 { 0 } else { last }),
                    "viewport {range:?}"
                );
            });
        }
    }
    frames.sort_unstable();
    let n = frames.len();
    let axis = if vertical { "vertical" } else { "horizontal" };
    println!(
        "{axis} ({n} painted frames) median {:.2} ms, p95 {:.2} ms, worst {:.2} ms",
        ms((frames[n / 2 - 1] + frames[n / 2]) / 2),
        ms(frames[(n * 95).div_ceil(100) - 1]),
        ms(frames[n - 1])
    );
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.
}

fn rss() -> f64 {
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .parse::<f64>()
        .unwrap()
        / 1024.
}
