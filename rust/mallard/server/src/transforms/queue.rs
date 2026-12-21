use super::{Definition, order};
use mallard_protocol::transforms::Trigger;
use sqlx::{PgConnection, types::Json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub async fn enqueue(
    conn: &mut PgConnection,
    transform: &str,
    trigger: Trigger,
    requested_by: &str,
    upstream: &[String],
) -> anyhow::Result<Uuid> {
    let active=sqlx::query_scalar("SELECT id FROM transform_runs WHERE transform=$1 AND (state='queued' OR (state='running' AND NOT $2)) ORDER BY queued_at LIMIT 1")
        .bind(transform).bind(trigger==Trigger::Edit).fetch_optional(&mut *conn).await?;
    if let Some(id) = active {
        return Ok(id);
    }
    let id = sqlx::query_scalar(
        "INSERT INTO transform_runs(transform,version,trigger,requested_by,upstream)
        SELECT id,version,$2::jsonb #>> '{}',$3,$4 FROM transforms WHERE id=$1 RETURNING id",
    )
    .bind(transform)
    .bind(Json(trigger))
    .bind(requested_by)
    .bind(upstream)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query("SELECT pg_notify('transform_queue','')")
        .execute(conn)
        .await?;
    Ok(id)
}

pub fn blockers(
    definitions: &[Definition],
    failed: &BTreeSet<String>,
) -> anyhow::Result<BTreeMap<String, Vec<String>>> {
    let mut causes = BTreeMap::new();
    let mut outputs = BTreeMap::<&str, BTreeSet<String>>::new();
    for def in order(definitions)? {
        let mut upstream: BTreeSet<String> = def
            .reads
            .iter()
            .filter_map(|input| outputs.get(input.as_str()))
            .flatten()
            .cloned()
            .collect();
        causes.insert(def.id(), upstream.iter().cloned().collect());
        if failed.contains(&def.id()) {
            upstream.insert(def.id());
        }
        for output in &def.outputs {
            outputs.insert(output, upstream.clone());
        }
    }
    Ok(causes)
}
