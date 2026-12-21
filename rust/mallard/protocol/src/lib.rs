pub mod activity;
pub mod journeys;
pub mod transforms;

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use uuid::Uuid;

pub const SNAPSHOT_HEADER: &str = "mallard-snapshot-id";
pub const CACHED_HEADER: &str = "mallard-cached";
pub const STEP_HEADER: &str = "mallard-step";
pub const STEP_ID_HEADER: &str = "mallard-step-id";
pub const TRUNCATED_HEADER: &str = "mallard-truncated";
pub const ARROW_STREAM: &str = "application/vnd.apache.arrow.stream";

pub const SQL_TYPE_KEY: &str = "mallard:sql_type";

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ResultColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub data_type: Option<String>,
}

pub type ResultRow = Vec<Box<RawValue>>;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ResultRows {
    pub columns: Vec<ResultColumn>,
    pub rows: Vec<ResultRow>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<i64>,
    pub columns: Vec<ResultColumn>,
    pub rows: Vec<ResultRow>,
    pub cached: bool,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<i32>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlRequest {
    pub sql: String,
    #[serde(default)]
    pub params: Vec<Value>,
    pub label: Option<String>,
    pub max_rows: Option<u32>,
    pub max_bytes: Option<usize>,
    #[serde(default)]
    pub format: Format,
    #[serde(default)]
    pub truncate: bool,
    pub journey_id: Option<Uuid>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Json,
    Arrow,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<usize>,
    pub trace_id: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    pub snapshot_id: i64,
    pub tables: Vec<Arc<Table>>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Table {
    pub schema: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub row_count: u64,
    pub updated_at: Option<String>,
    pub columns: Vec<Column>,
}

#[derive(Deserialize, Serialize)]
pub struct Column {
    pub name: String,
    #[serde(rename = "type")]
    pub data_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub samples: Vec<String>,
}
