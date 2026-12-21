use gpui_kit::{
    base::Button as Plain,
    component::{Icon, IconName, Sizable as _, h_flex, v_flex},
    prelude::FluentBuilder as _,
    *,
};
use mallard_protocol::activity::Call;

use super::{ServerActivity, chart, grouped, local, page_column, who};
use crate::app::theme::tokens;

impl ServerActivity {
    pub(super) fn render_integrations(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = tokens(cx);
        let Some(activity) = self.activity() else {
            let text = match self.failure() {
                Some(failure) => {
                    format!("Mallard couldn’t load who has been calling this server. {failure}")
                }
                None => "Loading callers…".to_owned(),
            };
            return page_column()
                .child(div().text_sm().text_color(theme.text_muted()).child(text))
                .into_any_element();
        };
        let calls: u64 = activity.callers.iter().map(|c| c.calls as u64).sum();
        let top = activity.callers.first().map_or(1, |c| c.calls.max(1)) as f32;
        let rows = activity.callers.iter().enumerate().map(|(ix, caller)| {
            let id = caller.caller.clone();
            let here = self.chosen.as_deref() == Some(id.as_str());
            Plain::new(("integration-caller", ix))
                .accessibility_label(format!(
                    "{}, {} calls",
                    who::name(&caller.caller),
                    caller.calls
                ))
                .w_full()
                .flex()
                .items_center()
                .gap_4()
                .px_2p5()
                .py_2()
                .rounded(px(8.))
                .when(here, |el| el.bg(theme.panel()))
                .hover(|style| style.bg(theme.panel()))
                .on_click(cx.listener(move |this, _, _, cx| this.choose(Some(id.clone()), cx)))
                .child(
                    h_flex()
                        .w(px(240.))
                        .flex_none()
                        .gap_2()
                        .overflow_hidden()
                        .child(
                            div()
                                .truncate()
                                .text_sm()
                                .text_color(theme.text())
                                .child(who::name(&caller.caller).to_owned()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(theme.text_muted())
                                .child(who::kind(&caller.caller)),
                        ),
                )
                .child(div().flex_1().child(chart::meter(
                    caller.calls as f32 / top,
                    theme.accent(),
                    theme.panel(),
                )))
                .child(
                    div()
                        .w(px(56.))
                        .flex_none()
                        .text_right()
                        .text_sm()
                        .text_color(theme.text())
                        .child(grouped(caller.calls as u64)),
                )
                .child(
                    Icon::new(IconName::ChevronRight)
                        .small()
                        .text_color(theme.text_faint()),
                )
        });
        let callers = activity.callers.len();
        page_column()
            .id("integrations")
            .overflow_y_scroll()
            .size_full()
            .child(
                div()
                    .text_size(px(32.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.text())
                    .child(match callers {
                        1 => "1 caller in the last day".to_owned(),
                        n => format!("{n} callers in the last day"),
                    }),
            )
            .child(
                div()
                    .mt_1()
                    .text_size(px(15.))
                    .text_color(theme.text_muted())
                    .child(match calls {
                        1 => "1 call".to_owned(),
                        n => format!("{} calls", grouped(n)),
                    }),
            )
            .when(callers > 0, |el| {
                el.child(heading("Calls by caller", cx).mt_12())
                    .child(v_flex().mx(px(-10.)).children(rows))
                    .child(heading("Recent calls", cx).mt_12())
                    .children(activity.recent.iter().map(|call| call_row(call, true, cx)))
            })
            .into_any_element()
    }
}

pub(super) fn heading(text: &'static str, cx: &App) -> Div {
    div()
        .mb_3()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(tokens(cx).text_muted())
        .child(text)
}

pub(super) fn call_row(call: &Call, with_caller: bool, cx: &App) -> impl IntoElement + use<> {
    let theme = tokens(cx);
    let text = call
        .sql
        .clone()
        .or_else(|| call.label.clone())
        .unwrap_or_else(|| "Unlabelled read".to_owned());
    let facts = format!(
        "{} rows · {} ms{}",
        grouped(call.rows.max(0) as u64),
        grouped(call.ms.max(0) as u64),
        if call.cached { " · cached" } else { "" }
    );
    v_flex()
        .py_2p5()
        .gap_1()
        .border_b_1()
        .border_color(theme.border())
        .child(
            h_flex()
                .gap_2()
                .text_sm()
                .when(with_caller, |el| {
                    el.child(
                        div()
                            .text_color(theme.text())
                            .child(who::name(&call.caller).to_owned()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_muted())
                            .child(who::kind(&call.caller)),
                    )
                })
                .child(div().text_xs().text_color(theme.text_faint()).child(facts))
                .child(div().flex_1())
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.text_muted())
                        .child(local(call.at).format("%H:%M:%S").to_string()),
                ),
        )
        .child(
            div()
                .truncate()
                .text_sm()
                .font_family(theme.mono_font())
                .text_color(theme.text())
                .child(text.split_whitespace().collect::<Vec<_>>().join(" ")),
        )
}
