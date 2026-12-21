mod caller;
mod chart;
mod health;
mod integrations;
mod who;

use std::time::Duration;

use gpui_kit::{prelude::FluentBuilder as _, *};
use mallard_protocol::activity::Activity;
use mallard_sources::lake::Lake;

pub(crate) use chart::sparkline;

const PATIENCE: Duration = Duration::from_secs(6);

#[derive(Clone, Copy, PartialEq)]
pub enum Shown {
    Health,
    Integrations,
}

pub struct ServerActivity {
    lake: Lake,
    shown: Shown,
    up: Option<bool>,
    activity: Option<Result<Activity, SharedString>>,
    chosen: Option<String>,
    focus: FocusHandle,
    _load: Task<()>,
}

impl ServerActivity {
    pub fn new(lake: &Lake, cx: &mut Context<Self>) -> Self {
        Self {
            lake: lake.clone(),
            shown: Shown::Health,
            up: None,
            activity: None,
            chosen: None,
            focus: cx.focus_handle(),
            _load: Task::ready(()),
        }
    }

    pub fn set_lake(&mut self, lake: &Lake, cx: &mut Context<Self>) {
        self.lake = lake.clone();
        self.up = None;
        self.activity = None;
        self.chosen = None;
        self.load(cx);
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        let lake = self.lake.clone();
        let task = cx.background_spawn(crate::runtime::enter(async move {
            let up = async {
                tokio::time::timeout(PATIENCE, lake.check())
                    .await
                    .is_ok_and(|checked| checked.is_ok())
            };
            let (up, activity) = tokio::join!(up, lake.activity());
            (
                up,
                activity.map_err(|e| SharedString::from(format!("{e:#}"))),
            )
        }));
        self._load = cx.spawn(async move |this, cx| {
            let (up, activity) = task.await;
            _ = this.update(cx, |this, cx| {
                this.up = Some(up);
                this.activity = Some(activity);
                cx.notify();
            });
        });
    }

    pub fn show(&mut self, shown: Shown, cx: &mut Context<Self>) {
        self.shown = shown;
        if shown == Shown::Health {
            self.chosen = None;
        }
        self.load(cx);
    }

    pub(crate) fn up(&self) -> Option<bool> {
        self.up
    }

    pub(crate) fn activity(&self) -> Option<&Activity> {
        self.activity.as_ref()?.as_ref().ok()
    }

    fn failure(&self) -> Option<&SharedString> {
        self.activity.as_ref()?.as_ref().err()
    }

    pub(crate) fn name(&self) -> String {
        self.lake.name()
    }

    fn choose(&mut self, caller: Option<String>, cx: &mut Context<Self>) {
        self.chosen = caller;
        cx.notify();
    }
}

pub(crate) fn hourly(activity: &Activity) -> Vec<u32> {
    let mut total = vec![0; mallard_protocol::activity::HOURS];
    for caller in &activity.callers {
        for (slot, calls) in total.iter_mut().zip(&caller.per_hour) {
            *slot += calls;
        }
    }
    total
}

impl Focusable for ServerActivity {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ServerActivity {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = match self.shown {
            Shown::Health => self.render_health(cx).into_any_element(),
            Shown::Integrations => self.render_integrations(cx).into_any_element(),
        };
        div()
            .id("activity")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .bg(crate::app::theme::tokens(cx).surface())
            .child(page)
            .when_some(
                self.chosen
                    .as_ref()
                    .filter(|_| self.shown == Shown::Integrations),
                |el, caller| el.child(self.render_caller(caller, cx)),
            )
    }
}

fn page_column() -> Div {
    gpui_kit::component::v_flex()
        .w_full()
        .max_w(px(816.))
        .mx_auto()
        .px_8()
        .pt(px(72.))
        .pb_12()
}

fn local(at: time::OffsetDateTime) -> chrono::DateTime<chrono::Local> {
    use chrono::TimeZone as _;
    chrono::Local
        .timestamp_opt(at.unix_timestamp(), 0)
        .single()
        .unwrap_or_default()
}

fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
