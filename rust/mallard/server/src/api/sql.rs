use std::time::Instant;

use axum::{
    Json,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use duckdb::types::Value as DuckValue;
use mallard_protocol::{
    ARROW_STREAM, CACHED_HEADER, Format, SNAPSHOT_HEADER, STEP_HEADER, STEP_ID_HEADER, SqlRequest,
    SqlResponse, TRUNCATED_HEADER,
    journeys::{JourneyEvent, Owner, StartedStep, StepFinished, StepOutcome},
};
use serde_json::Value;
use tracing::{Instrument, field::Empty};
use uuid::Uuid;

use super::{ApiError, Caller, Scope};
use crate::{
    query::{
        App, CacheKey, Cached, Output, ReadError, ReadResult, ReadShape, Rows, statement::Refusal,
    },
    store::QueryRecord,
};

pub async fn run(
    State(app): State<App>,
    caller: Caller,
    Json(req): Json<SqlRequest>,
) -> Result<Response, ApiError> {
    Ok(execute(app, caller, req, None).await?.into_response())
}

pub(super) struct CompletedRead {
    pub result: ReadResult,
    pub cached: bool,
    pub step_id: Option<Uuid>,
    pub step: Option<i32>,
}

#[tracing::instrument(skip_all, fields(
    caller = %caller, journey.id = req.journey_id.map(tracing::field::display),
    label = Empty, snapshot = Empty, rows = Empty, cached = Empty,
))]
pub(super) async fn execute(
    app: App,
    caller: Caller,
    mut req: SqlRequest,
    bindings: Option<Vec<DuckValue>>,
) -> Result<CompletedRead, ApiError> {
    caller.require(Scope::Read)?;
    let started = Instant::now();
    if let Some(label) = &req.label {
        tracing::Span::current().record("label", label.as_str());
    }
    req.params.iter_mut().for_each(Value::sort_all_objects);
    let Some(id) = req.journey_id else {
        return respond(&app, &caller, &req, bindings, started, None).await;
    };
    let owner = caller.journey_owner()?;
    if req.sql.contains('\0') || req.label.as_ref().is_some_and(|s| s.contains('\0')) {
        return Err(ApiError::BadRequest(
            "Journey SQL and labels cannot contain NUL. Remove the NUL character and retry.".into(),
        ));
    }
    let record_step = async move {
        let step = app
            .journeys
            .start_step(id, &owner, &req.sql, &req.params)
            .await?;
        app.events
            .send(&owner, JourneyEvent::StepStarted(step.clone()));
        let result = respond(
            &app,
            &caller,
            &req,
            bindings,
            started,
            Some((&step, &owner)),
        )
        .await;
        if let Err(err) = &result {
            let error = match err {
                ApiError::Internal(_) => "Mallard could not complete this step. Check the server log with the request traceId.".to_owned(),
                other => other.to_string().chars().filter(|c| *c != '\0').take(2000).collect(),
            };
            match app.journeys.fail_step(step.id, &error).await {
                Ok(true) => app.events.send(
                    &owner,
                    JourneyEvent::StepFinished(StepFinished {
                        journey_id: id,
                        id: step.id,
                        step: step.step,
                        first_rows: None,
                        outcome: StepOutcome {
                            row_count: Some(0),
                            error: Some(error),
                            ..StepOutcome::default()
                        },
                    }),
                ),
                Ok(false) => {}
                Err(err) => {
                    tracing::warn!(error = %err, step = %step.id, "Could not record a failed journey step")
                }
            }
        }
        result
    };
    tokio::spawn(record_step.in_current_span())
        .await
        .map_err(anyhow::Error::from)?
}

async fn respond(
    app: &App,
    caller: &Caller,
    req: &SqlRequest,
    bindings: Option<Vec<DuckValue>>,
    started: Instant,
    journey: Option<(&StartedStep, &Owner)>,
) -> Result<CompletedRead, ApiError> {
    let (result, cached) = read(app, caller, req, bindings).await?;
    let snapshot_id = result.snapshot_id;
    let row_count = result.row_count;
    let outcome = if cached { "cached" } else { "ok" };
    metrics::counter!("mallard_reads_total", "outcome" => outcome).increment(1);
    metrics::histogram!("mallard_read_seconds").record(started.elapsed().as_secs_f64());
    let span = tracing::Span::current();
    span.record("snapshot", snapshot_id);
    span.record("rows", row_count);
    span.record("cached", cached);

    let trace_id = crate::telemetry::current_trace_id();
    let record = QueryRecord {
        caller: &caller.to_string(),
        user: caller.user(),
        label: req.label.as_deref(),
        sql_hash: &blake3::hash(req.sql.as_bytes()).to_hex(),
        snapshot_id,
        rows: row_count as i64,
        ms: started.elapsed().as_millis() as i64,
        cached,
        trace_id: trace_id.as_deref(),
    };
    if let Some((step, owner)) = journey {
        let first_rows = result.rows.first_rows()?;
        if app.journeys.finish_step(step, &record, &first_rows).await? {
            app.events.send(
                owner,
                JourneyEvent::StepFinished(StepFinished {
                    journey_id: step.journey_id,
                    id: step.id,
                    step: step.step,
                    first_rows: Some(first_rows),
                    outcome: StepOutcome {
                        row_count: Some(row_count as i64),
                        snapshot_id: Some(snapshot_id),
                        ms: Some(record.ms),
                        cached: Some(cached),
                        error: None,
                    },
                }),
            );
        }
    } else {
        app.history.log_query(record).await;
    }
    let step = journey.map(|(step, _)| step);
    Ok(CompletedRead {
        result,
        cached,
        step_id: step.map(|s| s.id),
        step: step.map(|s| s.step),
    })
}

impl CompletedRead {
    pub(super) fn into_json(self) -> SqlResponse {
        let Rows::Json(rows) = self.result.rows else {
            unreachable!("JSON reads always return JSON rows")
        };
        SqlResponse {
            snapshot_id: Some(self.result.snapshot_id),
            columns: rows.columns,
            rows: rows.rows,
            cached: self.cached,
            truncated: self.result.truncated,
            step_id: self.step_id,
            step: self.step,
        }
    }
}

impl IntoResponse for CompletedRead {
    fn into_response(self) -> Response {
        crate::telemetry::time_encoding("response", || match self.result.rows {
            Rows::Json(_) => Json(self.into_json()).into_response(),
            Rows::Arrow(ipc) => {
                let Self {
                    cached,
                    step_id,
                    step,
                    ..
                } = self;
                let ReadResult {
                    snapshot_id,
                    truncated,
                    ..
                } = self.result;
                let mut response = (
                    [
                        (header::CONTENT_TYPE, ARROW_STREAM.to_owned()),
                        (
                            header::HeaderName::from_static(SNAPSHOT_HEADER),
                            snapshot_id.to_string(),
                        ),
                        (
                            header::HeaderName::from_static(CACHED_HEADER),
                            cached.to_string(),
                        ),
                        (
                            header::HeaderName::from_static(TRUNCATED_HEADER),
                            truncated.to_string(),
                        ),
                    ],
                    ipc,
                )
                    .into_response();
                if let (Some(step_id), Some(step)) = (step_id, step) {
                    response
                        .headers_mut()
                        .insert(STEP_ID_HEADER, step_id.to_string().parse().unwrap());
                    response
                        .headers_mut()
                        .insert(STEP_HEADER, step.to_string().parse().unwrap());
                }
                response
            }
        })
    }
}

async fn read(
    app: &App,
    caller: &Caller,
    req: &SqlRequest,
    bindings: Option<Vec<DuckValue>>,
) -> Result<(ReadResult, bool), ApiError> {
    let limits = app.limits.for_request(req.max_rows, req.max_bytes);
    let shape = ReadShape {
        output: match req.format {
            Format::Json => Output::Json,
            Format::Arrow => Output::Arrow,
        },
        truncate: req.truncate,
    };
    let cacheable = shape.cacheable() && caller.denied_schemas().is_empty();
    if cacheable {
        let snapshot_id = app.lake.latest_snapshot().await?;
        let key = CacheKey::new(&req.sql, &req.params, snapshot_id);
        if let Some(hit) = app.cache.get(&key).await {
            let row_count = hit.rows.rows.len();
            if row_count > limits.max_rows as usize {
                return Err(bad_request(ReadError::TooManyRows(limits.max_rows)));
            }
            if hit.bytes > limits.max_bytes {
                return Err(bad_request(ReadError::TooLarge(limits.max_bytes)));
            }
            return Ok((
                ReadResult {
                    snapshot_id,
                    rows: Rows::Json(hit.rows.clone()),
                    bytes: hit.bytes,
                    row_count,
                    truncated: false,
                    repeatable: true,
                },
                true,
            ));
        }
    }
    let slot = app.limits.slot().await;
    let result = app
        .lake
        .read(
            &req.sql,
            bindings.unwrap_or_else(|| req.params.iter().map(crate::query::to_duckdb).collect()),
            limits,
            slot,
            shape,
            caller.denied_schemas(),
        )
        .await
        .map_err(bad_request)?;
    if cacheable && result.repeatable {
        let Rows::Json(rows) = &result.rows else {
            unreachable!("a cacheable read returns JSON rows")
        };
        let key = CacheKey::new(&req.sql, &req.params, result.snapshot_id);
        app.cache
            .insert(
                key,
                Cached {
                    rows: rows.clone(),
                    bytes: result.bytes,
                },
            )
            .await;
    }
    Ok((result, false))
}

pub(super) fn bad_request(err: ReadError) -> ApiError {
    let outcome = match &err {
        ReadError::Refused(_) => "refused",
        ReadError::Timeout(_) => "timeout",
        ReadError::TooManyRows(_) | ReadError::TooLarge(_) => "too_large",
        ReadError::Sql(_) | ReadError::Internal(_) => "error",
    };
    metrics::counter!("mallard_reads_total", "outcome" => outcome).increment(1);
    match err {
        err @ ReadError::Timeout(_) => ApiError::Timeout(err.to_string()),
        ReadError::Internal(err) => ApiError::Internal(err),
        ReadError::Refused(Refusal::Syntax { message, position }) => {
            ApiError::BadSql { message, position }
        }
        e @ (ReadError::Refused(_) | ReadError::TooLarge(_) | ReadError::TooManyRows(_)) => {
            ApiError::Read(e)
        }
        other => ApiError::BadRequest(other.to_string()),
    }
}
