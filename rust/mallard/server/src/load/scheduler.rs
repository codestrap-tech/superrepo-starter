use super::{
    Loader, execute, groups,
    r2_source::ListingError,
    trigger::{self, Claim},
};
use crate::{
    duckdb_shared::current_snapshot,
    transforms::{catalog, copies::CopyGroup},
};
use anyhow::Context;
use mallard_protocol::transforms::Schedule;
use sqlx::{postgres::PgListener, types::Json};
use std::{sync::Arc, time::Duration};
use tokio::task::JoinSet;
use tracing::Instrument;
use uuid::Uuid;

pub async fn run(app: Arc<Loader>) -> anyhow::Result<()> {
    let mut owner = app.db.acquire().await?;
    anyhow::ensure!(
        sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock(873119003)")
            .fetch_one(&mut *owner)
            .await?,
        "Another transform loader is running"
    );
    owner.close_on_drop();
    super::publish_sources(&app.db, &app.sources).await?;
    let mut listener = PgListener::connect_with(&app.db).await?;
    listener.listen("transform_queue").await?;
    recover(&app).await?;
    let mut workers = JoinSet::new();
    let limit = app.config.transform_concurrency;
    let shutdown = crate::query::shutdown();
    tokio::pin!(shutdown);
    loop {
        sqlx::query("SELECT 1").execute(&mut *owner).await?;
        if workers.len() < limit {
            copy_ready(&app).await?;
        }
        while workers.len() < limit {
            let Some(claim) = trigger::claim(&app).await? else {
                break;
            };
            let span = tracing::info_span!("transform", run = %claim.id, transform = %claim.definition.id());
            workers.spawn(work(app.clone(), claim).instrument(span));
        }
        report(&app).await?;
        tokio::select! {
            _ = &mut shutdown => break,
            Some(done) = workers.join_next() => {
                let (claim, result) = done?;
                finish(&app, claim, result).await?;
            }
            result = listener.recv(), if workers.len() < limit => { result?; }
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
    }
    while let Some(done) = workers.join_next().await {
        let (claim, result) = done?;
        finish(&app, claim, result).await?;
    }
    Ok(())
}

async fn work(app: Arc<Loader>, claim: Claim) -> (Claim, anyhow::Result<execute::Outcome>) {
    let active = metrics::gauge!("mallard_transform_active_workers");
    active.increment(1.0);
    let result = execute::execute(&app, claim.id, &claim.definition).await;
    active.decrement(1.0);
    (claim, result)
}

async fn recover(app: &Loader) -> anyhow::Result<()> {
    let interrupted = sqlx::query_as::<_, Claim>(
        "SELECT r.id, v.definition, r.inputs FROM transform_runs r
         JOIN transform_versions v USING (transform, version) WHERE r.state='running'",
    )
    .fetch_all(&app.db)
    .await?;
    for claim in interrupted {
        let interrupted =
            anyhow::anyhow!("Loader interrupted. Check committed batches before resuming.");
        finish(app, claim, Err(interrupted)).await?;
    }
    Ok(())
}

pub async fn finish(
    app: &Loader,
    claim: Claim,
    result: anyhow::Result<execute::Outcome>,
) -> anyhow::Result<()> {
    let result = match result {
        Ok(out) => Ok(out),
        Err(error) => execute::recover(app, claim.id).await?.ok_or(error),
    };
    let mut tx = app.db.begin().await?;
    catalog::lock(&mut tx).await?;
    let name = claim.definition.id();
    if let Schedule::Every { seconds } = claim.definition.spec.schedule {
        sqlx::query("UPDATE transforms SET next_run_at=now()+$2 * interval '1 second'
            WHERE id=$1 AND next_run_at<=now() AND version=(SELECT version FROM transform_runs WHERE id=$3)")
            .bind(&name).bind(f64::from(seconds)).bind(claim.id).execute(&mut *tx).await?;
    }
    let listing_failed = result.as_ref().is_err_and(|e| e.is::<ListingError>());
    let (out, error) = match result {
        Ok(out) => (out, None),
        Err(e) => (
            execute::Outcome::default(),
            Some(
                format!("{e:#}")
                    .chars()
                    .filter(|c| *c != '\0')
                    .take(2000)
                    .collect::<String>(),
            ),
        ),
    };
    let status = if error.is_some() {
        "failed"
    } else {
        "succeeded"
    };
    let (wait,elapsed):(f64,f64)=sqlx::query_as("UPDATE transform_runs SET state=$2,finished_at=now(),error=$3,
          files_loaded=coalesce($4,files_loaded),rows_out=$5,warning=warning OR $6,
          snapshot_id=coalesce($7,snapshot_id) WHERE id=$1
          RETURNING extract(epoch FROM started_at-queued_at)::float8,extract(epoch FROM finished_at-started_at)::float8")
        .bind(claim.id).bind(status).bind(&error).bind(out.files).bind(out.rows).bind(out.warning).bind(out.snapshot)
        .fetch_one(&mut *tx).await?;
    if error.is_some() {
        sqlx::query(
            "UPDATE transforms SET failures=failures+1, listing_failures=listing_failures+$2,
             last_failure_at=now() WHERE id=$1",
        )
        .bind(&name)
        .bind(i64::from(listing_failed))
        .execute(&mut *tx)
        .await?;
    } else if out.files == Some(0) {
        sqlx::query(
            "UPDATE transforms SET listed_at=$2, failures=failures-listing_failures, listing_failures=0,
             last_success_at=CASE WHEN failures=listing_failures THEN now() ELSE last_success_at END
             WHERE id=$1",
        )
        .bind(&name)
        .bind(out.listed_at)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "UPDATE transforms SET failures=0,listing_failures=0,warning=$2,listed_at=$3,last_success_at=now(),
            successful=$4,snapshot_id=coalesce($5,snapshot_id) WHERE id=$1",
        )
        .bind(&name)
        .bind(out.warning)
        .bind(out.listed_at)
        .bind(claim.inputs)
        .bind(out.snapshot)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    metrics::histogram!("mallard_transform_queue_seconds","transform"=>name.clone()).record(wait);
    metrics::histogram!("mallard_transform_duration_seconds","transform"=>name.clone())
        .record(elapsed);
    metrics::counter!("mallard_transform_runs_total","transform"=>name,"outcome"=>status)
        .increment(1);
    Ok(())
}

async fn copy_ready(app: &Loader) -> anyhow::Result<()> {
    let blocked: Vec<_> = trigger::blocked(app).await?.into_iter().collect();
    let rows:Vec<(String,Json<CopyGroup>,Uuid)>=sqlx::query_as(
        "SELECT c.id, c.config,r.id FROM transform_copies c
         JOIN LATERAL (SELECT id FROM transform_runs WHERE transform=ANY(c.members)
           AND state='succeeded' ORDER BY finished_at DESC LIMIT 1) r ON true
         WHERE NOT (c.members && $1::text[]) AND (c.attempted_at IS NULL OR c.attempted_at<now()-interval '1 minute')
           AND NOT EXISTS (SELECT FROM transforms WHERE id=ANY(c.members) AND (failures>0 OR snapshot_id IS NULL))
           AND (c.copied_at IS NULL OR c.copied_at<now()-interval '1 day' OR EXISTS(
             SELECT FROM transforms WHERE id=ANY(c.members) AND snapshot_id>c.snapshot_id))")
        .bind(blocked).fetch_all(&app.db).await?;
    for (id, config, run) in rows {
        let snapshot = current_snapshot(&app.lake.connection()?)?;
        groups::deliver(app, &id, &config, snapshot, run)
            .await
            .context("Record copy outcome")?;
    }
    Ok(())
}

async fn report(app: &Loader) -> anyhow::Result<()> {
    let gauges: Vec<(String, f64, f64, f64, Option<f64>)> = sqlx::query_as(
        "SELECT t.id,
        coalesce(extract(epoch FROM last_success_at),0)::float8,
        coalesce(extract(epoch FROM last_failure_at),0)::float8,
        coalesce(extract(epoch FROM now()-r.queued_at),0)::float8,extract(epoch FROM t.listed_at)::float8
        FROM transforms t LEFT JOIN transform_runs r ON r.transform=t.id AND r.state='queued'",
    )
    .fetch_all(&app.db)
    .await?;
    for (name, success, failure, queued, listed) in gauges {
        if let Some(listed) = listed {
            metrics::gauge!("mallard_transform_last_listing_timestamp_seconds","transform"=>name.clone()).set(listed);
        }
        metrics::gauge!("mallard_transform_last_success_timestamp_seconds","transform"=>name.clone()).set(success);
        metrics::gauge!("mallard_transform_last_failure_timestamp_seconds","transform"=>name.clone()).set(failure);
        metrics::gauge!("mallard_transform_oldest_queued_seconds","transform"=>name).set(queued);
    }
    Ok(())
}
