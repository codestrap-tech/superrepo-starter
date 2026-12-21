use uuid::Uuid;

#[derive(Clone)]
pub struct History {
    pub(super) db: sqlx::PgPool,
}

pub struct QueryRecord<'a> {
    pub caller: &'a str,
    pub user: Option<&'a str>,
    pub label: Option<&'a str>,
    pub sql_hash: &'a str,
    pub snapshot_id: i64,
    pub rows: i64,
    pub ms: i64,
    pub cached: bool,
    pub trace_id: Option<&'a str>,
}

impl History {
    pub fn new(db: sqlx::PgPool) -> Self {
        Self { db }
    }

    pub async fn log_query(&self, query: QueryRecord<'_>) {
        if let Err(err) = query.insert(&self.db, None).await {
            metrics::counter!("mallard_query_log_failures_total").increment(1);
            tracing::warn!(error = %err, "could not write the query log");
        }
    }
}

impl QueryRecord<'_> {
    pub(super) async fn insert<'e>(
        &self,
        db: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
        step: Option<(Uuid, i32)>,
    ) -> Result<(), sqlx::Error> {
        let (journey_id, step) = step.unzip();
        sqlx::query(
            "INSERT INTO query_log (caller, user_id, label, sql_hash, snapshot_id, rows, ms, cached, trace_id, journey_id, step)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(self.caller).bind(self.user).bind(self.label).bind(self.sql_hash)
        .bind(self.snapshot_id).bind(self.rows).bind(self.ms).bind(self.cached).bind(self.trace_id)
        .bind(journey_id).bind(step).execute(db).await?;
        Ok(())
    }
}
