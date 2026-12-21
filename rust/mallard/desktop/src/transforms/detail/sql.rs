use gpui_kit::{
    base::TestTextExt as _,
    component::{Disableable as _, button::Button, h_flex, input::Editor, v_flex},
    prelude::FluentBuilder as _,
    *,
};

use super::Detail;
use crate::app::theme::{Controls as _, tokens};

impl Detail {
    pub(super) fn render_sql(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = tokens(cx);
        let lines = self.editor.read(cx).value().lines().count().max(3);
        let height = px((lines as f32 * 19. + 16.).min(if self.editing { 420. } else { 360. }));
        let actions = if self.editing {
            h_flex()
                .gap_2()
                .child(
                    Button::new("save-sql")
                        .primary_button()
                        .label(if self.saving { "Saving…" } else { "Save" })
                        .disabled(self.saving)
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                )
                .child(
                    Button::new("cancel-sql")
                        .secondary_button()
                        .label("Cancel")
                        .disabled(self.saving)
                        .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                )
                .when(self.conflict, |el| {
                    el.child(
                        Button::new("reload-transform")
                            .recovery_button()
                            .label("Reload")
                            .on_click(cx.listener(|this, _, _, cx| this.reload_after_conflict(cx))),
                    )
                })
        } else {
            h_flex().when(self.can_edit, |el| {
                el.child(
                    Button::new("edit-sql")
                        .secondary_button()
                        .label("Edit SQL")
                        .disabled(self.saving)
                        .on_click(cx.listener(|this, _, window, cx| this.edit(window, cx))),
                )
            })
        };
        v_flex()
            .id("transform-sql")
            .test_support()
            .gap_3()
            .child(
                div()
                    .rounded(theme.radius())
                    .when(self.editing, |el| {
                        el.border_1().border_color(theme.accent())
                    })
                    .child(
                        Editor::new(&self.editor)
                            .h(height)
                            .bordered(false)
                            .appearance(false)
                            .readonly(!self.editing),
                    ),
            )
            .children(self.notice.clone().map(|notice| {
                div()
                    .id("transform-notice")
                    .test_support()
                    .text_sm()
                    .text_color(theme.text_muted())
                    .child(notice.clone())
                    .test_text(notice)
            }))
            .child(actions)
    }
}
