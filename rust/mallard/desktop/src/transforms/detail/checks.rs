use gpui_kit::{
    base::TestTextExt as _,
    component::{
        button::Button,
        h_flex,
        input::{Editor, EditorState},
        tab::{Tab, TabBar},
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};
use mallard_protocol::transforms::{RunStep, Severity, Transform};

use super::{Detail, empty_scan, listing_error};
use crate::{
    app::theme::{Controls as _, Tabs as _, tokens},
    workbench::sql_display::pretty,
};

fn result(steps: &[RunStep], name: &str) -> &'static str {
    let mut passed = false;
    for step in steps
        .iter()
        .filter(|step| step.name.strip_prefix("check ") == Some(name))
    {
        if step.failed {
            return if step.severity == Some(Severity::Warn) {
                "Warning"
            } else {
                "Failed"
            };
        }
        passed = true;
    }
    if passed { "Passed" } else { "No result" }
}

impl Detail {
    fn toggle_check(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Ok(transform)) = &self.transform else {
            return;
        };
        if self.check_sql.as_ref().is_some_and(|(open, _)| *open == ix) {
            self.check_sql = None;
        } else {
            let sql = pretty(&transform.checks[ix].sql);
            let editor = cx.new(|cx| {
                let mut state = EditorState::new(window, cx)
                    .language("sql")
                    .line_number(false)
                    .soft_wrap(true)
                    .default_value(sql);
                state.set_readonly(true, cx);
                state
            });
            self.check_sql = Some((ix, editor));
        }
        cx.notify();
    }

    pub(super) fn render_checks(&self, transform: &Transform, cx: &Context<Self>) -> AnyElement {
        let theme = tokens(cx);
        if transform.checks.is_empty() {
            return div()
                .text_sm()
                .text_color(theme.text_muted())
                .child("No checks configured.")
                .into_any_element();
        }
        let editable = self.can_edit && !self.editing && !self.saving;
        let run = self.result_run();
        let steps = run.and_then(|r| self.steps.get(&r.id));
        let message = match (run, steps) {
            _ if !self.can_run => "Run access is required to see check results.".to_owned(),
            (Some(r), _) if r.version != transform.summary.version => {
                "No results for this version.".to_owned()
            }
            (Some(_), Some(Err(why))) => format!("Couldn’t load check results. {why}"),
            (Some(_), None) => "Loading check results…".to_owned(),
            (Some(r), _) if r.error.as_deref().is_some_and(listing_error) => {
                "The source listing failed before any checks ran.".to_owned()
            }
            (Some(r), _) if empty_scan(r) => "No new files to check.".to_owned(),
            (Some(r), _) => format!(
                "Results from {}",
                crate::transforms::clock::clock(r.started_at.unwrap_or(r.queued_at))
            ),
            (None, _) if self.has_issue() => self.issue_message(&[]),
            _ => "No runs yet.".to_owned(),
        };
        let steps = steps
            .and_then(|s| s.as_ref().ok())
            .filter(|_| run.is_some_and(|r| r.version == transform.summary.version));
        let rows = transform.checks.iter().enumerate().map(|(ix, check)| {
            let this = cx.entity().downgrade();
            let name = check.name.clone();
            let editor = self.check_sql.as_ref().filter(|(open, _)| *open == ix);
            let outcome = steps.map(|s| result(s, &name));
            v_flex()
                .id(("transform-check", ix))
                .test_support()
                .border_t_1()
                .border_color(theme.border())
                .py_4()
                .gap_2()
                .child(
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .font_family(theme.mono_font())
                                .child(name.clone())
                                .test_text(name.clone()),
                        )
                        .when_some(outcome, |row, status| {
                            row.child(
                                div()
                                    .text_sm()
                                    .text_color(match status {
                                        "Failed" => theme.danger(),
                                        "Warning" => theme.warning(),
                                        "Passed" => theme.success(),
                                        _ => theme.text_muted(),
                                    })
                                    .child(status)
                                    .test_text(status),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .justify_between()
                        .child(
                            TabBar::new(("check-severity", ix))
                                .view_tabs(cx)
                                .selected_index(match check.severity {
                                    Severity::Error => 0,
                                    Severity::Warn => 1,
                                })
                                .on_click(move |chosen, _, cx| {
                                    let severity = if *chosen == 0 {
                                        Severity::Error
                                    } else {
                                        Severity::Warn
                                    };
                                    _ = this.update(cx, |this, cx| {
                                        this.set_severity(name.clone(), severity, cx)
                                    });
                                })
                                .child(Tab::new().label("Error").disabled(!editable))
                                .child(Tab::new().label("Warn").disabled(!editable)),
                        )
                        .child(
                            Button::new(("check-sql", ix))
                                .link_button()
                                .label(if editor.is_some() {
                                    "Hide SQL"
                                } else {
                                    "View SQL"
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.toggle_check(ix, window, cx)
                                })),
                        ),
                )
                .when_some(editor, |el, (_, editor)| {
                    let lines = editor.read(cx).value().lines().count();
                    el.child(
                        div()
                            .id("check-editor")
                            .test_support()
                            .rounded(theme.radius())
                            .bg(theme.panel())
                            .child(
                                Editor::new(editor)
                                    .h(px((lines as f32 * 20. + 32.).clamp(104., 360.)))
                                    .appearance(false)
                                    .bordered(false)
                                    .readonly(true),
                            ),
                    )
                })
        });
        v_flex()
            .text_sm()
            .line_height(px(20.))
            .gap_1()
            .child("A check passes when it returns zero rows. Error stops the batch. Warn lets it continue.")
            .child(div().text_color(theme.text_muted()).mb_2().child(message))
            .children(rows)
            .into_any_element()
    }
}
