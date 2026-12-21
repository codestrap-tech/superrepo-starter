use chrono::{DateTime, Local, TimeZone as _};
use mallard_protocol::transforms::Run;
use time::OffsetDateTime;

pub(crate) fn local(at: OffsetDateTime) -> DateTime<Local> {
    Local
        .timestamp_opt(at.unix_timestamp(), 0)
        .single()
        .unwrap_or_default()
}

pub(crate) fn clock(at: OffsetDateTime) -> String {
    let shown = local(at);
    if shown.date_naive() == Local::now().date_naive() {
        shown.format("%H:%M").to_string()
    } else {
        shown.format("%b %-d %H:%M").to_string()
    }
}

pub(crate) fn ago(at: OffsetDateTime) -> String {
    match (OffsetDateTime::now_utc() - at).whole_seconds().max(0) {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 86_400 => format!("{} h ago", s / 3600),
        s => format!("{} d ago", s / 86_400),
    }
}

pub(crate) fn age(at: OffsetDateTime) -> String {
    match (OffsetDateTime::now_utc() - at).whole_seconds().max(0) {
        s if s < 3600 => format!("{} min", s / 60),
        s if s < 86_400 => format!("{} h", s / 3600),
        s => format!("{} d", s / 86_400),
    }
}

pub(crate) fn elapsed(seconds: i64) -> String {
    let s = seconds.max(0);
    if s < 3600 {
        format!("{}:{:02}", s / 60, s % 60)
    } else {
        format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    }
}

pub(crate) fn running_for(run: &Run) -> String {
    let started = run.started_at.unwrap_or(run.queued_at);
    elapsed((OffsetDateTime::now_utc() - started).whole_seconds())
}

pub(crate) fn took(run: &Run) -> Option<String> {
    let seconds = (run.finished_at? - run.started_at?).whole_seconds().max(0);
    Some(match seconds {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min {} s", s / 60, s % 60),
        s => format!("{} h {} min", s / 3600, s % 3600 / 60),
    })
}

pub(crate) fn and_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}
