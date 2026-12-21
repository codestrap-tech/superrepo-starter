use std::{cell::RefCell, path::PathBuf, rc::Rc, time::Duration};

use agent_client_protocol::{
    self as sdk, AcpAgent, AcpAgentConfig, Agent,
    v1::{ConnectionTo, schema::*},
};
use anyhow::{Context as _, Result, anyhow};
use async_channel::{Receiver, Sender};
use mallard_bill::{
    ask::{AskEvent, ToolState, Turn, TurnEnd, each_question},
    place::Place,
};
use mallard_sources::lake::Lake;
use sdk::schema::ProtocolVersion;
use tokio::sync::oneshot;

use crate::{
    ask::agent_registry::{Agent as RegistryAgent, Registry},
    ask::agents::{Launch, with_agent_path},
    ask::conversation::{Choice, Host, Permission, Update},
};

fn prepare(
    registry: &Registry,
    agent: RegistryAgent,
    tx: &Sender<Update>,
    stop: &mut oneshot::Receiver<()>,
) -> Result<Option<AcpAgentConfig>> {
    let installed = registry.prepare(
        agent,
        |progress| _ = tx.try_send(Update::Installing(progress)),
        || !tx.is_closed() && matches!(stop.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
    )?;
    let Some(installed) = installed else {
        return Ok(None);
    };
    _ = tx.send_blocking(Update::Installed);
    Ok(Some(with_agent_path(installed.config())))
}

fn mallard_cli() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for path in [dir.join("mallard"), dir.join("../libexec/mallard/mallard")] {
            if path.is_file() {
                return path;
            }
        }
    }
    "mallard".into()
}

pub fn start(
    launch: Launch,
    registry: Registry,
    lake: Lake,
    agent: String,
    question: String,
) -> (Host, Receiver<Update>) {
    let (tx, rx) = async_channel::bounded(64);
    let (prompts, input) = async_channel::bounded(1);
    let (cancel, mut stop) = oneshot::channel();
    std::thread::spawn(move || {
        let run = || -> Result<()> {
            let config = match launch {
                Launch::Command(config) => config,
                Launch::Registry(agent) => match prepare(&registry, agent, &tx, &mut stop)? {
                    Some(config) => config,
                    None => return Ok(()),
                },
            };
            crate::runtime::handle()
                .block_on(converse(config, lake, agent, question, input, &tx, stop))
        };
        let result = run();
        _ = tx.send_blocking(AskEvent::Stopped(result).into());
    });
    (Host::new(prompts, cancel), rx)
}

fn tool_state(status: ToolCallStatus) -> Option<ToolState> {
    match status {
        ToolCallStatus::Pending => Some(ToolState::Pending),
        ToolCallStatus::InProgress => Some(ToolState::Running),
        ToolCallStatus::Completed => Some(ToolState::Completed),
        ToolCallStatus::Failed => Some(ToolState::Failed),
        _ => None,
    }
}

fn turn_end(reason: StopReason) -> TurnEnd {
    match reason {
        StopReason::EndTurn => TurnEnd::Done,
        StopReason::Cancelled => TurnEnd::Cancelled,
        StopReason::MaxTokens => TurnEnd::OutputLimit,
        StopReason::MaxTurnRequests => TurnEnd::TurnLimit,
        StopReason::Refusal => TurnEnd::Refused,
        _ => TurnEnd::Other,
    }
}

async fn converse(
    config: AcpAgentConfig,
    lake: Lake,
    agent: String,
    question: String,
    input: Receiver<String>,
    tx: &Sender<Update>,
    stop: oneshot::Receiver<()>,
) -> Result<()> {
    let peer = Rc::new(RefCell::new(None));
    let current = peer.clone();
    let messages = tx.clone();
    let permissions = tx.clone();
    let client = sdk::Client
        .v1()
        .on_receive_notification(
            async move |note: SessionNotification, _| {
                let event = match note.update {
                    SessionUpdate::AgentMessageChunk(chunk) => match chunk.content {
                        ContentBlock::Text(text) => AskEvent::Text(text.text),
                        _ => return Ok(()),
                    },
                    SessionUpdate::ToolCall(call) => AskEvent::Tool {
                        id: call.tool_call_id.to_string(),
                        title: Some(call.title),
                        input: call.raw_input,
                        state: tool_state(call.status),
                    },
                    SessionUpdate::ToolCallUpdate(call) => AskEvent::Tool {
                        id: call.tool_call_id.to_string(),
                        title: call.fields.title,
                        input: call.fields.raw_input,
                        state: call.fields.status.and_then(tool_state),
                    },
                    _ => return Ok(()),
                };
                _ = messages.send(event.into()).await;
                Ok(())
            },
            sdk::on_receive_notification!(),
        )
        .on_receive_request(
            async move |req: RequestPermissionRequest, responder, _| {
                let (reply, choice) = oneshot::channel();
                let choices = req
                    .options
                    .iter()
                    .map(|option| Choice {
                        name: option.name.clone(),
                        rejects: matches!(
                            option.kind,
                            PermissionOptionKind::RejectOnce | PermissionOptionKind::RejectAlways
                        ),
                    })
                    .collect();
                let permission = Permission {
                    title: req
                        .tool_call
                        .fields
                        .title
                        .unwrap_or_else(|| req.tool_call.tool_call_id.to_string()),
                    detail: req
                        .tool_call
                        .fields
                        .raw_input
                        .as_ref()
                        .and_then(|v| serde_json::to_string_pretty(v).ok()),
                    choices,
                    reply,
                };
                _ = permissions.send(Update::Permission(permission)).await;
                let chosen = choice
                    .await
                    .ok()
                    .and_then(|ix| req.options.into_iter().nth(ix));
                let outcome = match chosen {
                    Some(option) => RequestPermissionOutcome::Selected(
                        SelectedPermissionOutcome::new(option.option_id),
                    ),
                    None => RequestPermissionOutcome::Cancelled,
                };
                responder.respond(RequestPermissionResponse::new(outcome))
            },
            sdk::on_receive_request!(),
        );

    let (signal, invalid) = async_channel::bounded(1);
    let transport = AcpAgent::new(config).with_debug(move |line, direction| {
        if direction == sdk::LineDirection::Stdout
            && (!line.trim_start().starts_with('{')
                || serde_json::from_str::<serde::de::IgnoredAny>(line).is_err())
        {
            _ = signal.try_send(());
        }
    });
    let conversation = Conversation {
        lake,
        agent,
        question,
    };
    let connection = client.connect_with(transport, async move |conn: ConnectionTo<Agent>| {
        Ok(conversation.run(conn, current, input, tx).await)
    });
    tokio::pin!(connection);
    tokio::select! {
        biased;
        _ = tx.closed() => Ok(()),
        Ok(()) = invalid.recv() => Err(anyhow!("The agent wrote invalid ACP to stdout. Choose its ACP adapter or check the custom command.")),
        _ = stop => {
            if let Some((conn, id)) = peer.borrow_mut().take() {
                _ = conn.send_notification(CancelNotification::new(id));
            }
            tokio::select! {
                _ = tx.closed() => {},
                _ = tokio::time::sleep(Duration::from_secs(1)) => {},
                _ = &mut connection => {},
            }
            Ok(())
        },
        result = &mut connection => result.map_err(agent_error)?,
    }
}

fn agent_error(error: sdk::Error) -> anyhow::Error {
    anyhow!(
        "Agent connection ended. Check its command and sign-in, then send the question again. {error}"
    )
}

type ActiveSession = Rc<RefCell<Option<(ConnectionTo<Agent>, SessionId)>>>;

struct Conversation {
    lake: Lake,
    agent: String,
    question: String,
}

impl Conversation {
    async fn run(
        self,
        conn: ConnectionTo<Agent>,
        active: ActiveSession,
        input: Receiver<String>,
        tx: &Sender<Update>,
    ) -> Result<()> {
        let init = tokio::time::timeout(
            Duration::from_secs(30),
            conn.send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task(),
        )
        .await
        .context("The agent did not answer ACP initialization. Check its command.")?
        .map_err(agent_error)?;
        anyhow::ensure!(
            init.protocol_version == ProtocolVersion::V1,
            "This agent does not support ACP version 1."
        );

        let state =
            tempfile::tempdir().context("Couldn’t create a working directory for the agent.")?;
        let current = state.path().join("journey");

        let directory =
            tempfile::tempdir().context("Couldn’t create a working directory for the agent.")?;
        let mut args = vec!["mcp".into()];
        if self.lake.base().starts_with("http://") {
            args.push("--allow-http".into());
        }
        let mcp = McpServerStdio::new("mallard", mallard_cli())
            .args(args)
            .env(vec![
                EnvVariable::new("MALLARD_URL", self.lake.base()),
                EnvVariable::new("MALLARD_JOURNEY_FILE", current.to_string_lossy()),
            ]);
        let new = NewSessionRequest::new(directory.path()).mcp_servers(vec![McpServer::Stdio(mcp)]);
        let session = tokio::time::timeout(
            Duration::from_secs(60),
            conn.send_request(new).block_task(),
        )
        .await
        .context("The agent did not open an ACP session. Check its sign-in and MCP configuration.")?
        .map_err(agent_error)?
        .session_id;
        *active.borrow_mut() = Some((conn.clone(), session.clone()));
        let turn = AgentTurn {
            conn,
            session,
            journey_file: current,
        };
        let place = Place::Lake(self.lake.clone());
        each_question(&place, &self.agent, self.question, &input, tx, turn).await
    }
}

struct AgentTurn {
    conn: ConnectionTo<Agent>,
    session: SessionId,
    journey_file: PathBuf,
}

impl Turn for AgentTurn {
    type Error = anyhow::Error;

    async fn turn(&mut self, journey: uuid::Uuid, prompt: String) -> Result<Option<TurnEnd>> {
        set_journey(&self.journey_file, journey)?;
        let prompt = vec![ANSWER_WITH_TOOLS.into(), prompt.into()];
        let result = self
            .conn
            .send_request(PromptRequest::new(self.session.clone(), prompt))
            .block_task()
            .await
            .map_err(agent_error)?;
        Ok(Some(turn_end(result.stop_reason)))
    }
}

const ANSWER_WITH_TOOLS: &str = "Use the Mallard MCP tools to answer this question. Record your final answer with the answer tool and the successful step IDs it cites.";

fn set_journey(path: &std::path::Path, id: uuid::Uuid) -> Result<()> {
    let next = path.with_extension("next");
    std::fs::write(&next, id.to_string())
        .and_then(|()| std::fs::rename(&next, path))
        .context("Couldn’t pass the journey to the agent’s Mallard tools.")
}
