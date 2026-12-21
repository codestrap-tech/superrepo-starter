use super::{Shots, grid, support};
use gpui_kit::test::TestWindowExt as _;
use mallard_desktop::{
    app::keys,
    app::saved::{Saved, Store},
    ask::agent_registry::Registry,
    ask::agents::AgentChoice,
    ask::models,
    sources::accounts::Kind,
};

#[path = "../../tests/support/agent.rs"]
mod agent;

pub fn capture(dir: &str) {
    let state = tempfile::tempdir().unwrap();
    let missing = AgentChoice::Custom(state.path().join("sample-acp-agent").display().to_string());
    let store = Store::at(state.path().join("missing.json"));
    store
        .save(
            1,
            &Saved {
                agent: missing,
                ..Saved::default()
            },
        )
        .unwrap();
    let (mut cx, handle, view) = grid::open_with_store(support::start().url, store);
    view.update(&mut cx, |app, cx| {
        app.ask.update(cx, |ask, _| {
            ask.registry = Registry {
                url: "http://127.0.0.1:9/registry.json".into(),
                root: Some(state.path().join("agents")),
            }
        })
    });
    let shots = Shots {
        dir: dir.into(),
        layout: None,
        handle,
        view,
    };
    shots.pair(&mut cx, "ask-bill-status", "open-ask");
    shots.key(&mut cx, keys::ASK);
    shots.pair(&mut cx, "ask-bill-header", "ask-header");
    while !mallard_desktop::ask::login_path::ready() {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    cx.update_window(handle, |_, w, cx| w.click("agent-picker", cx))
        .unwrap();
    shots.pair(&mut cx, "ask-picker", "popup-menu");
    shots.key(&mut cx, "escape");
    shots.key(&mut cx, keys::ASK);
    shots.input(&mut cx, agent::QUESTION);
    shots.key(&mut cx, "enter");
    shots.pair(&mut cx, "ask-missing", "ask-notice");
    drop(shots);
    drop(cx);

    mallard_desktop::sources::keychain::use_memory_for_tests();
    let store = Store::at(state.path().join("bill.json"));
    store
        .save(
            1,
            &Saved {
                agent: AgentChoice::Bill {
                    account: mallard_desktop::sources::accounts::Kind::AnthropicApiKey,
                    model: "claude-opus-5-5".into(),
                },
                ..Saved::default()
            },
        )
        .unwrap();
    let (mut cx, handle, view) = grid::open_with_store(support::start().url, store);
    let shots = Shots {
        dir: dir.into(),
        layout: None,
        handle,
        view,
    };
    shots.key(&mut cx, keys::ASK);
    cx.update_window(handle, |_, w, cx| w.click("bill-model", cx))
        .unwrap();
    shots.pair(&mut cx, "ask-bill-model", "popup-menu");
    shots.key(&mut cx, "escape");
    shots.key(&mut cx, keys::ASK);
    shots.input(&mut cx, agent::QUESTION);
    shots.key(&mut cx, "enter");
    shots.pair(&mut cx, "ask-bill-key", "ask-panel");
    drop(shots);
    drop(cx);

    let store = Store::at(state.path().join("bill-foundry.json"));
    store
        .save(
            1,
            &Saved {
                agent: AgentChoice::Bill {
                    account: Kind::FoundryToken,
                    model: models::default_model(Kind::FoundryToken),
                },
                ..Saved::default()
            },
        )
        .unwrap();
    let (mut cx, handle, view) = grid::open_with_store(support::start().url, store);
    let shots = Shots {
        dir: dir.into(),
        layout: None,
        handle,
        view,
    };
    shots.key(&mut cx, keys::ASK);
    cx.update_window(handle, |_, w, cx| w.click("agent-picker", cx))
        .unwrap();
    shots.pair(&mut cx, "ask-bill-foundry-picker", "popup-menu");
    shots.key(&mut cx, "escape");
    cx.update_window(handle, |_, w, cx| w.click("bill-model", cx))
        .unwrap();
    shots.pair(&mut cx, "ask-bill-foundry-model", "popup-menu");
    shots.key(&mut cx, "escape");
    shots.key(&mut cx, keys::ASK);
    shots.input(&mut cx, agent::QUESTION);
    shots.key(&mut cx, "enter");
    shots.pair(&mut cx, "ask-bill-foundry-token", "ask-panel");
    drop(shots);
    drop(cx);

    let service = support::start();
    let store = Store::at(state.path().join("state.json"));
    store
        .save(
            1,
            &Saved {
                agent: agent::command("answer", None),
                ..Saved::default()
            },
        )
        .unwrap();
    let (mut cx, handle, view) = grid::open_with_store(service.url.clone(), store);
    let shots = Shots {
        dir: dir.into(),
        layout: None,
        handle,
        view,
    };
    let hold = service.hold_next_step();
    shots.key(&mut cx, keys::ASK);
    shots.input(&mut cx, agent::QUESTION);
    shots.key(&mut cx, "enter");
    shots.pair(&mut cx, "ask-working", "ask-working");
    drop(hold);
    shots.pair(&mut cx, "ask-running", ("decision", 1usize));
    cx.update_window(handle, |_, w, cx| w.click(("decision", 1usize), cx))
        .unwrap();
    cx.update_window(handle, |_, w, cx| w.within("ask-views").click(1usize, cx))
        .unwrap();
    shots.pair(&mut cx, "ask-journey", "journey-answer");
    cx.update_window(handle, |_, w, cx| w.within("ask-views").click(0usize, cx))
        .unwrap();
    shots.pair(&mut cx, "ask-answered", "conversation");
    cx.update_window(handle, |_, w, cx| w.click(("tool", 2usize), cx))
        .unwrap();
    shots.pair(&mut cx, "ask-query-open", "conversation");
    drop(shots);
    drop(cx);

    let store = Store::at(state.path().join("long.json"));
    store
        .save(
            1,
            &Saved {
                agent: agent::command("long", None),
                ..Saved::default()
            },
        )
        .unwrap();
    let (mut cx, handle, view) = grid::open_with_store(support::start().url, store);
    let shots = Shots {
        dir: dir.into(),
        layout: None,
        handle,
        view,
    };
    for question in ["the first question", "the second question"] {
        shots.key(&mut cx, keys::ASK);
        shots.input(&mut cx, question);
        shots.key(&mut cx, "enter");
        shots.settle(&mut cx);
    }
    shots.pair(&mut cx, "ask-long", "send-ask");
}
