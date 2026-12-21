pub const ASK_BILL: &str = ask_bill!();
pub const NOTEBOOK: &str = notebook!();

mod catalog_actions;
mod catalog_search;
pub(super) mod commands;
mod history;
mod item_menu;
mod pages;
mod palette;
mod query_files;
mod side_panel;
mod sidebar;
mod status_bar;
mod tabs;
mod title_bar;
use catalog_search::{CatalogRow, CatalogSearch};
pub(crate) use commands::Command;
use query_files::TabRename;

use std::{
    collections::HashMap,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use gpui_kit::{
    TestSupportExt as _,
    base::TestTextExt as _,
    component::{
        ActiveTheme as _, Icon, IconName, Sizable as _, Theme, ThemeMode, TitleBar,
        button::Button,
        h_flex,
        input::{Input, InputEvent, InputState},
        kbd::Kbd,
        list::ListItem,
        popover::Popover,
        resizable::{ResizableState, h_resizable, resizable_panel},
        tab::{Tab, TabBar},
        tooltip::Tooltip,
        tree::{TreeItem, TreeState, tree},
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};

use mallard_sources::{Location, Source, lake::Lake};

use crate::{
    app::keys,
    app::saved::{self, Appearance, DEFAULT_URL, HISTORY, Ran, RanOutcome, Saved, SavedTab, Store},
    app::theme::{Controls as _, Tabs as _, tokens},
    art::bill::Bill,
    ask::{AskPanel, agents::AgentChoice},
    notebook::Notebook,
    notebook::journal::Journal,
    sources::accounts::Kind,
    sources::source_picker::{SourcePicker, SourcePickerEvent},
    transforms::Transforms,
    workbench::catalog::{self, Catalog},
    workbench::completion::Words,
    workbench::local::Local,
    workbench::saved_queries,
    workbench::tab::{Checker, QueryTab, Session, TabEvent, Tone, count_rows, seconds},
};

pub const MIN_WINDOW_SIZE: Size<Pixels> = size(px(900.), px(640.));

pub fn window_options(bounds: WindowBounds) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(bounds),
        window_min_size: Some(MIN_WINDOW_SIZE),
        #[cfg(target_os = "linux")]
        window_decorations: Some(WindowDecorations::Client),
        titlebar: Some(TitlebarOptions {
            traffic_light_position: Some(point(px(16.), px(18.))),
            ..TitleBar::title_bar_options()
        }),
        ..TitleBar::window_options()
    }
}

fn saved_tab(tab: &QueryTab, cx: &App) -> SavedTab {
    SavedTab {
        path: tab.file.as_ref().map(|file| file.path.clone()),
        title: tab.title.to_string(),
        sql: tab.sql(cx),
        source: Some(tab.location()),
    }
}

fn default_lake() -> Lake {
    Lake::new(DEFAULT_URL, true).expect("the default server address is valid")
}

fn saved_lake(sources: &[Location]) -> Option<Lake> {
    sources.iter().find_map(|s| match s {
        Location::Lake(url) => Lake::new(url, true).ok(),
        _ => None,
    })
}

struct Known {
    source: Source,
    catalog: Option<Arc<Catalog>>,
    checker: Option<Checker>,
}

const CONTEXT: &str = "Mallard";

pub fn init(cx: &mut App) {
    crate::app::theme::init(cx);
    commands::init(cx);
    super::menus::init(cx);
}

pub enum CatalogState {
    Loading,
    Ready(Arc<Catalog>),
    Failed(SharedString),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sidebar {
    Catalog,
    SavedQueries,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Page {
    Home,
    Explore,
    Transforms,
    Bill,
    Health,
    Integrations,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AskView {
    Ask,
    Journeys,
}

const ASK_PANEL_MIN: Pixels = px(280.);
const WORK_MIN_BESIDE_ASK: Pixels = px(360.);

#[derive(Clone, Copy, PartialEq)]
enum Entries {
    History,
    SavedQueries,
    Journeys,
}

pub struct MallardWindow {
    pub page: Page,
    home: Entity<crate::home::Home>,
    bill_page: Entity<crate::bill_page::BillPage>,
    activity: Entity<crate::activity::ServerActivity>,
    pub tabs: Vec<Entity<QueryTab>>,
    pub active: usize,
    pub history: Vec<Ran>,
    pub sidebar: Sidebar,
    pub history_open: bool,
    pub ask_panel: Option<AskView>,
    pub tree: Entity<TreeState>,
    pub catalog: CatalogState,
    layout: Entity<ResizableState>,
    tab_scroll: ScrollHandle,
    session_error: Option<(SharedString, SessionIssue)>,
    discard_on_close: bool,
    pub local: Local,
    lake: Option<Lake>,
    known: HashMap<Location, Known>,
    shown: Location,
    notebook: Entity<Notebook>,
    pub transforms: Entity<Transforms>,
    pub ask: Entity<AskPanel>,
    status_bill: Entity<Bill>,
    panel_bill: Entity<Bill>,
    ask_button_focus: FocusHandle,
    appearance: Option<Appearance>,
    search: CatalogSearch,
    menus: item_menu::ItemMenus,
    rows: Rc<Vec<CatalogRow>>,
    store: Store,
    catalog_task: Task<()>,
    _clock: Task<()>,
    save_task: Task<()>,
    saves: u64,
    tab_subscriptions: HashMap<EntityId, [Subscription; 2]>,
    closed: Vec<(usize, SavedTab)>,
    _subscriptions: Vec<Subscription>,
    renaming: Option<TabRename>,
    pub source_picker: Entity<SourcePicker>,
}

#[derive(Clone, Copy, PartialEq)]
enum SessionIssue {
    Restore,
    Save,
    Close,
    PausedClose,
}

impl Drop for MallardWindow {
    fn drop(&mut self) {
        self.local.close();
    }
}

impl MallardWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let url = std::env::var("MALLARD_URL").ok();
        Self::open(url, DEFAULT_URL, Store::standard(), window, cx)
    }

    pub fn open(
        url: Option<String>,
        default_url: &str,
        store: Store,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_window_appearance(window, |this, window, cx| {
            if this.appearance.is_none() {
                Theme::sync_system_appearance(Some(window), cx)
            }
        })
        .detach();
        let view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            view.upgrade()
                .is_none_or(|view| view.update(cx, |this, cx| this.can_close(cx)))
        });
        cx.on_app_quit(|this, cx| {
            this.shut_down(cx);
            async {}
        })
        .detach();
        let (saved, warning) = store.restore();
        let Saved {
            tabs,
            active,
            history,
            mut sources,
            source,
            agent,
            accounts,
            appearance,
        } = saved;
        let selected = url
            .map(Location::Lake)
            .or(source)
            .or_else(|| sources.first().cloned());
        let (current, invalid) = match selected.as_ref().map(crate::sources::open).transpose() {
            Ok(source) => (source, None),
            Err(error) => (None, Some(error)),
        };
        if let Some(source) = &current
            && !sources.contains(&source.location())
        {
            sources.push(source.location());
        }
        let lake = match &current {
            Some(Source::Lake(lake)) => Some(lake.clone()),
            _ => saved_lake(&sources),
        };
        let initial = lake
            .clone()
            .unwrap_or_else(|| Lake::new(default_url, true).expect("valid default lake URL"));
        let current = current.unwrap_or_else(|| Source::Lake(initial.clone()));
        let location = current.location();
        let tree = cx.new(|cx| TreeState::new(cx));
        let menus = item_menu::ItemMenus::new(cx);
        let journal = Journal::open(store.journal_path());
        let notebook = cx.new(|cx| Notebook::new(lake.as_ref(), journal, menus.anchor.clone(), cx));
        let transforms = cx.new(|cx| Transforms::new(&initial, cx));
        let activity = cx.new(|cx| crate::activity::ServerActivity::new(&initial, cx));
        let home = cx.new(|cx| {
            crate::home::Home::new(notebook.clone(), transforms.clone(), activity.clone(), cx)
        });
        let ask = cx.new(|_| AskPanel::new(agent, accounts, current.clone()));
        let source_picker = cx.new(|_| SourcePicker::new(sources, location.clone()));
        let bill_page =
            cx.new(|cx| crate::bill_page::BillPage::new(ask.clone(), notebook.clone(), cx));
        let status_bill = cx.new(|_| Bill::new(px(18.)));
        let ask_button_focus = cx.focus_handle();
        let layout = cx.new(|_| ResizableState::default());
        let subscriptions = vec![
            cx.on_blur(&tree.focus_handle(cx), window, |this, _, cx| {
                this.search.browsing_from_field = false;
                cx.notify();
            }),
            cx.observe(&tree, |_, _, cx| cx.notify()),
            cx.subscribe(&tree, Self::on_tree_event),
            cx.on_focus_out(&menus.history.focus, window, |this, _, _, cx| {
                if !this.menus.is_open() {
                    this.close_history();
                    cx.notify();
                }
            }),
            cx.on_focus_in(&ask_button_focus, window, |this, window, cx| {
                if window.last_input_was_keyboard() {
                    this.status_bill.update(cx, |bill, cx| bill.chatter(cx));
                }
            }),
            cx.observe(&layout, |this, _, cx| {
                this.tab_scroll.scroll_to_item(this.active);
                cx.notify();
            }),
            cx.subscribe_in(&notebook, window, Self::on_notebook_event),
            cx.observe(&transforms, |_, _, cx| cx.notify()),
            cx.observe(&activity, |_, _, cx| cx.notify()),
            cx.subscribe_in(&transforms, window, Self::on_transforms_event),
            cx.subscribe_in(&ask, window, Self::on_ask_event),
            cx.subscribe_in(&source_picker, window, Self::on_source_picker_event),
            cx.subscribe_in(&bill_page, window, Self::on_bill_page_event),
        ];
        let mut this = Self {
            page: Page::Home,
            home,
            bill_page,
            activity,
            tabs: vec![],
            active: 0,
            history,
            sidebar: Sidebar::Catalog,
            tree,
            catalog: CatalogState::Loading,
            layout,
            tab_scroll: ScrollHandle::default(),
            session_error: None,
            discard_on_close: false,
            notebook,
            transforms,
            ask,
            status_bill,
            panel_bill: cx.new(|_| Bill::new(px(22.))),
            ask_button_focus,
            appearance,
            local: Local::default(),
            lake,
            known: HashMap::from([(
                location.clone(),
                Known {
                    source: current.clone(),
                    catalog: None,
                    checker: None,
                },
            )]),
            shown: location.clone(),
            rows: Rc::default(),
            search: CatalogSearch::new(window, cx),
            menus,
            saves: store.last_saved(),
            store,
            catalog_task: Task::ready(()),
            _clock: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_secs(60))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }),
            save_task: Task::ready(()),
            tab_subscriptions: HashMap::new(),
            closed: Vec::new(),
            _subscriptions: subscriptions,
            renaming: None,
            source_picker,
            history_open: false,
            ask_panel: None,
        };
        let tabs = if tabs.is_empty() {
            vec![SavedTab {
                path: None,
                title: "Query 1".into(),
                sql: String::new(),
                source: None,
            }]
        } else {
            tabs
        };
        for mut tab in tabs {
            tab.source.get_or_insert_with(|| location.clone());
            this.restore_tab(tab, window, cx);
        }
        this.active = active.min(this.tabs.len() - 1);
        this.tab_scroll.scroll_to_item(this.active);
        this.focus_home(window, cx);
        this.shown = this.active_tab().read(cx).location();
        this.apply_appearance(window, cx);
        if selected.is_none() {
            this.check_default(window, cx);
        } else if invalid.is_some() && this.lake.is_none() {
            window.set_window_title("Mallard");
            if let Some(Location::Foundry(stack)) = selected {
                this.source_picker.update(cx, |picker, cx| {
                    picker.ask_for_foundry(Some(stack), None, window, cx)
                });
            }
        } else {
            this.show_source(true, window, cx);
            this.refresh_home(cx);
        }
        this.session_error = warning
            .or(invalid)
            .map(|s| (s.into(), SessionIssue::Restore))
            .or(this.session_error.take());
        this
    }

    fn check_default(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.set_window_title("Mallard");
        let source = self.source(cx);
        let check = cx.background_spawn(crate::runtime::enter(async move {
            source.check().await.is_ok()
        }));
        self.catalog_task = cx.spawn_in(window, async move |this, cx| {
            if check.await {
                _ = this.update_in(cx, |this, window, cx| {
                    let picker = this.source_picker.read(cx);
                    if picker.sources.is_empty() && !picker.open {
                        this.show_source(true, window, cx);
                        this.refresh_home(cx);
                    }
                });
            }
        });
    }

    fn resolve(&mut self, location: &Location) -> Source {
        self.try_resolve(location).unwrap_or_else(|e| {
            self.session_error = Some((e.into(), SessionIssue::Restore));
            Source::Lake(default_lake())
        })
    }

    fn try_resolve(&mut self, location: &Location) -> Result<Source, String> {
        if let Some(known) = self.known.get(location) {
            return Ok(known.source.clone());
        }
        let source = crate::sources::open(location)?;
        self.known.insert(
            source.location(),
            Known {
                source: source.clone(),
                catalog: None,
                checker: None,
            },
        );
        Ok(source)
    }

    pub(super) fn checker_for(&self, location: &Location) -> Option<Checker> {
        self.known.get(location)?.checker.clone()
    }

    pub(super) fn known_catalog(&self, location: &Location) -> Option<Arc<Catalog>> {
        self.known.get(location)?.catalog.clone()
    }

    pub fn source(&self, cx: &App) -> Source {
        self.tabs
            .get(self.active)
            .map(|tab| tab.read(cx).source().clone())
            .unwrap_or_else(|| self.known[&self.shown].source.clone())
    }

    fn show_source(&mut self, initial: bool, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.source(cx);
        let location = source.location();
        if !initial && location == self.shown {
            return;
        }
        self.shown = location.clone();
        window.set_window_title(&format!("Mallard — {}", location.name()));
        self.source_picker
            .update(cx, |picker, cx| picker.set_current(location.clone(), cx));
        match self.known_catalog(&location) {
            Some(catalog) => self.show_catalog(catalog, false, cx),
            None => self.load_catalog(cx),
        }
        if let Source::Lake(lake) = &source {
            if self
                .lake
                .as_ref()
                .is_some_and(|server| server.base() == lake.base())
            {
                self.load_freshness(cx);
            } else {
                self.set_lake(Some(lake.clone()), cx);
            }
        }
        if self
            .ask
            .update(cx, |ask, cx| ask.set_source(source, window, cx))
        {
            self.unfollow(cx);
        }
        cx.notify();
    }

    fn set_lake(&mut self, lake: Option<Lake>, cx: &mut Context<Self>) {
        self.lake = lake;
        self.notebook
            .update(cx, |notebook, cx| notebook.set_lake(self.lake.as_ref(), cx));
        if let Some(lake) = &self.lake {
            self.transforms
                .update(cx, |transforms, cx| transforms.set_lake(lake, cx));
            self.activity
                .update(cx, |activity, cx| activity.set_lake(lake, cx));
        }
        cx.notify();
    }

    pub fn remove_source(&mut self, location: &Location, cx: &mut Context<Self>) {
        if *location == self.shown {
            return;
        }
        let source = self.source(cx);
        let checker = self.checker_for(&self.shown);
        for tab in &self.tabs {
            if tab.read(cx).location() == *location {
                tab.update(cx, |tab, cx| {
                    tab.set_source(source.clone(), checker.clone(), cx)
                });
            }
        }
        for (_, closed) in &mut self.closed {
            if closed.source.as_ref() == Some(location) {
                closed.source = Some(self.shown.clone());
            }
        }
        self.known.remove(location);
        self.source_picker
            .update(cx, |picker, cx| picker.remove_source(location, cx));
        if matches!(location, Location::Lake(url) if self.lake.as_ref().is_some_and(|lake| lake.base() == url))
        {
            let lake = saved_lake(&self.source_picker.read(cx).sources);
            self.set_lake(lake, cx);
        }
    }

    pub fn switch_source(
        &mut self,
        location: &Location,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = match self.try_resolve(location) {
            Ok(source) => source,
            Err(error) => {
                if let Location::Foundry(url) = location {
                    self.source_picker.update(cx, |picker, cx| {
                        picker.ask_for_foundry(Some(url.clone()), Some(error.into()), window, cx)
                    });
                } else {
                    self.session_error = Some((error.into(), SessionIssue::Restore));
                }
                cx.notify();
                return;
            }
        };
        let checker = self.checker_for(&source.location());
        let first = !self.source_picker.read(cx).has_current();
        for (ix, tab) in self.tabs.iter().enumerate() {
            if ix == self.active || (first && tab.read(cx).location() == self.shown) {
                tab.update(cx, |tab, cx| {
                    tab.set_source(source.clone(), checker.clone(), cx)
                });
            }
        }
        self.show_source(first, window, cx);
        if first {
            self.show_page(Page::Explore, window, cx);
        }
        self.source_picker.update(cx, |picker, cx| picker.close(cx));
        self.focus_active(window, cx);
        self.save_soon(cx);
        cx.notify();
    }

    fn on_source_picker_event(
        &mut self,
        _: &Entity<SourcePicker>,
        event: &SourcePickerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SourcePickerEvent::Switch(location) => self.switch_source(location, window, cx),
            SourcePickerEvent::Remove(location) => self.remove_source(location, cx),
            SourcePickerEvent::Changed => self.save_soon(cx),
            SourcePickerEvent::ConnectFoundry => {
                let account = self.ask.read(cx).account(Kind::FoundryToken);
                self.source_picker
                    .update(cx, |picker, cx| picker.connect_foundry(account, window, cx));
            }
            SourcePickerEvent::FoundryAccount(account) => {
                if let Some(stack) = account.stack() {
                    self.known.remove(&Location::Foundry(stack.to_owned()));
                }
                self.ask
                    .update(cx, |ask, cx| ask.set_account(account.clone(), cx));
                self.save_soon(cx);
            }
        }
    }

    pub fn saved(&self, cx: &App) -> Saved {
        let picker = self.source_picker.read(cx);
        let source = picker.has_current().then(|| self.shown.clone());
        Saved {
            tabs: self
                .tabs
                .iter()
                .map(|tab| {
                    let mut saved = saved_tab(tab.read(cx), cx);
                    if source.is_none() && saved.source.as_ref() == Some(&self.shown) {
                        saved.source = None;
                    }
                    saved
                })
                .collect(),
            active: self.active,
            history: self.history.clone(),
            source,
            sources: picker.sources.clone(),
            agent: self.ask.read(cx).agent.clone(),
            accounts: self.ask.read(cx).accounts.clone(),
            appearance: self.appearance,
        }
    }

    fn save_soon(&mut self, cx: &mut Context<Self>) {
        self.save_task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let Ok((store, seq, saved)) = this.update(cx, |this, cx| this.snapshot(cx)) else {
                return;
            };
            let result = cx
                .background_spawn(async move { store.save(seq, &saved) })
                .await;
            _ = this.update(cx, |this, cx| {
                if this.saves == seq {
                    this.saved_result(result, SessionIssue::Save, cx);
                }
            });
        });
    }

    pub fn shut_down(&mut self, cx: &mut App) {
        self.ask.update(cx, |ask, _| ask.end());
        if !self.discard_on_close
            && let Err(e) = self.save_now(cx)
        {
            eprintln!(
                "Mallard couldn’t save the session. Check your data folder’s permissions. {e:#}"
            );
        }
        self.local.close();
    }

    fn can_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.discard_on_close {
            return true;
        }
        let result = self.save_now(cx);
        let saved = result.is_ok();
        self.saved_result(result, SessionIssue::Close, cx);
        saved
    }

    fn save_now(&mut self, cx: &App) -> anyhow::Result<()> {
        self.save_task = Task::ready(());
        let (store, seq, saved) = self.snapshot(cx);
        store.save(seq, &saved)
    }

    fn saved_result(
        &mut self,
        result: anyhow::Result<()>,
        issue: SessionIssue,
        cx: &mut Context<Self>,
    ) {
        match result {
            Err(e) if self.store.saving_paused() => {
                if issue == SessionIssue::Close {
                    self.session_error = Some((e.to_string().into(), SessionIssue::PausedClose));
                } else if self.session_error.is_none() {
                    self.session_error = Some((e.to_string().into(), SessionIssue::Restore));
                }
            }
            Err(e) => {
                let message = format!(
                    "Couldn’t save this session. {} Check your data folder’s permissions and available space, then retry.",
                    crate::plain_errors::file_cause(e.as_ref())
                );
                self.session_error = Some((message.into(), issue));
            }
            Ok(()) if !matches!(self.session_error, Some((_, SessionIssue::Restore))) => {
                self.session_error = None;
            }
            Ok(()) => {}
        }
        cx.notify();
    }

    fn render_session_error(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let (message, issue) = self.session_error.clone()?;
        let buttons = issue.actions().map(|entry| {
            let id = if entry.command == Command::DiscardSession {
                "discard-session"
            } else {
                "recover-session"
            };
            crate::app::feedback::action(id, entry.control, entry.command)
        });
        Some(
            crate::app::feedback::problem("session-error", message, cx)
                .child(h_flex().gap_2().children(buttons)),
        )
    }

    fn snapshot(&mut self, cx: &App) -> (Store, u64, Saved) {
        self.saves += 1;
        (self.store.clone(), self.saves, self.saved(cx))
    }

    fn apply_appearance(&self, window: &mut Window, cx: &mut App) {
        match self.appearance {
            Some(Appearance::Light) => Theme::change(ThemeMode::Light, Some(window), cx),
            Some(Appearance::Dark) => Theme::change(ThemeMode::Dark, Some(window), cx),
            None => Theme::sync_system_appearance(Some(window), cx),
        }
    }

    pub(super) fn set_appearance(
        &mut self,
        appearance: Option<Appearance>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.appearance = appearance;
        self.apply_appearance(window, cx);
        self.save_soon(cx);
    }
}

fn ago(at: u64, now: u64) -> String {
    match now.saturating_sub(at) {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 86_400 => format!("{} h ago", s / 3600),
        s => format!("{} d ago", s / 86_400),
    }
}

impl MallardWindow {
    fn render_explore(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let viewport = window.viewport_size().width;
        let beside = self.ask_panel.is_some();
        let work_min = if beside {
            WORK_MIN_BESIDE_ASK
        } else {
            crate::app::layout::WORK_MIN
        };
        let right_min = if beside { ASK_PANEL_MIN } else { px(0.) };
        let mut content = h_resizable("mallard")
            .with_state(&self.layout)
            .child(
                resizable_panel()
                    .size(px(270.))
                    .fixed()
                    .size_range(
                        px(210.)..(viewport - work_min - right_min).clamp(px(210.), px(560.)),
                    )
                    .child(self.render_sidebar(window, cx)),
            )
            .child(
                resizable_panel().size_range(work_min..Pixels::MAX).child(
                    v_flex()
                        .size_full()
                        .child(self.render_tabs(cx))
                        .child(div().flex_1().min_h_0().child(self.active_tab().clone())),
                ),
            );
        if let Some(view) = self.ask_panel {
            let right = self.render_ask_panel(view, cx);
            content = content.child(
                resizable_panel()
                    .size((viewport * 0.32).clamp(ASK_PANEL_MIN, px(440.)))
                    .size_range(ASK_PANEL_MIN..px(720.))
                    .child(right),
            );
        }
        content.into_any_element()
    }
}

impl Render for MallardWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = match self.page {
            Page::Home if !self.source_picker.read(cx).has_current() => div()
                .id("home")
                .test_support()
                .track_focus(&self.home.focus_handle(cx))
                .size_full()
                .child(self.source_picker.clone())
                .into_any_element(),
            Page::Home => self.home.clone().into_any_element(),
            Page::Explore => self.render_explore(window, cx),
            Page::Transforms => self.transforms.clone().into_any_element(),
            Page::Bill => self.render_bill_page(cx),
            Page::Health | Page::Integrations => self.activity.clone().into_any_element(),
        };
        v_flex()
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::execute))
            .on_action(|_: &super::menus::Minimize, window, _| window.minimize_window())
            .on_action(|_: &super::menus::Zoom, window, _| window.zoom_window())
            .on_action(cx.listener(|this, _: &commands::Quit, window, cx| {
                if this.can_close(cx) {
                    window.remove_window();
                }
            }))
            .on_action(cx.listener(Self::open_grid_menu))
            .on_action(cx.listener(Self::dismiss_catalog_search))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "tab" {
                    this.remember_search_origin(window, cx);
                }
            }))
            .size_full()
            .bg(tokens(cx).surface())
            .text_color(tokens(cx).text())
            .child(self.render_title_bar(cx))
            .child(div().flex_1().min_h_0().child(page))
            .children(self.render_session_error(cx))
            .when(self.page == Page::Explore, |el| {
                el.child(self.render_status(cx))
            })
            .children(self.menus.popup())
    }
}
