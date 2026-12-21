use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::ResultRows;

#[derive(Deserialize, Serialize)]
pub struct StartJourney {
    pub question: String,
    pub agent: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordAnswer {
    pub answer: String,
    pub step_ids: Vec<Uuid>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Hash, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Owner {
    Tailnet {
        login: String,
    },
    Grant {
        name: String,
        denied_schemas: Vec<String>,
    },
    Cloudflare {
        issuer: String,
        subject: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Journey {
    pub id: Uuid,
    pub question: String,
    pub started_by: Owner,
    pub agent: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
    pub answer: Option<String>,
    pub step_ids: Vec<Uuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct JourneyDetail {
    #[serde(flatten)]
    pub journey: Journey,
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartedStep {
    pub id: Uuid,
    pub journey_id: Uuid,
    pub step: i32,
    pub sql: String,
    pub params: Vec<Value>,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepOutcome {
    pub row_count: Option<i64>,
    pub snapshot_id: Option<i64>,
    pub ms: Option<i64>,
    pub cached: Option<bool>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    #[serde(flatten)]
    pub started: StartedStep,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
    pub first_rows: Option<ResultRows>,
    #[serde(flatten)]
    pub outcome: StepOutcome,
}

impl From<StartedStep> for Step {
    fn from(started: StartedStep) -> Self {
        Self {
            started,
            finished_at: None,
            first_rows: None,
            outcome: StepOutcome::default(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepFinished {
    pub journey_id: Uuid,
    pub id: Uuid,
    pub step: i32,
    pub first_rows: Option<ResultRows>,
    #[serde(flatten)]
    pub outcome: StepOutcome,
}

#[derive(Clone, Debug)]
pub enum JourneyEvent {
    JourneyStarted(Journey),
    StepStarted(StartedStep),
    StepFinished(StepFinished),
    AnswerRecorded(Journey),
    Resync,
}

impl JourneyEvent {
    const JOURNEY_STARTED: &str = "journey-started";
    const STEP_STARTED: &str = "step-started";
    const STEP_FINISHED: &str = "step-finished";
    const ANSWER_RECORDED: &str = "answer-recorded";
    const RESYNC: &str = "resync";

    pub fn name(&self) -> &'static str {
        match self {
            Self::JourneyStarted(_) => Self::JOURNEY_STARTED,
            Self::StepStarted(_) => Self::STEP_STARTED,
            Self::StepFinished(_) => Self::STEP_FINISHED,
            Self::AnswerRecorded(_) => Self::ANSWER_RECORDED,
            Self::Resync => Self::RESYNC,
        }
    }

    pub fn data(&self) -> String {
        match self {
            Self::JourneyStarted(journey) | Self::AnswerRecorded(journey) => {
                serde_json::to_string(journey)
            }
            Self::StepStarted(step) => serde_json::to_string(step),
            Self::StepFinished(step) => serde_json::to_string(step),
            Self::Resync => Ok("{}".into()),
        }
        .expect("journey events serialize")
    }

    pub fn parse(name: &str, data: &str) -> serde_json::Result<Option<Self>> {
        Ok(Some(match name {
            Self::JOURNEY_STARTED => Self::JourneyStarted(serde_json::from_str(data)?),
            Self::STEP_STARTED => Self::StepStarted(serde_json::from_str(data)?),
            Self::STEP_FINISHED => Self::StepFinished(serde_json::from_str(data)?),
            Self::ANSWER_RECORDED => Self::AnswerRecorded(serde_json::from_str(data)?),
            Self::RESYNC => Self::Resync,
            _ => return Ok(None),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_keep_the_original_json_numbers_in_details_and_events() {
        let raw = "[123456789012345678901234567890,1e400]";
        let rows = format!(r#"{{"columns":[{{"name":"v","type":"JSON"}}],"rows":[[{raw}]]}}"#);
        let ids = r#""id":"00000000-0000-0000-0000-000000000001","journeyId":"00000000-0000-0000-0000-000000000002","step":1"#;
        let finished = format!(
            r#"{{"journeyId":"00000000-0000-0000-0000-000000000002","id":"00000000-0000-0000-0000-000000000001","step":1,"firstRows":{rows},"rowCount":1,"snapshotId":3,"ms":4,"cached":false,"error":null}}"#
        );
        let detail = format!(
            r#"{{"id":"00000000-0000-0000-0000-000000000002","question":"q","startedBy":{{"kind":"tailnet","login":"a"}},"agent":null,"startedAt":"2025-01-01T00:00:00Z","finishedAt":null,"answer":null,"stepIds":[],"steps":[{{{ids},"sql":"SELECT 1","params":[],"startedAt":"2025-01-01T00:00:00Z","finishedAt":"2025-01-01T00:00:01Z","firstRows":{rows},"rowCount":1,"snapshotId":3,"ms":4,"cached":false,"error":null}}]}}"#
        );
        let Some(JourneyEvent::StepFinished(event)) =
            JourneyEvent::parse("step-finished", &finished).unwrap()
        else {
            panic!("a step-finished event");
        };
        let parsed: JourneyDetail = serde_json::from_str(&detail).unwrap();
        for preview in [&event.first_rows, &parsed.steps[0].first_rows] {
            assert_eq!(preview.as_ref().unwrap().rows[0][0].get(), raw);
        }
        assert_eq!(serde_json::to_string(&event).unwrap(), finished);
        assert_eq!(serde_json::to_string(&parsed).unwrap(), detail);
    }
}
