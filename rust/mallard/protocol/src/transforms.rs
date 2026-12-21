use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, serde::rfc3339};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(tag = "mode", rename_all = "lowercase", deny_unknown_fields)]
pub enum Schedule {
    After,
    Every {
        #[schemars(range(min = 1, max = 4294967295u32))]
        seconds: u32,
    },
    Manual,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warn,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub name: String,
    pub sql: String,
    pub severity: Severity,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Local,
    R2,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(extend("if" = {"properties":{"kind":{"const":"r2"}}}, "then" = {"required":["accountId"]}, "else" = {"not":{"required":["accountId"]}}))]
pub struct Source {
    pub kind: SourceKind,
    #[schemars(regex(pattern = r"^[a-zA-Z0-9_-]{1,128}$"))]
    pub connection: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String", regex(pattern = r"^[a-fA-F0-9]{32}$"))]
    pub account_id: Option<String>,
    #[schemars(length(min = 1))]
    pub bucket: String,
    #[schemars(
        length(min = 1),
        inner(regex(pattern = r"^(?!/)(?:[^{}]|[{](?:yyyy|mm|dd)[}])*$"))
    )]
    pub prefixes: Vec<String>,
    #[schemars(range(max = 4294967295u32))]
    pub lookback_days: u32,
    #[schemars(range(min = 1))]
    pub batch_files: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateTransform {
    pub project: String,
    pub name: String,
    pub lake_schema: String,
    pub sql: String,
    pub source: Option<Source>,
    pub checks: Vec<Check>,
    pub schedule: Schedule,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlannedTransform {
    pub id: String,
    pub version: Option<i64>,
    pub changes: Vec<String>,
    pub blocked: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyTransforms {
    pub transforms: Vec<CreateTransform>,
    pub plan: Vec<PlannedTransform>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditTransform {
    pub version: i64,
    pub sql: Option<String>,
    pub checks: Option<Vec<Check>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSchedule {
    pub version: i64,
    pub schedule: Schedule,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSeverity {
    pub version: i64,
    pub severity: Severity,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RunState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Skipped,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Trigger {
    Schedule,
    Upstream,
    Manual,
    Edit,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: Uuid,
    pub transform: String,
    pub version: i64,
    pub state: RunState,
    pub trigger: Trigger,
    pub requested_by: String,
    pub upstream: Vec<String>,
    #[serde(with = "rfc3339")]
    pub queued_at: OffsetDateTime,
    #[serde(with = "rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
    pub snapshot_id: Option<i64>,
    pub files_loaded: Option<i64>,
    pub rows_out: Option<i64>,
    pub warning: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStep {
    pub name: String,
    pub ms: i64,
    pub rows: Option<i64>,
    pub files: Option<i64>,
    pub severity: Option<Severity>,
    pub failed: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunDetail {
    pub run: Run,
    pub steps: Vec<RunStep>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunPage {
    pub runs: Vec<Run>,
    pub next_cursor: Option<Uuid>,
}

impl From<SourceKind> for Storage {
    fn from(kind: SourceKind) -> Self {
        match kind {
            SourceKind::Local => Self::Local,
            SourceKind::R2 => Self::R2,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub enum Storage {
    R2,
    Local,
    R2DataCatalog {
        target: Option<String>,
        namespace: String,
    },
    Glue {
        database: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransformSummary {
    pub project: String,
    pub name: String,
    pub version: i64,
    pub lake_schema: String,
    pub source: Option<Source>,
    pub reads: Vec<String>,
    pub outputs: Vec<String>,
    pub schedule: Schedule,
    #[serde(with = "rfc3339::option")]
    pub next_run_at: Option<OffsetDateTime>,
    #[serde(with = "rfc3339::option")]
    pub last_success_at: Option<OffsetDateTime>,
    pub warning: bool,
    pub blocked_by: Vec<String>,
    pub consecutive_failures: i64,
    pub active_run: Option<Run>,
    pub last_run: Option<Run>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Transform {
    pub summary: TransformSummary,
    pub sql: String,
    pub checks: Vec<Check>,
    pub updated_by: String,
    #[serde(with = "rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Copy {
    pub destination: Storage,
    pub tables: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Graph {
    pub transforms: Vec<TransformSummary>,
    pub copies: Vec<Copy>,
    pub can_edit: bool,
    pub can_run: bool,
}
