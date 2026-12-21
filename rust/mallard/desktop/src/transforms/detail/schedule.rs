use gpui_kit::{
    component::{
        Sizable as _, h_flex,
        input::Input,
        tab::{Tab, TabBar},
        v_flex,
    },
    *,
};
use mallard_protocol::transforms::Schedule;

use super::Detail;
use crate::{
    app::theme::{Tabs as _, tokens},
    transforms::clock::clock,
};

impl Detail {
    fn sentence(&self) -> String {
        let next = self.summary.next_run_at.map(clock);
        match &self.summary.schedule {
            Schedule::After => "Runs when any input changes".to_owned(),
            Schedule::Every { .. } => next
                .map(|next| format!("min, next {next}"))
                .unwrap_or("min".into()),
            Schedule::Manual => "Runs only when you run it".to_owned(),
        }
    }

    pub(super) fn render_schedule(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = tokens(cx);
        let selected = match self.summary.schedule {
            Schedule::After => 0,
            Schedule::Every { .. } => 1,
            Schedule::Manual => 2,
        };
        let can_follow = !self.summary.reads.is_empty();
        let editable = self.can_edit && !self.editing && !self.saving;
        let this = cx.entity().downgrade();
        let tabs = TabBar::new("transform-schedule")
            .view_tabs(cx)
            .selected_index(selected)
            .on_click(move |ix, _, cx| {
                _ = this.update(cx, |this, cx| match ix {
                    0 => this.set_schedule(Schedule::After, cx),
                    1 => this.set_every(cx),
                    _ => this.set_schedule(Schedule::Manual, cx),
                });
            })
            .child(
                Tab::new()
                    .label("After inputs")
                    .disabled(!can_follow || !editable),
            )
            .child(Tab::new().label("Every").disabled(!editable))
            .child(Tab::new().label("Manual").disabled(!editable));
        v_flex()
            .id("transform-schedule-row")
            .test_support()
            .gap_2()
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        div()
                            .w(px(90.))
                            .flex_none()
                            .text_sm()
                            .text_color(theme.text_muted())
                            .child("Schedule"),
                    )
                    .child(tabs),
            )
            .child(
                h_flex()
                    .pl(px(102.))
                    .gap_1p5()
                    .text_xs()
                    .text_color(theme.text_muted())
                    .children((selected == 1).then(|| {
                        h_flex().gap_1p5().child("Runs every").child(
                            div()
                                .w(px(56.))
                                .child(Input::new(&self.every).small().disabled(!editable)),
                        )
                    }))
                    .child(self.sentence()),
            )
    }
}
