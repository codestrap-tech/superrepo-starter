use mallard_protocol::{
    ResultRows,
    journeys::{Journey, JourneyDetail, Owner, StartedStep, Step, StepOutcome},
};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction, postgres::PgRow, types::Json};
use uuid::Uuid;

use super::QueryRecord;

pub fn owner_filter(owner: &Owner) -> Option<&Owner> {
    match owner {
        Owner::Tailnet { .. } => None,
        _ => Some(owner),
    }
}

fn journey_row(row: PgRow) -> sqlx::Result<Journey> {
    Ok(Journey {
        id: row.try_get("id")?,
        question: row.try_get("question")?,
        started_by: row.try_get::<Json<Owner>, _>("started_by")?.0,
        agent: row.try_get("agent")?,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
        answer: row.try_get("answer")?,
        step_ids: row.try_get("step_ids")?,
    })
}

fn started_step_row(row: &PgRow) -> sqlx::Result<StartedStep> {
    Ok(StartedStep {
        id: row.try_get("id")?,
        journey_id: row.try_get("journey_id")?,
        step: row.try_get("step")?,
        sql: row.try_get("sql")?,
        params: row.try_get::<Json<Vec<Value>>, _>("params")?.0,
        started_at: row.try_get("started_at")?,
    })
}

fn step_row(row: PgRow) -> sqlx::Result<Step> {
    Ok(Step {
        started: started_step_row(&row)?,
        finished_at: row.try_get("finished_at")?,
        first_rows: row
            .try_get::<Option<Json<ResultRows>>, _>("first_rows")?
            .map(|rows| rows.0),
        outcome: StepOutcome {
            row_count: row.try_get("row_count")?,
            snapshot_id: row.try_get("snapshot_id")?,
            ms: row.try_get("ms")?,
            cached: row.try_get("cached")?,
            error: row.try_get("error")?,
        },
    })
}

#[derive(Debug, thiserror::Error)]
pub enum JourneyError {
    #[error(
        "Journey was not found for this caller. Check the ID and use the identity that started it."
    )]
    NotFound,
    #[error(
        "This journey already has an answer. Start a new journey to add reads or a different answer."
    )]
    Closed,
    #[error(
        "An answer can only cite distinct, successful steps in this journey. Use step IDs returned by its reads."
    )]
    Citations,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

#[derive(Clone)]
pub struct Journeys(PgPool);

impl Journeys {
    pub fn new(db: PgPool) -> Self {
        Self(db)
    }

    pub async fn start(
        &self,
        owner: &Owner,
        question: &str,
        agent: Option<&str>,
    ) -> Result<Journey, JourneyError> {
        Ok(sqlx::query(
            "INSERT INTO journeys (started_by, question, agent) VALUES ($1, $2, $3) RETURNING *",
        )
        .bind(Json(owner))
        .bind(question)
        .bind(agent)
        .try_map(journey_row)
        .fetch_one(&self.0)
        .await?)
    }

    pub async fn list(
        &self,
        owner: &Owner,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<Journey>, JourneyError> {
        Ok(sqlx::query(
            "SELECT * FROM journeys WHERE $1::jsonb IS NULL OR started_by = $1
             ORDER BY started_at DESC, id DESC LIMIT $2 OFFSET $3",
        )
        .bind(owner_filter(owner).map(Json))
        .bind(limit)
        .bind(offset)
        .try_map(journey_row)
        .fetch_all(&self.0)
        .await?)
    }

    pub async fn get(&self, id: Uuid, owner: &Owner) -> Result<JourneyDetail, JourneyError> {
        let mut tx = self.0.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await?;
        let journey = sqlx::query(
            "SELECT * FROM journeys WHERE id = $1 AND ($2::jsonb IS NULL OR started_by = $2)",
        )
        .bind(id)
        .bind(owner_filter(owner).map(Json))
        .try_map(journey_row)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(JourneyError::NotFound)?;
        let steps = sqlx::query(
            "SELECT s.*, q.rows AS row_count, q.snapshot_id, q.ms, q.cached
             FROM journey_steps s LEFT JOIN query_log q USING (journey_id, step)
             WHERE s.journey_id = $1 ORDER BY s.step",
        )
        .bind(id)
        .try_map(step_row)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(JourneyDetail { journey, steps })
    }

    async fn lock_owner(
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
        owner: &Owner,
    ) -> Result<Journey, JourneyError> {
        sqlx::query("SELECT * FROM journeys WHERE id = $1 AND started_by = $2 FOR UPDATE")
            .bind(id)
            .bind(Json(owner))
            .try_map(journey_row)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(JourneyError::NotFound)
    }

    pub async fn start_step(
        &self,
        id: Uuid,
        owner: &Owner,
        sql: &str,
        params: &[Value],
    ) -> Result<StartedStep, JourneyError> {
        let mut tx = self.0.begin().await?;
        let journey = Self::lock_owner(&mut tx, id, owner).await?;
        if journey.finished_at.is_some() {
            return Err(JourneyError::Closed);
        }
        let step = sqlx::query(
            "INSERT INTO journey_steps (journey_id, step, sql, params)
             SELECT $1, COALESCE(max(step), 0) + 1, $2, $3::text::json
             FROM journey_steps WHERE journey_id = $1
             RETURNING id, journey_id, step, sql, params, started_at",
        )
        .bind(id)
        .bind(sql)
        .bind(serde_json::to_string(params).expect("JSON parameters serialize"))
        .try_map(|row| started_step_row(&row))
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(step)
    }

    pub async fn finish_step(
        &self,
        step: &StartedStep,
        query: &QueryRecord<'_>,
        first_rows: &ResultRows,
    ) -> Result<bool, JourneyError> {
        let mut tx = self.0.begin().await?;
        query
            .insert(&mut *tx, Some((step.journey_id, step.step)))
            .await?;
        let finished = sqlx::query(
            "UPDATE journey_steps SET finished_at = clock_timestamp(), first_rows = $2::text::json
             WHERE id = $1 AND finished_at IS NULL",
        )
        .bind(step.id)
        .bind(serde_json::to_string(first_rows).expect("result rows serialize"))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(finished.rows_affected() == 1)
    }

    pub async fn end_interrupted_steps(&self) -> Result<u64, JourneyError> {
        let ended = sqlx::query(
            "UPDATE journey_steps SET finished_at = clock_timestamp(),
             error = 'The server restarted before this read finished. Run the step again.'
             WHERE finished_at IS NULL",
        )
        .execute(&self.0)
        .await?;
        Ok(ended.rows_affected())
    }

    pub async fn fail_step(&self, id: Uuid, error: &str) -> Result<bool, JourneyError> {
        let updated = sqlx::query(
            "UPDATE journey_steps SET finished_at = clock_timestamp(), error = $2
             WHERE id = $1 AND finished_at IS NULL",
        )
        .bind(id)
        .bind(error)
        .execute(&self.0)
        .await?;
        Ok(updated.rows_affected() == 1)
    }

    pub async fn answer(
        &self,
        id: Uuid,
        owner: &Owner,
        answer: &str,
        ids: &[Uuid],
    ) -> Result<(Journey, bool), JourneyError> {
        let mut tx = self.0.begin().await?;
        let journey = Self::lock_owner(&mut tx, id, owner).await?;
        if let Some(previous) = &journey.answer {
            return if previous == answer && journey.step_ids == ids {
                Ok((journey, false))
            } else {
                Err(JourneyError::Closed)
            };
        }
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM journey_steps WHERE journey_id = $1
             AND id = ANY($2) AND first_rows IS NOT NULL",
        )
        .bind(id)
        .bind(ids)
        .fetch_one(&mut *tx)
        .await?;
        if count != ids.len() as i64 {
            return Err(JourneyError::Citations);
        }
        let journey = sqlx::query(
            "UPDATE journeys SET answer = $2, step_ids = $3, finished_at = clock_timestamp()
             WHERE id = $1 RETURNING *",
        )
        .bind(id)
        .bind(answer)
        .bind(ids)
        .try_map(journey_row)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok((journey, true))
    }
}
