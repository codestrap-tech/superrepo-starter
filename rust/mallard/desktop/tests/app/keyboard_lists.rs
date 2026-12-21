use super::item_menu::right_click;
use super::journeys::wait_for;
use super::*;
use serde_json::json;

fn selected_saved_query(w: WindowHandle<Root>, cx: &mut TestAppContext) -> String {
    cx.update(|cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(String::new())));
    key(w, keys::COPY, cx);
    cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap_or_default()
}

fn saved_query(ix: usize) -> &'static str {
    mallard_desktop::workbench::saved_queries::all()
        .nth(ix)
        .unwrap()
        .sql
}

fn show_saved_queries(w: WindowHandle<Root>, cx: &mut TestAppContext) {
    command(w, "Show saved queries", cx);
    right_click(w, ("saved-query", 0usize), cx);
    key(w, "escape", cx);
}

fn focused(w: WindowHandle<Root>, id: &'static str, cx: &mut TestAppContext) -> bool {
    cx.update_window(w.into(), |_, window, cx| {
        window.render_frame(cx);
        window.find(id).focused() == Some(true)
    })
    .unwrap()
}

#[gpui_kit::test]
fn a_step_menu_gives_the_keyboard_back_to_the_journey(cx: &mut TestAppContext) {
    let service = support::start();
    let id = service.journey("Which values were sampled?", None);
    service.step(&id, "SELECT 1 AS one", json!([]));
    let (w, _, _) = open_at(service.url.clone(), Store::none(), cx);
    command(w, &format!("Show {NOTEBOOK}"), cx);
    wait_for(w, ("journey", 0usize), "Which values", cx);
    click(w, ("journey", 0usize), cx);
    wait_for(w, ("journey-step", 1usize), "SELECT 1 AS one", cx);
    right_click(w, ("journey-step", 1usize), cx);
    key(w, "escape", cx);
    assert!(focused(w, "journey-detail", cx));
    key(w, "escape", cx);
    wait_for(w, ("journey", 0usize), "Which values", cx);
}

#[gpui_kit::test]
fn arrow_keys_follow_saved_queries_after_a_menu_took_focus_from_the_notebook(
    cx: &mut TestAppContext,
) {
    let service = support::start();
    service.journey("Earlier question", None);
    let (w, _, _) = open_at(service.url.clone(), Store::none(), cx);
    command(w, &format!("Show {NOTEBOOK}"), cx);
    wait_for(w, ("journey", 0usize), "Earlier question", cx);
    cx.update_window(w.into(), |_, window, cx| {
        window.render_frame(cx);
        window.within("queries").right_click(0usize, cx);
    })
    .unwrap();
    cx.run_until_parked();
    key(w, "escape", cx);
    show_saved_queries(w, cx);
    key(w, "down", cx);
    assert_eq!(selected_saved_query(w, cx), saved_query(1));
}

#[gpui_kit::test]
fn history_and_saved_queries_keep_separate_selections(cx: &mut TestAppContext) {
    let (w, _, tab) = open(cx);
    run_to_completion("SELECT 1 AS one", w, &tab, cx);
    show_saved_queries(w, cx);
    key(w, "down", cx);
    key(w, "down", cx);
    assert_eq!(selected_saved_query(w, cx), saved_query(2));
    key(w, keys::HISTORY, cx);
    key(w, "escape", cx);
    assert_eq!(selected_saved_query(w, cx), saved_query(2));
}
