use super::Definition;
use anyhow::ensure;
use mallard_protocol::transforms::Schedule;
use sqlx::{PgConnection, types::Json};

pub async fn lock(conn: &mut PgConnection) -> anyhow::Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(873119002)")
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn save(
    conn: &mut PgConnection,
    definition: &Definition,
    previous: Option<i64>,
    author: &str,
) -> anyhow::Result<i64> {
    let id = definition.id();
    let version = previous.unwrap_or(0) + 1;
    let timed = matches!(definition.spec.schedule, Schedule::Every { .. });
    let result = sqlx::query(
        "INSERT INTO transforms (id,version,next_run_at)
        VALUES ($1,$2,CASE WHEN $3 THEN now() END)
        ON CONFLICT (id) DO UPDATE SET version=excluded.version,next_run_at=excluded.next_run_at
        WHERE transforms.version=$4",
    )
    .bind(&id)
    .bind(version)
    .bind(timed)
    .bind(previous)
    .execute(&mut *conn)
    .await?;
    ensure!(result.rows_affected() == 1, "The definition changed");
    if previous.is_none() {
        sqlx::query(
            "INSERT INTO transform_outputs(output, transform) SELECT unnest($1::text[]), $2",
        )
        .bind(&definition.outputs)
        .bind(&id)
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query("INSERT INTO transform_versions(transform,version,definition,updated_by) VALUES ($1,$2,$3,$4)")
        .bind(&id).bind(version).bind(Json(definition)).bind(author).execute(&mut *conn).await?;
    sqlx::query("UPDATE transform_runs SET version=$2 WHERE transform=$1 AND state='queued'")
        .bind(&id)
        .bind(version)
        .execute(conn)
        .await?;
    Ok(version)
}
