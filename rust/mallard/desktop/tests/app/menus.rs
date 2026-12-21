use super::*;
use gpui_kit::{Action, Keystroke, OwnedMenuItem};

fn items(cx: &mut TestAppContext) -> Vec<(String, Option<Box<dyn Action>>)> {
    let menus = cx.update(|cx| cx.get_menus()).unwrap();
    menus
        .iter()
        .flat_map(|menu| {
            menu.items.iter().filter_map(move |item| match item {
                OwnedMenuItem::Action { name, action, .. } => Some((
                    format!("{} > {name}", menu.name),
                    Some(action.boxed_clone()),
                )),
                OwnedMenuItem::SystemMenu(os) => {
                    Some((format!("{} > {}", menu.name, os.name), None))
                }
                _ => None,
            })
        })
        .collect()
}

fn action(name: &str, cx: &mut TestAppContext) -> Box<dyn Action> {
    items(cx)
        .into_iter()
        .find_map(|(item, action)| (item == name).then_some(action).flatten())
        .unwrap_or_else(|| panic!("no menu item {name}"))
}

fn choose(window: WindowHandle<Root>, name: &str, cx: &mut TestAppContext) {
    let action = action(name, cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.dispatch_action(action, cx)
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn mac_menus_list_the_standard_items_with_their_shortcuts(cx: &mut TestAppContext) {
    let (window, _, _) = open(cx);
    let names: Vec<String> = items(cx).into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        names,
        [
            "Mallard > About Mallard",
            "Mallard > Command palette…",
            "Mallard > Services",
            "Mallard > Hide Mallard",
            "Mallard > Hide Others",
            "Mallard > Show All",
            "Mallard > Quit Mallard",
            "Edit > Undo",
            "Edit > Redo",
            "Edit > Cut",
            "Edit > Copy",
            "Edit > Paste",
            "Edit > Select All",
            "Window > Minimize",
            "Window > Zoom",
        ]
    );
    key(window, keys::NEW_QUERY, cx);
    for (name, shortcut) in [
        ("Mallard > Command palette…", Some("cmd-k")),
        ("Mallard > Hide Mallard", Some("cmd-h")),
        ("Mallard > Hide Others", Some("cmd-alt-h")),
        ("Mallard > Show All", None),
        ("Mallard > Quit Mallard", Some("cmd-q")),
        ("Edit > Undo", Some("cmd-z")),
        ("Edit > Redo", Some("cmd-shift-z")),
        ("Edit > Cut", Some("cmd-x")),
        ("Edit > Copy", Some("cmd-c")),
        ("Edit > Paste", Some("cmd-v")),
        ("Edit > Select All", Some("cmd-a")),
        ("Window > Minimize", Some("cmd-m")),
        ("Window > Zoom", None),
        ("Mallard > About Mallard", None),
    ] {
        let action = action(name, cx);
        let global = cx.update(|cx| cx.is_action_available(&*action));
        cx.update_window(window.into(), |_, window, cx| {
            assert!(
                global || window.is_action_available(&*action, cx),
                "{name} has no handler"
            );
            let focused = window.focused(cx).expect("the query editor has focus");
            let bound = window
                .highest_precedence_binding_for_action_in(&*action, &focused)
                .map(|b| b.keystrokes()[0].inner().clone());
            let expected = shortcut.map(|keys| Keystroke::parse(keys).unwrap());
            assert_eq!(
                bound.as_ref().map(|k| (k.modifiers, k.key.as_str())),
                expected.as_ref().map(|k| (k.modifiers, k.key.as_str())),
                "{name}"
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn mac_edit_menu_acts_on_the_query_being_edited(cx: &mut TestAppContext) {
    let (window, view, _) = open(cx);
    key(window, keys::NEW_QUERY, cx);
    let tab = cx.update(|cx| view.read(cx).active_tab().clone());
    let sql = |cx: &mut TestAppContext| cx.update(|cx| tab.read(cx).sql(cx));
    type_text(window, "SELECT 1", cx);
    choose(window, "Edit > Select All", cx);
    choose(window, "Edit > Copy", cx);
    assert_eq!(item_menu::clipboard(cx), "SELECT 1");
    choose(window, "Edit > Cut", cx);
    assert_eq!(sql(cx), "");
    choose(window, "Edit > Paste", cx);
    choose(window, "Edit > Paste", cx);
    assert_eq!(sql(cx), "SELECT 1SELECT 1");
    choose(window, "Edit > Undo", cx);
    assert_eq!(sql(cx), "SELECT 1");
    choose(window, "Edit > Redo", cx);
    assert_eq!(sql(cx), "SELECT 1SELECT 1");
}
