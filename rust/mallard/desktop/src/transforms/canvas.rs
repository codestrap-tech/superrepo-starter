use gpui_kit::{
    component::{IconName, button::Button, h_flex},
    *,
};

use super::{Drag, Transforms, layout::Spot, viewport::Viewport};
use crate::app::theme::{Controls as _, tokens};

const STEP: f32 = 1.25;

impl Transforms {
    fn fitted(&mut self) -> Viewport {
        if let Some(shown) = &self.shown
            && self.viewport.auto
            && self.area.0 > 0.
        {
            self.viewport = Viewport::fit((shown.layout.width, shown.layout.height), self.area);
        }
        self.viewport
    }

    fn center(&self) -> (f32, f32) {
        (self.area.0 / 2., (self.area.1 - 40.) / 2.)
    }

    pub fn zoom_by(&mut self, factor: f32, about: Option<(f32, f32)>, cx: &mut Context<Self>) {
        let about = about.unwrap_or_else(|| self.center());
        self.viewport.zoom(factor, about);
        self.resume_fit = false;
        cx.notify();
    }

    pub fn fit(&mut self, cx: &mut Context<Self>) {
        self.viewport.auto = true;
        self.resume_fit = false;
        cx.notify();
    }

    fn pan(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) {
        self.viewport.pan(dx, dy);
        self.resume_fit = false;
        cx.notify();
    }

    fn local(&self, at: Point<Pixels>) -> (f32, f32) {
        (
            f32::from(at.x - self.origin.x),
            f32::from(at.y - self.origin.y),
        )
    }

    fn on_graph_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        if keys.modifiers.platform || keys.modifiers.control || keys.modifiers.alt {
            return;
        }
        match keys.key.as_str() {
            "+" | "=" => self.zoom_by(STEP, None, cx),
            "-" => self.zoom_by(1. / STEP, None, cx),
            "0" => self.fit(cx),
            "left" => self.pan(60., 0., cx),
            "right" => self.pan(-60., 0., cx),
            "up" => self.pan(0., 60., cx),
            "down" => self.pan(0., -60., cx),
            "escape" if self.preview.is_some() && self.outputs.is_some() => {
                self.display_output(None, window, cx)
            }
            "escape" if self.selected.is_some() => self.close(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn render_canvas(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let view = self.fitted();
        let theme = tokens(cx);
        let Some(shown) = &self.shown else {
            return div().into_any_element();
        };
        let selected = self.selected.as_deref().and_then(|t| shown.position(t));
        let table = self
            .preview
            .as_ref()
            .map(|(preview, _)| preview.read(cx).table());
        let graph = self.graph().expect("a project is shown");
        let edges: Vec<_> = shown
            .edges()
            .map(|(up, down)| {
                (
                    shown.layout.edge(up, down),
                    selected == Some(down)
                        || (selected == Some(up)
                            && table.is_none_or(|table| shown.consumes(graph, down, table))),
                )
            })
            .collect();
        let (edge, accent) = (theme.edge().opacity(0.7), theme.accent());
        let entity = cx.entity().downgrade();
        let painter = canvas(
            move |bounds: Bounds<Pixels>, _, cx| {
                let measured = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                _ = entity.update(cx, |this, cx| {
                    this.origin = bounds.origin;
                    this.measured(measured, cx);
                });
                bounds
            },
            move |_, bounds, window, _| {
                let at = |p: Spot| {
                    bounds.origin
                        + point(px(view.x + p.x * view.scale), px(view.y + p.y * view.scale))
                };
                for hot_pass in [false, true] {
                    for (points, hot) in edges.iter().filter(|e| e.1 == hot_pass) {
                        let mut path = PathBuilder::stroke(px(if *hot { 1.8 } else { 1.3 }));
                        let mut start = at(points[0]);
                        path.move_to(start);
                        for &spot in &points[1..] {
                            let end = at(spot);
                            let mid = (start.x + end.x) / 2.;
                            path.cubic_bezier_to(end, point(mid, start.y), point(mid, end.y));
                            start = end;
                        }
                        let color = if *hot { accent } else { edge };
                        if let Ok(path) = path.build() {
                            window.paint_path(path, color);
                        }
                        let tip = start;
                        let size = px(5.);
                        let mut head = PathBuilder::fill();
                        head.add_polygon(
                            &[
                                tip,
                                tip - point(size * 1.6, size * 0.75),
                                tip - point(size * 1.6, -size * 0.75),
                            ],
                            true,
                        );
                        if let Ok(head) = head.build() {
                            window.paint_path(head, color);
                        }
                    }
                }
            },
        )
        .absolute()
        .size_full();
        let nodes: Vec<AnyElement> = (0..shown.nodes.len())
            .map(|ix| self.render_node(ix, view, selected == Some(ix), cx))
            .collect();
        let tip = (view.detail() == super::viewport::Detail::Shapes)
            .then(|| self.hovered.or(selected))
            .flatten()
            .and_then(|ix| self.render_name_tip(ix, view, cx));
        div()
            .id("transform-graph")
            .test_support()
            .key_context("TransformGraph")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .overflow_hidden()
            .cursor(if self.drag.as_ref().is_some_and(|d| d.moved) {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::OpenHand
            })
            .on_key_down(cx.listener(Self::on_graph_key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.drag = Some(Drag {
                        last: event.position,
                        moved: false,
                    });
                    this.focus.focus(window, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    return;
                }
                let Some(drag) = &mut this.drag else {
                    return;
                };
                let delta = event.position - drag.last;
                if !drag.moved && f32::from(delta.x).hypot(f32::from(delta.y)) < 4. {
                    return;
                }
                drag.moved = true;
                drag.last = event.position;
                this.pan(f32::from(delta.x), f32::from(delta.y), cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.drag = None;
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.drag = None;
                    cx.notify();
                }),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                let delta = event.delta.pixel_delta(px(16.));
                if event.modifiers.platform || event.modifiers.control {
                    let dy = f32::from(delta.y).clamp(-60., 60.);
                    let about = this.local(event.position);
                    this.zoom_by((dy * 0.006).exp(), Some(about), cx);
                } else {
                    this.pan(f32::from(delta.x), f32::from(delta.y), cx);
                }
                cx.stop_propagation();
            }))
            .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| {
                let about = this.local(event.position);
                this.zoom_by(1. + event.delta, Some(about), cx);
            }))
            .child(painter)
            .children(nodes)
            .children(tip)
            .child(self.render_zoom(view, cx))
            .into_any_element()
    }

    fn render_zoom(&self, view: Viewport, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = tokens(cx);
        let button = |id: &'static str, icon: IconName, label: &'static str| {
            Button::new(id)
                .inline_button()
                .icon(icon)
                .accessibility_label(label)
                .tooltip(label)
        };
        h_flex()
            .id("graph-zoom")
            .test_support()
            .absolute()
            .right_4()
            .bottom(px(14.))
            .gap_0p5()
            .p(px(3.))
            .rounded(px(9.))
            .bg(theme.surface())
            .border_1()
            .border_color(theme.border())
            .shadow_xs()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                button("zoom-out", IconName::Minus, "Zoom out (−)")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_by(1. / STEP, None, cx))),
            )
            .child(
                div()
                    .w(px(44.))
                    .text_center()
                    .text_xs()
                    .text_color(theme.text_muted())
                    .child(format!("{}%", (view.scale * 100.).round())),
            )
            .child(
                button("zoom-in", IconName::Plus, "Zoom in (+)")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_by(STEP, None, cx))),
            )
            .child(
                button("zoom-fit", IconName::Maximize, "Fit to view (0)")
                    .on_click(cx.listener(|this, _, _, cx| this.fit(cx))),
            )
    }
}
