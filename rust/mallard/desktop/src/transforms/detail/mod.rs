mod checks;
mod note;
mod runs;
mod schedule;
mod sql;
mod view;

use std::collections::HashMap;

use gpui_kit::{
    component::input::{EditorState, InputEvent, InputState},
    *,
};
use mallard_protocol::transforms::{
    EditTransform, Graph, Run, RunState, RunStep, Schedule, SetSchedule, SetSeverity, Severity,
    Storage, Transform, TransformSummary,
};
use mallard_sources::{Refused, lake::Lake};
use uuid::Uuid;

use super::graph;

pub enum DetailEvent {
    Close,
    Changed,
    Select(String),
}

impl EventEmitter<DetailEvent> for Detail {}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Overview,
    Sql,
    Checks,
    Runs,
}

type Loaded<T> = Option<Result<T, SharedString>>;

fn listing_error(error: &str) -> bool {
    error.starts_with("list prefix ")
}

fn empty_scan(run: &Run) -> bool {
    run.state == RunState::Succeeded && run.files_loaded == Some(0)
}

pub struct Detail {
    lake: Lake,
    window: AnyWindowHandle,
    summary: TransformSummary,
    waiting: Vec<String>,
    output: Option<String>,
    copies: Vec<(Storage, usize)>,
    issue: Loaded<Run>,
    show_error: bool,
    check_sql: Option<(usize, Entity<EditorState>)>,
    can_run: bool,
    can_edit: bool,
    transform: Loaded<Transform>,
    runs: Loaded<Vec<Run>>,
    older: Option<Uuid>,
    expanded: Option<Uuid>,
    steps: HashMap<Uuid, Result<Vec<RunStep>, SharedString>>,
    tab: Tab,
    editor: Entity<EditorState>,
    editing: bool,
    saving: bool,
    conflict: bool,
    notice: Option<SharedString>,
    problem: Option<SharedString>,
    every: Entity<InputState>,
    starting: bool,
    scroll: ScrollHandle,
    _load: Task<()>,
    _runs: Task<()>,
    _steps: HashMap<Uuid, Task<()>>,
    _issue: Task<()>,
    _action: Task<()>,
    _subscription: Subscription,
}

impl Detail {
    pub fn new(
        lake: Lake,
        summary: TransformSummary,
        graph: &Graph,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language("sql")
                .line_number(false)
                .soft_wrap(true);
            state.set_readonly(true, cx);
            state
        });
        let minutes = match summary.schedule {
            Schedule::Every { seconds } => (seconds / 60).max(1),
            _ => 60,
        };
        let every = cx.new(|cx| InputState::new(window, cx).default_value(minutes.to_string()));
        let subscription = cx.subscribe(&every, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.set_every(cx);
            }
        });
        let mut detail = Self {
            lake,
            window: window.window_handle(),
            waiting: graph::waiting(graph, &graph::id(&summary)),
            output: None,
            copies: graph::copies(graph, &summary.outputs),
            issue: None,
            show_error: false,
            check_sql: None,
            summary,
            can_run: graph.can_run,
            can_edit: graph.can_edit,
            transform: None,
            runs: None,
            older: None,
            expanded: None,
            steps: HashMap::new(),
            tab: Tab::Overview,
            editor,
            editing: false,
            saving: false,
            conflict: false,
            notice: None,
            problem: None,
            every,
            starting: false,
            scroll: ScrollHandle::default(),
            _load: Task::ready(()),
            _runs: Task::ready(()),
            _steps: HashMap::new(),
            _issue: Task::ready(()),
            _action: Task::ready(()),
            _subscription: subscription,
        };
        detail.refresh(cx);
        detail
    }

    pub fn id(&self) -> String {
        graph::id(&self.summary)
    }

    pub fn summary(&self) -> &TransformSummary {
        &self.summary
    }

    pub fn is_editing(&self) -> bool {
        self.editing
    }

    pub fn problem(&self) -> Option<&SharedString> {
        self.problem.as_ref()
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load_transform(cx);
        if !self.can_run {
            return;
        }
        self.load_runs(None, cx);
        if let Some(run) = self.summary.last_run.as_ref() {
            let current_issue = if self.summary.consecutive_failures > 0 {
                run.state == RunState::Failed
            } else {
                self.summary.warning && run.warning
            };
            if current_issue {
                self.issue = Some(Ok(run.clone()));
            }
            if !self.has_issue() || current_issue {
                self.load_steps(run.id, cx);
            }
        }
    }

    fn has_issue(&self) -> bool {
        self.summary.consecutive_failures > 0 || self.summary.warning
    }

    fn result_run(&self) -> Option<&Run> {
        if self.has_issue() {
            self.issue.as_ref()?.as_ref().ok()
        } else {
            self.summary.last_run.as_ref()
        }
    }

    fn update_copies(&mut self, graph: &Graph) {
        let outputs = self
            .output
            .as_ref()
            .map(std::slice::from_ref)
            .unwrap_or(&self.summary.outputs);
        self.copies = graph::copies(graph, outputs);
    }

    pub(super) fn select_output(
        &mut self,
        table: Option<String>,
        graph: &Graph,
        cx: &mut Context<Self>,
    ) {
        self.output = table;
        self.update_copies(graph);
        cx.notify();
    }

    fn switch(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.scroll.set_offset(Default::default());
        cx.notify();
    }

    pub fn set_summary(
        &mut self,
        summary: &TransformSummary,
        graph: &Graph,
        cx: &mut Context<Self>,
    ) -> bool {
        let run = |s: &TransformSummary| s.last_run.as_ref().map(|r| r.id);
        let finished = run(summary) != run(&self.summary);
        let changed = finished
            || summary.version != self.summary.version
            || summary.active_run.as_ref().map(|r| (r.id, r.state))
                != self.summary.active_run.as_ref().map(|r| (r.id, r.state));
        if self.summary.consecutive_failures != summary.consecutive_failures
            || self.summary.warning != summary.warning
            || (finished
                && summary
                    .last_run
                    .as_ref()
                    .is_some_and(|r| r.state == RunState::Failed || r.warning))
        {
            self.issue = None;
            self._issue = Task::ready(());
            self.show_error = false;
        }
        self.summary = summary.clone();
        self.waiting = graph::waiting(graph, &self.id());
        self.update_copies(graph);
        if changed {
            self.refresh(cx);
        }
        cx.notify();
        finished
    }

    fn load_transform(&mut self, cx: &mut Context<Self>) {
        let (lake, id) = (self.lake.clone(), self.id());
        let task = cx.background_spawn(crate::runtime::enter(
            async move { lake.transform(&id).await },
        ));
        self._load = cx.spawn(async move |this, cx| {
            let result = task.await;
            _ = this.update(cx, |this, cx| match result {
                Ok(transform) => this.show(transform, cx),
                Err(e) if this.transform.is_none() => {
                    this.transform = Some(Err(format!("{e:#}").into()));
                    cx.notify();
                }
                Err(_) => {}
            });
        });
    }

    fn show(&mut self, transform: Transform, cx: &mut Context<Self>) {
        if !self.editing {
            self.set_editor(transform.sql.clone(), true, cx);
        }
        if self.version() != transform.summary.version {
            self.check_sql = None;
        }
        self.summary = transform.summary.clone();
        self.transform = Some(Ok(transform));
        cx.notify();
    }

    fn set_editor(&self, sql: String, readonly: bool, cx: &mut Context<Self>) {
        let editor = self.editor.clone();
        _ = self.window.update(cx, |_, window, cx| {
            editor.update(cx, |editor, cx| {
                editor.set_value(sql, window, cx);
                editor.set_readonly(readonly, cx);
            });
        });
    }

    fn load_runs(&mut self, cursor: Option<Uuid>, cx: &mut Context<Self>) {
        let (lake, id) = (self.lake.clone(), self.id());
        let task = cx.background_spawn(crate::runtime::enter(async move {
            lake.transform_runs(&id, cursor).await
        }));
        self._runs = cx.spawn(async move |this, cx| {
            let result = task.await;
            _ = this.update(cx, |this, cx| {
                match result {
                    Ok(page) => {
                        if cursor.is_none()
                            && this.has_issue()
                            && !matches!(this.issue, Some(Ok(_)))
                        {
                            this.find_issue(&page.runs, page.next_cursor, cx);
                        }
                        let mut runs = match (cursor, this.runs.take()) {
                            (Some(_), Some(Ok(runs))) => runs,
                            _ => Vec::new(),
                        };
                        runs.extend(page.runs);
                        this.runs = Some(Ok(runs));
                        this.older = page.next_cursor;
                    }
                    Err(e) if cursor.is_none() => this.runs = Some(Err(format!("{e:#}").into())),
                    Err(e) => this.problem = Some(format!("{e:#}").into()),
                }
                cx.notify();
            });
        });
    }

    fn find_issue(&mut self, runs: &[Run], mut cursor: Option<Uuid>, cx: &mut Context<Self>) {
        let failure = self.summary.consecutive_failures > 0;
        let listed = self.summary.last_run.as_ref().is_some_and(empty_scan);
        let matches = move |run: &&Run| {
            if failure {
                run.state == RunState::Failed
                    && !(listed && run.error.as_deref().is_some_and(listing_error))
            } else {
                run.warning
            }
        };
        if let Some(run) = runs.iter().find(matches) {
            self.issue = Some(Ok(run.clone()));
            self.load_steps(run.id, cx);
            return;
        }
        let (lake, id) = (self.lake.clone(), self.id());
        let task = cx.background_spawn(crate::runtime::enter(async move {
            while let Some(before) = cursor {
                let page = lake.transform_runs(&id, Some(before)).await?;
                if let Some(run) = page.runs.iter().find(matches) {
                    return Ok(run.clone());
                }
                cursor = page.next_cursor.filter(|next| *next != before);
            }
            anyhow::bail!("The run is no longer in the available history.")
        }));
        self._issue = cx.spawn(async move |this, cx| {
            let result = task.await;
            _ = this.update(cx, |this, cx| {
                if let Ok(run) = &result {
                    this.load_steps(run.id, cx);
                }
                this.issue = Some(result.map_err(|e| format!("{e:#}").into()));
                cx.notify();
            });
        });
    }

    fn load_steps(&mut self, run: Uuid, cx: &mut Context<Self>) {
        if self._steps.contains_key(&run) {
            return;
        }
        let (lake, id) = (self.lake.clone(), self.id());
        let task = cx.background_spawn(crate::runtime::enter(async move {
            lake.transform_run(&id, run).await
        }));
        let fetch = cx.spawn(async move |this, cx| {
            let result = task.await;
            _ = this.update(cx, |this, cx| {
                let steps = result
                    .map(|detail| detail.steps)
                    .map_err(|e| format!("{e:#}").into());
                this._steps.remove(&run);
                this.steps.insert(run, steps);
                cx.notify();
            });
        });
        self._steps.insert(run, fetch);
    }

    fn toggle_run(&mut self, run: Uuid, cx: &mut Context<Self>) {
        if self.expanded == Some(run) {
            self.expanded = None;
        } else {
            self.expanded = Some(run);
            if !matches!(self.steps.get(&run), Some(Ok(_))) {
                self.load_steps(run, cx);
            }
        }
        cx.notify();
    }

    fn version(&self) -> i64 {
        match &self.transform {
            Some(Ok(transform)) => transform.summary.version,
            _ => self.summary.version,
        }
    }

    fn run_now(&mut self, cx: &mut Context<Self>) {
        let (lake, id) = (self.lake.clone(), self.id());
        self.starting = true;
        self.problem = None;
        let task = cx.background_spawn(crate::runtime::enter(async move {
            lake.run_transform(&id).await
        }));
        self._action = cx.spawn(async move |this, cx| {
            let result = task.await;
            _ = this.update(cx, |this, cx| {
                this.starting = false;
                match result {
                    Ok(run) => {
                        this.summary.active_run = Some(run);
                        cx.emit(DetailEvent::Changed);
                    }
                    Err(e) => this.problem = Some(format!("{e:#}").into()),
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    fn apply(
        &mut self,
        change: impl Future<Output = anyhow::Result<Transform>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.saving = true;
        self.problem = None;
        self.notice = None;
        let task = cx.background_spawn(crate::runtime::enter(change));
        self._action = cx.spawn(async move |this, cx| {
            let result = task.await;
            _ = this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(transform) => {
                        this.editing = false;
                        this.conflict = false;
                        this.show(transform, cx);
                        cx.emit(DetailEvent::Changed);
                    }
                    Err(e) => {
                        this.conflict = e
                            .downcast_ref::<Refused>()
                            .is_some_and(|refused| refused.status == 409);
                        this.problem = Some(format!("{e:#}").into());
                    }
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    fn set_schedule(&mut self, schedule: Schedule, cx: &mut Context<Self>) {
        let body = SetSchedule {
            version: self.version(),
            schedule,
        };
        let (lake, id) = (self.lake.clone(), self.id());
        self.apply(async move { lake.set_schedule(&id, &body).await }, cx);
    }

    fn set_every(&mut self, cx: &mut Context<Self>) {
        if !self.can_edit || self.editing || self.saving {
            return;
        }
        let typed = self.every.read(cx).value();
        match typed.trim().parse::<u32>() {
            Ok(minutes) if minutes > 0 => self.set_schedule(
                Schedule::Every {
                    seconds: minutes * 60,
                },
                cx,
            ),
            _ => {
                self.problem = Some("Enter a whole number of minutes, such as 30.".into());
                cx.notify();
            }
        }
    }

    fn set_severity(&mut self, check: String, severity: Severity, cx: &mut Context<Self>) {
        let body = SetSeverity {
            version: self.version(),
            severity,
        };
        let (lake, id) = (self.lake.clone(), self.id());
        self.apply(
            async move { lake.set_severity(&id, &check, &body).await },
            cx,
        );
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = true;
        self.conflict = false;
        self.problem = None;
        self.notice = None;
        self.editor.update(cx, |editor, cx| {
            editor.set_readonly(false, cx);
            editor.focus(window, cx);
        });
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.editing = false;
        self.conflict = false;
        self.problem = None;
        self.notice = None;
        if let Some(Ok(transform)) = &self.transform {
            self.set_editor(transform.sql.clone(), true, cx);
        }
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let body = EditTransform {
            version: self.version(),
            sql: Some(self.editor.read(cx).value().to_string()),
            checks: None,
        };
        let (lake, id) = (self.lake.clone(), self.id());
        self.apply(async move { lake.edit_transform(&id, &body).await }, cx);
    }

    fn reload_after_conflict(&mut self, cx: &mut Context<Self>) {
        let (lake, id) = (self.lake.clone(), self.id());
        let task = cx.background_spawn(crate::runtime::enter(
            async move { lake.transform(&id).await },
        ));
        self._load = cx.spawn(async move |this, cx| {
            let result = task.await;
            _ = this.update(cx, |this, cx| {
                match result {
                    Ok(transform) => {
                        this.conflict = false;
                        this.problem = None;
                        this.notice = Some(
                            format!(
                                "Loaded version {}, saved by {} {}. Your edit is unchanged; save to replace it.",
                                transform.summary.version,
                                transform.updated_by,
                                super::clock::ago(transform.updated_at)
                            )
                            .into(),
                        );
                        this.show(transform, cx);
                    }
                    Err(e) => this.problem = Some(format!("{e:#}").into()),
                }
                cx.notify();
            });
        });
    }
}
