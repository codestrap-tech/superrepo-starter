use std::time::Duration;

use gpui_kit::*;
use mallard_sources::Location;

use super::status::Line;

const PATIENCE: Duration = Duration::from_secs(6);

pub(crate) enum Connections {
    Checking,
    Checked(Vec<(Location, bool)>),
}

pub(crate) fn check(sources: Vec<Location>, cx: &App) -> Task<Vec<(Location, bool)>> {
    cx.background_spawn(crate::runtime::enter(async move {
        let checks: Vec<_> = sources
            .into_iter()
            .map(|location| {
                tokio::spawn(async move {
                    let answered = match crate::sources::open(&location) {
                        Ok(source) => tokio::time::timeout(PATIENCE, source.check())
                            .await
                            .is_ok_and(|checked| checked.is_ok()),
                        Err(_) => false,
                    };
                    (location, answered)
                })
            })
            .collect();
        let mut checked = vec![];
        for check in checks {
            if let Ok(result) = check.await {
                checked.push(result);
            }
        }
        checked
    }))
}

impl Connections {
    pub(crate) fn line(&self) -> Line {
        let Connections::Checked(checked) = self else {
            return Line::Pending("Checking connections…".into());
        };
        let silent: Vec<&Location> = checked
            .iter()
            .filter(|(_, answered)| !answered)
            .map(|(location, _)| location)
            .collect();
        match silent.as_slice() {
            [] => {}
            [one] => return Line::Trouble(format!("{} isn’t answering", one.name()).into()),
            many => {
                return Line::Trouble(format!("{} sources aren’t answering", many.len()).into());
            }
        }
        let count = |kind: fn(&Location) -> bool| checked.iter().filter(|(l, _)| kind(l)).count();
        let servers = count(|l| matches!(l, Location::Lake(_)));
        let foundry = count(|l| matches!(l, Location::Foundry(_)));
        let files = count(|l| matches!(l, Location::DuckDbFile(_)));
        let parts: Vec<String> = [
            plural(servers, "server", "servers"),
            (foundry > 0).then(|| "Foundry".to_owned()),
            plural(files, "file", "files"),
        ]
        .into_iter()
        .flatten()
        .collect();
        Line::Plain(parts.join(" · ").into())
    }
}

fn plural(n: usize, one: &str, many: &str) -> Option<String> {
    match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    }
}
