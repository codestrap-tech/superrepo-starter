use gpui_kit::{base::Button, component::v_flex, prelude::FluentBuilder as _, *};

use super::{Transforms, graph, status::failing};
use crate::app::theme::tokens;

impl Transforms {
    pub(super) fn render_projects(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = tokens(cx);
        let projects = self.graph().map(graph::projects).unwrap_or_default();
        let rows = projects.into_iter().enumerate().map(|(ix, project)| {
            let here = self.project.as_deref() == Some(project.as_str());
            let bad = self.graph().is_some_and(|g| {
                g.transforms
                    .iter()
                    .any(|t| t.project == project && failing(t))
            });
            let label: SharedString = if bad {
                format!("{project}, failing").into()
            } else {
                project.clone().into()
            };
            let name = project.clone();
            Button::new(("transform-project", ix))
                .accessibility_label(label)
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py(px(7.))
                .rounded(px(8.))
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if here {
                    theme.text()
                } else {
                    theme.text_muted()
                })
                .when(here, |el| el.bg(theme.panel()))
                .hover(|style| style.bg(theme.panel()).text_color(theme.text()))
                .on_click(cx.listener(move |this, _, _, cx| this.select_project(&name, cx)))
                .child(div().truncate().child(project))
                .when(bad, |el| {
                    el.child(
                        div()
                            .size(px(7.))
                            .flex_none()
                            .rounded_full()
                            .bg(theme.danger()),
                    )
                })
        });
        v_flex()
            .id("transform-projects")
            .test_support()
            .w(px(168.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .gap_0p5()
            .px_3()
            .pt_7()
            .children(rows)
    }
}
