use std::time::Instant;

use mallard_protocol::transforms::RunStep;
use sqlx::types::Json;
use uuid::Uuid;

use super::{Loader, copies};
use crate::transforms::copies::CopyGroup;

pub async fn deliver(
    app: &Loader,
    id: &str,
    group: &CopyGroup,
    snapshot: i64,
    run: Uuid,
) -> anyhow::Result<()> {
    let start = Instant::now();
    let result = tokio::task::block_in_place(|| copies::pinned(app, group, snapshot));
    let target = group.target.name();
    let (rows, error) = match result {
        Ok(Some(rows)) => {
            metrics::counter!("mallard_copy_rows_total","target"=>target.clone()).increment(rows);
            (Some(rows as i64), None)
        }
        Ok(None) => (None, None),
        Err(error) => (
            None,
            Some(format!("{error:#}").chars().take(2000).collect::<String>()),
        ),
    };
    if error.is_some() {
        metrics::gauge!("mallard_copy_last_failure_timestamp_seconds","target"=>target.clone())
            .set(time::OffsetDateTime::now_utc().unix_timestamp() as f64);
    }
    let step = RunStep {
        name: format!("copy {target}"),
        ms: start.elapsed().as_millis() as i64,
        rows,
        files: None,
        severity: None,
        failed: error.is_some(),
        error,
    };
    let mut tx = app.db.begin().await?;
    sqlx::query(
        "UPDATE transform_copies SET attempted_at=now(),last_error=$2,
        snapshot_id=CASE WHEN $3 THEN $4 ELSE snapshot_id END,
        copied_at=CASE WHEN $3 THEN now() ELSE copied_at END WHERE id=$1",
    )
    .bind(id)
    .bind(&step.error)
    .bind(rows.is_some())
    .bind(snapshot)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO transform_steps(run_id,step) VALUES ($1,$2)")
        .bind(run)
        .bind(Json(&step))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}
