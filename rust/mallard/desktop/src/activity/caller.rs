use gpui_kit::{
    component::{IconName, button::Button, h_flex, v_flex},
    *,
};

use super::{
    ServerActivity, chart, grouped,
    integrations::{call_row, heading},
    local, who,
};
use crate::app::theme::{Controls as _, tokens};

impl ServerActivity {
    pub(super) fn render_caller(&self, caller: &str, cx: &Context<Self>) -> impl IntoElement {
        let theme = tokens(cx);
        let found = self
            .activity()
            .and_then(|activity| activity.callers.iter().find(|c| c.caller == caller));
        let mut panel =
            v_flex()
                .id("integration-detail")
                .test_support()
                .absolute()
                .top_0()
                .right_0()
                .h_full()
                .w(px(480.))
                .overflow_y_scroll()
                .px_7()
                .pt_8()
                .pb_10()
                .bg(theme.surface())
                .border_l_1()
                .border_color(theme.border())
                .shadow_lg()
                .occlude()
                .child(
                    h_flex()
                        .items_start()
                        .justify_between()
                        .child(
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .text_size(px(20.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(theme.text())
                                        .child(who::name(caller).to_owned()),
                                )
                                .child(div().text_sm().text_color(theme.text_muted()).child(
                                    format!(
                                        "{} · {} calls in the last day",
                                        who::kind(caller),
                                        grouped(found.map_or(0, |c| c.calls as u64))
                                    ),
                                )),
                        )
                        .child(
                            Button::new("close-integration")
                                .inline_button()
                                .icon(IconName::Close)
                                .accessibility_label("Close caller")
                                .tooltip("Close caller")
                                .on_click(cx.listener(|this, _, _, cx| this.choose(None, cx))),
                        ),
                );
        let Some(found) = found else {
            return panel;
        };
        let start = self
            .activity()
            .map(|a| {
                local(a.now - time::Duration::hours(24))
                    .format("%H:00 yesterday")
                    .to_string()
            })
            .unwrap_or_default();
        panel = panel
            .child(heading("Calls per hour", cx).mt_8())
            .child(chart::bars(found.per_hour.clone(), theme.accent()))
            .child(
                h_flex()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border())
                    .justify_between()
                    .text_xs()
                    .text_color(theme.text_muted())
                    .child(start)
                    .child("Now"),
            );
        if !found.labels.is_empty() {
            let top = found.labels[0].calls.max(1) as f32;
            panel = panel
                .child(heading("Labels", cx).mt_8())
                .children(found.labels.iter().map(|label| {
                    h_flex()
                        .py_1()
                        .gap_4()
                        .child(
                            div()
                                .w(px(160.))
                                .flex_none()
                                .truncate()
                                .text_sm()
                                .font_family(theme.mono_font())
                                .text_color(theme.text())
                                .child(label.label.clone()),
                        )
                        .child(div().flex_1().child(chart::meter(
                            label.calls as f32 / top,
                            theme.accent(),
                            theme.panel(),
                        )))
                        .child(
                            div()
                                .w(px(48.))
                                .flex_none()
                                .text_right()
                                .text_sm()
                                .text_color(theme.text())
                                .child(grouped(label.calls as u64)),
                        )
                }));
        }
        panel
            .child(heading("Recent calls", cx).mt_8())
            .children(found.recent.iter().map(|call| call_row(call, false, cx)))
    }
}
