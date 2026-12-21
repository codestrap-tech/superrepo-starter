use gpui_kit::{
    component::{h_flex, v_flex},
    *,
};
use mallard_protocol::activity::Activity;

use super::{ServerActivity, chart, grouped, local, page_column};
use crate::app::theme::tokens;

impl ServerActivity {
    pub(super) fn render_health(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = tokens(cx);
        let name = self.name();
        let (title, color) = match self.up {
            None => (format!("Checking {name}…"), theme.text_muted()),
            Some(true) => (format!("{name} is up"), theme.text()),
            Some(false) => (format!("{name} isn’t answering"), theme.danger()),
        };
        let since = self
            .activity()
            .filter(|_| self.up == Some(true))
            .map(|activity| format!("Answering for {}", uptime(activity)));
        let body = match (self.activity(), self.failure()) {
            (Some(activity), _) => numbers(activity, cx).into_any_element(),
            (None, Some(failure)) => div()
                .mt_10()
                .text_sm()
                .text_color(theme.text_muted())
                .child(format!(
                    "Mallard couldn’t load this server’s activity. {failure}"
                ))
                .into_any_element(),
            (None, None) => div().into_any_element(),
        };
        page_column()
            .child(
                div()
                    .text_size(px(32.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(color)
                    .child(title),
            )
            .children(since.map(|since| {
                div()
                    .mt_1()
                    .text_size(px(15.))
                    .text_color(theme.text_muted())
                    .child(since)
            }))
            .child(body)
    }
}

fn numbers(activity: &Activity, cx: &App) -> impl IntoElement + use<> {
    let theme = tokens(cx);
    let calls: u32 = activity.per_minute.iter().sum();
    let rate = calls as f64 / 3600.;
    let rate = if rate >= 10. {
        format!("{rate:.0}")
    } else if rate >= 1. {
        format!("{rate:.1}")
    } else {
        format!("{rate:.2}")
    };
    let p95 = activity
        .p95_ms
        .map_or("–".to_owned(), |ms| format!("{} ms", grouped(ms as u64)));
    let number = |value: String, label: &'static str| {
        v_flex()
            .flex_1()
            .gap_1()
            .child(
                div()
                    .text_size(px(28.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text())
                    .child(value),
            )
            .child(div().text_sm().text_color(theme.text_muted()).child(label))
    };
    let start = local(activity.now - time::Duration::hours(1)).format("%H:%M");
    v_flex()
        .child(
            h_flex()
                .mt_12()
                .child(number(rate, "queries a second"))
                .child(number(p95, "p95 latency"))
                .child(number(
                    grouped(activity.callers.len() as u64),
                    "callers in the last day",
                )),
        )
        .child(
            div()
                .mt_12()
                .mb_4()
                .text_sm()
                .text_color(theme.text_muted())
                .child("Queries a minute, last hour"),
        )
        .child(chart::area(
            activity.per_minute.clone(),
            theme.accent(),
            theme.accent().opacity(0.1),
        ))
        .child(
            h_flex()
                .pt_2()
                .border_t_1()
                .border_color(theme.border())
                .justify_between()
                .text_xs()
                .text_color(theme.text_muted())
                .child(start.to_string())
                .child("Now"),
        )
}

fn uptime(activity: &Activity) -> String {
    let minutes = (activity.now - activity.up_since).whole_minutes().max(0);
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    match (days, hours) {
        (0, 0) => format!("{minutes} min"),
        (0, _) => format!("{hours} h {minutes} min"),
        _ => format!("{days} d {hours} h"),
    }
}
