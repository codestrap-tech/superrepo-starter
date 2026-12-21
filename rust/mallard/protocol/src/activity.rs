use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

pub const MINUTES: usize = 60;
pub const HOURS: usize = 24;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    #[serde(with = "time::serde::rfc3339")]
    pub up_since: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub now: OffsetDateTime,
    pub per_minute: Vec<u32>,
    pub p95_ms: Option<i64>,
    pub callers: Vec<CallerActivity>,
    pub recent: Vec<Call>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallerActivity {
    pub caller: String,
    pub calls: u32,
    pub per_hour: Vec<u32>,
    pub labels: Vec<LabelCount>,
    pub recent: Vec<Call>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LabelCount {
    pub label: String,
    pub calls: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Call {
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub caller: String,
    pub label: Option<String>,
    pub sql: Option<String>,
    pub rows: i64,
    pub ms: i64,
    pub cached: bool,
}
