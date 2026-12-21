mod deploy;
mod graph;
mod read;

use std::collections::BTreeSet;

use anyhow::Context as _;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, put},
};
use mallard_protocol::{
    Format, SqlRequest,
    transforms::{
        CreateTransform, EditTransform, Graph, Run, RunDetail, RunPage, Schedule, SetSchedule,
        SetSeverity, Transform, Trigger,
    },
};
use serde::Deserialize;
use sqlx::{PgConnection, Postgres, pool::PoolConnection};
use uuid::Uuid;

use self::graph::View;
use super::{ApiError, Caller, Scope};
use crate::{
    duckdb_shared::{ident, offline_config},
    query::App,
    transforms::{Definition, catalog, order, queue::enqueue, valid_name},
};

const PREVIEW_ROWS: u32 = 100;

pub fn routes() -> Router<App> {
    let t = "/transforms/{project}/{name}";
    Router::new()
        .route("/transforms", get(list).post(create).put(deploy::apply))
        .route("/transforms/plan", axum::routing::post(deploy::plan))
        .route(t, get(show).patch(edit))
        .route(&format!("{t}/schedule"), put(schedule))
        .route(&format!("{t}/checks/{{check}}/severity"), put(severity))
        .route(&format!("{t}/runs"), get(runs).post(run))
        .route(&format!("{t}/runs/{{run}}"), get(run_detail))
        .route(&format!("{t}/preview"), get(preview))
}

#[derive(Deserialize)]
struct Cursor {
    cursor: Option<Uuid>,
}

async fn list(State(app): State<App>, caller: Caller) -> Result<Json<Graph>, ApiError> {
    let mut conn = connect(&app).await?;
    let view = view(&mut conn, &caller).await?;
    let transforms: Vec<_> = view.visible().map(|stored| view.summary(stored)).collect();
    let outputs = transforms.iter().flat_map(|t| &t.outputs).collect();
    let copies = read::visible_copies(&mut conn, &outputs).await?;
    Ok(Json(Graph {
        transforms,
        copies,
        can_edit: caller.require(Scope::Edit).is_ok(),
        can_run: caller.require(Scope::Run).is_ok(),
    }))
}

async fn show(
    State(app): State<App>,
    caller: Caller,
    Path((project, name)): Path<(String, String)>,
) -> Result<Json<Transform>, ApiError> {
    Ok(Json(detail(&app, &caller, &id(&project, &name)?).await?))
}

async fn create(
    State(app): State<App>,
    caller: Caller,
    Json(spec): Json<CreateTransform>,
) -> Result<(StatusCode, Json<Transform>), ApiError> {
    caller.require(Scope::Edit)?;
    let id = id(&spec.project, &spec.name)?;
    let definition = build(&app, spec).await?;
    save(&app, &caller, definition, None, true).await?;
    Ok((StatusCode::CREATED, Json(detail(&app, &caller, &id).await?)))
}

async fn edit(
    State(app): State<App>,
    caller: Caller,
    Path((project, name)): Path<(String, String)>,
    Json(body): Json<EditTransform>,
) -> Result<Json<Transform>, ApiError> {
    if body.sql.is_none() && body.checks.is_none() {
        return Err(ApiError::BadRequest(
            "Send sql, checks or both with the version you edited.".into(),
        ));
    }
    let id = id(&project, &name)?;
    change(&app, &caller, &id, body.version, true, |spec| {
        if let Some(sql) = body.sql {
            spec.sql = sql;
        }
        if let Some(checks) = body.checks {
            spec.checks = checks;
        }
        Ok(())
    })
    .await
}

async fn schedule(
    State(app): State<App>,
    caller: Caller,
    Path((project, name)): Path<(String, String)>,
    Json(body): Json<SetSchedule>,
) -> Result<Json<Transform>, ApiError> {
    let id = id(&project, &name)?;
    change(&app, &caller, &id, body.version, false, |spec| {
        spec.schedule = body.schedule;
        Ok(())
    })
    .await
}

async fn severity(
    State(app): State<App>,
    caller: Caller,
    Path((project, name, check)): Path<(String, String, String)>,
    Json(body): Json<SetSeverity>,
) -> Result<Json<Transform>, ApiError> {
    let id = id(&project, &name)?;
    change(&app, &caller, &id, body.version, true, |spec| {
        let found = spec
            .checks
            .iter_mut()
            .find(|c| c.name == check)
            .ok_or_else(|| ApiError::NotFound(format!("{id} has no check named {check}.")))?;
        found.severity = body.severity;
        Ok(())
    })
    .await
}

async fn run(
    State(app): State<App>,
    caller: Caller,
    Path((project, name)): Path<(String, String)>,
) -> Result<(StatusCode, Json<Run>), ApiError> {
    caller.require(Scope::Run)?;
    let id = id(&project, &name)?;
    let mut conn = app.db.begin().await.map_err(anyhow::Error::from)?;
    catalog::lock(&mut conn).await?;
    let view = view(&mut conn, &caller).await?;
    view.find(&id)?;
    let blocked = view.blocked_by(&id);
    if !blocked.is_empty() {
        return Err(ApiError::Conflict(format!(
            "{id} is blocked because {} failed. Fix and run those first.",
            blocked.join(", ")
        )));
    }
    let by = caller
        .user()
        .map_or_else(|| caller.to_string(), |u| format!("{caller}:{u}"));
    let queued = enqueue(&mut conn, &id, Trigger::Manual, &by, &[]).await?;
    let run = read::run(&mut conn, &id, queued)
        .await?
        .context("The queued run is missing")?;
    conn.commit().await.map_err(anyhow::Error::from)?;
    Ok((StatusCode::ACCEPTED, Json(run)))
}

async fn runs(
    State(app): State<App>,
    caller: Caller,
    Path((project, name)): Path<(String, String)>,
    Query(Cursor { cursor }): Query<Cursor>,
) -> Result<Json<RunPage>, ApiError> {
    caller.require(Scope::Run)?;
    let id = id(&project, &name)?;
    let mut conn = connect(&app).await?;
    view(&mut conn, &caller).await?.find(&id)?;
    Ok(Json(read::page(&mut conn, &id, cursor).await?))
}

async fn run_detail(
    State(app): State<App>,
    caller: Caller,
    Path((project, name, run_id)): Path<(String, String, Uuid)>,
) -> Result<Json<RunDetail>, ApiError> {
    caller.require(Scope::Run)?;
    let id = id(&project, &name)?;
    let mut conn = connect(&app).await?;
    view(&mut conn, &caller).await?.find(&id)?;
    let run = read::run(&mut conn, &id, run_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Run {run_id} of {id} was not found.")))?;
    let steps = read::steps(&mut conn, run.id).await?;
    Ok(Json(RunDetail { run, steps }))
}

#[derive(Deserialize)]
struct Preview {
    output: String,
}

async fn preview(
    State(app): State<App>,
    caller: Caller,
    Path((project, name)): Path<(String, String)>,
    Query(Preview { output }): Query<Preview>,
) -> Result<Response, ApiError> {
    let id = id(&project, &name)?;
    let view = view(&mut *connect(&app).await?, &caller).await?;
    if !view.find(&id)?.definition.outputs.contains(&output) {
        return Err(ApiError::NotFound(
            "Select an output of this transform.".into(),
        ));
    }
    let (schema, table) = output.split_once('.').context("The output has no schema")?;
    let catalog = app.catalog.view(&app.lake, caller.denied_schemas()).await?;
    if !catalog
        .catalog
        .tables
        .iter()
        .any(|t| t.schema.eq_ignore_ascii_case(schema) && t.name.eq_ignore_ascii_case(table))
    {
        return Err(ApiError::NotFound(format!(
            "{id} has not written {output} yet. Run it, then preview again."
        )));
    }
    let request = SqlRequest {
        sql: format!(
            "SELECT * FROM lake.{}.{} LIMIT {PREVIEW_ROWS}",
            ident(schema),
            ident(table)
        ),
        label: Some(format!("transform preview {id}")),
        max_rows: Some(PREVIEW_ROWS),
        format: Format::Json,
        truncate: true,
        ..SqlRequest::default()
    };
    super::sql::run(State(app), caller, Json(request)).await
}

fn id(project: &str, name: &str) -> Result<String, ApiError> {
    if valid_name(project) && valid_name(name) {
        Ok(format!("{project}/{name}"))
    } else {
        Err(ApiError::BadRequest(
            "Transform projects and names use letters, digits, _ or -, up to 128 characters."
                .into(),
        ))
    }
}

async fn connect(app: &App) -> Result<PoolConnection<Postgres>, ApiError> {
    Ok(app.db.acquire().await.map_err(anyhow::Error::from)?)
}

async fn view(conn: &mut PgConnection, caller: &Caller) -> Result<View, ApiError> {
    caller.require(Scope::Read)?;
    Ok(View::load(conn, caller).await?)
}

async fn detail(app: &App, caller: &Caller, id: &str) -> Result<Transform, ApiError> {
    let mut conn = connect(app).await?;
    let view = view(&mut conn, caller).await?;
    let stored = view.find(id)?;
    let definition = &stored.definition.0;
    Ok(Transform {
        summary: view.summary(stored),
        sql: definition.spec.sql.clone(),
        checks: definition.spec.checks.clone(),
        updated_by: stored.updated_by.clone(),
        updated_at: stored.updated_at,
    })
}

async fn change(
    app: &App,
    caller: &Caller,
    id: &str,
    version: i64,
    evaluate: bool,
    apply: impl FnOnce(&mut CreateTransform) -> Result<(), ApiError>,
) -> Result<Json<Transform>, ApiError> {
    caller.require(Scope::Edit)?;
    let view = view(&mut *connect(app).await?, caller).await?;
    let stored = view.find(id)?;
    if stored.version != version {
        return Err(stale(id, stored.version, version));
    }
    let outputs = &stored.definition.outputs;
    let mut spec = stored.definition.0.spec.clone();
    apply(&mut spec)?;
    let definition = build(app, spec).await?;
    if definition.outputs != *outputs {
        return Err(ApiError::BadRequest(format!(
            "{id} must keep the same outputs. Create a new transform to change them."
        )));
    }
    save(app, caller, definition, Some(version), evaluate).await?;
    Ok(Json(detail(app, caller, id).await?))
}

async fn build(app: &App, spec: CreateTransform) -> Result<Definition, ApiError> {
    let extensions = app.config.extension_directory.clone();
    tokio::task::spawn_blocking(move || {
        let conn =
            duckdb::Connection::open_in_memory_with_flags(offline_config(extensions.as_deref())?)?;
        anyhow::Ok(
            Definition::build(&conn, spec).map_err(|err| ApiError::BadRequest(format!("{err:#}"))),
        )
    })
    .await
    .map_err(anyhow::Error::from)??
}

async fn save(
    app: &App,
    caller: &Caller,
    definition: Definition,
    previous: Option<i64>,
    evaluate: bool,
) -> Result<(), ApiError> {
    let id = definition.id();
    let tables = tables(app).await?;
    let mut tx = app.db.begin().await.map_err(anyhow::Error::from)?;
    catalog::lock(&mut tx).await?;
    let stored = read::version(&mut tx, &id).await?;
    if stored != previous {
        return Err(match (stored, previous) {
            (Some(now), Some(sent)) => stale(&id, now, sent),
            (Some(_), None) => {
                ApiError::Conflict(format!("{id} already exists. Open it and edit it instead."))
            }
            _ => ApiError::NotFound(format!("Transform {id} was not found.")),
        });
    }
    let mut definitions: Vec<Definition> = read::definitions(&mut tx)
        .await?
        .into_iter()
        .map(|stored| stored.definition.0)
        .filter(|other| other.id() != id)
        .collect();
    definitions.push(definition.clone());
    check_graph(&definitions, &definition, &tables, caller)?;
    if !deploy::bound(&mut tx, &definition).await? {
        return Err(ApiError::Conflict(format!(
            "{id} does not match the loader connection, bucket, kind or account."
        )));
    }
    let author = caller.to_string();
    catalog::save(&mut tx, &definition, previous, &author).await?;
    if evaluate && definition.spec.schedule == Schedule::After {
        enqueue(&mut tx, &id, Trigger::Edit, &author, &[]).await?;
    }
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(())
}

fn check_graph(
    definitions: &[Definition],
    definition: &Definition,
    tables: &BTreeSet<String>,
    caller: &Caller,
) -> Result<(), ApiError> {
    order(definitions).map_err(|err| ApiError::Conflict(format!("{err:#}")))?;
    if let Some(missing) = definition.reads.iter().find(|table| {
        !tables.contains(*table) && !definitions.iter().any(|d| d.outputs.contains(*table))
    }) {
        return Err(ApiError::BadRequest(format!(
            "{} reads {missing}, which no table or transform provides. Create it first.",
            definition.id()
        )));
    }
    let hidden = graph::hidden(definitions, caller.denied_schemas())?;
    if definition.outputs.iter().any(|name| hidden.contains(name)) {
        return Err(ApiError::Forbidden(
            "This identity cannot read every table the transform reads or writes.",
        ));
    }
    Ok(())
}

async fn tables(app: &App) -> Result<BTreeSet<String>, ApiError> {
    let view = app.catalog.view(&app.lake, &[]).await?;
    Ok(view
        .catalog
        .tables
        .iter()
        .map(|t| format!("{}.{}", t.schema, t.name).to_ascii_lowercase())
        .collect())
}

fn stale(id: &str, stored: i64, sent: i64) -> ApiError {
    ApiError::Conflict(format!(
        "{id} is at version {stored}, not {sent}. Reload it, reapply your change and save again."
    ))
}
