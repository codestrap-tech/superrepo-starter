mod canvas;
mod clock;
mod detail;
mod graph;
mod layout;
mod node;
mod outputs;
mod page;
mod preview;
mod projects;
mod status;
mod storage;
mod viewport;

use std::time::Duration;

use gpui_kit::*;
use mallard_protocol::transforms::Graph;
use mallard_sources::lake::Lake;

pub(crate) use clock::{ago, clock};
pub(crate) use status::failing;

use detail::{Detail, DetailEvent};
use graph::{Node, ProjectGraph};
use layout::{NODE_H, NODE_W};
use outputs::Outputs;
use preview::{Preview, PreviewEvent};
use viewport::Viewport;

pub enum TransformsEvent {
    OpenTable(String),
}

impl EventEmitter<TransformsEvent> for Transforms {}

struct Drag {
    last: Point<Pixels>,
    moved: bool,
}

pub struct Transforms {
    lake: Lake,
    graph: Option<Graph>,
    error: Option<SharedString>,
    project: Option<String>,
    shown: Option<ProjectGraph>,
    viewport: Viewport,
    area: (f32, f32),
    origin: Point<Pixels>,
    selected: Option<String>,
    opening_project: bool,
    resume_fit: bool,
    reveal_pending: bool,
    detail: Option<(Entity<Detail>, Subscription)>,
    outputs: Option<Outputs>,
    preview: Option<(Entity<Preview>, Subscription)>,
    drag: Option<Drag>,
    hovered: Option<usize>,
    visible: bool,
    focus: FocusHandle,
    _load: Task<()>,
    _tick: Task<()>,
}

impl Transforms {
    pub fn new(lake: &Lake, cx: &mut Context<Self>) -> Self {
        Self {
            lake: lake.clone(),
            graph: None,
            error: None,
            project: None,
            shown: None,
            viewport: Viewport::default(),
            area: (0., 0.),
            origin: Point::default(),
            selected: None,
            opening_project: false,
            resume_fit: false,
            reveal_pending: false,
            detail: None,
            outputs: None,
            preview: None,
            drag: None,
            hovered: None,
            visible: false,
            focus: cx.focus_handle(),
            _load: Task::ready(()),
            _tick: Task::ready(()),
        }
    }

    pub fn set_lake(&mut self, lake: &Lake, cx: &mut Context<Self>) {
        self.lake = lake.clone();
        self.graph = None;
        self.error = None;
        self.project = None;
        self.shown = None;
        self.close(cx);
        self.load(cx);
    }

    pub fn graph(&self) -> Option<&Graph> {
        self.graph.as_ref()
    }

    pub(crate) fn failure(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    pub(crate) fn listed(&self) -> Option<Result<&Graph, SharedString>> {
        match (&self.graph, &self.error) {
            (Some(graph), _) => Some(Ok(graph)),
            (None, Some(why)) => Some(Err(why.clone())),
            (None, None) => None,
        }
    }

    pub fn project(&self) -> Option<&str> {
        self.project.as_deref()
    }

    pub fn detail(&self) -> Option<Entity<Detail>> {
        self.detail.as_ref().map(|(detail, _)| detail.clone())
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        let lake = self.lake.clone();
        let task = cx.background_spawn(crate::runtime::enter(
            async move { lake.transforms().await },
        ));
        self._load = cx.spawn(async move |this, cx| {
            let result = task.await;
            _ = this.update(cx, |this, cx| {
                match result {
                    Ok(graph) => this.apply(graph, cx),
                    Err(e) => this.error = Some(format!("{e:#}").into()),
                }
                cx.notify();
            });
        });
    }

    fn apply(&mut self, graph: Graph, cx: &mut Context<Self>) {
        let projects = graph::projects(&graph);
        if self.project.as_ref().is_none_or(|p| !projects.contains(p)) {
            self.project = graph
                .transforms
                .iter()
                .find(|t| failing(t))
                .map(|t| t.project.clone())
                .or_else(|| projects.first().cloned());
            self.viewport = Viewport::default();
            self.opening_project = true;
        }
        self.shown = self
            .project
            .as_ref()
            .map(|project| ProjectGraph::of(&graph, project));
        let writer = self
            .selected
            .as_ref()
            .and_then(|id| graph::find(&graph, id));
        match (writer, &self.detail) {
            (Some(summary), Some((detail, _))) => {
                let finished =
                    detail.update(cx, |detail, cx| detail.set_summary(summary, &graph, cx));
                if finished && let Some((preview, _)) = &self.preview {
                    preview.update(cx, |preview, cx| preview.load(cx));
                }
            }
            (None, Some(_)) => self.close(cx),
            _ => {}
        }
        self.graph = Some(graph);
        self.error = None;
    }

    pub fn show(&mut self, cx: &mut Context<Self>) {
        self.visible = true;
        self.load(cx);
        self._tick = cx.spawn(async move |this, cx| {
            let mut ticks = 0u32;
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                ticks += 1;
                let Ok(go) = this.update(cx, |this, cx| {
                    if !this.visible {
                        return false;
                    }
                    let active = this
                        .graph()
                        .is_some_and(|g| g.transforms.iter().any(|t| t.active_run.is_some()));
                    if (active && ticks.is_multiple_of(3)) || ticks.is_multiple_of(15) {
                        this.load(cx);
                    }
                    if active {
                        cx.notify();
                    }
                    true
                }) else {
                    break;
                };
                if !go {
                    break;
                }
            }
        });
    }

    pub fn hide(&mut self) {
        self.visible = false;
        self._tick = Task::ready(());
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    pub fn select_project(&mut self, project: &str, cx: &mut Context<Self>) {
        if self.project.as_deref() == Some(project) {
            return;
        }
        self.close(cx);
        self.project = Some(project.to_owned());
        self.opening_project = true;
        self.viewport = Viewport::default();
        self.shown = self.graph().map(|graph| ProjectGraph::of(graph, project));
        cx.notify();
    }

    fn open_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.opening_project) || self.selected.is_some() {
            return;
        }
        let Some(graph) = self.graph() else { return };
        let mut members = graph
            .transforms
            .iter()
            .filter(|t| Some(t.project.as_str()) == self.project());
        if let Some(only) = members.next()
            && members.next().is_none()
            && only.outputs.len() > 1
        {
            self.inspect(graph::id(only), None, window, cx);
        }
    }

    fn select_node(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.shown.as_ref().and_then(|view| view.nodes.get(ix)) {
            Some(Node::Transform { id, .. }) => self.inspect(id.clone(), None, window, cx),
            Some(Node::Input { table, .. }) => self.select(&table.clone(), window, cx),
            _ => {}
        }
    }

    pub fn select(&mut self, table: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(writer) = self.graph().and_then(|graph| graph::writer(graph, table)) {
            self.inspect(graph::id(writer), Some(table.to_owned()), window, cx);
        }
    }

    fn inspect(
        &mut self,
        id: String,
        table: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(summary) = self
            .graph()
            .and_then(|graph| graph::find(graph, &id))
            .cloned()
        else {
            return;
        };
        if self.project.as_ref() != Some(&summary.project) {
            self.select_project(&summary.project, cx);
        }
        if self.selected.as_ref() != Some(&id) {
            let lake = self.lake.clone();
            let graph = self.graph().expect("a project is shown");
            let detail = cx.new(|cx| Detail::new(lake, summary.clone(), graph, window, cx));
            let subscription = cx.subscribe_in(&detail, window, Self::on_detail_event);
            self.detail = Some((detail, subscription));
            self.outputs = (summary.outputs.len() > 1).then(|| Outputs::new(window, cx));
            self.selected = Some(id.clone());
            self.reveal_pending = true;
        }
        let output = match summary.outputs.as_slice() {
            [single] => Some(single.clone()),
            _ => table,
        };
        self.display_output(output, window, cx);
        self.reveal(&id);
    }

    fn display_output(
        &mut self,
        output: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(detail), Some(graph)) = (self.detail(), self.graph()) else {
            return;
        };
        if let Some(table) = &output
            && !detail.read(cx).summary().outputs.contains(table)
        {
            return;
        }
        detail.update(cx, |detail, cx| {
            detail.select_output(output.clone(), graph, cx)
        });
        self.preview = output.map(|table| {
            let lake = self.lake.clone();
            let id = detail.read(cx).id();
            let grouped = self.outputs.is_some();
            let preview = cx.new(|cx| Preview::new(lake, id, table, grouped, cx));
            let subscription = cx.subscribe_in(
                &preview,
                window,
                |this, _, event: &PreviewEvent, window, cx| match event {
                    PreviewEvent::Open(table) => cx.emit(TransformsEvent::OpenTable(table.clone())),
                    PreviewEvent::Back => this.display_output(None, window, cx),
                },
            );
            (preview, subscription)
        });
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn measured(&mut self, area: (f32, f32), cx: &mut Context<Self>) {
        if area == self.area {
            return;
        }
        self.area = area;
        if std::mem::take(&mut self.reveal_pending)
            && let Some(id) = self.selected.clone()
        {
            self.reveal(&id);
        }
        cx.notify();
    }

    fn reveal(&mut self, id: &str) {
        let Some(shown) = &self.shown else {
            return;
        };
        let Some(ix) = shown.position(id) else {
            return;
        };
        let spot = shown.layout.spots[ix];
        let area = self.area;
        if area.0 <= 0. {
            return;
        }
        if self.viewport.auto {
            let fit = Viewport::fit((shown.layout.width, shown.layout.height), area);
            if fit.scale >= 0.6 {
                return;
            }
            self.viewport = Viewport {
                scale: fit.scale.max(0.85),
                ..fit
            };
            self.resume_fit = true;
        } else if self
            .viewport
            .shows((spot.x, spot.y), (NODE_W, NODE_H), area)
        {
            return;
        }
        self.viewport
            .center_on((spot.x + NODE_W / 2., spot.y + NODE_H / 2.), area);
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.opening_project = false;
        self.detail = None;
        self.outputs = None;
        self.preview = None;
        if self.resume_fit {
            self.viewport.auto = true;
            self.resume_fit = false;
        }
        cx.notify();
    }

    fn on_detail_event(
        &mut self,
        _: &Entity<Detail>,
        event: &DetailEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            DetailEvent::Close => self.close(cx),
            DetailEvent::Changed => self.load(cx),
            DetailEvent::Select(id) => self.inspect(id.clone(), None, window, cx),
        }
    }
}

impl Focusable for Transforms {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
