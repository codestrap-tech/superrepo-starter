use std::{collections::BTreeMap, ops::Deref, time::Duration};

use anyhow::Result;
use async_channel::Sender;
use gpui_kit::gpui::SharedString;
use mallard_protocol::journeys::{
    Journey, JourneyDetail, JourneyEvent, Owner, StartedStep, Step, StepFinished, StepOutcome,
};
use mallard_sources::lake::{Events, JOURNEY_PAGE, Lake};
use time::{UtcOffset, macros::format_description};
use tokio::sync::watch;
use uuid::Uuid;

use super::query_graph::Reads;
use crate::workbench::sql_display::pretty;

pub(crate) fn author(journey: &Journey) -> String {
    let who = match &journey.started_by {
        Owner::Tailnet { login } => Some(login),
        Owner::Grant { name, .. } => Some(name),
        Owner::Cloudflare { subject, .. } => Some(subject),
        Owner::Unknown => None,
    };
    match (&journey.agent, who) {
        (Some(agent), Some(who)) if agent != who => format!("{agent} · {who}"),
        (_, Some(who)) | (Some(who), None) => who.clone(),
        (None, None) => String::new(),
    }
}

pub(crate) fn when(journey: &Journey) -> String {
    journey
        .started_at
        .to_offset(UtcOffset::UTC)
        .format(format_description!(
            "[month repr:short] [day padding:none], [year] · [hour]:[minute] UTC"
        ))
        .expect("date and time are present")
}

pub(crate) fn summary(outcome: &StepOutcome) -> String {
    match (&outcome.error, outcome.row_count) {
        (Some(_), _) => "Failed".into(),
        (_, Some(n)) => {
            let rows = crate::workbench::tab::count_rows(n as usize);
            match outcome.ms {
                Some(ms) => format!("{rows} · {ms} ms"),
                None => rows,
            }
        }
        _ => "Running…".into(),
    }
}

pub(crate) struct ShownStep {
    pub step: Step,
    pub shown_sql: SharedString,
    pub reads: Reads,
}

impl From<Step> for ShownStep {
    fn from(step: Step) -> Self {
        Self {
            shown_sql: pretty(&step.started.sql).into(),
            reads: Reads::of(&step.started.sql),
            step,
        }
    }
}

impl Deref for ShownStep {
    type Target = Step;

    fn deref(&self) -> &Step {
        &self.step
    }
}

pub(crate) enum Update {
    List(Vec<Journey>),
    Detail(JourneyDetail),
    Journey(Journey),
    Started(StartedStep),
    Finished(StepFinished),
    Disconnected(String),
    DetailError(Uuid, String),
}

impl Update {
    pub(super) fn from_event(event: JourneyEvent) -> Option<Self> {
        match event {
            JourneyEvent::JourneyStarted(journey) | JourneyEvent::AnswerRecorded(journey) => {
                Some(Self::Journey(journey))
            }
            JourneyEvent::StepStarted(step) => Some(Self::Started(step)),
            JourneyEvent::StepFinished(step) => Some(Self::Finished(step)),
            JourneyEvent::Resync => None,
        }
    }
}

pub(crate) type Selection = watch::Sender<Option<Uuid>>;

pub(crate) fn subscribe(lake: Lake) -> (Selection, async_channel::Receiver<Update>) {
    let (selection, selected) = watch::channel(None);
    let (tx, rx) = async_channel::bounded(64);
    crate::runtime::handle().spawn(async move {
        tokio::select! {
            _ = tx.closed() => {},
            _ = listen(&lake, selected, &tx) => {},
        }
    });
    (selection, rx)
}

async fn detail(lake: &Lake, id: Option<Uuid>, tx: &Sender<Update>) -> Result<()> {
    if let Some(id) = id {
        let update = match lake.journey(id).await {
            Ok(detail) => Update::Detail(detail),
            Err(error) => Update::DetailError(id, error.to_string()),
        };
        tx.send(update).await?;
    }
    Ok(())
}

async fn refresh(
    lake: &Lake,
    selected: &mut watch::Receiver<Option<Uuid>>,
    tx: &Sender<Update>,
) -> Result<()> {
    let mut journeys = BTreeMap::new();
    let mut offset = 0;
    loop {
        let page = lake.journeys(offset).await?;
        let count = page.len();
        journeys.extend(page.into_iter().map(|j| (j.id, j)));
        if count < JOURNEY_PAGE {
            break;
        }
        offset += count;
    }
    tx.send(Update::List(journeys.into_values().collect()))
        .await?;
    let id = *selected.borrow_and_update();
    detail(lake, id, tx).await
}

async fn read_stream(
    mut events: Events,
    lake: &Lake,
    selected: &mut watch::Receiver<Option<Uuid>>,
    tx: &Sender<Update>,
) -> Result<()> {
    loop {
        tokio::select! {
            changed = selected.changed() => {
                changed?;
                let id = *selected.borrow_and_update();
                detail(lake, id, tx).await?;
            }
            event = events.next() => {
                match Update::from_event(event?) {
                    Some(update) => tx.send(update).await?,
                    None => refresh(lake, selected, tx).await?,
                }
            }
        }
    }
}

async fn listen(lake: &Lake, mut selected: watch::Receiver<Option<Uuid>>, tx: &Sender<Update>) {
    let mut delay = 1;
    let mut first = true;
    loop {
        let result = async {
            let events = lake.events().await?;
            first = false;
            refresh(lake, &mut selected, tx).await?;
            delay = 1;
            read_stream(events, lake, &mut selected, tx).await
        }
        .await;
        let Err(error) = result else { return };
        if first {
            first = false;
            let _ = refresh(lake, &mut selected, tx).await;
        }
        if tx
            .send(Update::Disconnected(error.to_string()))
            .await
            .is_err()
        {
            return;
        }
        let retry = tokio::time::sleep(Duration::from_secs(delay));
        tokio::pin!(retry);
        loop {
            tokio::select! {
                _ = &mut retry => break,
                changed = selected.changed() => {
                    if changed.is_err() { return; }
                    let id = *selected.borrow_and_update();
                    if detail(lake, id, tx).await.is_err() { return; }
                }
            }
        }
        delay = (delay * 2).min(30);
    }
}
