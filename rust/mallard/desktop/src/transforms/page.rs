use gpui_kit::{
    base::TestTextExt as _,
    component::{button::Button, h_flex, v_flex},
    prelude::FluentBuilder as _,
    *,
};

use super::{Transforms, status::project_line};
use crate::app::theme::{Controls as _, tokens};

impl Transforms {
    fn render_header(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = tokens(cx);
        let project = self.project.clone().unwrap_or_default();
        let line = self.graph().map(|graph| project_line(graph, &project));
        v_flex()
            .px_8()
            .pt_7()
            .pb_2()
            .child(
                div()
                    .text_size(px(24.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(project),
            )
            .children(line.map(|line| {
                h_flex()
                    .id("project-line")
                    .test_support()
                    .mt_1()
                    .text_sm()
                    .text_color(theme.text_muted())
                    .children(line.trouble.map(|bad| {
                        div()
                            .text_color(theme.danger())
                            .child(bad.clone())
                            .test_text(bad)
                    }))
                    .child(div().child(line.rest.clone()).test_text(line.rest))
            }))
    }

    fn render_note(&self, cx: &Context<Self>) -> AnyElement {
        let theme = tokens(cx);
        let note = |text: &'static str| {
            div()
                .p_8()
                .text_sm()
                .text_color(theme.text_muted())
                .child(text)
                .into_any_element()
        };
        match (&self.graph, &self.error) {
            (None, None) => note("Loading transforms…"),
            (None, Some(why)) => div()
                .p_8()
                .child(
                    crate::app::feedback::problem("transforms-error", why.clone(), cx).child(
                        h_flex().child(
                            Button::new("retry-transforms")
                                .recovery_button()
                                .label("Retry")
                                .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
                        ),
                    ),
                )
                .into_any_element(),
            (Some(_), _) => note("No transforms on this server yet."),
        }
    }
}

impl Render for Transforms {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = tokens(cx);
        let (surface, border) = (theme.surface(), theme.border());
        let root = h_flex()
            .id("transforms")
            .test_support()
            .key_context("Transforms")
            .size_full()
            .items_stretch()
            .bg(surface);
        if self.shown.is_none() {
            return root.child(self.render_note(cx));
        }
        self.open_group(window, cx);
        let detail = self.detail();
        let lower = self
            .preview
            .as_ref()
            .map(|(preview, _)| preview.clone().into_any_element())
            .or_else(|| self.render_outputs(window, cx));
        root.child(self.render_projects(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.render_header(cx))
                    .child(div().flex_1().min_h_0().child(self.render_canvas(cx)))
                    .children(lower.map(|panel| {
                        div()
                            .h(relative(0.45))
                            .flex_none()
                            .border_t_1()
                            .border_color(border)
                            .child(panel)
                    })),
            )
            .when_some(detail, |el, detail| {
                el.child(
                    div()
                        .w(px(400.))
                        .flex_none()
                        .h_full()
                        .border_l_1()
                        .border_color(border)
                        .child(detail),
                )
            })
    }
}
