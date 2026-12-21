use super::*;
use gpui_kit::{ScrollDelta, point};
use mallard_desktop::app::MIN_WINDOW_SIZE;

#[gpui_kit::test]
fn the_overflow_menu_opens_the_last_query_and_reveals_its_tab(cx: &mut TestAppContext) {
    let (window, view, _) = open(cx);
    cx.simulate_window_resize(window.into(), MIN_WINDOW_SIZE);
    cx.update_window(window.into(), |_, w, cx| {
        view.update(cx, |app, cx| {
            for _ in 1..15 {
                app.new_tab("", w, cx);
            }
            app.select_tab(0, w, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.within("queries").click("more", cx);
        w.scroll(
            "popup-menu",
            ScrollDelta::Pixels(point(px(0.), px(-900.))),
            cx,
        );
        w.within("popup-menu").click(14usize, cx);
    })
    .unwrap();
    for size in [size(px(1440.), px(900.)), MIN_WINDOW_SIZE] {
        cx.simulate_window_resize(window.into(), size);
        cx.run_until_parked();
        cx.update_window(window.into(), |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(view.read(cx).active, 14);
            let close = w.within("queries").find(("close", 14usize));
            assert!(close.visible());
            assert!(close.bounds().right() <= w.within("queries").find("more").bounds().left());
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn dragging_panels_keeps_their_sizes_even_after_the_window_clamps_them(cx: &mut TestAppContext) {
    let (window, _, _) = open(cx);
    let measure = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, w, cx| {
            w.render_frame(cx);
            (
                w.find("sidebar").bounds().size.width,
                w.find("results").bounds().top(),
            )
        })
        .unwrap()
    };
    let initial = measure(cx);
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        let sidebar = w.find("sidebar").bounds();
        let left = point(sidebar.right(), sidebar.center().y);
        w.drag(left, point(px(550.), left.y), cx);
        let results = w.find("results").bounds();
        let top = point(results.center().x, results.top() - px(1.));
        w.drag(top, point(top.x, px(580.)), cx);
    })
    .unwrap();
    let chosen = measure(cx);
    assert!(
        chosen.0 > initial.0 && chosen.1 > initial.1,
        "{initial:?} {chosen:?}"
    );
    for bounds in [
        size(px(1920.), px(1080.)),
        MIN_WINDOW_SIZE,
        size(px(1280.), px(820.)),
    ] {
        cx.simulate_window_resize(window.into(), bounds);
        cx.run_until_parked();
        let panel = measure(cx);
        if bounds == MIN_WINDOW_SIZE {
            assert!(panel.0 < chosen.0 && panel.1 < chosen.1, "{panel:?}");
        } else {
            assert_eq!(panel, chosen);
        }
    }
}

#[gpui_kit::test]
fn a_long_server_list_keeps_add_and_the_last_server_reachable_at_minimum_size(
    cx: &mut TestAppContext,
) {
    let (window, view, _) = open(cx);
    cx.simulate_window_resize(window.into(), MIN_WINDOW_SIZE);
    cx.simulate_window_scale_factor_change(window.into(), 1.);
    let last = cx.update(|cx| {
        view.read(cx)
            .source_picker
            .clone()
            .update(cx, |picker, cx| {
                picker.sources.extend((0..20).map(|n| {
                    mallard_sources::Location::Lake(format!(
                        "https://observatory-station-{n}.example.test"
                    ))
                }));
                cx.notify();
                picker.sources.len() - 1
            })
    });
    cx.run_until_parked();
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("source", cx);
        let viewport = Bounds::new(Default::default(), w.viewport_size());
        let add = w.find("add-server");
        assert!(add.visible() && add.bounds().is_contained_within(&viewport));
        w.scroll(
            ("source", 0usize),
            ScrollDelta::Pixels(point(px(0.), px(-1600.))),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        let viewport = Bounds::new(Default::default(), w.viewport_size());
        let remove = w.find(("remove-source", last));
        assert!(remove.visible() && remove.bounds().is_contained_within(&viewport));
        w.click(("remove-source", last), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| view.read(cx).source_picker.read(cx).sources.len()),
        last
    );
}
