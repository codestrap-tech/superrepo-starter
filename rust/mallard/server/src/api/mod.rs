mod access_token;
mod activity;
mod caller;
mod flight;

mod journeys;
mod mcp;

mod sql;
mod transforms;

pub use access_token::AccessTokens;
pub use caller::{Caller, FrontDoor, Scope};
pub use journeys::JourneyEvents;

use axum::{
    Extension, Json, Router,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post, put},
};

use crate::query::App;

pub fn router(app: App, door: FrontDoor) -> Router {
    let routes = if door == FrontDoor::Tailnet {
        flight::router(&app).merge(mcp::router(&app))
    } else {
        Router::new()
    };
    routes
        .merge(transforms::routes())
        .route("/sql", post(sql::run))
        .route("/context", get(context))
        .route("/activity", get(activity::show))
        .route("/journeys", get(journeys::list).post(journeys::start))
        .route("/journeys/events", get(journeys::events))
        .route("/journeys/{id}", get(journeys::get))
        .route("/journeys/{id}/answer", put(journeys::answer))
        .route("/healthz", get(|| async { "ok" }))
        .layer(axum::middleware::from_fn(trace_request))
        .layer(Extension(door))
        .with_state(app)
}

async fn context(
    axum::extract::State(app): axum::extract::State<App>,
    caller: Caller,
) -> Result<Response, ApiError> {
    caller.require(Scope::Read)?;
    let body = app.catalog.view(&app.lake, caller.denied_schemas()).await?;
    Ok((
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        body.json,
    )
        .into_response())
}

async fn trace_request(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    use tracing::Instrument;

    let route = request
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map_or("unmatched", |path| path.as_str())
        .to_owned();
    let span = tracing::info_span!(
        "request",
        otel.name = format!("{} {route}", request.method()),
        http.request.method = %request.method(),
        http.route = %route,
        http.response.status_code = tracing::field::Empty,
        caller = tracing::field::Empty,
        enduser.id = tracing::field::Empty,
    );
    let traceparent = request
        .headers()
        .get("traceparent")
        .and_then(|v| v.to_str().ok());
    crate::telemetry::continue_trace(&span, traceparent);
    let response = next.run(request).instrument(span.clone()).await;
    let status = response.status();
    span.record("http.response.status_code", status.as_u16());
    if status != StatusCode::PAYLOAD_TOO_LARGE {
        return response;
    }
    let message = match route.as_str() {
        "/sql" => {
            "SQL request exceeds the 2 MiB JSON body limit. Shorten the SQL or send fewer parameters."
        }
        "/journeys" => {
            "Journey request exceeds the 2 MiB JSON body limit. Send a question of at most 4096 characters and an optional agent name."
        }
        "/journeys/{id}/answer" => {
            "Journey answer request exceeds 2 MiB. Send at most 16384 characters of answer text and only the step IDs it cites."
        }
        route if route.starts_with("/transforms") => {
            "Transform request exceeds 2 MiB. Shorten the SQL or checks."
        }
        _ => return response,
    };
    (status, message).into_response()
}

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("{0}")]
    Unauthenticated(&'static str),
    #[error("{0}")]
    Forbidden(&'static str),
    #[error("{0}")]
    BadRequest(String),
    #[error(transparent)]
    Read(crate::query::ReadError),
    #[error("{message}")]
    BadSql {
        message: String,
        position: Option<usize>,
    },
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Timeout(String),
    #[error(
        "The server cannot verify the access token because issuer keys are unavailable. Retry \
            shortly. If this persists, give the operator the traceId."
    )]
    Unavailable,
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

impl ApiError {
    fn public_message(&self) -> String {
        match self {
            ApiError::Internal(err) => {
                tracing::error!(error = format!("{err:#}"), "request failed");
                "Mallard could not complete the request. Report the route, request time and \
                    traceId (if present) to the operator."
                    .to_owned()
            }
            other => other.to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match self {
            ApiError::Unauthenticated(_) => StatusCode::UNAUTHORIZED,
            ApiError::Forbidden(_) => StatusCode::FORBIDDEN,
            ApiError::BadRequest(_) | ApiError::Read(_) | ApiError::BadSql { .. } => {
                StatusCode::BAD_REQUEST
            }
            ApiError::NotFound(_) => StatusCode::NOT_FOUND,
            ApiError::Conflict(_) => StatusCode::CONFLICT,
            ApiError::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
            ApiError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            ApiError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let trace_id = crate::telemetry::current_trace_id();
        let message = self.public_message();
        let position = match &self {
            ApiError::BadSql { position, .. } => *position,
            _ => None,
        };
        let body = mallard_protocol::ErrorBody {
            error: message,
            position,
            trace_id,
        };
        (status, Json(body)).into_response()
    }
}
