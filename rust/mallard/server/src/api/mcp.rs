use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

use anyhow::Result;
use axum::{
    Extension, Json, Router,
    extract::{Path, Request, State},
    response::{IntoResponse, Response},
    routing::any,
};
use mallard_bill::{mcp::Server, place::ToolSource};
use mallard_protocol::{
    SqlRequest, SqlResponse,
    journeys::{Journey, Owner, RecordAnswer, StartJourney},
};
use rmcp::transport::{
    StreamableHttpServerConfig, StreamableHttpService,
    streamable_http_server::session::local::LocalSessionManager,
};
use serde_json::Value;
use uuid::Uuid;

use super::{ApiError, Caller, journeys, sql};
use crate::query::App;

#[derive(Clone, Default)]
struct Sessions(Arc<Mutex<HashMap<Owner, Weak<LocalSessionManager>>>>);

impl Sessions {
    fn for_owner(&self, owner: Owner) -> Arc<LocalSessionManager> {
        let mut managers = self.0.lock().unwrap();
        if let Some(manager) = managers.get(&owner).and_then(Weak::upgrade) {
            return manager;
        }
        managers.retain(|_, manager| manager.strong_count() > 0);
        let manager = Arc::new(LocalSessionManager::default());
        managers.insert(owner, Arc::downgrade(&manager));
        manager
    }
}

pub(super) fn router(app: &App) -> Router<App> {
    let config = StreamableHttpServerConfig::default()
        .disable_allowed_hosts()
        .enforce_origin_validation()
        .with_max_request_body_bytes(2 * 1024 * 1024);
    let shutdown = config.cancellation_token.clone();
    let stopping = app.stopping.clone();
    tokio::spawn(async move {
        stopping.wait().await;
        shutdown.cancel();
    });
    Router::new()
        .route("/mcp", any(handle))
        .layer(Extension(Sessions::default()))
        .layer(Extension(config))
}

async fn handle(
    State(app): State<App>,
    caller: Caller,
    Extension(sessions): Extension<Sessions>,
    Extension(config): Extension<StreamableHttpServerConfig>,
    request: Request,
) -> Result<Response, ApiError> {
    let manager = sessions.for_owner(caller.journey_owner()?);
    let source = Lake { app, caller };
    let service =
        StreamableHttpService::new(move || Ok(Server::http(source.clone())), manager, config);
    Ok(service.handle(request).await.into_response())
}

#[derive(Clone)]
struct Lake {
    app: App,
    caller: Caller,
}

fn tool_error(error: ApiError) -> anyhow::Error {
    anyhow::Error::msg(error.public_message())
}

impl ToolSource for Lake {
    async fn start_journey(&self, question: String, agent: Option<String>) -> Result<Journey> {
        let Json(journey) = journeys::start(
            State(self.app.clone()),
            self.caller.clone(),
            Json(StartJourney { question, agent }),
        )
        .await
        .map_err(tool_error)?;
        Ok(journey)
    }

    async fn query(&self, request: SqlRequest) -> Result<SqlResponse> {
        let read = sql::execute(self.app.clone(), self.caller.clone(), request, None)
            .await
            .map_err(tool_error)?;
        Ok(read.into_json())
    }

    async fn answer(&self, id: Uuid, answer: String, step_ids: Vec<Uuid>) -> Result<Journey> {
        let Json(journey) = journeys::answer(
            State(self.app.clone()),
            self.caller.clone(),
            Path(id),
            Json(RecordAnswer { answer, step_ids }),
        )
        .await
        .map_err(tool_error)?;
        Ok(journey)
    }

    async fn context(&self, _: Option<String>, _: Option<String>) -> Result<Value> {
        let view = self
            .app
            .catalog
            .view(&self.app.lake, self.caller.denied_schemas())
            .await
            .map_err(ApiError::from)
            .map_err(tool_error)?;
        Ok(serde_json::to_value(view.catalog)?)
    }
}
