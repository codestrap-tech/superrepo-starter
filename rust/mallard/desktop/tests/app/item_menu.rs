use super::*;
use gpui_kit::ElementId;

pub(super) fn right_click(
    window: WindowHandle<Root>,
    id: impl Into<ElementId>,
    cx: &mut TestAppContext,
) {
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.right_click(id, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn menu(window: WindowHandle<Root>, cx: &mut TestAppContext) -> Vec<String> {
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        let popup = w.within("popup-menu");
        (0usize..)
            .map_while(|ix| {
                popup
                    .try_find(ix)
                    .map(|row| row.label().unwrap().to_owned())
            })
            .collect()
    })
    .unwrap()
}

pub(super) fn choose(window: WindowHandle<Root>, label: &str, cx: &mut TestAppContext) {
    let labels = menu(window, cx);
    let ix = labels
        .iter()
        .position(|item| item == label)
        .unwrap_or_else(|| panic!("{label} missing from {labels:?}"));
    cx.update_window(window.into(), |_, w, cx| {
        w.within("popup-menu").click(ix, cx)
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("popup-menu").is_none());
    })
    .unwrap();
}

pub(super) fn clipboard(cx: &mut TestAppContext) -> String {
    cx.update(|cx| cx.read_from_clipboard().unwrap().text().unwrap())
}

fn cell(row: u32, col: u32) -> ElementId {
    ("table-cell", u64::from(row) << 32 | u64::from(col)).into()
}

#[gpui_kit::test]
fn views_can_be_previewed_but_have_no_change_history(cx: &mut TestAppContext) {
    let (window, _, _) = open(cx);
    let ix = catalog_names(window, cx)
        .iter()
        .position(|name| name == "sales_by_channel")
        .unwrap();
    click(window, ("catalog", ix), cx);
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        let actions = w.within("table-actions");
        assert_ne!(actions.find("Preview").disabled(), Some(true));
        assert_eq!(actions.find("Changes").disabled(), Some(true));
    })
    .unwrap();
    right_click(window, ("catalog", ix), cx);
    let changes = menu(window, cx)
        .iter()
        .position(|item| item == "Changes")
        .unwrap();
    cx.update_window(window.into(), |_, w, _| {
        assert_eq!(w.within("popup-menu").find(changes).disabled(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn catalog_menus_target_tables_and_columns_from_the_pointer_or_keyboard(cx: &mut TestAppContext) {
    let (window, view, _) = open(cx);
    let names = catalog_names(window, cx);
    cx.update_window(window.into(), |_, w, cx| {
        w.click(("catalog", 0usize), cx);
        w.render_frame(cx);
        let sidebar = w.find("sidebar").bounds();
        let actions =
            ["Preview", "Summarize", "Changes"].map(|id| w.within("table-actions").find(id));
        for (ix, button) in actions.iter().enumerate() {
            assert!(button.visible() && button.bounds().is_contained_within(&sidebar));
            assert!(
                actions[ix + 1..]
                    .iter()
                    .all(|other| !other.bounds().intersects(&button.bounds()))
            );
            assert_eq!(button.disabled(), Some(true));
            assert_eq!(button.description(), Some("Select a table or column first"));
        }
        w.click(("catalog", 0usize), cx);
        w.render_frame(cx);
    })
    .unwrap();
    let ix = names.iter().position(|s| s == "select").unwrap();
    right_click(window, ("catalog", ix), cx);
    assert_eq!(
        menu(window, cx),
        [
            "Preview",
            "Summarize",
            "Changes",
            "Insert name",
            "Copy name",
            "Copy qualified name"
        ]
    );
    choose(window, "Copy qualified name", cx);
    assert_eq!(clipboard(cx), "main.\"select\"");
    key(window, "menu", cx);
    key(window, "escape", cx);
    cx.update_window(window.into(), |_, w, cx| {
        assert!(view.read(cx).tree.focus_handle(cx).is_focused(w))
    })
    .unwrap();
    key(window, "shift-f10", cx);
    key(window, "down", cx);
    key(window, "enter", cx);
    wait_for_active_query(&view, cx);
    let tab = cx.update(|cx| view.read(cx).active_tab().clone());
    assert_eq!(cells(&tab, cx).1, [["1"]]);

    key(window, keys::SEARCH_CATALOG, cx);
    type_text(window, "status", cx);
    let names = catalog_names(window, cx);
    let ix = names.iter().position(|s| s.contains("status")).unwrap();
    right_click(window, ("catalog", ix), cx);
    assert_eq!(
        menu(window, cx),
        [
            "Insert name",
            "Copy name",
            "Preview its table",
            "Filter by this column"
        ]
    );
    choose(window, "Copy name", cx);
    assert_eq!(clipboard(cx), names[ix]);
    key(window, "menu", cx);
    choose(window, "Insert name", cx);
    cx.update(|cx| assert!(tab.read(cx).sql(cx).contains(&names[ix])));
}

#[gpui_kit::test]
fn cell_and_header_menus_use_the_clicked_or_keyboard_selected_column(cx: &mut TestAppContext) {
    let (window, _, tab) = open(cx);
    run_to_completion(
        "SELECT * FROM (VALUES ('r1', 2, NULL::VARCHAR), ('r2', 1, 'duck')) t(run_id, n, note)",
        window,
        &tab,
        cx,
    );
    key(window, keys::INSPECT, cx);
    right_click(window, cell(1, 1), cx);
    assert_eq!(
        menu(window, cx),
        [
            "Copy value",
            "Inspect",
            "Copy row as JSON",
            "Copy column name",
            "Sort ascending",
            "Sort descending"
        ]
    );
    key(window, keys::COPY_VALUE, cx);
    assert_eq!(clipboard(cx), "1");
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("popup-menu").is_none());
    })
    .unwrap();
    right_click(window, cell(1, 0), cx);
    choose(window, "Inspect", cx);
    cx.update(|cx| assert_eq!(tab.read(cx).inspector_text(cx), "r2"));
    key(window, "shift-f10", cx);
    choose(window, "Copy row as JSON", cx);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&clipboard(cx)).unwrap(),
        serde_json::json!({"run_id":"r2","n":1,"note":"duck"})
    );

    right_click(window, ("col-header", 1usize), cx);
    assert_eq!(
        menu(window, cx),
        [
            "Sort ascending",
            "Sort descending",
            "Clear sort",
            "Copy column name",
            "Widen",
            "Narrow"
        ]
    );
    cx.update_window(window.into(), |_, w, _| {
        assert_eq!(w.within("popup-menu").find(2usize).disabled(), Some(true))
    })
    .unwrap();
    choose(window, "Sort ascending", cx);
    assert_eq!(cells(&tab, cx).1[0][0], "r2");
    right_click(window, cell(1, 2), cx);
    cx.update_window(window.into(), |_, w, _| {
        assert_eq!(w.within("popup-menu").find(0usize).disabled(), Some(true))
    })
    .unwrap();
    choose(window, "Copy row as JSON", cx);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&clipboard(cx)).unwrap(),
        serde_json::json!({"run_id":"r1","n":2,"note":null})
    );

    command(window, "Select column · note", cx);
    key(window, "menu", cx);
    choose(window, "Copy column name", cx);
    assert_eq!(clipboard(cx), "note");
    let width =
        |cx: &mut TestAppContext| cx.update(|cx| tab.read(cx).table.read(cx).col_width(2).unwrap());
    let before = width(cx);
    key(window, "shift-f10", cx);
    choose(window, "Widen", cx);
    assert_eq!(width(cx), before + px(32.));
    key(window, "menu", cx);
    choose(window, "Narrow", cx);
    assert_eq!(width(cx), before);
    key(window, "menu", cx);
    choose(window, "Clear sort", cx);
    assert_eq!(cells(&tab, cx).1[0][0], "r1");

    right_click(window, cell(0, 0), cx);
    run_to_completion("SELECT 'replacement' AS run_id", window, &tab, cx);
    choose(window, "Copy value", cx);
    assert_eq!(clipboard(cx), "note");
}

#[gpui_kit::test]
fn history_and_saved_query_menus_use_the_entry_under_the_pointer_or_keyboard(
    cx: &mut TestAppContext,
) {
    let (window, view, tab) = open(cx);
    for sql in ["SELECT 17 AS first", "SELECT 29 AS second"] {
        run_to_completion(sql, window, &tab, cx);
    }
    key(window, keys::HISTORY, cx);
    right_click(window, ("history", 1usize), cx);
    assert_eq!(
        menu(window, cx),
        ["Open in new tab", "Copy SQL", "Run again"]
    );
    key(window, keys::COPY, cx);
    assert_eq!(clipboard(cx), "SELECT 17 AS first");
    key(window, "up", cx);
    key(window, "shift-f10", cx);
    choose(window, "Run again", cx);
    wait_for_active_query(&view, cx);
    let active = cx.update(|cx| view.read(cx).active_tab().clone());
    assert_ne!(active, tab);
    assert_eq!(cells(&active, cx).1, [["29"]]);

    command(window, "Show saved queries", cx);
    right_click(window, ("saved-query", 1usize), cx);
    assert_eq!(menu(window, cx), ["Open in new tab", "Copy SQL"]);
    choose(window, "Copy SQL", cx);
    let queries: Vec<_> = mallard_desktop::workbench::saved_queries::all().collect();
    assert_eq!(clipboard(cx), queries[1].sql);
    key(window, "down", cx);
    key(window, "menu", cx);
    key(window, "escape", cx);
    key(window, "shift-f10", cx);
    choose(window, "Open in new tab", cx);
    cx.update(|cx| assert_eq!(view.read(cx).active_tab().read(cx).sql(cx), queries[2].sql));
}

#[gpui_kit::test]
fn history_menu_keeps_the_query_and_bindings_when_a_newer_run_finishes(cx: &mut TestAppContext) {
    let (window, view, tab) = open(cx);
    command(window, "New tab", cx);
    let source = cx.update(|cx| view.read(cx).active_tab().clone());
    type_text(window, "SELECT $1 + 1 AS n", cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(350));
    settle(cx, |cx| cx.update(|cx| source.read(cx).param_count == 1));
    cx.update_window(window.into(), |_, w, cx| w.render_frame(cx))
        .unwrap();
    cx.update(|cx| assert_eq!(source.read(cx).param_count, 1));
    command(window, "Edit parameter $1", cx);
    type_text(window, "41", cx);
    key(window, keys::RUN, cx);
    settle(cx, |cx| cx.update(|cx| !view.read(cx).history.is_empty()));
    assert_eq!(cells(&source, cx).1, [["42"]]);
    key(window, keys::HISTORY, cx);
    right_click(window, ("history", 0usize), cx);
    run_to_completion("SELECT 7 AS later", window, &tab, cx);
    choose(window, "Run again", cx);
    wait_for_active_query(&view, cx);
    let replay = cx.update(|cx| view.read(cx).active_tab().clone());
    assert_eq!(cells(&replay, cx).1, [["42"]]);
    cx.update(|cx| assert_eq!(replay.read(cx).param_values(cx), [serde_json::json!(41)]));

    cx.update(|cx| {
        view.update(cx, |app, cx| {
            app.history[0].params.clear();
            cx.notify();
        })
    });
    key(window, keys::HISTORY, cx);
    right_click(window, ("history", 0usize), cx);
    choose(window, "Run again", cx);
    wait_for_active_query(&view, cx);
    cx.update(|cx| {
        let retry = view.read(cx).active_tab().read(cx);
        assert!(matches!(&retry.run_state,RunState::Failed(why) if why.message.contains("no saved parameter values")));
    });
}
