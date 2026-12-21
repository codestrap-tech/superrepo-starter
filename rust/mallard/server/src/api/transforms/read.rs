use std::collections::{BTreeSet, HashMap};

use mallard_protocol::transforms::{Copy, Run, RunPage, RunStep, Storage};
use serde::de::DeserializeOwned;
use sqlx::{PgConnection, types::Json};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::transforms::{
    Definition,
    copies::{CopyGroup, CopyTarget},
};

const PAGE: i64 = 20;

macro_rules! runs {
    () => {
        "SELECT id, transform, version, state, trigger, requested_by, upstream, queued_at, \
         started_at, finished_at, snapshot_id, files_loaded, rows_out, warning, error \
         FROM transform_runs"
    };
}

#[derive(sqlx::FromRow)]
pub struct Stored {
    pub version: i64,
    pub definition: Json<Definition>,
    pub updated_by: String,
    pub updated_at: OffsetDateTime,
    pub next_run_at: Option<OffsetDateTime>,
    pub last_success_at: Option<OffsetDateTime>,
    pub failures: i64,
    pub warning: bool,
}

#[derive(sqlx::FromRow)]
struct RunRow {
    id: Uuid,
    transform: String,
    version: i64,
    state: String,
    trigger: String,
    requested_by: String,
    upstream: Vec<String>,
    queued_at: OffsetDateTime,
    started_at: Option<OffsetDateTime>,
    finished_at: Option<OffsetDateTime>,
    snapshot_id: Option<i64>,
    files_loaded: Option<i64>,
    rows_out: Option<i64>,
    warning: bool,
    error: Option<String>,
}

impl RunRow {
    fn into_run(self) -> anyhow::Result<Run> {
        Ok(Run {
            id: self.id,
            transform: self.transform,
            version: self.version,
            state: word(&self.state)?,
            trigger: word(&self.trigger)?,
            requested_by: self.requested_by,
            upstream: self.upstream,
            queued_at: self.queued_at,
            started_at: self.started_at,
            finished_at: self.finished_at,
            snapshot_id: self.snapshot_id,
            files_loaded: self.files_loaded,
            rows_out: self.rows_out,
            warning: self.warning,
            error: self.error,
        })
    }
}

fn word<T: DeserializeOwned>(text: &str) -> anyhow::Result<T> {
    Ok(serde_json::from_value(serde_json::Value::String(
        text.to_owned(),
    ))?)
}

fn into_runs(rows: Vec<RunRow>) -> anyhow::Result<Vec<Run>> {
    rows.into_iter().map(RunRow::into_run).collect()
}

pub async fn definitions(conn: &mut PgConnection) -> anyhow::Result<Vec<Stored>> {
    Ok(sqlx::query_as(
        "SELECT t.version, v.definition, v.updated_by, v.updated_at, t.next_run_at, \
         t.last_success_at, t.failures, t.warning \
         FROM transforms t JOIN transform_versions v ON v.transform = t.id AND v.version = t.version \
         ORDER BY t.id",
    )
    .fetch_all(conn)
    .await?)
}

pub async fn version(conn: &mut PgConnection, id: &str) -> anyhow::Result<Option<i64>> {
    Ok(
        sqlx::query_scalar("SELECT version FROM transforms WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(conn)
            .await?,
    )
}

pub async fn current_runs(
    conn: &mut PgConnection,
) -> anyhow::Result<(HashMap<String, Run>, HashMap<String, Run>)> {
    let active = sqlx::query_as(concat!(
        "SELECT DISTINCT ON (transform) * FROM (",
        runs!(),
        ") r WHERE state IN ('queued', 'running') \
         ORDER BY transform, state = 'running' DESC, queued_at"
    ))
    .fetch_all(&mut *conn)
    .await?;
    let last = sqlx::query_as(concat!(
        "SELECT DISTINCT ON (transform) * FROM (",
        runs!(),
        ") r WHERE state NOT IN ('queued', 'running') \
         ORDER BY transform, queued_at DESC, id DESC"
    ))
    .fetch_all(conn)
    .await?;
    Ok((keyed(active)?, keyed(last)?))
}

fn keyed(rows: Vec<RunRow>) -> anyhow::Result<HashMap<String, Run>> {
    Ok(into_runs(rows)?
        .into_iter()
        .map(|run| (run.transform.clone(), run))
        .collect())
}

pub async fn run(
    conn: &mut PgConnection,
    transform: &str,
    id: Uuid,
) -> anyhow::Result<Option<Run>> {
    sqlx::query_as::<_, RunRow>(concat!(runs!(), " WHERE transform = $1 AND id = $2"))
        .bind(transform)
        .bind(id)
        .fetch_optional(conn)
        .await?
        .map(RunRow::into_run)
        .transpose()
}

pub async fn page(
    conn: &mut PgConnection,
    transform: &str,
    cursor: Option<Uuid>,
) -> anyhow::Result<RunPage> {
    let mut runs = into_runs(
        sqlx::query_as(concat!(
            runs!(),
            " WHERE transform = $1 AND ($2::uuid IS NULL OR (queued_at, id) < \
             (SELECT queued_at, id FROM transform_runs WHERE transform = $1 AND id = $2)) \
             ORDER BY queued_at DESC, id DESC LIMIT $3"
        ))
        .bind(transform)
        .bind(cursor)
        .bind(PAGE + 1)
        .fetch_all(conn)
        .await?,
    )?;
    let more = runs.len() as i64 > PAGE;
    runs.truncate(PAGE as usize);
    Ok(RunPage {
        next_cursor: more.then(|| runs.last().map(|run| run.id)).flatten(),
        runs,
    })
}

pub async fn steps(conn: &mut PgConnection, run: Uuid) -> anyhow::Result<Vec<RunStep>> {
    let steps: Vec<Json<RunStep>> =
        sqlx::query_scalar("SELECT step FROM transform_steps WHERE run_id = $1 ORDER BY ordinal")
            .bind(run)
            .fetch_all(conn)
            .await?;
    Ok(steps.into_iter().map(|step| step.0).collect())
}

pub async fn visible_copies(
    conn: &mut PgConnection,
    outputs: &BTreeSet<&String>,
) -> anyhow::Result<Vec<Copy>> {
    let groups =
        sqlx::query_scalar::<_, Json<CopyGroup>>("SELECT config FROM transform_copies ORDER BY id")
            .fetch_all(conn)
            .await?;
    let mut copies = Vec::new();
    for Json(group) in groups {
        let tables: Vec<_> = group
            .target
            .tables()
            .iter()
            .map(|name| format!("{}.{}", group.schema, name.to_ascii_lowercase()))
            .filter(|table| outputs.contains(table))
            .collect();
        if !tables.is_empty() {
            let destination = match group.target {
                CopyTarget::Basin {
                    target, namespace, ..
                } => Storage::R2DataCatalog { target, namespace },
                CopyTarget::Glue { database, .. } => Storage::Glue { database },
            };
            copies.push(Copy {
                destination,
                tables,
            });
        }
    }
    Ok(copies)
}
