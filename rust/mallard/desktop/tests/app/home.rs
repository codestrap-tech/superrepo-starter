use super::*;

fn page(view: &Entity<MallardWindow>, cx: &mut TestAppContext) -> Page {
    cx.update(|cx| view.read(cx).page)
}

fn shown(
    window: WindowHandle<Root>,
    id: impl Into<gpui_kit::ElementId>,
    cx: &mut TestAppContext,
) -> bool {
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.try_find(id).is_some()
    })
    .unwrap()
}

#[gpui_kit::test]
fn mallard_opens_on_home_and_the_tiles_and_links_switch_pages(cx: &mut TestAppContext) {
    let (window, view) = start(Some(support::start().url), Store::none(), cx);
    wait_for_catalog(&view, cx);
    assert_eq!(page(&view, cx), Page::Home);
    let dark = cx.update(|cx| gpui_kit::component::ActiveTheme::theme(cx).is_dark());
    click(window, "appearance", cx);
    assert_ne!(
        cx.update(|cx| gpui_kit::component::ActiveTheme::theme(cx).is_dark()),
        dark
    );
    assert!(shown(window, ("home-tile", 2usize), cx));

    click(window, ("home-tile", 2usize), cx);
    assert_eq!(page(&view, cx), Page::Bill);
    assert!(shown(window, "bill-page", cx));
    assert!(!shown(window, "home", cx));

    click(window, "nav-explore", cx);
    assert_eq!(page(&view, cx), Page::Explore);

    click(window, "nav-home", cx);
    assert_eq!(page(&view, cx), Page::Home);
    click(window, ("home-tile", 1usize), cx);
    assert_eq!(page(&view, cx), Page::Transforms);
}

#[gpui_kit::test]
fn integrations_list_callers_and_open_one(cx: &mut TestAppContext) {
    let (window, view) = start(Some(support::start().url), Store::none(), cx);
    wait_for_catalog(&view, cx);

    click(window, "home-integrations", cx);
    assert_eq!(page(&view, cx), Page::Integrations);
    settle(cx, |cx| shown(window, ("integration-caller", 1usize), cx));
    click(window, ("integration-caller", 1usize), cx);
    assert!(shown(window, "integration-detail", cx));

    click(window, "nav-health", cx);
    assert_eq!(page(&view, cx), Page::Health);
    assert!(!shown(window, "integration-detail", cx));
    let dark = cx.update(|cx| gpui_kit::component::ActiveTheme::theme(cx).is_dark());
    click(window, "appearance", cx);
    assert_ne!(
        cx.update(|cx| gpui_kit::component::ActiveTheme::theme(cx).is_dark()),
        dark
    );
}

fn no_lake(window: WindowHandle<Root>, cx: &mut TestAppContext) {
    for id in [
        "nav-transforms",
        "nav-health",
        "nav-integrations",
        "home-health",
        "home-integrations",
        "freshness",
        "freshness-error",
    ] {
        assert!(!shown(window, id, cx), "{id}");
    }
    assert!(!shown(window, ("home-tile", 1usize), cx));
}

#[gpui_kit::test]
fn first_launch_offers_sources_and_opens_a_file_without_saving_a_lake(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shop.duckdb");
    duckdb::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE orders(id INTEGER)")
        .unwrap();
    let store = Store::at(dir.path().join("state.json"));
    let (window, view) = start(None, store.clone(), cx);
    for id in ["connect-foundry", "open-duckdb-file", "add-server"] {
        assert!(shown(window, id, cx), "{id}");
    }
    no_lake(window, cx);
    assert!(!shown(window, ("home-tile", 0usize), cx));
    assert!(!shown(window, "session-error", cx));
    key(window, keys::RUN, cx);
    assert_eq!(page(&view, cx), Page::Home);
    click(window, "appearance", cx);
    assert!(gpui_kit::VisualTestContext::from_window(window.into(), cx).simulate_close());
    let saved = store.restore().0;
    assert!(saved.sources.is_empty() && saved.source.is_none());
    assert!(saved.tabs.iter().all(|tab| tab.source.is_none()));

    let (window, view) = start(None, store, cx);
    click(window, "open-duckdb-file", cx);
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
    settle(cx, |cx| page(&view, cx) == Page::Explore);
    wait_for_catalog(&view, cx);
    assert_eq!(tables(&view, cx), ["orders"]);
    no_lake(window, cx);
    click(window, "nav-home", cx);
    no_lake(window, cx);
    super::journeys::wait_for(window, "home", "1 file", cx);
    assert_eq!(
        cx.update(|cx| view.read(cx).saved(cx).sources),
        [Location::DuckDbFile(path)]
    );
}

#[gpui_kit::test]
fn foundry_alone_keeps_home_and_notebook_local(cx: &mut TestAppContext) {
    mallard_desktop::sources::keychain::use_memory_for_tests();
    let (stack, _) = support::foundry::start();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("state.json"));
    let (window, view) = start(None, store.clone(), cx);
    click(window, "connect-foundry", cx);
    assert!(shown(window, "foundry-form", cx));
    type_text(window, &stack, cx);
    key(window, "enter", cx);
    type_text(window, support::foundry::TOKEN, cx);
    click(window, "connect-foundry-confirm", cx);
    settle(cx, |cx| page(&view, cx) == Page::Explore);
    wait_for_catalog(&view, cx);
    no_lake(window, cx);
    assert!(gpui_kit::VisualTestContext::from_window(window.into(), cx).simulate_close());
    assert_eq!(store.restore().0.sources, [Location::Foundry(stack)]);
    let (window, view) = start(None, store, cx);
    wait_for_catalog(&view, cx);
    no_lake(window, cx);
    super::journeys::wait_for(window, "home", "Foundry", cx);
    super::journeys::wait_for(window, "home", "0 questions today", cx);
    click(window, ("home-tile", 0usize), cx);
    command(window, "Show Notebook", cx);
    super::journeys::wait_for(window, "ask-panel", "saved on this device", cx);
}

#[gpui_kit::test]
fn adding_the_first_lake_opens_explore_and_restores_lake_home(cx: &mut TestAppContext) {
    let service = support::start();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("state.json"));
    let (window, view) = start(None, store.clone(), cx);
    click(window, "add-server", cx);
    type_text(window, &service.url, cx);
    key(window, "enter", cx);
    wait_for_server_check(&view, cx);
    assert_eq!(page(&view, cx), Page::Explore);
    wait_for_catalog(&view, cx);
    assert!(tables(&view, cx).contains(&"invoices".to_owned()));
    assert!(gpui_kit::VisualTestContext::from_window(window.into(), cx).simulate_close());
    let (window, view) = start(None, store, cx);
    wait_for_catalog(&view, cx);
    assert!(shown(window, "nav-health", cx));
    assert!(shown(window, "home-integrations", cx));
    super::journeys::wait_for(window, "home", "1 server", cx);
    click(window, ("home-tile", 1usize), cx);
    assert_eq!(page(&view, cx), Page::Transforms);
}

#[gpui_kit::test]
fn an_answering_default_becomes_the_first_saved_source(cx: &mut TestAppContext) {
    let service = support::start();
    let (window, view) = start_with_default(None, &service.url, Store::none(), cx);
    wait_for_catalog(&view, cx);
    assert_eq!(page(&view, cx), Page::Home);
    assert!(shown(window, "nav-health", cx));
    assert!(shown(window, ("home-tile", 1usize), cx));
    assert_eq!(
        cx.update(|cx| view.read(cx).saved(cx).sources),
        [Location::Lake(service.url)]
    );
}

#[gpui_kit::test]
fn a_missing_foundry_token_prompts_for_it_without_adding_a_lake(cx: &mut TestAppContext) {
    use mallard_desktop::app::saved::Saved;
    mallard_desktop::sources::keychain::use_memory_for_tests();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("state.json"));
    let stack = Location::Foundry("https://stack.example.com".into());
    store
        .save(
            1,
            &Saved {
                sources: vec![stack.clone()],
                source: Some(stack.clone()),
                ..Saved::default()
            },
        )
        .unwrap();
    let (window, view) = start(None, store, cx);
    assert!(shown(window, "foundry-form", cx));
    no_lake(window, cx);
    click(window, "back-to-sources", cx);
    assert!(shown(window, "open-duckdb-file", cx));
    assert_eq!(cx.update(|cx| view.read(cx).saved(cx).sources), [stack]);
}
