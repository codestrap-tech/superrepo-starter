use gpui_kit::{
    base::TestTextExt as _,
    component::{Icon, IconName, Sizable as _, button::Button, h_flex, v_flex},
    prelude::FluentBuilder as _,
    *,
};
use mallard_protocol::transforms::{Run, RunState, Trigger};

use super::Detail;
use crate::{
    app::theme::{Controls as _, tokens},
    transforms::clock::{and_list, clock, running_for, took},
};

fn trigger(run: &Run) -> String {
    let by = run
        .requested_by
        .rsplit(':')
        .next()
        .unwrap_or(&run.requested_by);
    match run.trigger {
        Trigger::Schedule => "Scheduled".into(),
        Trigger::Upstream => {
            let names: Vec<String> = run
                .upstream
                .iter()
                .map(|id| id.rsplit(['/', '.']).next().unwrap_or(id).to_owned())
                .collect();
            format!("After {}", and_list(&names))
        }
        Trigger::Manual => format!("Run now by {by}"),
        Trigger::Edit => format!("Edited by {by}"),
    }
}

fn state(run: &Run) -> &'static str {
    match run.state {
        RunState::Queued => "Queued",
        RunState::Running => "Running",
        RunState::Succeeded if run.warning => "Warning",
        RunState::Succeeded if run.files_loaded == Some(0) => "No files",
        RunState::Succeeded => "Succeeded",
        RunState::Failed => "Failed",
        RunState::Skipped => "Skipped",
    }
}

impl Detail {
    pub(super) fn render_runs(&self, cx: &Context<Self>) -> AnyElement {
        let theme = tokens(cx);
        if !self.can_run {
            let why = "This identity can’t see runs. Ask an admin for run access.";
            return div()
                .id("runs-hidden")
                .test_support()
                .text_sm()
                .text_color(theme.text_muted())
                .child(why)
                .test_text(why)
                .into_any_element();
        }
        let runs = match &self.runs {
            None => {
                return div()
                    .text_sm()
                    .text_color(theme.text_faint())
                    .child("Loading runs…")
                    .into_any_element();
            }
            Some(Err(why)) => {
                return crate::app::feedback::problem("runs-error", why.clone(), cx)
                    .into_any_element();
            }
            Some(Ok(runs)) if runs.is_empty() => {
                return div()
                    .text_sm()
                    .text_color(theme.text_muted())
                    .child("No runs yet.")
                    .into_any_element();
            }
            Some(Ok(runs)) => runs,
        };
        let rows = runs.iter().enumerate().map(|(ix, run)| {
            let id = run.id;
            let open = self.expanded == Some(id);
            let color = match run.state {
                RunState::Failed => theme.danger(),
                RunState::Succeeded if run.warning => theme.warning(),
                _ => theme.text_muted(),
            };
            let length = match run.state {
                RunState::Running => Some(running_for(run)),
                _ => took(run),
            };
            v_flex()
                .border_b_1()
                .border_color(theme.border())
                .child(
                    h_flex()
                        .id(("transform-run", ix))
                        .test_support()
                        .gap_2()
                        .py_2()
                        .text_sm()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_run(id, cx)))
                        .child(
                            Icon::new(if open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .xsmall()
                            .text_color(theme.text_muted()),
                        )
                        .child(
                            div()
                                .w(px(88.))
                                .flex_none()
                                .child(clock(run.started_at.unwrap_or(run.queued_at))),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(trigger(run)))
                        .child(
                            div()
                                .w(px(48.))
                                .flex_none()
                                .text_right()
                                .text_color(theme.text_muted())
                                .children(length),
                        )
                        .child(
                            div()
                                .w(px(78.))
                                .flex_none()
                                .text_right()
                                .text_color(color)
                                .child(state(run)),
                        ),
                )
                .when_some(run.error.clone().filter(|_| open), |el, error| {
                    el.child(
                        div()
                            .pb_2()
                            .text_xs()
                            .text_color(theme.danger())
                            .child(error),
                    )
                })
                .when(open, |el| el.child(self.render_steps(id, cx)))
        });
        v_flex()
            .id("transform-runs")
            .test_support()
            .children(rows)
            .when(self.older.is_some(), |el| {
                el.child(
                    h_flex().pt_3().child(
                        Button::new("older-runs")
                            .secondary_button()
                            .label("Show older runs")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let cursor = this.older.take();
                                this.load_runs(cursor, cx);
                            })),
                    ),
                )
            })
            .into_any_element()
    }

    fn render_steps(&self, run: uuid::Uuid, cx: &Context<Self>) -> AnyElement {
        let theme = tokens(cx);
        let steps = match self.steps.get(&run) {
            None => {
                return div()
                    .pb_2()
                    .text_xs()
                    .text_color(theme.text_faint())
                    .child("Loading steps…")
                    .into_any_element();
            }
            Some(Err(why)) => {
                return div()
                    .pb_2()
                    .text_xs()
                    .text_color(theme.danger())
                    .child(why.clone())
                    .into_any_element();
            }
            Some(Ok(steps)) if steps.is_empty() => {
                return div()
                    .pb_2()
                    .text_xs()
                    .text_color(theme.text_muted())
                    .child("No steps recorded.")
                    .into_any_element();
            }
            Some(Ok(steps)) => steps,
        };
        v_flex()
            .pb_2()
            .gap_1()
            .text_xs()
            .children(steps.iter().map(|step| {
                let mut facts = vec![format!("{} ms", step.ms)];
                facts.extend(step.rows.map(|n| format!("{n} rows")));
                facts.extend(step.files.map(|n| format!("{n} files")));
                v_flex()
                    .pl_3()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(theme.mono_font())
                                    .when(step.failed, |el| el.text_color(theme.danger()))
                                    .child(step.name.clone()),
                            )
                            .child(
                                div()
                                    .text_color(theme.text_muted())
                                    .child(facts.join(" · ")),
                            ),
                    )
                    .when_some(step.error.clone(), |el, error| {
                        el.child(div().text_color(theme.danger()).child(error))
                    })
            }))
            .into_any_element()
    }
}
