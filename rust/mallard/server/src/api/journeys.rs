use std::{
    convert::Infallible,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    Json,
    extract::{Path, Query, State},
    response::sse::{Event, KeepAlive, Sse},
};
use futures::{Stream, StreamExt, stream};
use mallard_protocol::journeys::{
    Journey, JourneyDetail, JourneyEvent, Owner, RecordAnswer, StartJourney,
};
use serde::Deserialize;
use tokio::sync::broadcast;
use uuid::Uuid;

use super::{ApiError, Caller};
use crate::{
    query::App,
    store::{JourneyError, owner_filter},
};

const QUESTION_CHARS: usize = 4096;
const ANSWER_CHARS: usize = 16384;
const AGENT_CHARS: usize = 128;

#[derive(Clone)]
pub struct JourneyEvents(broadcast::Sender<Arc<(Owner, Event)>>);

impl Default for JourneyEvents {
    fn default() -> Self {
        Self(broadcast::Sender::new(64))
    }
}

impl JourneyEvents {
    pub fn send(&self, owner: &Owner, event: JourneyEvent) {
        if self.0.receiver_count() > 0 {
            let _ = self.0.send(Arc::new((owner.clone(), sse(&event))));
        }
    }
}

fn sse(event: &JourneyEvent) -> Event {
    let mut data = event.data();
    data.retain(|c| c != '\r' && c != '\n');
    Event::default().event(event.name()).data(data)
}

fn filtered_events(
    rx: broadcast::Receiver<Arc<(Owner, Event)>>,
    owner: Owner,
) -> impl Stream<Item = Result<Event, Infallible>> {
    stream::unfold((rx, owner), |(mut rx, owner)| async move {
        let event = loop {
            match rx.recv().await {
                Ok(item) if owner_filter(&owner).is_none_or(|who| who == &item.0) => {
                    break item.1.clone();
                }
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    break sse(&JourneyEvent::Resync);
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        };
        Some((Ok(event), (rx, owner)))
    })
}

pub async fn events(
    State(app): State<App>,
    caller: Caller,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let owner = caller.journey_owner()?;
    let events = filtered_events(app.events.0.subscribe(), owner);
    let expiry = caller.token_expiry();
    let stopping = app.stopping.clone();
    let events = events.take_until(async move {
        let expired = async {
            if let Some(exp) = expiry {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default();
                tokio::time::sleep(Duration::from_secs(exp).saturating_sub(now)).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            _ = expired => {}
            _ = stopping.wait() => {}
        }
    });
    Ok(Sse::new(events).keep_alive(KeepAlive::default()))
}

fn check_text(name: &str, value: &str, max: usize) -> Result<(), ApiError> {
    if value.trim().is_empty() || value.contains('\0') || value.chars().count() > max {
        return Err(ApiError::BadRequest(format!(
            "Invalid {name}. Send nonblank text of at most {max} characters without a NUL character."
        )));
    }
    Ok(())
}

pub async fn start(
    State(app): State<App>,
    caller: Caller,
    Json(req): Json<StartJourney>,
) -> Result<Json<Journey>, ApiError> {
    let owner = caller.journey_owner()?;
    check_text("question", &req.question, QUESTION_CHARS)?;
    if let Some(agent) = &req.agent {
        check_text("agent name", agent, AGENT_CHARS)?;
    }
    let journey = app
        .journeys
        .start(&owner, &req.question, req.agent.as_deref())
        .await?;
    app.events
        .send(&owner, JourneyEvent::JourneyStarted(journey.clone()));
    Ok(Json(journey))
}

#[derive(Deserialize)]
pub struct Page {
    limit: Option<i64>,
    #[serde(default)]
    offset: i64,
}

pub async fn list(
    State(app): State<App>,
    caller: Caller,
    Query(page): Query<Page>,
) -> Result<Json<Vec<Journey>>, ApiError> {
    let owner = caller.journey_owner()?;
    let limit = page.limit.unwrap_or(50);
    if !(1..=100).contains(&limit) || page.offset < 0 {
        return Err(ApiError::BadRequest(
            "Invalid journey page. Use a limit from 1 to 100 and a nonnegative offset.".into(),
        ));
    }
    Ok(Json(app.journeys.list(&owner, limit, page.offset).await?))
}

pub async fn get(
    State(app): State<App>,
    caller: Caller,
    Path(id): Path<Uuid>,
) -> Result<Json<JourneyDetail>, ApiError> {
    Ok(Json(app.journeys.get(id, &caller.journey_owner()?).await?))
}

pub async fn answer(
    State(app): State<App>,
    caller: Caller,
    Path(id): Path<Uuid>,
    Json(req): Json<RecordAnswer>,
) -> Result<Json<Journey>, ApiError> {
    let owner = caller.journey_owner()?;
    check_text("answer", &req.answer, ANSWER_CHARS)?;
    let (journey, recorded) = app
        .journeys
        .answer(id, &owner, &req.answer, &req.step_ids)
        .await?;
    if recorded {
        app.events
            .send(&owner, JourneyEvent::AnswerRecorded(journey.clone()));
    }
    Ok(Json(journey))
}

impl From<JourneyError> for ApiError {
    fn from(err: JourneyError) -> Self {
        match err {
            JourneyError::NotFound => Self::NotFound(err.to_string()),
            JourneyError::Closed => Self::Conflict(err.to_string()),
            JourneyError::Citations => Self::BadRequest(err.to_string()),
            JourneyError::Database(cause) => Self::Internal(cause.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::IntoResponse;

    #[tokio::test]
    async fn lag_signals_resync_and_keeps_the_owner_filter() {
        let owner = Owner::Grant {
            name: "reader".into(),
            denied_schemas: vec![],
        };
        let other = Owner::Tailnet {
            login: "other".into(),
        };
        let events = JourneyEvents(broadcast::Sender::new(2));
        let mut body = Sse::new(filtered_events(events.0.subscribe(), owner.clone()))
            .into_response()
            .into_body()
            .into_data_stream();
        let journey = |owner: &Owner, question: &str| {
            JourneyEvent::JourneyStarted(Journey {
                id: Uuid::nil(),
                question: question.into(),
                started_by: owner.clone(),
                agent: None,
                started_at: time::OffsetDateTime::UNIX_EPOCH,
                finished_at: None,
                answer: None,
                step_ids: vec![],
            })
        };
        for _ in 0..3 {
            events.send(&other, journey(&other, "private"));
        }
        events.send(&owner, journey(&owner, "own"));
        assert_eq!(
            &body.next().await.unwrap().unwrap()[..],
            b"event: resync\ndata: {}\n\n"
        );
        let frame = body.next().await.unwrap().unwrap();
        let frame = std::str::from_utf8(&frame).unwrap();
        assert!(
            frame.starts_with("event: journey-started\ndata: {")
                && frame.contains(r#""question":"own""#),
            "{frame}"
        );
    }
}
