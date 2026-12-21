use gpui_kit::{
    base::TestTextExt as _,
    component::{button::Button, h_flex, v_flex},
    prelude::FluentBuilder as _,
    *,
};
use mallard_protocol::transforms::Severity;

use super::{Detail, Tab, empty_scan, listing_error};
use crate::{
    app::theme::{Controls as _, tokens},
    transforms::{
        clock::{age, and_list, clock},
        status::{self, State},
    },
};

fn reason(error: &str) -> String {
    if listing_error(error) {
        if error.contains("timed out") {
            return "The connection timed out while listing source files. No checks ran.".into();
        }
        return "Mallard couldn’t list the source files. Check the bucket and list permissions."
            .into();
    }
    let first = error.lines().next().unwrap_or(error);
    if first.chars().count() > 180 {
        format!("{}…", first.chars().take(177).collect::<String>())
    } else {
        first.to_owned()
    }
}

impl Detail {
    pub(super) fn issue_message(&self, checks: &[String]) -> String {
        if !self.can_run {
            return "Ask an admin for run access to see the cause.".into();
        }
        let run = match (&self.issue, &self.runs) {
            (Some(Err(why)), _) | (None, Some(Err(why))) => return why.to_string(),
            (None, _) => return "Finding the original run…".into(),
            (Some(Ok(run)), _) => run,
        };
        if !checks.is_empty() {
            let subject = match checks {
                [name] => format!("The {name} check"),
                _ => format!("The {} checks", and_list(checks)),
            };
            return format!("{subject} returned rows. A passing check returns none.");
        }
        if let Some(error) = &run.error {
            return reason(error);
        }
        match self.steps.get(&run.id) {
            None => "Loading run details…".into(),
            Some(Err(why)) => why.to_string(),
            _ => "No further details were recorded.".into(),
        }
    }

    fn impact(&self, failed_check: bool) -> String {
        let mut impact = Vec::new();
        let run = self.result_run();
        if failed_check {
            impact.push("The failing batch was rolled back.".to_owned());
        }
        if run.is_some_and(|r| r.files_loaded.unwrap_or(0) > 0 || r.snapshot_id.is_some()) {
            impact.push("Earlier batches were saved.".to_owned());
        } else if run.is_some_and(|r| r.error.as_deref().is_some_and(listing_error)) {
            impact.push("No files were loaded.".to_owned());
        }
        if self.summary.last_run.as_ref().is_some_and(empty_scan) {
            impact.push("The latest scan found no new files. The next successful load will clear this failure.".to_owned());
        }
        if !self.copies.is_empty() {
            impact.push("External copies are paused.".to_owned());
        }
        if !self.waiting.is_empty() {
            let verb = if self.waiting.len() == 1 { "is" } else { "are" };
            impact.push(format!("{} {verb} blocked.", and_list(&self.waiting)));
        }
        impact.join(" ")
    }

    pub(super) fn render_note(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = tokens(cx);
        let summary = &self.summary;
        let note = |bad: bool| {
            v_flex()
                .id("transform-note")
                .test_support()
                .gap_1()
                .px_3p5()
                .py_3()
                .rounded(px(10.))
                .text_sm()
                .line_height(px(20.))
                .bg(if bad {
                    theme.danger_surface()
                } else {
                    theme.panel()
                })
        };
        let failing = status::failing(summary);
        if failing || (summary.warning && summary.blocked_by.is_empty()) {
            let run = self.result_run();
            let mut lead = match summary.consecutive_failures {
                0 => "Committed with a warning".to_owned(),
                1 => "Run failed".to_owned(),
                n => format!("{n} failed runs"),
            };
            if let Some(run) = run {
                lead.push_str(&format!(
                    " · {}",
                    clock(run.finished_at.unwrap_or(run.queued_at))
                ));
            }
            let severity = if failing {
                Severity::Error
            } else {
                Severity::Warn
            };
            let checks: Vec<_> = run
                .and_then(|r| self.steps.get(&r.id))
                .and_then(|s| s.as_ref().ok())
                .into_iter()
                .flatten()
                .filter(|step| step.failed && step.severity == Some(severity))
                .filter_map(|step| step.name.strip_prefix("check ").map(str::to_owned))
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            let message = self.issue_message(&checks);
            let impact = failing
                .then(|| self.impact(!checks.is_empty()))
                .filter(|text| !text.is_empty());
            let details = run
                .and_then(|r| r.error.as_ref())
                .filter(|e| **e != message);
            return Some(
                note(failing)
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if failing {
                                theme.danger()
                            } else {
                                theme.warning()
                            })
                            .child(lead),
                    )
                    .child(div().child(message.clone()).test_text(message))
                    .when_some(impact, |el, text| {
                        el.child(div().child(text.clone()).test_text(text))
                    })
                    .when(!checks.is_empty() || details.is_some(), |el| {
                        el.child(
                            h_flex()
                                .gap_3()
                                .when(!checks.is_empty(), |row| {
                                    row.child(
                                        Button::new("inspect-checks")
                                            .link_button()
                                            .label("View checks")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.switch(Tab::Checks, cx)
                                            })),
                                    )
                                })
                                .when(details.is_some(), |row| {
                                    row.child(
                                        Button::new("toggle-error")
                                            .link_button()
                                            .label(if self.show_error {
                                                "Hide error"
                                            } else {
                                                "Full error"
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.show_error = !this.show_error;
                                                cx.notify();
                                            })),
                                    )
                                }),
                        )
                    })
                    .when_some(details.filter(|_| self.show_error), |el, error| {
                        el.child(
                            div()
                                .text_xs()
                                .font_family(theme.mono_font())
                                .child(error.clone())
                                .test_text(error.clone()),
                        )
                    })
                    .into_any_element(),
            );
        }
        if status::state(summary) == State::Blocked {
            let stale = match (&self.output, summary.last_success_at) {
                (Some(table), Some(at)) => format!("{table} is {} old.", age(at)),
                (Some(table), None) => format!("{table} hasn’t been written yet."),
                (None, Some(at)) => {
                    format!("All {} tables are {} old.", summary.outputs.len(), age(at))
                }
                (None, None) => "No output tables have been written yet.".into(),
            };
            let names: Vec<String> = summary
                .blocked_by
                .iter()
                .map(|id| id.rsplit('/').next().unwrap_or(id).to_owned())
                .collect();
            return Some(
                note(false)
                    .child(div().child(format!("{} failed. {stale}", and_list(&names))))
                    .child(
                        h_flex().gap_3().children(
                            summary.blocked_by.iter().zip(names).enumerate().map(
                                |(ix, (id, name))| {
                                    let id = id.clone();
                                    Button::new(("blocked-by", ix))
                                        .link_button()
                                        .label(format!("Show {name}"))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.emit(super::DetailEvent::Select(id.clone()))
                                        }))
                                },
                            ),
                        ),
                    )
                    .into_any_element(),
            );
        }
        None
    }
}
