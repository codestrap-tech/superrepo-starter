mod connections;
mod status;
mod strip;
mod tile;

use gpui_kit::{component::v_flex, prelude::FluentBuilder as _, *};
use mallard_sources::Location;

use crate::{
    activity::ServerActivity, app::theme::tokens, art::duck::Duck, notebook::Notebook,
    transforms::Transforms,
};
use connections::Connections;

pub struct Home {
    notebook: Entity<Notebook>,
    transforms: Entity<Transforms>,
    activity: Entity<ServerActivity>,
    connections: Connections,
    hovered: Option<Duck>,
    plays: [usize; 3],
    checking: Task<()>,
    focus: FocusHandle,
    _observing: [Subscription; 3],
}

impl Home {
    pub(crate) fn new(
        notebook: Entity<Notebook>,
        transforms: Entity<Transforms>,
        activity: Entity<ServerActivity>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            _observing: [
                cx.observe(&notebook, |_, _, cx| cx.notify()),
                cx.observe(&transforms, |_, _, cx| cx.notify()),
                cx.observe(&activity, |_, _, cx| cx.notify()),
            ],
            activity,
            notebook,
            transforms,
            connections: Connections::Checking,
            hovered: None,
            plays: [0; 3],
            checking: Task::ready(()),
            focus: cx.focus_handle(),
        }
    }

    pub(crate) fn refresh(&mut self, sources: Vec<Location>, cx: &mut Context<Self>) {
        if self.notebook.read(cx).has_lake() {
            self.transforms
                .update(cx, |transforms, cx| transforms.load(cx));
        }
        let check = connections::check(sources, cx);
        self.checking = cx.spawn(async move |this, cx| {
            let checked = check.await;
            _ = this.update(cx, |this, cx| {
                this.connections = Connections::Checked(checked);
                cx.notify();
            });
        });
    }

    fn hover(&mut self, duck: Duck, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            if self.hovered != Some(duck) {
                self.plays[duck as usize] += 1;
            }
            self.hovered = Some(duck);
        } else if self.hovered == Some(duck) {
            self.hovered = None;
            self.plays[duck as usize] += 1;
        } else {
            return;
        }
        cx.notify();
    }
}

impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let notebook = self.notebook.read(cx);
        let lines = [
            (Duck::Explore, "Explore", self.connections.line()),
            (
                Duck::Transforms,
                "Transforms",
                status::transforms(self.transforms.read(cx).listed()),
            ),
            (
                Duck::Bill,
                "Bill",
                status::bill(notebook.is_loaded(), &notebook.rows),
            ),
        ];
        let art = (viewport.height * 0.34).clamp(px(200.), px(290.));
        let lake = notebook.has_lake();
        let tiles = lines
            .into_iter()
            .filter(|(duck, _, _)| lake || *duck != Duck::Transforms)
            .map(|(duck, title, line)| {
                let hovered = self.hovered == Some(duck);
                let play = self.plays[duck as usize];
                tile::tile(duck, title, line, art, hovered, play, cx)
            });
        v_flex()
            .id("home")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .overflow_y_scroll()
            .bg(tokens(cx).surface())
            .child(
                v_flex()
                    .flex_1()
                    .w_full()
                    .max_w(if lake { px(1180.) } else { px(800.) })
                    .mx_auto()
                    .px_8()
                    .pt_8()
                    .pb_6()
                    .justify_center()
                    .child(gpui_kit::component::h_flex().gap_6().children(tiles)),
            )
            .when(lake, |el| {
                el.child(strip::strip(self.activity.read(cx), cx))
            })
    }
}

impl Focusable for Home {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
