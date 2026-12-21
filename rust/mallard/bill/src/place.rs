use anyhow::{Context as _, Result};
use mallard_protocol::{
    SqlRequest, SqlResponse,
    journeys::{Journey, JourneyDetail},
};
use mallard_sources::{Source, lake::Lake};
use serde_json::Value;
use uuid::Uuid;

use crate::local::Local;

#[derive(Clone)]
pub enum Place {
    Lake(Lake),
    Local(Local),
}

const LAKE: &str = "The source is Mallard's DuckDB lake. Write DuckDB SQL.";
const DUCKDB_FILE: &str = "The source is a local DuckDB file, opened read-only. Write DuckDB SQL; reads can't reach other files or the network.";
const FOUNDRY: &str = "The source is Palantir Foundry, read through Foundry SQL, which is Spark SQL. Name a dataset or virtual table by its full path in backticks, such as SELECT * FROM `/Space/Project/folder/dataset` LIMIT 10. Foundry SQL takes no parameters, so write values into the query. Every query runs on Foundry's compute: always add a LIMIT or aggregate, and keep reads few and small. Use context to browse Datasets by space, project and folder or Ontology by ontology and object type. Follow the returned paths. Use the exact table reference returned by context. Backquoted object type RIDs run on Ontology SQL. Never mix them with datasets or virtual tables in one query. Limit previews to 100 rows.";

impl Place {
    pub fn guide(&self) -> &'static str {
        match self {
            Self::Lake(_) => LAKE,
            Self::Local(local) => match local.source() {
                Source::Foundry(_) => FOUNDRY,
                _ => DUCKDB_FILE,
            },
        }
    }

    pub fn browses(&self) -> bool {
        matches!(self, Self::Local(local) if matches!(local.source(), Source::Foundry(_)))
    }

    pub async fn journey(&self, id: Uuid) -> Result<JourneyDetail> {
        match self {
            Self::Lake(lake) => lake.journey(id).await,
            Self::Local(local) => local
                .journey(id)
                .context("This journey isn’t open. Ask the question again."),
        }
    }
}

pub trait ToolSource: Send + Sync + 'static {
    fn start_journey(
        &self,
        question: String,
        agent: Option<String>,
    ) -> impl Future<Output = Result<Journey>> + Send;
    fn query(&self, request: SqlRequest) -> impl Future<Output = Result<SqlResponse>> + Send;
    fn answer(
        &self,
        id: Uuid,
        answer: String,
        step_ids: Vec<Uuid>,
    ) -> impl Future<Output = Result<Journey>> + Send;
    fn context(
        &self,
        path: Option<String>,
        page_token: Option<String>,
    ) -> impl Future<Output = Result<Value>> + Send;
}

impl ToolSource for Place {
    async fn start_journey(&self, question: String, agent: Option<String>) -> Result<Journey> {
        match self {
            Self::Lake(lake) => lake.start_journey(question, agent).await,
            Self::Local(local) => Ok(local.start_journey(question, agent)),
        }
    }

    async fn query(&self, request: SqlRequest) -> Result<SqlResponse> {
        match self {
            Self::Lake(lake) => lake.query(request).await,
            Self::Local(local) => {
                let journey = request
                    .journey_id
                    .context("Reads on this source need a journey")?;
                local.query(journey, request).await
            }
        }
    }

    async fn answer(&self, id: Uuid, answer: String, step_ids: Vec<Uuid>) -> Result<Journey> {
        match self {
            Self::Lake(lake) => lake.answer(id, answer, step_ids).await,
            Self::Local(local) => local.answer(id, answer, step_ids),
        }
    }

    async fn context(&self, path: Option<String>, page_token: Option<String>) -> Result<Value> {
        match self {
            Self::Lake(lake) => Ok(serde_json::to_value(lake.context().await?)?),
            Self::Local(local) => local.context(path, page_token).await,
        }
    }
}
