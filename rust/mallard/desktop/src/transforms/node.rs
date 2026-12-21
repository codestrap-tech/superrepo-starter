use gpui_kit::{
    base::Button,
    component::{Icon, Sizable as _, h_flex, tooltip::Tooltip},
    prelude::FluentBuilder as _,
    *,
};

use super::{
    Transforms,
    graph::Node,
    layout::{NODE_H, NODE_W},
    status::{self, State},
    storage::product,
    viewport::{Detail, Viewport},
};
use crate::app::theme::tokens;

impl Transforms {
    pub(super) fn render_node(
        &self,
        ix: usize,
        view: Viewport,
        selected: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = tokens(cx);
        let shown = self.shown.as_ref().expect("a project is shown");
        let node = &shown.nodes[ix];
        let spot = shown.layout.spots[ix];
        let s = view.scale;
        let detail = view.detail();
        let button = Button::new(("transform-node", ix))
            .absolute()
            .left(px(view.x + spot.x * s))
            .top(px(view.y + spot.y * s))
            .w(px(NODE_W * s))
            .h(px(NODE_H * s))
            .rounded(px(12. * s))
            .border_1()
            .text_left();
        let graph = self.graph().expect("a project is shown");
        let (name, summary, enabled) = match node {
            Node::Transform { index, .. } => {
                let summary = &graph.transforms[*index];
                (summary.name.clone(), Some(summary), true)
            }
            Node::Input { table, producer } => (table.clone(), None, producer.is_some()),
            Node::Source { .. } | Node::CopyTarget(_) => {
                return endpoint(button, node, view, cx);
            }
        };
        let state = summary.map(status::state);
        let colors = status::colors(state, cx);
        let line = summary
            .zip(state)
            .and_then(|(summary, state)| status::label(state, summary));
        let tables = summary.map(|t| match t.outputs.as_slice() {
            [only] => only.clone(),
            outputs => format!("{} tables", outputs.len()),
        });
        let mut label = name.clone();
        if let Some(tables) = &tables {
            label.push_str(&format!(", {tables}"));
        }
        if let Some(line) = &line {
            label.push_str(&format!(", {}", line.to_lowercase()));
        }
        let mut button = button
            .accessibility_label(label.clone())
            .disabled(!enabled)
            .flex()
            .flex_col()
            .justify_center()
            .items_start()
            .gap(px(2. * s))
            .border_color(colors.border)
            .bg(colors.fill)
            .text_color(if summary.is_some() {
                theme.text()
            } else {
                theme.text_muted()
            })
            .hover(|style| style.border_color(theme.edge()))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let now = if *hovered {
                    Some(ix)
                } else {
                    this.hovered.filter(|h| *h != ix)
                };
                if this.hovered != now {
                    this.hovered = now;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.drag.as_ref().is_some_and(|d| d.moved) {
                    return;
                }
                this.select_node(ix, window, cx);
            }));
        if summary.is_none() || state == Some(State::Queued) {
            button = button.border_dashed();
        }
        if selected {
            button = button.border_2().border_color(theme.accent());
        }
        button = match detail {
            Detail::Shapes => button.bg(colors.solid),
            Detail::Names | Detail::Full => {
                let size = (13.5 * s).max(11.);
                let caption = (12. * s).max(10.);
                let fits = NODE_H * s >= (size + caption) * 1.2 + 5.;
                button
                    .px(px(14. * s))
                    .when(
                        !fits || label.len() as f32 * size * 0.55 > (NODE_W - 28.) * s,
                        |button| {
                            button.tooltip(move |window, cx| {
                                Tooltip::new(label.clone()).build(window, cx)
                            })
                        },
                    )
                    .child(
                        div()
                            .w_full()
                            .text_size(px(size))
                            .line_height(px(size * 1.2))
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .when(state == Some(State::Blocked), |el| {
                                el.text_color(theme.text_muted())
                            })
                            .child(name),
                    )
                    .when_some(tables.filter(|_| fits), |button, tables| {
                        button.child(
                            h_flex()
                                .w_full()
                                .gap(px(5. * s))
                                .text_size(px(caption))
                                .line_height(px(caption * 1.2))
                                .text_color(theme.text_muted())
                                .child(
                                    Icon::new(gpui_kit::assets::IconName::Table)
                                        .with_size(px(caption)),
                                )
                                .child(div().flex_1().min_w_0().truncate().child(tables))
                                .when_some(line, |el, line| {
                                    el.child(
                                        h_flex()
                                            .flex_none()
                                            .gap(px(5. * s))
                                            .text_color(colors.text)
                                            .when(state == Some(State::Running), |el| {
                                                el.child(
                                                    div()
                                                        .size(px(6. * s))
                                                        .rounded_full()
                                                        .bg(theme.accent()),
                                                )
                                            })
                                            .child(line),
                                    )
                                }),
                        )
                    })
            }
        };
        button.into_any_element()
    }
}

impl Transforms {
    pub(super) fn render_name_tip(
        &self,
        ix: usize,
        view: Viewport,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let theme = tokens(cx);
        let shown = self.shown.as_ref().expect("a project is shown");
        let label = match shown.nodes.get(ix)? {
            Node::Transform { index, .. } => {
                let summary = &self.graph()?.transforms[*index];
                match summary.outputs.as_slice() {
                    [only] => only.clone(),
                    outputs => format!("{} · {} tables", summary.name, outputs.len()),
                }
            }
            Node::Input { table, .. } => table.clone(),
            _ => return None,
        };
        let spot = shown.layout.spots[ix];
        let s = view.scale;
        Some(
            div()
                .absolute()
                .left(px(view.x + spot.x * s - 100.))
                .top(px(view.y + spot.y * s - 34.))
                .w(px(NODE_W * s + 200.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .bg(theme.text())
                        .text_color(theme.surface())
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_nowrap()
                        .child(label),
                )
                .into_any_element(),
        )
    }
}

fn endpoint(button: Button, node: &Node, view: Viewport, cx: &App) -> AnyElement {
    let theme = tokens(cx);
    let s = view.scale;
    let side = px((19. * s).max(12.).min(NODE_H * s - 2.));
    let (product, location, label) = match node {
        Node::Source {
            kind,
            bucket,
            prefixes,
        } => {
            let product = product(kind, side);
            let label = format!(
                "Source {} · {bucket}\n{}",
                product.name,
                prefixes.join("\n")
            );
            let location = h_flex()
                .w_full()
                .child(
                    div()
                        .flex_none()
                        .max_w(relative(0.5))
                        .truncate()
                        .child(bucket.clone()),
                )
                .children(
                    prefixes
                        .first()
                        .map(|first| div().min_w_0().truncate().child(format!("/{first}"))),
                )
                .when(prefixes.len() > 1, |row| {
                    row.child(
                        div()
                            .ml(px(4. * s))
                            .flex_none()
                            .child(format!("+{}", prefixes.len() - 1)),
                    )
                });
            (product, location, label)
        }
        Node::CopyTarget(destination) => {
            let product = product(destination, side);
            let label = format!(
                "Copy target {} · {}\n{}",
                product.name,
                product.location,
                product.format.unwrap_or_default()
            );
            let location = div().w_full().truncate().child(product.location.clone());
            (product, location, label)
        }
        Node::Input { .. } | Node::Transform { .. } => unreachable!(),
    };
    let button = button
        .disabled(true)
        .role(Role::Image)
        .accessibility_label(label.clone())
        .tooltip(move |window, cx| {
            Tooltip::new(label.clone())
                .max_w(px(380.))
                .build(window, cx)
        })
        .border_dashed()
        .border_color(theme.border())
        .bg(theme.surface())
        .text_color(theme.text_muted());
    if view.detail() == Detail::Shapes {
        return button
            .bg(theme.panel())
            .child(product.logo)
            .into_any_element();
    }
    let size = (13.5 * s).max(10.);
    button
        .flex_col()
        .items_start()
        .gap(px(2. * s))
        .px(px(if s < 0.68 { 7. * s } else { 12. * s }))
        .line_height(px(size * 1.15))
        .text_size(px(size))
        .child(
            h_flex()
                .gap(px(5. * s))
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .child(product.logo)
                .child(if s < 0.68 {
                    product.compact
                } else {
                    product.name
                }),
        )
        .child(location)
        .into_any_element()
}
