use gpui_kit::SharedString;
use mallard_protocol::{
    journeys::Journey,
    transforms::{Graph, TransformSummary},
};

#[derive(Clone)]
pub(crate) enum Line {
    Pending(SharedString),
    Plain(SharedString),
    Trouble(SharedString),
}

pub(crate) fn transforms(listed: Option<Result<&Graph, SharedString>>) -> Line {
    let graph = match listed {
        None => return Line::Pending("Checking transforms…".into()),
        Some(Err(_)) => return Line::Trouble("Transforms didn’t load".into()),
        Some(Ok(graph)) => graph,
    };
    let failing: Vec<&TransformSummary> = graph
        .transforms
        .iter()
        .filter(|t| crate::transforms::failing(t))
        .collect();
    match failing.as_slice() {
        [] => {}
        [one] => return Line::Trouble(format!("{} is failing", one.name).into()),
        [first, rest @ ..] => {
            return Line::Trouble(
                format!("{} and {} more are failing", first.name, rest.len()).into(),
            );
        }
    }
    match graph.transforms.iter().filter_map(|t| t.next_run_at).min() {
        Some(next) => Line::Plain(format!("Next run {}", crate::transforms::clock(next)).into()),
        None if graph.transforms.is_empty() => Line::Plain("No transforms yet".into()),
        None => Line::Plain(
            format!(
                "{}, none scheduled",
                plural(graph.transforms.len(), "transform")
            )
            .into(),
        ),
    }
}

pub(crate) fn bill(loaded: bool, journeys: &[Journey]) -> Line {
    if !loaded && journeys.is_empty() {
        return Line::Pending("Counting questions…".into());
    }
    let midnight = local_midnight();
    let today = journeys
        .iter()
        .filter(|j| j.started_at.unix_timestamp() >= midnight)
        .count();
    Line::Plain(format!("{} today", plural(today, "question")).into())
}

fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

fn local_midnight() -> i64 {
    let now = chrono::Local::now();
    now.date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|midnight| midnight.and_local_timezone(chrono::Local).earliest())
        .map_or(now.timestamp() - 86_400, |midnight| midnight.timestamp())
}
