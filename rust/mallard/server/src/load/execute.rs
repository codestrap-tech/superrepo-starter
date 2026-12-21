use std::{collections::HashMap, time::Instant};

use anyhow::{Context, anyhow};
use duckdb::Connection;
use mallard_protocol::transforms::{RunStep, Severity, Source as SourceSpec};
mod recovery;
pub use recovery::recover;
use recovery::{Held, HeldFile, committed, settle};
use sqlx::{PgPool, types::Json};
use time::{OffsetDateTime, UtcOffset};
use tokio::{runtime::Handle, task::block_in_place};
use uuid::Uuid;

use super::{
    Loader,
    r2_source::{self, Source, SourceFile},
    source_batch::{self, Failure, classify},
};
use crate::{
    duckdb_shared::{SnapshotId, ident, quote},
    transforms::Definition,
};

const MAX_ATTEMPTS: usize = 3;

#[derive(Debug, Default, sqlx::FromRow)]
pub struct Outcome {
    pub snapshot: Option<i64>,
    pub warning: bool,
    pub files: Option<i64>,
    pub rows: Option<i64>,
    pub listed_at: Option<OffsetDateTime>,
}

pub async fn execute(app: &Loader, id: Uuid, def: &Definition) -> anyhow::Result<Outcome> {
    let transform = def.id();
    let source = match &def.spec.source {
        Some(spec) => Some(app.sources.resolve(spec)?),
        None => None,
    };
    let schema = &def.spec.lake_schema;
    let conn = block_in_place(|| {
        app.lake.session(&format!(
            "CREATE SCHEMA IF NOT EXISTS lake.{0}; USE lake.{0};",
            ident(schema)
        ))
    })
    .with_context(|| format!("Cannot prepare the writer for lake schema {schema}"))?;
    let mut run = Run {
        app,
        id,
        def,
        transform,
        conn,
        source,
        outcome: Outcome::default(),
    };
    match &def.spec.source {
        Some(spec) => run.load(spec).await?,
        None => block_in_place(|| run.sql())?,
    }
    Ok(run.outcome)
}

struct Commit {
    snapshot: Option<SnapshotId>,
    warning: bool,
}

struct Run<'a> {
    app: &'a Loader,
    id: Uuid,
    def: &'a Definition,
    transform: String,
    conn: Connection,
    source: Option<&'a Source>,
    outcome: Outcome,
}

impl Run<'_> {
    fn sql(&mut self) -> anyhow::Result<()> {
        let clock = Instant::now();
        let commit = self.commit(&[], true).map_err(|failure| match failure {
            Failure::Fatal(err) => err,
            Failure::Source(reason) => anyhow!("The SQL raised source:{reason}"),
            Failure::Changed => anyhow!("The SQL changed while it ran"),
        })?;
        let rows = self.applied(commit);
        self.step(RunStep {
            name: "sql".into(),
            ms: clock.elapsed().as_millis() as i64,
            rows,
            files: None,
            severity: None,
            failed: false,
            error: None,
        })
    }

    async fn load(&mut self, spec: &SourceSpec) -> anyhow::Result<()> {
        let source = self.source.context("A load transform needs its source")?;
        let listed_at = OffsetDateTime::now_utc();
        let clock = Instant::now();
        let loaded: HashMap<String, String> = sqlx::query_as::<_, (String, String)>(
            "SELECT source_uri, etag FROM transform_files WHERE transform = $1",
        )
        .bind(&self.transform)
        .fetch_all(&self.app.db)
        .await
        .context("Cannot read transform_files. Check the loader’s PostgreSQL connection")?
        .into_iter()
        .collect();
        let last = sqlx::query_scalar::<_, Option<OffsetDateTime>>(
            "SELECT listed_at FROM transforms WHERE id = $1",
        )
        .bind(&self.transform)
        .fetch_optional(&self.app.db)
        .await?
        .flatten();
        let files = r2_source::new_files(
            source,
            spec,
            &loaded,
            listed_at.date(),
            last.map(|at| at.to_offset(UtcOffset::UTC).date()),
        )
        .await?;
        record_step(
            &self.app.db,
            self.id,
            &RunStep {
                name: "list".into(),
                ms: clock.elapsed().as_millis() as i64,
                rows: None,
                files: Some(files.len() as i64),
                severity: None,
                failed: false,
                error: None,
            },
        )
        .await?;

        self.outcome.files = Some(0);
        self.outcome.rows = Some(0);
        let batches = files.chunks(spec.batch_files);
        let count = batches.len();
        for (index, batch) in batches.enumerate() {
            let clock = Instant::now();
            let before = (self.outcome.files, self.outcome.rows);
            block_in_place(|| self.batch(batch.to_vec(), index + 1 == count))
                .with_context(|| format!("batch {index}"))?;
            let delta = |after: Option<i64>, before: Option<i64>| Some(after? - before?);
            let step = RunStep {
                name: format!("batch {index}"),
                ms: clock.elapsed().as_millis() as i64,
                rows: delta(self.outcome.rows, before.1),
                files: delta(self.outcome.files, before.0),
                severity: None,
                failed: false,
                error: None,
            };
            record_step(&self.app.db, self.id, &step).await?;
        }
        self.outcome.listed_at = Some(listed_at);
        Ok(())
    }

    fn batch(&mut self, mut files: Vec<SourceFile>, final_batch: bool) -> anyhow::Result<()> {
        for attempt in 1..=MAX_ATTEMPTS {
            match self.commit(&files, final_batch) {
                Ok(commit) => {
                    metrics::counter!("mallard_batches_committed_total", "transform" => self.transform.clone())
                        .increment(1);
                    self.applied(commit);
                    *self.outcome.files.get_or_insert(0) += files.len() as i64;
                    return Ok(());
                }
                Err(Failure::Source(reason)) if files.len() == 1 => {
                    return self.reject(&files[0], &reason);
                }
                Err(Failure::Source(_)) => {
                    let right = files.split_off(files.len() / 2);
                    self.batch(files, false)?;
                    return self.batch(right, final_batch);
                }
                Err(Failure::Changed) if attempt < MAX_ATTEMPTS => {
                    files = source_batch::refresh(self.source.context("source")?, files)?;
                    if files.is_empty() {
                        return Ok(());
                    }
                }
                Err(Failure::Changed) => {
                    return Err(anyhow!(
                        "Source files changed during all {MAX_ATTEMPTS} attempts. Wait for the \
                         uploads to finish, then run the transform again."
                    ));
                }
                Err(Failure::Fatal(err)) => return Err(err),
            }
        }
        unreachable!("the last attempt returns")
    }

    fn commit(&mut self, files: &[SourceFile], final_batch: bool) -> Result<Commit, Failure> {
        if !files.is_empty() {
            source_batch::fill(&self.conn, files)?;
        }
        let token = Uuid::new_v4();
        self.conn
            .execute_batch("BEGIN TRANSACTION")
            .map_err(anyhow::Error::from)?;
        let warning = self.stage(token, files, final_batch).and_then(|warning| {
            self.conn
                .execute_batch("COMMIT")
                .map_err(|err| anyhow!("commit the batch: {err}"))?;
            Ok(warning)
        });
        if warning.is_err() {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
        let warning = warning?;
        let snapshot = committed(&self.conn, token).map_err(anyhow::Error::from)?;
        block_on(settle(&self.app.db, self.id, token, snapshot))?;
        Ok(Commit { snapshot, warning })
    }

    fn stage(&self, token: Uuid, files: &[SourceFile], final_batch: bool) -> Result<bool, Failure> {
        self.conn
            .execute_batch(&format!(
                "CALL lake.set_commit_message({}, {})",
                quote(&self.transform),
                quote(&token.to_string())
            ))
            .map_err(anyhow::Error::from)?;
        self.conn
            .execute_batch(&self.def.spec.sql)
            .map_err(classify)?;
        if let Some(source) = self.source
            && !files.is_empty()
            && source_batch::changed(source, files)?
        {
            return Err(Failure::Changed);
        }
        let warning = self.checks()?;
        let held = Held {
            final_batch,
            transform: self.transform.clone(),
            files: files
                .iter()
                .map(|f| HeldFile {
                    uri: f.uri.clone(),
                    etag: f.etag.clone(),
                    bytes: f.bytes as i64,
                })
                .collect(),
        };
        block_on(
            sqlx::query(
                "INSERT INTO transform_pending (run_id, token, files, warning) VALUES ($1, $2, $3, $4)",
            )
            .bind(self.id)
            .bind(token)
            .bind(Json(held))
            .bind(warning)
            .execute(&self.app.db),
        )
        .map_err(anyhow::Error::from)?;
        Ok(warning)
    }

    fn checks(&self) -> Result<bool, Failure> {
        let mut warning = false;
        for check in &self.def.spec.checks {
            let clock = Instant::now();
            let found = mallard_transforms::check_failed(&self.conn, check)?;
            self.step(RunStep {
                name: format!("check {}", check.name),
                ms: clock.elapsed().as_millis() as i64,
                rows: None,
                files: None,
                severity: Some(check.severity),
                failed: found,
                error: None,
            })?;
            if !found {
                continue;
            }
            let severity = match check.severity {
                Severity::Error => "error",
                Severity::Warn => "warn",
            };
            metrics::counter!("mallard_transform_checks_failed_total","transform"=>self.transform.clone(),"severity"=>severity).increment(1);
            match check.severity {
                Severity::Warn => warning = true,
                Severity::Error => {
                    return Err(Failure::Fatal(anyhow!(
                        "Check {} returned rows. A passing check returns zero rows. Inspect the \
                         failing data, correct the check or set it to warn.",
                        check.name
                    )));
                }
            }
        }
        Ok(warning)
    }

    fn applied(&mut self, commit: Commit) -> Option<i64> {
        self.outcome.warning |= commit.warning;
        let snapshot = commit.snapshot?;
        self.outcome.snapshot = Some(snapshot);
        let mut total = 0;
        for output in &self.def.outputs {
            let (schema, table) = output.split_once('.')?;
            let rows = self
            .conn
            .query_row(
                &format!(
                    "SELECT count(*) FROM ducklake_table_insertions('lake', {}, {}, {snapshot}, {snapshot})",
                    quote(schema),
                    quote(table)
                ),
                [],
                |row| row.get::<_, i64>(0),
            )
            .inspect_err(|err| tracing::warn!(%err, "count the rows a commit inserted"))
            .ok()?;
            total += rows;
        }
        *self.outcome.rows.get_or_insert(0) += total;
        Some(total)
    }

    fn reject(&mut self, file: &SourceFile, reason: &str) -> anyhow::Result<()> {
        tracing::warn!(file = %file.uri, %reason, "rejected a file");
        metrics::counter!("mallard_files_rejected_total", "transform" => self.transform.clone())
            .increment(1);
        block_on(
            sqlx::query(
                "INSERT INTO transform_files (transform, source_uri, etag, source_bytes, rejected_reason, run_id)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (transform, source_uri) DO UPDATE SET
                   etag = EXCLUDED.etag, source_bytes = EXCLUDED.source_bytes, loaded_at = now(),
                   snapshot_id = NULL, rejected_reason = EXCLUDED.rejected_reason,
                   run_id = EXCLUDED.run_id",
            )
            .bind(&self.transform)
            .bind(&file.uri)
            .bind(&file.etag)
            .bind(file.bytes as i64)
            .bind(reason)
            .bind(self.id)
            .execute(&self.app.db),
        )?;
        self.step(RunStep {
            name: "reject".into(),
            ms: 0,
            rows: None,
            files: Some(1),
            severity: None,
            failed: true,
            error: Some(reason.to_owned()),
        })
    }

    fn step(&self, step: RunStep) -> anyhow::Result<()> {
        block_on(record_step(&self.app.db, self.id, &step))
    }
}

async fn record_step(db: &PgPool, run: Uuid, step: &RunStep) -> anyhow::Result<()> {
    sqlx::query("INSERT INTO transform_steps (run_id, step) VALUES ($1, $2)")
        .bind(run)
        .bind(Json(step))
        .execute(db)
        .await?;
    Ok(())
}

fn block_on<F: Future>(future: F) -> F::Output {
    Handle::current().block_on(future)
}
