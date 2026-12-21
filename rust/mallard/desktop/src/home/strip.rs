use gpui_kit::{base::Button, component::h_flex, *};

use crate::{
    activity::{ServerActivity, hourly, sparkline},
    app::{Command, Page, theme::tokens},
};

pub(super) fn strip(activity: &ServerActivity, cx: &App) -> impl IntoElement + use<> {
    let theme = tokens(cx);
    let health_dot = match activity.up() {
        None => theme.text_faint(),
        Some(true) => theme.success(),
        Some(false) => theme.danger(),
    };
    let loaded = activity.activity();
    let integrations_dot = if loaded.is_some() {
        theme.success()
    } else {
        theme.text_faint()
    };
    let minutes = loaded.map(|a| a.per_minute.clone()).unwrap_or_default();
    let hours = loaded.map(hourly).unwrap_or_default();
    let item = |id: &'static str, label: &'static str, page: Page, dot: Hsla, line: Vec<u32>| {
        Button::new(id)
            .accessibility_label(label)
            .flex()
            .items_center()
            .gap_2()
            .px_2p5()
            .py_1p5()
            .rounded(px(6.))
            .text_size(px(12.5))
            .text_color(theme.text_muted())
            .hover(|style| style.text_color(theme.text()).bg(theme.panel()))
            .on_click(Command::ShowPage(page).on_click())
            .child(div().size(px(6.)).rounded_full().bg(dot))
            .child(label)
            .child(sparkline(line, theme.text_faint()))
    };
    h_flex()
        .flex_none()
        .justify_center()
        .gap_6()
        .pb_5()
        .child(item(
            "home-health",
            "Health",
            Page::Health,
            health_dot,
            minutes,
        ))
        .child(item(
            "home-integrations",
            "Integrations",
            Page::Integrations,
            integrations_dot,
            hours,
        ))
}
