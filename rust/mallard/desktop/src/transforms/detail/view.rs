use gpui_kit::{
    base::TestTextExt as _,
    component::{
        Disableable as _, IconName,
        button::Button,
        h_flex,
        tab::{Tab, TabBar},
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};
use mallard_protocol::transforms::RunState;

use super::{Detail, DetailEvent, Tab as Shown};
use crate::{
    app::theme::{Controls as _, Tabs as _, tokens},
    transforms::{
        clock::{ago, running_for},
        status::{self, State},
        storage::product,
    },
};

impl Detail {
    fn render_header(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = tokens(cx);
        let subtitle = match (status::state(&self.summary), &self.summary.last_run) {
            (State::Ok, Some(run)) if run.state == RunState::Skipped => Some(format!(
                "Skipped {}",
                ago(run.finished_at.unwrap_or(run.queued_at))
            )),
            (State::Ok, Some(run)) if run.files_loaded == Some(0) => Some(format!(
                "No new files · {}",
                ago(run.finished_at.unwrap_or(run.queued_at))
            )),
            (State::Ok, Some(run)) => Some(format!(
                "Succeeded {}",
                ago(run.finished_at.unwrap_or(run.queued_at))
            )),
            (State::Ok, None) if self.can_run => Some("Never run".to_owned()),
            _ => self
                .summary
                .last_success_at
                .map(|at| format!("Last success {}", ago(at))),
        };
        h_flex()
            .items_start()
            .justify_between()
            .gap_2()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.summary.name.clone()),
                    )
                    .children(
                        subtitle.map(|s| div().text_sm().text_color(theme.text_muted()).child(s)),
                    ),
            )
            .child(self.render_run_now(cx))
            .child(
                Button::new("close-transform")
                    .inline_button()
                    .icon(IconName::Close)
                    .accessibility_label("Close (Esc)")
                    .tooltip("Close (Esc)")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DetailEvent::Close))),
            )
    }

    fn render_tables(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = tokens(cx);
        let row = |label: &'static str, value: AnyElement| {
            h_flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .w(px(94.))
                        .whitespace_nowrap()
                        .text_color(theme.text_muted())
                        .child(label)
                        .test_text(label),
                )
                .child(div().flex_1().min_w_0().child(value))
        };
        let text = |value: String| div().child(value.clone()).test_text(value);
        let storage = |logo: AnyElement, value: String| {
            h_flex()
                .items_start()
                .gap_1p5()
                .child(div().pt(px(1.)).child(logo))
                .child(div().flex_1().min_w_0().child(text(value)))
        };
        let output = match &self.output {
            Some(table) => format!("lake.{table}"),
            None => format!("lake.{}", self.summary.lake_schema),
        };
        v_flex()
            .gap_3()
            .text_sm()
            .line_height(px(19.))
            .child(row(
                "DuckLake",
                text(output)
                    .font_family(theme.mono_font())
                    .into_any_element(),
            ))
            .child(row(
                "Copies to",
                if self.copies.is_empty() {
                    text("No external copy configured".into())
                        .text_color(theme.text_muted())
                        .into_any_element()
                } else {
                    v_flex()
                        .gap_2()
                        .children(self.copies.iter().map(|(kind, count)| {
                            let product = product(kind, px(17.));
                            let location =
                                match self.output.as_deref().and_then(|t| t.split_once('.')) {
                                    Some((_, name)) => format!("{}.{name}", product.location),
                                    None => format!(
                                        "{} · {count} of {} tables",
                                        product.location,
                                        self.summary.outputs.len()
                                    ),
                                };
                            storage(
                                product.logo,
                                format!(
                                    "{} · {location}\n{}",
                                    product.name,
                                    product.format.unwrap_or_default()
                                ),
                            )
                        }))
                        .into_any_element()
                },
            ))
            .children(self.summary.source.as_ref().map(|source| {
                let product = product(&source.kind.into(), px(17.));
                let config = source;
                let value = format!(
                    "{} · {}\n{}\n{}-day lookback",
                    product.name,
                    config.bucket,
                    config.prefixes.join(", "),
                    config.lookback_days
                );
                row("Source", storage(product.logo, value).into_any_element())
            }))
            .when(!self.summary.reads.is_empty(), |el| {
                el.child(row(
                    "Reads",
                    text(self.summary.reads.join("\n")).into_any_element(),
                ))
            })
    }

    fn render_run_now(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let active = self.summary.active_run.as_ref();
        let (label, busy) = match active.map(|run| run.state) {
            Some(RunState::Running) => (
                format!("Running {}", running_for(active.expect("an active run"))),
                true,
            ),
            Some(_) => ("Queued".to_owned(), true),
            None if self.starting => ("Starting…".to_owned(), true),
            None => ("Run now".to_owned(), false),
        };
        let mut button = Button::new("run-transform")
            .primary_button()
            .label(label)
            .disabled(busy || !self.can_run || self.saving)
            .on_click(cx.listener(|this, _, _, cx| this.run_now(cx)));
        if !busy {
            button = button.icon(IconName::Play);
        }
        if !self.can_run {
            button = button.tooltip("This identity can’t run transforms.");
        }
        h_flex().child(button)
    }
}

impl Render for Detail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = tokens(cx);
        let this = cx.entity().downgrade();
        let tabs = TabBar::new("transform-tabs")
            .view_tabs(cx)
            .selected_index(self.tab as usize)
            .on_click(move |ix, _, cx| {
                _ = this.update(cx, |this, cx| {
                    this.switch(
                        [Shown::Overview, Shown::Sql, Shown::Checks, Shown::Runs][*ix],
                        cx,
                    )
                });
            })
            .child(Tab::new().label("Overview"))
            .child(Tab::new().label(if self.editing { "SQL •" } else { "SQL" }))
            .child(Tab::new().label("Checks"))
            .child(Tab::new().label("Runs"));
        let body = match (self.tab, &self.transform) {
            (Shown::Overview, _) => v_flex()
                .gap_5()
                .children(self.render_note(cx))
                .child(self.render_tables(cx))
                .child(
                    div()
                        .pt_4()
                        .border_t_1()
                        .border_color(theme.border())
                        .child(self.render_schedule(cx)),
                )
                .into_any_element(),
            (Shown::Runs, _) => self.render_runs(cx),
            (Shown::Sql, Some(Ok(_))) => self.render_sql(cx).into_any_element(),
            (Shown::Checks, Some(Ok(transform))) => self.render_checks(transform, cx),
            (_, Some(Err(why))) => {
                crate::app::feedback::problem("transform-error", why.clone(), cx).into_any_element()
            }
            (_, None) => div()
                .text_sm()
                .text_color(theme.text_faint())
                .child("Loading…")
                .into_any_element(),
        };
        v_flex()
            .id("transform-detail")
            .test_support()
            .key_context("TransformDetail")
            .size_full()
            .child(
                v_flex()
                    .flex_none()
                    .px_5()
                    .pt_5()
                    .pb_4()
                    .gap_4()
                    .border_b_1()
                    .border_color(theme.border())
                    .child(self.render_header(cx))
                    .child(h_flex().child(tabs)),
            )
            .child(
                v_flex()
                    .id("transform-body")
                    .flex_1()
                    .min_h_0()
                    .track_scroll(&self.scroll)
                    .overflow_y_scroll()
                    .px_5()
                    .pt_4()
                    .pb_6()
                    .gap_4()
                    .children(
                        self.problem
                            .clone()
                            .map(|why| crate::app::feedback::problem("transform-problem", why, cx)),
                    )
                    .child(body),
            )
    }
}
