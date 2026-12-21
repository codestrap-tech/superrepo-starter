mod parallel;

use super::Loader;
use crate::{
    duckdb_shared::current_snapshot,
    transforms::{Definition, blockers, catalog, order, queue::enqueue},
};
use anyhow::Context;
use mallard_protocol::transforms::{Schedule, Trigger};
use sqlx::{PgConnection, types::Json};
use std::collections::{BTreeMap, BTreeSet};
use time::OffsetDateTime;
use uuid::Uuid;

type Revisions = BTreeMap<String, (i64, i64)>;

#[derive(sqlx::FromRow)]
pub struct Claim {
    pub id: Uuid,
    #[sqlx(json)]
    pub definition: Definition,
    pub inputs: Json<Revisions>,
}

#[derive(sqlx::FromRow)]
struct State {
    definition: Json<Definition>,
    attempted: Option<Json<Revisions>>,
    failed: bool,
    due: bool,
    queued: Option<Uuid>,
    running_reads: Option<Json<Vec<String>>>,
    waiting_since: OffsetDateTime,
}

fn revisions(app: &Loader) -> anyhow::Result<Revisions> {
    let conn = app.lake.connection()?;
    let snapshot = current_snapshot(&conn)?;
    let mut stmt = conn.prepare(include_str!("../query/context.sql"))?;
    let mut rows = stmt.query([snapshot, snapshot])?;
    let mut result = Revisions::new();
    while let Some(row) = rows.next()? {
        let schema: String = row.get(0)?;
        let name: String = row.get(1)?;
        if let Some(pair) = row.get::<_, Option<i64>>(7)?.zip(row.get(8)?) {
            result.insert(format!("{schema}.{name}").to_ascii_lowercase(), pair);
        }
    }
    Ok(result)
}

async fn states(conn: &mut PgConnection) -> anyhow::Result<Vec<State>> {
    Ok(sqlx::query_as(
        "SELECT v.definition, attempted, failures>0 AS failed,
          coalesce(next_run_at<=now(),false) AS due,
          active.definition->'reads' AS running_reads,
          r.id AS queued, least(r.queued_at,t.next_run_at,now()) AS waiting_since
         FROM transforms t JOIN transform_versions v ON (v.transform,v.version)=(t.id,t.version)
         LEFT JOIN transform_runs r ON r.transform=t.id AND r.state='queued'
         LEFT JOIN transform_runs a ON a.transform=t.id AND a.state='running'
         LEFT JOIN transform_versions active ON (active.transform,active.version)=(a.transform,a.version)",
    )
    .fetch_all(conn)
    .await?)
}

pub async fn blocked(app: &Loader) -> anyhow::Result<BTreeSet<String>> {
    let mut conn = app.db.acquire().await?;
    let states = states(&mut conn).await?;
    let unavailable = states
        .iter()
        .filter(|s| s.failed || s.running_reads.is_some())
        .map(|s| s.definition.id())
        .collect();
    let defs: Vec<_> = states.into_iter().map(|s| s.definition.0).collect();
    Ok(blockers(&defs, &unavailable)?
        .into_iter()
        .filter(|(_, causes)| !causes.is_empty())
        .map(|(name, _)| name)
        .chain(unavailable)
        .collect())
}

pub async fn claim(app: &Loader) -> anyhow::Result<Option<Claim>> {
    let revisions = tokio::task::block_in_place(|| revisions(app))?;
    let mut tx = app.db.begin().await?;
    catalog::lock(&mut tx).await?;
    let states = states(&mut tx).await?;
    let running = states.iter().filter(|s| s.running_reads.is_some()).count();
    if running >= app.config.transform_concurrency {
        tx.commit().await?;
        return Ok(None);
    }
    let defs: Vec<_> = states.iter().map(|s| s.definition.0.clone()).collect();
    let failed: BTreeSet<_> = states
        .iter()
        .filter(|s| s.failed)
        .map(|s| s.definition.id())
        .collect();
    let blocked = blockers(&defs, &failed)?;
    let mut candidates = Vec::new();
    let mut pending = BTreeSet::new();
    for def in order(&defs)? {
        let name = def.id();
        let state = states
            .iter()
            .find(|s| s.definition.id() == name)
            .context("Missing transform")?;
        if state.running_reads.is_some() {
            pending.extend(&def.outputs);
            continue;
        }
        let causes = &blocked[&name];
        if !causes.is_empty() {
            if let Some(id) = state.queued {
                metrics::counter!("mallard_transform_runs_total","transform"=>name.clone(),"outcome"=>"skipped").increment(1);
                sqlx::query("UPDATE transform_runs SET state='skipped',error=$2,finished_at=now() WHERE id=$1")
                    .bind(id).bind(format!("Waiting on {}",causes.join(", "))).execute(&mut *tx).await?;
            }
            continue;
        }
        let inputs: Revisions = def
            .reads
            .iter()
            .filter_map(|t| revisions.get(t).map(|v| (t.clone(), *v)))
            .collect();
        let ready = inputs.len() == def.reads.len();
        if !ready && def.reads.iter().any(|t| pending.contains(t)) {
            pending.extend(&def.outputs);
            continue;
        }
        let changed: Vec<_> = inputs
            .iter()
            .filter(|(t, v)| state.attempted.as_ref().and_then(|last| last.get(*t)) != Some(*v))
            .map(|(t, _)| t.clone())
            .collect();
        let id = if let Some(id) = state.queued {
            id
        } else if state.due {
            enqueue(&mut tx, &name, Trigger::Schedule, "schedule", &[]).await?
        } else if def.spec.schedule == Schedule::After && ready && !changed.is_empty() {
            enqueue(&mut tx, &name, Trigger::Upstream, "upstream", &changed).await?
        } else {
            continue;
        };
        pending.extend(&def.outputs);
        candidates.push((state.waiting_since, id, def, inputs));
    }
    let mut parallel =
        (running > 0 && !candidates.is_empty()).then(|| parallel::Parallel::new(&states));
    candidates.sort_by_key(|c| c.0);
    let Some((_, id, def, inputs)) = candidates
        .into_iter()
        .find(|(_, _, def, _)| parallel.as_mut().is_none_or(|p| p.can_start(def.id())))
    else {
        tx.commit().await?;
        return Ok(None);
    };
    let name = def.id();
    if let Schedule::Every { seconds } = def.spec.schedule {
        sqlx::query(
            "UPDATE transforms SET next_run_at=now()+$2 * interval '1 second'
             WHERE id=$1 AND next_run_at<=now()",
        )
        .bind(&name)
        .bind(f64::from(seconds))
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("UPDATE transform_runs SET state='running',started_at=now(),inputs=$2 WHERE id=$1")
        .bind(id)
        .bind(Json(&inputs))
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE transforms SET attempted=$2 WHERE id=$1")
        .bind(&name)
        .bind(Json(&inputs))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Some(Claim {
        id,
        definition: def.clone(),
        inputs: Json(inputs),
    }))
}
