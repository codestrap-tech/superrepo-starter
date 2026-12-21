use super::*;
use serde::{Deserialize, Serialize};

pub async fn recover(app: &Loader, id: Uuid) -> anyhow::Result<Option<Outcome>> {
    reconcile(app, id).await?;
    Ok(sqlx::query_as(
        "SELECT snapshot_id AS snapshot, warning, files_loaded AS files, rows_out AS rows,
           CASE WHEN files_loaded IS NOT NULL THEN started_at END AS listed_at
         FROM transform_runs WHERE id=$1 AND final_batch_committed",
    )
    .bind(id)
    .fetch_optional(&app.db)
    .await?)
}

async fn reconcile(app: &Loader, id: Uuid) -> anyhow::Result<()> {
    let Some((token, Json(held), warning)) = sqlx::query_as::<_, (Uuid, Json<Held>, bool)>(
        "SELECT token, files, warning FROM transform_pending WHERE run_id = $1",
    )
    .bind(id)
    .fetch_optional(&app.db)
    .await?
    else {
        return Ok(());
    };
    let conn = app.lake.connection()?;
    let snapshot = block_in_place(|| committed(&conn, token)).context(
        "Cannot read DuckLake snapshots to reconcile an interrupted batch. Check the catalog \
         connection before running the transform again",
    )?;
    drop(conn);
    let Some(snapshot) = snapshot else {
        sqlx::query("DELETE FROM transform_pending WHERE run_id = $1 AND token = $2")
            .bind(id)
            .bind(token)
            .execute(&app.db)
            .await?;
        return Ok(());
    };
    settle(&app.db, id, token, Some(snapshot)).await?;
    tracing::warn!(transform = %held.transform, snapshot, "recorded a batch an interrupted run committed");
    record_step(
        &app.db,
        id,
        &RunStep {
            name: format!("recovered snapshot {snapshot}"),
            ms: 0,
            rows: None,
            files: Some(held.files.len() as i64),
            severity: warning.then_some(Severity::Warn),
            failed: warning,
            error: None,
        },
    )
    .await
}

#[derive(Serialize, Deserialize)]
pub(super) struct Held {
    pub(super) final_batch: bool,
    pub(super) transform: String,
    pub(super) files: Vec<HeldFile>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct HeldFile {
    pub(super) uri: String,
    pub(super) etag: String,
    pub(super) bytes: i64,
}

pub(super) fn committed(conn: &Connection, token: Uuid) -> duckdb::Result<Option<SnapshotId>> {
    conn.query_row(
        "SELECT max(snapshot_id) FROM ducklake_snapshots('lake') WHERE commit_message = ?",
        [token.to_string()],
        |row| row.get(0),
    )
}

pub(super) async fn settle(
    db: &PgPool,
    run: Uuid,
    token: Uuid,
    snapshot: Option<SnapshotId>,
) -> anyhow::Result<()> {
    sqlx::query(
        "WITH held AS (
           DELETE FROM transform_pending WHERE run_id = $1 AND token = $2 RETURNING files, warning),
         progress AS (
           UPDATE transform_runs r SET
             final_batch_committed = (h.files->>'final_batch')::boolean,
             files_loaded = CASE WHEN jsonb_array_length(h.files->'files') > 0
                THEN coalesce(r.files_loaded, 0) + jsonb_array_length(h.files->'files') ELSE r.files_loaded END,
             snapshot_id = coalesce($3, r.snapshot_id), warning = r.warning OR h.warning
           FROM held h WHERE r.id = $1 RETURNING r.transform, r.warning),
         visible AS (
           UPDATE transforms t SET snapshot_id = coalesce($3, t.snapshot_id), warning = t.warning OR p.warning
           FROM progress p WHERE t.id = p.transform)
         INSERT INTO transform_files (transform, source_uri, etag, source_bytes, snapshot_id, run_id)
         SELECT held.files->>'transform', f.uri, f.etag, f.bytes, $3, $1
         FROM held, jsonb_to_recordset(held.files->'files') AS f(uri text, etag text, bytes bigint)
         ON CONFLICT (transform, source_uri) DO UPDATE SET
           etag = EXCLUDED.etag, source_bytes = EXCLUDED.source_bytes, loaded_at = now(),
           snapshot_id = EXCLUDED.snapshot_id, rejected_reason = NULL, run_id = EXCLUDED.run_id",
    )
    .bind(run)
    .bind(token)
    .bind(snapshot)
    .execute(db)
    .await?;
    Ok(())
}
