use std::collections::BTreeMap;

use axum::{Json, extract::State};
use mallard_protocol::transforms::{ApplyTransforms, PlannedTransform, SourceKind};
use sqlx::PgConnection;

use super::{
    ApiError, App, Caller, CreateTransform, Definition, Schedule, Scope, Trigger, build, catalog,
    check_graph, enqueue, read, tables,
};

pub(super) async fn plan(
    State(app): State<App>,
    caller: Caller,
    Json(specs): Json<Vec<CreateTransform>>,
) -> Result<Json<Vec<PlannedTransform>>, ApiError> {
    reconcile(&app, &caller, specs, None).await
}

pub(super) async fn apply(
    State(app): State<App>,
    caller: Caller,
    Json(body): Json<ApplyTransforms>,
) -> Result<Json<Vec<PlannedTransform>>, ApiError> {
    reconcile(&app, &caller, body.transforms, Some(body.plan)).await
}

pub(super) async fn bound(conn: &mut PgConnection, def: &Definition) -> anyhow::Result<bool> {
    let Some(source) = &def.spec.source else {
        return Ok(true);
    };
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM transform_sources WHERE bucket=$1 AND kind=$2
            AND connection=$3 AND account_id IS NOT DISTINCT FROM $4)",
    )
    .bind(&source.bucket)
    .bind(match source.kind {
        SourceKind::Local => "local",
        SourceKind::R2 => "r2",
    })
    .bind(source.connection.to_ascii_lowercase().replace('-', "_"))
    .bind(&source.account_id)
    .fetch_one(conn)
    .await?)
}

async fn reconcile(
    app: &App,
    caller: &Caller,
    specs: Vec<CreateTransform>,
    expected: Option<Vec<PlannedTransform>>,
) -> Result<Json<Vec<PlannedTransform>>, ApiError> {
    caller.require(Scope::Edit)?;
    if specs.is_empty() {
        return Err(ApiError::BadRequest(
            "Supply at least one transform.".into(),
        ));
    }
    let mut proposed = Vec::new();
    for spec in specs {
        proposed.push(build(app, spec).await?);
    }
    let tables = tables(app).await?;
    let mut tx = app.db.begin().await.map_err(anyhow::Error::from)?;
    catalog::lock(&mut tx).await?;
    let mut current: BTreeMap<_, _> = read::definitions(&mut tx)
        .await?
        .into_iter()
        .map(|row| (row.definition.id(), row))
        .collect();
    if !caller.denied_schemas().is_empty() {
        let view = super::view(&mut tx, caller).await?;
        for def in &proposed {
            if current.contains_key(&def.id()) {
                view.find(&def.id())?;
            }
        }
    }
    let mut plan = Vec::new();
    for def in &proposed {
        let id = def.id();
        let old = current.remove(&id);
        let mut changes = Vec::new();
        let mut blocked = Vec::new();
        if let Some(row) = &old {
            let before = &row.definition.spec;
            let after = &def.spec;
            if before.lake_schema != after.lake_schema {
                blocked.push("schema".into());
            }
            if before.source != after.source {
                blocked.push("source".into());
            }
            if row.definition.outputs != def.outputs {
                blocked.push("outputs".into());
            }
            if before.sql.trim() != after.sql.trim() {
                changes.push("sql".into());
            }
            if before.checks.len() != after.checks.len()
                || before.checks.iter().zip(&after.checks).any(|(a, b)| {
                    a.name != b.name || a.severity != b.severity || a.sql.trim() != b.sql.trim()
                })
            {
                changes.push("checks".into());
            }
            if before.schedule != after.schedule {
                changes.push("schedule".into());
            }
        } else {
            changes.push("create".into());
        }
        if !bound(&mut tx, def).await? {
            blocked.push("loader connection, bucket, kind or account mismatch".into());
        }
        plan.push(PlannedTransform {
            id,
            version: old.map(|row| row.version),
            changes,
            blocked,
        });
    }
    let mut graph: Vec<_> = current.into_values().map(|row| row.definition.0).collect();
    graph.extend_from_slice(&proposed);
    for def in &proposed {
        check_graph(&graph, def, &tables, caller)?;
    }
    if let Some(expected) = expected {
        if expected != plan || plan.iter().any(|p| !p.blocked.is_empty()) {
            return Err(ApiError::Conflict(
                "The plan changed or is blocked. Run mallard plan again.".into(),
            ));
        }
        let author = caller.to_string();
        for (def, item) in proposed.iter().zip(&plan) {
            if item.changes.is_empty() {
                continue;
            }
            catalog::save(&mut tx, def, item.version, &author).await?;
            if def.spec.schedule == Schedule::After {
                enqueue(&mut tx, &item.id, Trigger::Edit, &author, &[]).await?;
            }
        }
        tx.commit().await.map_err(anyhow::Error::from)?;
    }
    Ok(Json(plan))
}
