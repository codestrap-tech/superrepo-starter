use gpui_kit::{App, Hsla};
use mallard_protocol::transforms::{Graph, RunState, TransformSummary};

use super::{
    clock::{clock, running_for},
    graph::id,
};
use crate::app::theme::tokens;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum State {
    Running,
    Queued,
    Failing,
    Blocked,
    Warning,
    Ok,
}

pub(crate) fn state(summary: &TransformSummary) -> State {
    match summary.active_run.as_ref().map(|run| run.state) {
        Some(RunState::Running) => State::Running,
        _ if failing(summary) => State::Failing,
        Some(RunState::Queued) => State::Queued,
        _ if !summary.blocked_by.is_empty() => State::Blocked,
        _ if summary.warning => State::Warning,
        _ => State::Ok,
    }
}

pub(crate) fn failing(summary: &TransformSummary) -> bool {
    summary.consecutive_failures > 0
}

pub(crate) fn label(state: State, summary: &TransformSummary) -> Option<String> {
    Some(match state {
        State::Running => format!("Running {}", running_for(summary.active_run.as_ref()?)),
        State::Queued => "Queued".into(),
        State::Failing => "Failing".into(),
        State::Blocked => "Blocked".into(),
        State::Warning => "Warning".into(),
        State::Ok => return None,
    })
}

pub(crate) struct Colors {
    pub fill: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub solid: Hsla,
}

pub(crate) fn colors(state: Option<State>, cx: &App) -> Colors {
    let theme = tokens(cx);
    let surface = theme.surface();
    let tint = |color: Hsla, amount: f32| mix(surface, color, amount);
    match state {
        Some(State::Failing) => Colors {
            fill: tint(theme.danger(), 0.07),
            border: mix(theme.border(), theme.danger(), 0.7),
            text: theme.danger(),
            solid: tint(theme.danger(), 0.35),
        },
        Some(State::Running) => Colors {
            fill: tint(theme.accent(), 0.09),
            border: mix(theme.border(), theme.accent(), 0.55),
            text: theme.text_muted(),
            solid: tint(theme.accent(), 0.35),
        },
        Some(State::Warning) => Colors {
            fill: tint(theme.warning(), 0.08),
            border: mix(theme.border(), theme.warning(), 0.6),
            text: theme.warning(),
            solid: tint(theme.warning(), 0.35),
        },
        Some(State::Blocked) | None => Colors {
            fill: surface,
            border: theme.border(),
            text: theme.text_muted(),
            solid: theme.panel(),
        },
        Some(State::Queued | State::Ok) => Colors {
            fill: surface,
            border: theme.border(),
            text: theme.text_muted(),
            solid: theme.raised(),
        },
    }
}

fn mix(base: Hsla, over: Hsla, amount: f32) -> Hsla {
    let (a, b) = (base.to_rgb(), over.to_rgb());
    let blend = |x: f32, y: f32| x + (y - x) * amount;
    gpui_kit::Rgba {
        r: blend(a.r, b.r),
        g: blend(a.g, b.g),
        b: blend(a.b, b.b),
        a: 1.,
    }
    .into()
}

pub(crate) struct ProjectLine {
    pub trouble: Option<String>,
    pub rest: String,
}

pub(crate) fn project_line(graph: &Graph, project: &str) -> ProjectLine {
    let members: Vec<&TransformSummary> = graph
        .transforms
        .iter()
        .filter(|t| t.project == project)
        .collect();
    let failures: Vec<_> = members.iter().filter(|t| failing(t)).copied().collect();
    if !failures.is_empty() {
        let trouble = match failures.as_slice() {
            [one] => format!("{} is failing", one.name),
            [a, b] => format!("{} and {} are failing", a.name, b.name),
            _ => format!("{} transforms are failing", failures.len()),
        };
        let waiting: Vec<_> = members
            .iter()
            .filter(|t| failures.iter().any(|f| t.blocked_by.contains(&id(f))))
            .map(|t| t.name.clone())
            .collect();
        let rest = match waiting.as_slice() {
            [] => String::new(),
            [one] => format!(", so {one} is blocked"),
            _ => format!(", so {} are blocked", waiting.len()),
        };
        return ProjectLine {
            trouble: Some(trouble),
            rest,
        };
    }
    let rest = if let Some(running) = members.iter().find(|t| state(t) == State::Running) {
        format!("{} is running", running.name)
    } else if let Some(warned) = members.iter().find(|t| t.warning) {
        format!("{} committed with a warning", warned.name)
    } else {
        match members.iter().filter_map(|t| t.next_run_at).min() {
            Some(next) => format!("On schedule, next run {}", clock(next)),
            None if members
                .iter()
                .all(|t| t.schedule == mallard_protocol::transforms::Schedule::Manual) =>
            {
                "Manual".into()
            }
            None => "On schedule".into(),
        }
    };
    let outputs = members
        .iter()
        .flat_map(|t| &t.outputs)
        .collect::<std::collections::HashSet<_>>();
    let local_only = !outputs.is_empty()
        && !graph
            .copies
            .iter()
            .flat_map(|copy| &copy.tables)
            .any(|table| outputs.contains(table));
    ProjectLine {
        trouble: None,
        rest: if local_only {
            let noun = if outputs.len() == 1 {
                "table"
            } else {
                "tables"
            };
            format!(
                "{rest} · {} DuckLake {noun} · No external copies",
                outputs.len()
            )
        } else {
            rest
        },
    }
}
