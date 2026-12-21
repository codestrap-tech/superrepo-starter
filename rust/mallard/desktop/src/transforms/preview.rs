use gpui_kit::{
    component::{IconName, button::Button, h_flex, v_flex},
    prelude::FluentBuilder as _,
    *,
};
use mallard_protocol::SqlResponse;
use mallard_sources::lake::Lake;

use crate::app::theme::{Controls as _, tokens};

pub enum PreviewEvent {
    Open(String),
    Back,
}

impl EventEmitter<PreviewEvent> for Preview {}

struct Shown {
    columns: Vec<(String, String, bool, f32)>,
    rows: Vec<Vec<Option<String>>>,
}

pub struct Preview {
    lake: Lake,
    id: String,
    table: String,
    grouped: bool,
    rows: Option<Result<Shown, SharedString>>,
    scroll: ScrollHandle,
    _load: Task<()>,
}

impl Preview {
    pub fn new(
        lake: Lake,
        id: String,
        table: String,
        grouped: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut preview = Self {
            lake,
            id,
            table,
            grouped,
            rows: None,
            scroll: ScrollHandle::default(),
            _load: Task::ready(()),
        };
        preview.load(cx);
        preview
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        let (lake, id, table) = (self.lake.clone(), self.id.clone(), self.table.clone());
        let task = cx.background_spawn(crate::runtime::enter(async move {
            lake.preview_transform(&id, &table).await
        }));
        self._load = cx.spawn(async move |this, cx| {
            let result = task.await;
            _ = this.update(cx, |this, cx| {
                this.rows = Some(result.map(shown).map_err(|e| format!("{e:#}").into()));
                cx.notify();
            });
        });
    }

    pub(super) fn table(&self) -> &str {
        &self.table
    }

    pub fn row_count(&self) -> Option<usize> {
        Some(self.rows.as_ref()?.as_ref().ok()?.rows.len())
    }
}

fn numeric(ty: &str) -> bool {
    ["INT", "DECIMAL", "DOUBLE", "FLOAT", "REAL", "NUMERIC"]
        .iter()
        .any(|n| ty.to_uppercase().contains(n))
}

fn shown(response: SqlResponse) -> Shown {
    let rows: Vec<Vec<Option<String>>> = response
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|value| match value.get() {
                    "null" => None,
                    text if text.starts_with('"') => serde_json::from_str::<String>(text).ok(),
                    text => Some(text.to_owned()),
                })
                .collect()
        })
        .collect();
    let columns = response
        .columns
        .iter()
        .enumerate()
        .map(|(ix, column)| {
            let ty = column.data_type.clone().unwrap_or_default();
            let widest = rows
                .iter()
                .filter_map(|row| row.get(ix)?.as_ref().map(|v| v.chars().count()))
                .max()
                .unwrap_or(4)
                .max(column.name.chars().count())
                .max(ty.chars().count());
            let width = (widest as f32 * 7.6 + 28.).clamp(80., 360.);
            (column.name.clone(), ty.clone(), numeric(&ty), width)
        })
        .collect();
    Shown { columns, rows }
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = tokens(cx);
        let table = self.table.clone();
        let header = h_flex()
            .gap_2p5()
            .pl_4()
            .pr_3()
            .py_2()
            .text_xs()
            .when(self.grouped, |header| {
                header.child(
                    Button::new("back-to-outputs")
                        .inline_button()
                        .icon(IconName::ArrowLeft)
                        .label("Outputs")
                        .tooltip("Back to outputs (Esc)")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(PreviewEvent::Back))),
                )
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(theme.mono_font())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(table.clone()),
            )
            .children(self.row_count().map(|n| {
                div().text_color(theme.text_muted()).child(match n {
                    1 => "first row".to_owned(),
                    n => format!("first {n} rows"),
                })
            }))
            .child(div().flex_1())
            .child(
                Button::new("open-in-explore")
                    .flex_none()
                    .secondary_button()
                    .icon(IconName::Search)
                    .label("Open in Explore")
                    .on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(PreviewEvent::Open(table.clone()))),
                    ),
            );
        let body: AnyElement = match &self.rows {
            None => div()
                .p_4()
                .text_sm()
                .text_color(theme.text_faint())
                .child("Loading rows…")
                .into_any_element(),
            Some(Err(why)) => div()
                .p_4()
                .text_sm()
                .text_color(theme.text_muted())
                .child(why.clone())
                .into_any_element(),
            Some(Ok(shown)) => grid(shown, &self.scroll, cx).into_any_element(),
        };
        v_flex()
            .id("transform-preview")
            .test_support()
            .size_full()
            .child(header)
            .child(div().flex_1().min_h_0().child(body))
    }
}

fn grid(shown: &Shown, scroll: &ScrollHandle, cx: &App) -> impl IntoElement + use<> {
    let theme = tokens(cx);
    let number = px(40.);
    let cell = |width: f32, right: bool| {
        div()
            .w(px(width))
            .flex_none()
            .px_3()
            .truncate()
            .when(right, |el| el.text_right())
    };
    let head = h_flex()
        .bg(theme.panel())
        .border_y_1()
        .border_color(theme.border())
        .py_1p5()
        .child(div().w(number).flex_none())
        .children(shown.columns.iter().map(|(name, ty, _, width)| {
            v_flex()
                .w(px(*width))
                .flex_none()
                .px_3()
                .border_l_1()
                .border_color(theme.border())
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(name.clone()),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .font_family(theme.mono_font())
                        .text_color(theme.text_muted())
                        .truncate()
                        .child(ty.clone()),
                )
        }));
    let rows =
        shown.rows.iter().enumerate().map(|(ix, row)| {
            h_flex()
                .py_1p5()
                .border_b_1()
                .border_color(theme.border().opacity(0.6))
                .text_sm()
                .child(
                    div()
                        .w(number)
                        .flex_none()
                        .text_center()
                        .text_color(theme.text_muted())
                        .child((ix + 1).to_string()),
                )
                .children(
                    shown.columns.iter().zip(row).map(
                        |((_, _, right, width), value)| match value {
                            Some(value) => cell(*width, *right).child(value.clone()),
                            None => cell(*width, *right)
                                .text_color(theme.text_faint())
                                .child("NULL"),
                        },
                    ),
                )
        });
    div()
        .id("preview-rows")
        .size_full()
        .overflow_scroll()
        .track_scroll(scroll)
        .child(v_flex().min_w_full().child(head).children(rows))
}
