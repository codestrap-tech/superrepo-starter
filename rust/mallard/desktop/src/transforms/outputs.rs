use super::{Transforms, graph, storage::product};
use crate::app::{key_list::KeyList, theme::tokens};
use gpui_kit::{
    base::{Button, TestTextExt as _},
    component::{
        Icon, IconName, Sizable as _, h_flex,
        input::{Input, InputEvent, InputState},
        tooltip::Tooltip,
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};

pub(super) struct Outputs {
    input: Entity<InputState>,
    keys: KeyList,
    _subscription: Subscription,
}

impl Outputs {
    pub fn new(window: &mut Window, cx: &mut Context<Transforms>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter tables…"));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if let Some(outputs) = &mut this.outputs {
                        outputs.keys.reset();
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(list) = &this.outputs
                        && let Some((_, table)) = this.matching_outputs(cx).get(list.keys.cursor)
                    {
                        this.display_output(Some(table.clone()), window, cx);
                    }
                }
                _ => {}
            },
        );
        Self {
            input,
            keys: KeyList::new(cx),
            _subscription: subscription,
        }
    }
}

impl Transforms {
    fn matching_outputs(&self, cx: &App) -> Vec<(usize, String)> {
        let (Some(outputs), Some((detail, _))) = (&self.outputs, &self.detail) else {
            return vec![];
        };
        let query = outputs.input.read(cx).value().to_lowercase();
        detail
            .read(cx)
            .summary()
            .outputs
            .iter()
            .enumerate()
            .filter(|(_, name)| {
                let name = format!("lake.{name}").to_lowercase();
                query.split_whitespace().all(|word| name.contains(word))
            })
            .map(|(ix, name)| (ix, name.clone()))
            .collect()
    }

    fn on_output_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.modifiers.platform || key.modifiers.control || key.modifiers.alt {
            return;
        }
        let by = match key.key.as_str() {
            "down" => 1,
            "up" => -1,
            "escape" => {
                self.focus(window, cx);
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        let last = self.matching_outputs(cx).len().saturating_sub(1);
        if let Some(list) = &mut self.outputs {
            list.keys.cursor = list.keys.cursor.saturating_add_signed(by).min(last);
            list.keys.scroll.scroll_to_item(list.keys.cursor);
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(super) fn render_outputs(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let list = self.outputs.as_ref()?;
        let graph = self.graph()?;
        let theme = tokens(cx);
        let matches = self.matching_outputs(cx);
        let keyboard = list.keys.has_keyboard(window, cx);
        let count = matches.len();
        let rows = matches
            .into_iter()
            .enumerate()
            .map(|(position, (ix, table))| {
                let destinations = graph::copies(graph, std::slice::from_ref(&table));
                let copies = destinations
                    .iter()
                    .map(|(kind, _)| product(kind, px(15.)))
                    .collect::<Vec<_>>();
                let mut label = format!("Preview lake.{table}");
                for copy in &copies {
                    label.push_str(&format!(" · {} / {}", copy.name, copy.location));
                }
                let selected = keyboard && list.keys.cursor == position;
                Button::new(("select-output", ix))
                    .accessibility_label(label.clone())
                    .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                    .flex()
                    .flex_none()
                    .items_center()
                    .w_full()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(theme.radius())
                    .text_sm()
                    .text_color(theme.text_muted())
                    .when(selected, |row| {
                        row.bg(theme.accent().opacity(0.12))
                            .text_color(theme.accent())
                    })
                    .hover(|style| style.bg(theme.hover()))
                    .child(Icon::new(gpui_kit::assets::IconName::Table).small())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme.mono_font())
                            .text_color(theme.text())
                            .child(table.clone())
                            .test_text(table.clone()),
                    )
                    .when(!copies.is_empty(), |row| {
                        row.child(h_flex().max_w(relative(0.42)).gap_2().children(
                            copies.into_iter().map(|copy| {
                                h_flex().min_w_0().gap_1().child(copy.logo).child(
                                    div().min_w_0().truncate().text_xs().child(copy.location),
                                )
                            }),
                        ))
                    })
                    .child(Icon::new(IconName::ChevronRight).xsmall())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.display_output(Some(table.clone()), window, cx)
                    }))
            });
        Some(
            v_flex()
                .id("output-tables")
                .test_support()
                .size_full()
                .track_focus(&list.keys.focus)
                .capture_key_down(cx.listener(Self::on_output_key))
                .child(
                    h_flex()
                        .gap_2()
                        .px_4()
                        .py_3()
                        .border_b_1()
                        .border_color(theme.border())
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Outputs"),
                        )
                        .when(!list.input.read(cx).value().trim().is_empty(), |header| {
                            header.child(div().text_sm().text_color(theme.text_muted()).child(
                                match count {
                                    1 => "1 match".to_owned(),
                                    n => format!("{n} matches"),
                                },
                            ))
                        })
                        .child(div().flex_1())
                        .child(
                            div().w(px(224.)).max_w(relative(0.6)).child(
                                Input::new(&list.input)
                                    .id("filter-outputs")
                                    .aria_label("Filter output tables")
                                    .small()
                                    .cleanable(true),
                            ),
                        ),
                )
                .child(
                    v_flex()
                        .id("output-scroll")
                        .flex_1()
                        .min_h_0()
                        .p_2()
                        .track_scroll(&list.keys.scroll)
                        .overflow_y_scroll()
                        .when(count == 0, |el| {
                            el.child(
                                div()
                                    .px_2()
                                    .py_3()
                                    .text_sm()
                                    .text_color(theme.text_muted())
                                    .child("No matching tables.")
                                    .test_text("No matching tables."),
                            )
                        })
                        .children(rows),
                )
                .into_any_element(),
        )
    }
}
