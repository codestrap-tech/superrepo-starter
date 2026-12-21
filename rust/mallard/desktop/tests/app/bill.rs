use super::journeys::painted;
use super::*;
use gpui_kit::ElementId;
use std::time::Duration;

fn frame(w: WindowHandle<Root>, scope: &'static str, cx: &mut TestAppContext) -> String {
    painted(w, scope, cx)
        .into_iter()
        .find(|text| text.starts_with("bill-"))
        .unwrap_or_else(|| panic!("Bill in {scope}"))
}

fn hover(w: WindowHandle<Root>, id: impl Into<ElementId>, cx: &mut TestAppContext) {
    cx.update_window(w.into(), |_, window, cx| window.hover(id, cx))
        .unwrap();
    cx.run_until_parked();
}

fn frames_over(
    w: WindowHandle<Root>,
    scope: &'static str,
    ms: u64,
    cx: &mut TestAppContext,
) -> Vec<String> {
    let mut seen = vec![frame(w, scope, cx)];
    for _ in 0..ms / 5 {
        cx.executor().advance_clock(Duration::from_millis(5));
        cx.run_until_parked();
        let now = frame(w, scope, cx);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
    }
    seen
}

const CHATTER: [&str; 9] = [
    "bill-closed",
    "bill-half",
    "bill-open",
    "bill-half",
    "bill-closed",
    "bill-half",
    "bill-open",
    "bill-half",
    "bill-closed",
];

#[gpui_kit::test]
fn bill_chatters_when_the_pointer_rests_and_again_on_the_next_visit(cx: &mut TestAppContext) {
    let (w, _, _) = open(cx);
    cx.update_window(w.into(), |_, window, _| {
        assert_eq!(window.find("open-ask").label(), Some(ASK_BILL))
    })
    .unwrap();

    hover(w, "open-ask", cx);
    cx.executor().advance_clock(Duration::from_millis(50));
    hover(w, "run-status", cx);
    assert_eq!(frames_over(w, "open-ask", 1000, cx), ["bill-closed"]);

    hover(w, "open-ask", cx);
    assert_eq!(frames_over(w, "open-ask", 2000, cx), CHATTER);

    hover(w, "run-status", cx);
    hover(w, "open-ask", cx);
    assert_eq!(frames_over(w, "open-ask", 2000, cx), CHATTER);

    command(w, ASK_BILL, cx);
    hover(w, "ask-header", cx);
    assert_eq!(frames_over(w, "ask-header", 2000, cx), CHATTER);
}

#[gpui_kit::test]
fn bottoms_up_waddles_only_while_the_pointer_is_over_it(cx: &mut TestAppContext) {
    let (w, _, _) = open(cx);
    let feet = |cx: &mut TestAppContext| {
        painted(w, "results", cx)
            .into_iter()
            .find(|text| text.starts_with("bottoms-up-"))
            .expect("Bottoms up")
    };
    let mut seen = Vec::new();
    for _ in 0..20 {
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        seen.push(feet(cx));
    }
    hover(w, "bottoms-up", cx);
    for _ in 0..20 {
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        seen.push(feet(cx));
    }
    assert!(seen[..20].iter().all(|f| f == "bottoms-up-still"));
    assert!(seen[20..].iter().any(|f| f == "bottoms-up-left"));
    assert!(seen[20..].iter().any(|f| f == "bottoms-up-right"));

    hover(w, "run-status", cx);
    for _ in 0..20 {
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        assert_eq!(feet(cx), "bottoms-up-still");
    }
}
