use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Instant,
};

use anyhow::{Context as _, Result, anyhow, ensure};
use mallard_protocol::{
    SqlRequest, SqlResponse,
    journeys::{
        Journey, JourneyDetail, JourneyEvent, Owner, StartedStep, Step, StepFinished, StepOutcome,
    },
};
use mallard_sources::{
    Location, Source,
    foundry::{Entry, Foundry},
};
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

const PREVIEW_ROWS: usize = 10;
const PREVIEW_BYTES: usize = 16 * 1024;

pub type Record = Arc<dyn Fn(JourneyEvent) + Send + Sync>;

#[derive(Clone)]
pub struct Local {
    source: Source,
    journeys: Arc<Mutex<HashMap<Uuid, JourneyDetail>>>,
    record: Record,
}

impl Local {
    pub fn new(source: Source, record: Record) -> Self {
        Self {
            source,
            journeys: Arc::default(),
            record,
        }
    }

    pub fn location(&self) -> Location {
        self.source.location()
    }

    pub fn source(&self) -> &Source {
        &self.source
    }

    fn journeys(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, JourneyDetail>> {
        self.journeys.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn start_journey(&self, question: String, agent: Option<String>) -> Journey {
        let journey = Journey {
            id: Uuid::new_v4(),
            question,
            started_by: Owner::Unknown,
            agent,
            started_at: OffsetDateTime::now_utc(),
            finished_at: None,
            answer: None,
            step_ids: vec![],
        };
        self.journeys().insert(
            journey.id,
            JourneyDetail {
                journey: journey.clone(),
                steps: vec![],
            },
        );
        (self.record)(JourneyEvent::JourneyStarted(journey.clone()));
        journey
    }

    pub fn journey(&self, id: Uuid) -> Option<JourneyDetail> {
        self.journeys().get(&id).cloned()
    }

    pub async fn query(&self, journey: Uuid, request: SqlRequest) -> Result<SqlResponse> {
        let started = {
            let mut journeys = self.journeys();
            let detail = journeys
                .get_mut(&journey)
                .context("This journey isn’t open. Ask the question again.")?;
            let started = StartedStep {
                id: Uuid::new_v4(),
                journey_id: journey,
                step: detail.steps.len() as i32 + 1,
                sql: request.sql.clone(),
                params: request.params.clone(),
                started_at: OffsetDateTime::now_utc(),
            };
            detail.steps.push(Step::from(started.clone()));
            started
        };
        (self.record)(JourneyEvent::StepStarted(started.clone()));
        let (max_rows, max_bytes) = (
            request.max_rows.map_or(usize::MAX, |n| n as usize),
            request.max_bytes.unwrap_or(usize::MAX),
        );
        let clock = Instant::now();
        let read = self.source.query(request).await.and_then(|reply| {
            let preview = reply.json_rows(PREVIEW_ROWS, PREVIEW_BYTES)?.rows;
            let limited = reply.json_rows(max_rows, max_bytes)?;
            let total: usize = reply.batches.iter().map(|b| b.num_rows()).sum();
            Ok((limited, preview, total, reply.meta.truncated))
        });
        let ms = clock.elapsed().as_millis() as i64;
        let (outcome, first_rows) = match &read {
            Ok((_, preview, total, _)) => (
                StepOutcome {
                    row_count: Some(*total as i64),
                    ms: Some(ms),
                    cached: Some(false),
                    ..StepOutcome::default()
                },
                Some(preview.clone()),
            ),
            Err(error) => (
                StepOutcome {
                    ms: Some(ms),
                    error: Some(format!("{error:#}")),
                    ..StepOutcome::default()
                },
                None,
            ),
        };
        if let Some(step) = self
            .journeys()
            .get_mut(&journey)
            .and_then(|detail| detail.steps.iter_mut().find(|s| s.started.id == started.id))
        {
            step.finished_at = Some(OffsetDateTime::now_utc());
            step.first_rows = first_rows.clone();
            step.outcome = outcome.clone();
        }
        (self.record)(JourneyEvent::StepFinished(StepFinished {
            journey_id: journey,
            id: started.id,
            step: started.step,
            first_rows,
            outcome,
        }));
        let (limited, _, _, truncated) = read?;
        Ok(SqlResponse {
            snapshot_id: None,
            columns: limited.rows.columns,
            rows: limited.rows.rows,
            cached: false,
            truncated: truncated || limited.cut,
            step_id: Some(started.id),
            step: Some(started.step),
        })
    }

    pub fn answer(&self, id: Uuid, answer: String, step_ids: Vec<Uuid>) -> Result<Journey> {
        let journey = {
            let mut journeys = self.journeys();
            let detail = journeys
                .get_mut(&id)
                .context("This journey isn’t open. Ask the question again.")?;
            for step in &step_ids {
                let cited = detail.steps.iter().find(|s| s.started.id == *step);
                ensure!(
                    cited.is_some_and(|s| s.finished_at.is_some() && s.outcome.error.is_none()),
                    "Step {step} isn’t a successful read in this journey. Cite only step IDs your reads returned."
                );
            }
            detail.journey.answer = Some(answer);
            detail.journey.step_ids = step_ids;
            detail.journey.finished_at = Some(OffsetDateTime::now_utc());
            detail.journey.clone()
        };
        (self.record)(JourneyEvent::AnswerRecorded(journey.clone()));
        Ok(journey)
    }

    pub async fn context(&self, path: Option<String>, page_token: Option<String>) -> Result<Value> {
        match &self.source {
            Source::Foundry(foundry) => browse(foundry, path, page_token).await,
            _ => self.tables().await,
        }
    }

    async fn tables(&self) -> Result<Value> {
        let reply = self
            .source
            .query(SqlRequest {
                sql: "SELECT c.schema_name, c.table_name, t.estimated_size, c.column_name, c.data_type \
                      FROM duckdb_columns() c LEFT JOIN duckdb_tables() t \
                      ON t.database_name = c.database_name AND t.schema_name = c.schema_name AND t.table_name = c.table_name \
                      WHERE c.database_name = current_database() \
                      ORDER BY c.schema_name, c.table_name, c.column_index"
                    .into(),
                ..SqlRequest::default()
            })
            .await?;
        let rows = reply.json_rows(usize::MAX, usize::MAX)?.rows.rows;
        let mut tables: Vec<Value> = Vec::new();
        for row in rows {
            let cell = |i: usize| serde_json::from_str::<Value>(row[i].get()).unwrap_or_default();
            let (schema, name) = (cell(0), cell(1));
            let same = tables
                .last()
                .is_some_and(|t| t["schema"] == schema && t["name"] == name);
            if !same {
                tables.push(json!({
                    "schema": schema,
                    "name": name,
                    "rowCount": cell(2),
                    "columns": [],
                }));
            }
            let table = tables.last_mut().expect("pushed above");
            table["columns"]
                .as_array_mut()
                .expect("columns is an array")
                .push(json!({"name": cell(3), "type": cell(4)}));
        }
        Ok(json!({ "tables": tables }))
    }
}

async fn browse(
    foundry: &Foundry,
    path: Option<String>,
    page_token: Option<String>,
) -> Result<Value> {
    let Some(path) = path.filter(|p| !p.trim().is_empty() && p.trim() != "/") else {
        return Ok(json!({"children":Entry::roots()}));
    };
    let entry = foundry
        .resource(&path)
        .await
        .map_err(|e| anyhow!("Couldn’t find {path} in Foundry. {e:#}"))?;
    if entry.is_table() {
        return Ok(json!({
            "path":entry.path, "kind":entry.kind, "table":entry.table(),
            "columns":foundry.columns(&entry).await?,
        }));
    }
    let page = foundry.children(&entry, page_token.as_deref()).await?;
    Ok(json!({
        "path":entry.path,"kind":entry.kind,"children":page.items,"nextPageToken":page.next_page_token
    }))
}

#[cfg(test)]
mod tests {
    use mallard_sources::duckdb_file::DuckDbFile;

    use super::*;
    use crate::{place::Place, tools::Tools};

    #[tokio::test]
    async fn bill_on_a_local_source_records_his_journey_and_cites_only_good_steps() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shop.duckdb");
        duckdb::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TABLE orders AS SELECT i AS id, i * 2 AS total FROM range(5) t(i)",
            )
            .unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = events.clone();
        let place = Place::Local(Local::new(
            Source::DuckDbFile(DuckDbFile::new(&path)),
            Arc::new(move |event: JourneyEvent| seen.lock().unwrap().push(event.name())),
        ));
        let tools = Tools::new(place.clone(), "Bill (test)", None, None);
        let question = "What is the total?";

        let context = tools.run("context", json!({"question": question})).await;
        assert!(!context.is_error, "{}", context.text);
        let table = &context.structured.unwrap()["tables"][0];
        assert_eq!(
            (table["name"].as_str(), table["columns"][1]["type"].as_str()),
            (Some("orders"), Some("BIGINT"))
        );

        let read = tools
            .run(
                "query",
                json!({"sql": "SELECT sum(total) AS total FROM orders"}),
            )
            .await;
        let read = read.structured.unwrap();
        assert_eq!(read["rows"], json!([[20]]));
        let failed = tools
            .run("query", json!({"sql": "SELECT nope FROM orders"}))
            .await;
        assert!(failed.is_error);
        let Place::Local(local) = &place else {
            unreachable!()
        };
        let journey = tools.journey().await.unwrap();
        let bad = local.journey(journey).unwrap().steps[1].started.id;

        let refused = tools
            .run("answer", json!({"answer": "20", "stepIds": [bad]}))
            .await;
        assert!(refused.is_error, "{}", refused.text);
        let answered = tools
            .run(
                "answer",
                json!({"answer": "20", "stepIds": [read["stepId"]]}),
            )
            .await;
        assert!(!answered.is_error, "{}", answered.text);

        let detail = local.journey(journey).unwrap();
        assert_eq!(detail.journey.answer.as_deref(), Some("20"));
        assert_eq!(detail.steps[0].outcome.row_count, Some(1));
        assert!(detail.steps[1].outcome.error.is_some());
        assert_eq!(
            *events.lock().unwrap(),
            [
                "journey-started",
                "step-started",
                "step-finished",
                "step-started",
                "step-finished",
                "answer-recorded"
            ]
        );
    }
}
