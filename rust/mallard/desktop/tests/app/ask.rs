use super::journeys::{ask_view, painted, wait_for};
use super::*;
use mallard_desktop::{
    app::AskView,
    app::saved::Saved,
    ask::{agents::AgentChoice, models},
};
use serde_json::Value;
use std::{
    path::Path,
    time::{Duration, Instant},
};

#[path = "../support/agent.rs"]
pub(super) mod agent;
#[path = "../support/agent_registry.rs"]
pub(super) mod agent_registry;

fn start(
    mode: &str,
    path: Option<&Path>,
    service: &support::FakeService,
    cx: &mut TestAppContext,
) -> (Opened, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("session.json"));
    store
        .save(
            1,
            &Saved {
                agent: agent::command(mode, path),
                ..Saved::default()
            },
        )
        .unwrap();
    let opened = open_at(service.url.clone(), store, cx);
    key(opened.0, keys::ASK, cx);
    (opened, dir)
}

fn records(service: &support::FakeService) -> Vec<Value> {
    ureq::get(format!("{}/journeys", service.url))
        .call()
        .unwrap()
        .body_mut()
        .read_json()
        .unwrap()
}

fn send(w: WindowHandle<Root>, text: &str, cx: &mut TestAppContext) {
    key(w, keys::ASK, cx);
    type_text(w, text, cx);
    key(w, "enter", cx);
}

#[gpui_kit::test]
fn ask_streams_a_read_and_records_the_approved_answer_in_the_same_journey(cx: &mut TestAppContext) {
    let service = support::start();
    let ((w, _, _), _state) = start("answer", None, &service, cx);
    let hold = service.hold_next_step();
    type_text(w, "In this lake,", cx);
    key(w, "shift-enter", cx);
    assert!(records(&service).is_empty());
    type_text(w, agent::QUESTION, cx);
    key(w, "enter", cx);
    ask_view(w, 1, cx);
    wait_for(w, ("journey-step", 1usize), "Running…", cx);
    ask_view(w, 0, cx);
    wait_for(w, "conversation", "Count invoices by status", cx);
    let shown = painted(w, "conversation", cx);
    assert!(shown.iter().any(|s| s == "Running"));
    assert!(
        shown.concat().contains("whose status is overdue."),
        "{shown:?}"
    );
    assert!(!shown.iter().any(|s| s.contains("**") || s.contains('`')));
    drop(hold);
    ask_view(w, 1, cx);
    wait_for(w, ("first-rows", 1usize), "1333", cx);
    ask_view(w, 0, cx);
    wait_for(w, ("ask-permission", 0usize), "Record the cited answer", cx);
    click(w, ("decision", 1usize), cx);
    wait_for(w, "conversation", "1,333 invoices are overdue [1].", cx);
    ask_view(w, 1, cx);
    wait_for(w, "journey-answer", "1,333 invoices", cx);
    wait_for(
        w,
        ("journey-step", 1usize),
        "SELECT count(*) AS invoices\nFROM invoices\nWHERE status = $1",
        cx,
    );
    ask_view(w, 0, cx);
    wait_idle(w, cx);
    wait_for(w, ("tool", 2usize), "1 row", cx);
    click(w, ("tool", 2usize), cx);
    wait_for(w, ("tool-read", 0usize), "FROM invoices\nWHERE", cx);
    click(w, ("tool-step", 0usize), cx);
    wait_for(w, "journey-detail", agent::QUESTION, cx);
    ask_view(w, 0, cx);
    cx.update_window(w.into(), |_, w, _| {
        assert_eq!(w.find("send-ask").label(), Some("Reply"));
    })
    .unwrap();
    let journeys = records(&service);
    assert_eq!(journeys.len(), 1);
    assert_eq!(
        journeys[0]["question"],
        format!("In this lake,\n{}", agent::QUESTION)
    );
    let detail: Value = ureq::get(format!(
        "{}/journeys/{}",
        service.url,
        journeys[0]["id"].as_str().unwrap()
    ))
    .call()
    .unwrap()
    .body_mut()
    .read_json()
    .unwrap();
    assert_eq!(detail["steps"][0]["id"], detail["stepIds"][0]);
    assert_eq!(detail["steps"].as_array().unwrap().len(), 1);
    send(w, "Count them again.", cx);
    wait_for(w, "conversation", "Last time: 1,333 invoices", cx);
    wait_for(w, ("ask-permission", 0usize), "Record the cited answer", cx);
    click(w, ("decision", 1usize), cx);
    ask_view(w, 1, cx);
    wait_for(w, "journey-answer", "1,333 invoices", cx);
    let journeys = records(&service);
    assert_eq!(journeys.len(), 2);
    let again = journeys
        .iter()
        .find(|j| j["question"] == "Count them again.")
        .expect("a journey for the second question");
    let detail = |id: &Value| -> Value {
        ureq::get(format!("{}/journeys/{}", service.url, id.as_str().unwrap()))
            .call()
            .unwrap()
            .body_mut()
            .read_json()
            .unwrap()
    };
    let second = detail(&again["id"]);
    assert_eq!(second["steps"].as_array().unwrap().len(), 1);
    assert_eq!(second["steps"][0]["id"], second["stepIds"][0]);
    let first = journeys.iter().find(|j| j["id"] != again["id"]).unwrap();
    assert_eq!(detail(&first["id"])["steps"].as_array().unwrap().len(), 1);
}

#[gpui_kit::test]
fn a_failed_lookup_after_an_answer_still_starts_a_new_journey(cx: &mut TestAppContext) {
    let service = support::start();
    let ((w, _, _), _state) = start("answer", None, &service, cx);
    send(w, agent::QUESTION, cx);
    wait_for(w, ("ask-permission", 0usize), "Record the cited answer", cx);
    service.detail_unavailable(true);
    click(w, ("decision", 1usize), cx);
    wait_for(w, "conversation", "1,333 invoices are overdue [1].", cx);
    wait_idle(w, cx);
    service.detail_unavailable(false);
    send(w, "Count them again.", cx);
    wait_for(w, ("ask-permission", 0usize), "Record the cited answer", cx);
    click(w, ("decision", 1usize), cx);
    wait_for(w, "conversation", "Last time: 1,333 invoices", cx);
    wait_idle(w, cx);
    let journeys = records(&service);
    assert_eq!(journeys.len(), 2, "{journeys:#?}");
    assert!(journeys.iter().all(|j| !j["answer"].is_null()));
}

#[gpui_kit::test]
fn each_message_starts_its_own_journey_and_denial_leaves_it_unanswered(cx: &mut TestAppContext) {
    let service = support::start();
    let ((w, _, _), _state) = start("greet", None, &service, cx);
    send(w, "Hi", cx);
    wait_for(w, "conversation", "What would you like to know", cx);
    wait_idle(w, cx);
    send(w, "Count the invoices.", cx);
    wait_for(w, ("ask-permission", 0usize), "Record the cited answer", cx);
    click(w, ("decision", 0usize), cx);
    wait_for(w, "conversation", "I left the answer unrecorded.", cx);
    ask_view(w, 1, cx);
    wait_for(w, "journey-detail", "Count the invoices.", cx);
    click(w, "nav-bill", cx);
    wait_for(w, "bill-graph", "No answer", cx);
    let mut questions: Vec<_> = records(&service)
        .into_iter()
        .map(|j| {
            assert!(j["answer"].is_null());
            j["question"].as_str().unwrap().to_owned()
        })
        .collect();
    questions.sort();
    assert_eq!(questions, ["Count the invoices.", "Hi"]);
}

fn wait_idle(w: WindowHandle<Root>, cx: &mut TestAppContext) {
    wait_idle_for(w, Duration::from_secs(8), cx);
}

fn wait_idle_for(w: WindowHandle<Root>, limit: Duration, cx: &mut TestAppContext) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        let idle = cx
            .update_window(w.into(), |_, window, cx| {
                window.render_frame(cx);
                window.try_find("send-ask").is_some()
            })
            .unwrap();
        if idle {
            break;
        }
        assert!(start.elapsed() < limit, "agent turn did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_exit(file: &Path) {
    let pids = std::fs::read_to_string(file).unwrap();
    let start = Instant::now();
    loop {
        let live = pids.split_whitespace().any(|pid| {
            let output = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", pid])
                .output()
                .unwrap();
            let state = String::from_utf8(output.stdout).unwrap();
            !state.trim().is_empty() && !state.trim().starts_with('Z')
        });
        if !live {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "agent or MCP child still running"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[gpui_kit::test]
fn ask_cancels_from_the_input_and_reaps_the_agent_and_mcp_on_close_or_server_switch(
    cx: &mut TestAppContext,
) {
    let service = support::start();
    let other = support::start();
    let dir = tempfile::tempdir().unwrap();
    let pid = dir.path().join("pids");
    let ((w, app, _), _state) = start("stubborn", Some(&pid), &service, cx);
    for end in ["escape", "close", "switch"] {
        send(w, end, cx);
        wait_for(w, "conversation", "Waiting for the next read.", cx);
        match end {
            "escape" => {
                key(w, "escape", cx);
                wait_for(w, "ask-notice", "Turn cancelled.", cx);
                assert!(dir.path().join("pids.cancel").exists());
            }
            "close" => click(w, "close-ask", cx),
            _ => cx
                .update_window(w.into(), |_, window, cx| {
                    app.update(cx, |app, cx| {
                        app.switch_source(&Location::Lake(other.url.clone()), window, cx)
                    });
                })
                .unwrap(),
        }
        wait_for_exit(&pid);
    }
    assert!(records(&other).is_empty());
}

#[gpui_kit::test]
fn ask_reports_early_exit_and_malformed_stdout(cx: &mut TestAppContext) {
    let service = support::start();
    for (mode, notice) in [
        ("exit", "Agent connection ended"),
        ("garbage", "invalid ACP to stdout"),
    ] {
        let ((w, _, _), _state) = start(mode, None, &service, cx);
        send(w, agent::QUESTION, cx);
        wait_for(w, "ask-notice", notice, cx);
        wait_idle(w, cx);
        click(w, "close-ask", cx);
    }
    assert!(records(&service).is_empty());
}

#[gpui_kit::test]
fn ask_picker_persists_and_missing_agent_keeps_the_question_for_retry(cx: &mut TestAppContext) {
    let service = support::start();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("state.json"));
    let (w, app, _) = open_at(service.url.clone(), store.clone(), cx);
    command(w, ASK_BILL, cx);
    click(w, "agent-picker", cx);
    item_menu::choose(w, "Custom command", cx);
    type_text(w, "mallard-missing-acp-example", cx);
    key(w, "enter", cx);
    send(w, agent::QUESTION, cx);
    wait_for(
        w,
        "ask-notice",
        "Couldn’t find mallard-missing-acp-example",
        cx,
    );
    assert!(
        painted(w, "ask-notice", cx)
            .iter()
            .any(|s| s.contains("full executable path"))
    );
    key(w, keys::ASK, cx);
    key(w, "secondary-a", cx);
    key(w, keys::COPY, cx);
    assert_eq!(item_menu::clipboard(cx), agent::QUESTION);
    cx.update(|cx| app.update(cx, |a, cx| a.shut_down(cx)));
    assert_eq!(
        store.restore().0.agent,
        AgentChoice::Custom("mallard-missing-acp-example".into())
    );
    assert!(records(&service).is_empty());
}

fn open_claude(
    service: &support::FakeService,
    registry: &agent_registry::FakeRegistry,
    cx: &mut TestAppContext,
) -> WindowHandle<Root> {
    let (w, app, _) = open_at(service.url.clone(), Store::none(), cx);
    cx.update(|cx| {
        app.update(cx, |app, cx| {
            app.ask
                .update(cx, |ask, _| ask.registry = registry.registry())
        })
    });
    key(w, keys::ASK, cx);
    w
}

fn picker_shows(w: WindowHandle<Root>, expected: &str, cx: &mut TestAppContext) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        click(w, "agent-picker", cx);
        let menu = painted(w, "popup-menu", cx);
        if menu.iter().any(|s| s.contains(expected)) {
            key(w, "escape", cx);
            return;
        }
        key(w, "escape", cx);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{expected:?} missing in {menu:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn answered(w: WindowHandle<Root>, cx: &mut TestAppContext) {
    send(w, agent::QUESTION, cx);
    wait_for(w, ("ask-permission", 0usize), "Record the cited answer", cx);
    click(w, ("decision", 1usize), cx);
    wait_for(w, "conversation", "1,333 invoices are overdue [1].", cx);
    wait_idle(w, cx);
}

#[gpui_kit::test]
fn claude_code_installs_from_the_registry_updates_and_falls_back_when_offline(
    cx: &mut TestAppContext,
) {
    let service = support::start();
    let registry = agent_registry::FakeRegistry::start();
    registry.publish("1.0.0", &agent::args("answer"), false);
    let w = open_claude(&service, &registry, cx);
    picker_shows(w, "Installs on first use", cx);
    answered(w, cx);
    assert_eq!(registry.installed(), ["1.0.0"]);
    click(w, "agent-picker", cx);
    assert!(
        !painted(w, "popup-menu", cx)
            .iter()
            .any(|s| s.contains("Installs on first use"))
    );
    key(w, "escape", cx);

    click(w, "close-ask", cx);
    registry.publish("1.1.0", &agent::args("answer"), false);
    key(w, keys::ASK, cx);
    answered(w, cx);
    assert_eq!(registry.installed(), ["1.0.0", "1.1.0"]);

    click(w, "close-ask", cx);
    registry.go_offline();
    key(w, keys::ASK, cx);
    answered(w, cx);
    assert_eq!(registry.installed(), ["1.0.0", "1.1.0"]);
    assert_eq!(records(&service).len(), 3);
}

#[gpui_kit::test]
fn claude_code_refuses_an_adapter_whose_checksum_does_not_match(cx: &mut TestAppContext) {
    let service = support::start();
    let registry = agent_registry::FakeRegistry::start();
    registry.publish("1.0.0", &agent::args("answer"), true);
    let w = open_claude(&service, &registry, cx);
    send(w, agent::QUESTION, cx);
    wait_for(w, "ask-notice", "didn’t match the registry’s checksum", cx);
    wait_idle(w, cx);
    assert!(
        registry.installed().is_empty(),
        "{:?}",
        registry.installed()
    );
    assert!(records(&service).is_empty());
    registry.go_offline();
    send(w, agent::QUESTION, cx);
    wait_for(w, "ask-notice", "Couldn’t reach the ACP registry", cx);
}

#[gpui_kit::test]
#[ignore = "requires a signed-in ACP agent"]
fn ask_real_agent_answers_with_a_cited_step(cx: &mut TestAppContext) {
    let label = match std::env::var("MALLARD_ASK_AGENT").as_deref() {
        Ok("claude") => "Claude Code",
        Ok("agy") => "Antigravity",
        Ok("bill") => "Bill (Anthropic API)",
        Ok("bill-foundry") => "Bill (Foundry)",
        Ok("codex") | Err(_) => "Codex",
        Ok(other) => panic!("Unknown MALLARD_ASK_AGENT {other}"),
    };
    let service = std::env::var("MALLARD_URL").is_err().then(support::start);
    let url = service
        .as_ref()
        .map_or_else(|| std::env::var("MALLARD_URL").unwrap(), |s| s.url.clone());
    let question = std::env::var("MALLARD_ASK_QUESTION").unwrap_or_else(|_| {
        "Using only the Mallard MCP tools, run SELECT 6 * 7 AS total, then record the result \
         with the answer tool and its step ID. What is the total?"
            .into()
    });
    let followup = std::env::var("MALLARD_ASK_FOLLOWUP")
        .unwrap_or_else(|_| "What is that total divided by three? Record it as before.".into());
    let state = tempfile::tempdir().unwrap();
    let store = Store::at(state.path().join("session.json"));
    if label.starts_with("Bill") {
        use mallard_desktop::sources::accounts::{Account, Kind};
        let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} for {label}"));
        mallard_desktop::sources::keychain::use_memory_for_tests();
        let (account, key, kind) = if label == "Bill (Foundry)" {
            let account = Account::foundry(&var("FOUNDRY_URL")).unwrap();
            (account, var("FOUNDRY_TOKEN"), Kind::FoundryToken)
        } else {
            (
                Account::AnthropicApiKey,
                var("ANTHROPIC_API_KEY"),
                Kind::AnthropicApiKey,
            )
        };
        account.store(&key).unwrap();
        let model =
            std::env::var("MALLARD_ASK_MODEL").unwrap_or_else(|_| models::default_model(kind));
        let agent = AgentChoice::Bill {
            account: kind,
            model,
        };
        store
            .save(
                1,
                &Saved {
                    agent,
                    accounts: vec![account],
                    ..Saved::default()
                },
            )
            .unwrap();
    }
    let (w, _, _) = open_at(url.clone(), store, cx);
    key(w, keys::ASK, cx);
    click(w, "agent-picker", cx);
    item_menu::choose(w, label, cx);
    let first = real_answer(w, &url, label, &question, cx);
    let second = real_answer(w, &url, label, &followup, cx);
    assert_ne!(first["id"], second["id"]);
    if service.is_some() {
        assert!(first["answer"].as_str().unwrap().contains("42"));
        assert!(second["answer"].as_str().unwrap().contains("14"));
    }
}

fn real_answer(
    w: WindowHandle<Root>,
    url: &str,
    label: &str,
    question: &str,
    cx: &mut TestAppContext,
) -> Value {
    let get = |path: String| -> Value {
        ureq::get(format!("{url}/{path}"))
            .call()
            .unwrap()
            .body_mut()
            .read_json()
            .unwrap()
    };
    let before: Vec<Value> = get("journeys?limit=20".into())
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["id"].clone())
        .collect();
    wait_idle_for(w, Duration::from_secs(120), cx);
    send(w, question, cx);
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if let Some(journey) = get("journeys?limit=20".into())
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["question"] == question && !before.contains(&j["id"]))
            && journey["answer"].is_string()
        {
            let elapsed = start.elapsed();
            let detail = get(format!("journeys/{}", journey["id"].as_str().unwrap()));
            let steps = detail["steps"].as_array().unwrap();
            let succeeded: Vec<&Value> = steps
                .iter()
                .filter(|s| s["error"].is_null())
                .map(|s| &s["id"])
                .collect();
            let cited = detail["stepIds"].as_array().unwrap();
            assert!(cited.iter().all(|id| succeeded.contains(&id)));
            eprintln!(
                "{label}: answered in {:.1}s with {} steps, citing {}",
                elapsed.as_secs_f64(),
                steps.len(),
                cited.len()
            );
            if let Ok(path) = std::env::var("MALLARD_ASK_ANSWERS") {
                use std::io::Write as _;
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .unwrap();
                writeln!(file, "{label}\t{question}\t{}", detail["answer"]).unwrap();
            }
            return detail;
        }
        let request = painted(w, ("ask-permission", 0usize), cx);
        if !request.is_empty() {
            let title = request.join(" ").to_ascii_lowercase();
            assert!(
                title.contains("mallard")
                    && ["query", "context", "answer"]
                        .iter()
                        .any(|tool| title.contains(tool)),
                "The agent requested a tool outside Mallard: {title}"
            );
            cx.update_window(w.into(), |_, window, cx| {
                let mut permission = window.within(("ask-permission", 0usize));
                let once = (0usize..)
                    .map_while(|i| {
                        permission
                            .try_find(("decision", i))
                            .map(|b| (i, b.label().unwrap_or_default().to_ascii_lowercase()))
                    })
                    .find(|(_, label)| label == "allow once" || label == "allow")
                    .expect("single-use approval option");
                permission.click(("decision", once.0), cx);
            })
            .unwrap();
        }
        let notice = painted(w, "ask-notice", cx);
        assert!(notice.is_empty(), "{}", notice.join(" "));
        assert!(
            start.elapsed() < Duration::from_secs(180),
            "No answer from {label} to {question}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[gpui_kit::test]
fn switching_servers_keeps_the_draft_the_panel_and_the_sidebar(cx: &mut TestAppContext) {
    let other = support::start();
    let (w, app, _) = open(cx);
    command(w, "Show saved queries", cx);
    command(w, ASK_BILL, cx);
    type_text(w, "Which channel earns the most?", cx);
    cx.update_window(w.into(), |_, window, cx| {
        app.update(cx, |app, cx| {
            app.switch_source(&Location::Lake(other.url.clone()), window, cx)
        })
    })
    .unwrap();
    wait_for_catalog(&app, cx);
    cx.update(|cx| {
        let app = app.read(cx);
        assert!(app.sidebar == Sidebar::SavedQueries);
        assert!(app.ask_panel == Some(AskView::Ask));
    });
    key(w, keys::ASK, cx);
    key(w, "secondary-a", cx);
    key(w, keys::COPY, cx);
    assert_eq!(item_menu::clipboard(cx), "Which channel earns the most?");
}

#[gpui_kit::test]
fn the_conversation_keeps_the_latest_reply_in_view(cx: &mut TestAppContext) {
    let service = support::start();
    let ((w, _, _), _state) = start("long", None, &service, cx);
    for question in ["the first question", "the second question"] {
        send(w, question, cx);
        wait_idle(w, cx);
        wait_for(
            w,
            "conversation",
            &format!("That is all about {question}"),
            cx,
        );
    }
}

#[gpui_kit::test]
fn bill_page_distinguishes_an_unanswered_question_from_a_live_turn(cx: &mut TestAppContext) {
    let service = support::start();
    service.journey("Earlier question", None);
    let ((w, _, _), _state) = start("wait", None, &service, cx);
    click(w, "nav-bill", cx);
    wait_for(w, "bill-graph", "No answer or queries recorded.", cx);
    send(w, "Next question", cx);
    wait_for(w, "conversation", "Waiting for the next read.", cx);
    wait_for(w, "bill-graph", "Waiting for the first query", cx);
    click(w, ("bill-question", 1usize), cx);
    wait_for(w, "bill-graph", "No answer or queries recorded.", cx);
    click(w, ("bill-question", 0usize), cx);
    wait_for(w, "bill-graph", "Waiting for the first query", cx);
    click(w, "cancel-ask", cx);
    wait_idle(w, cx);
    wait_for(w, "bill-graph", "No answer or queries recorded.", cx);
}

#[gpui_kit::test]
fn bill_page_can_replace_a_saved_key_from_the_model_picker(cx: &mut TestAppContext) {
    use mallard_desktop::sources::accounts::{Account, Kind};
    mallard_desktop::sources::keychain::use_memory_for_tests();
    Account::AnthropicApiKey.store("expired").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("session.json"));
    store
        .save(
            1,
            &Saved {
                agent: AgentChoice::Bill {
                    account: Kind::AnthropicApiKey,
                    model: models::default_model(Kind::AnthropicApiKey),
                },
                accounts: vec![Account::AnthropicApiKey],
                ..Saved::default()
            },
        )
        .unwrap();
    let (w, _, _) = open_with(store, cx);
    click(w, "nav-bill", cx);
    type_text(w, "Keep this draft", cx);
    click(w, "bill-model", cx);
    item_menu::choose(w, "Replace Anthropic API key…", cx);
    type_text(w, "replacement", cx);
    click(w, "save-api-key", cx);
    settle(cx, |cx| {
        cx.update_window(w.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find("api-key-form").is_none()
        })
        .unwrap()
    });
    assert_eq!(
        Account::AnthropicApiKey.secret().unwrap().unwrap().expose(),
        "replacement"
    );
    key(w, "secondary-a", cx);
    key(w, keys::COPY, cx);
    assert_eq!(item_menu::clipboard(cx), "Keep this draft");
}
