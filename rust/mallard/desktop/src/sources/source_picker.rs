use std::path::PathBuf;

use gpui_kit::{
    TestSupportExt as _,
    component::{
        Icon, IconName, Sizable as _,
        button::Button,
        h_flex,
        input::{Input, InputEvent, InputState},
        list::ListItem,
        popover::Popover,
        scroll::ScrollableElement as _,
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};
use mallard_sources::{
    Location, Source,
    duckdb_file::DuckDbFile,
    foundry::Foundry,
    lake::{self, Lake},
};

use crate::{
    app::{
        Command, keys,
        theme::{Controls as _, tokens},
    },
    sources::accounts::Account,
};

pub enum SourcePickerEvent {
    Switch(Location),
    Remove(Location),
    Changed,
    ConnectFoundry,
    FoundryAccount(Account),
}

impl EventEmitter<SourcePickerEvent> for SourcePicker {}

pub struct SourcePicker {
    pub sources: Vec<Location>,
    pub open: bool,
    pub adding: Option<Adding>,
    pub opening: Option<Opening>,
    pub connecting: Option<Connecting>,
    current: Location,
}

pub struct Connecting {
    pub url: Entity<InputState>,
    pub token: Entity<InputState>,
    pub error: Option<SharedString>,
    pub(crate) check_task: Option<Task<()>>,
    _enter: Vec<Subscription>,
}

pub struct Adding {
    pub input: Entity<InputState>,
    pub error: Option<SharedString>,
    submitted: String,
    pub(crate) check_task: Option<Task<()>>,
    _enter: Subscription,
}

pub struct Opening {
    pub error: Option<SharedString>,
    pub(crate) check_task: Option<Task<()>>,
}

pub fn icon(location: &Location) -> gpui_kit::assets::IconName {
    match location {
        Location::Lake(_) => gpui_kit::assets::IconName::Database,
        Location::DuckDbFile(_) => gpui_kit::assets::IconName::File,
        Location::Foundry(_) => gpui_kit::assets::IconName::Cloud,
    }
}

impl SourcePicker {
    pub(crate) fn new(sources: Vec<Location>, current: Location) -> Self {
        Self {
            sources,
            open: false,
            adding: None,
            opening: None,
            connecting: None,
            current,
        }
    }

    pub(crate) fn has_current(&self) -> bool {
        self.sources.contains(&self.current)
    }

    pub(crate) fn set_current(&mut self, current: Location, cx: &mut Context<Self>) {
        if !self.sources.contains(&current) {
            self.sources.push(current.clone());
            cx.emit(SourcePickerEvent::Changed);
        }
        self.current = current;
        cx.notify();
    }

    pub(crate) fn toggle(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        self.reset();
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.reset();
        cx.notify();
    }

    fn reset(&mut self) {
        self.adding = None;
        self.opening = None;
        self.connecting = None;
    }

    fn request_foundry(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(SourcePickerEvent::ConnectFoundry);
    }

    pub fn connect_foundry(
        &mut self,
        account: Option<Account>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Account::FoundryToken { stack }) = account else {
            self.ask_for_foundry(None, None, window, cx);
            return;
        };
        let location = Location::Foundry(stack.clone());
        if self.sources.contains(&location) {
            cx.emit(SourcePickerEvent::Switch(location));
            return;
        }
        let url = stack.clone();
        let check = cx.background_spawn(crate::runtime::enter(async move {
            let Some(secret) = Account::foundry(&stack)?.secret()? else {
                return Ok(false);
            };
            Foundry::new(&stack, secret.expose())?
                .check()
                .await
                .map(|()| true)
        }));
        self.ask_for_foundry(Some(url.clone()), None, window, cx);
        if let Some(form) = &mut self.connecting {
            form.check_task = Some(cx.spawn_in(window, async move |this, cx| {
                let result: anyhow::Result<bool> = check.await;
                _ = this.update_in(cx, |this, window, cx| match result {
                    Ok(true) => {
                        this.connecting = None;
                        cx.emit(SourcePickerEvent::Switch(location));
                    }
                    Ok(false) => this.ask_for_foundry(Some(url), None, window, cx),
                    Err(e) => {
                        this.ask_for_foundry(Some(url), Some(format!("{e:#}").into()), window, cx)
                    }
                });
            }));
        }
        cx.notify();
    }

    pub(crate) fn ask_for_foundry(
        &mut self,
        url: Option<String>,
        error: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open = true;
        self.adding = None;
        self.opening = None;
        let stack = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://…")
                .default_value(url.clone().unwrap_or_default())
        });
        let token = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Personal access token")
        });
        let focus = if url.is_some() { &token } else { &stack };
        focus.update(cx, |input, cx| input.focus(window, cx));
        let next = token.clone();
        let enter = vec![
            cx.subscribe_in(&stack, window, move |_, _, event, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    next.update(cx, |input, cx| input.focus(window, cx));
                }
            }),
            cx.subscribe_in(&token, window, |this, _, event, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.save_foundry(window, cx);
                }
            }),
        ];
        self.connecting = Some(Connecting {
            url: stack,
            token,
            error,
            check_task: None,
            _enter: enter,
        });
        cx.notify();
    }

    pub fn save_foundry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.connecting else {
            return;
        };
        if form.check_task.is_some() {
            return;
        }
        let token = form.token.read(cx).value().trim().to_owned();
        let stack = match mallard_sources::foundry::stack_url(&form.url.read(cx).value()) {
            Ok(stack) => stack,
            Err(e) => {
                form.error = Some(e.to_string().into());
                cx.notify();
                return;
            }
        };
        if token.is_empty() {
            form.error = Some("Paste your Foundry token.".into());
            cx.notify();
            return;
        }
        form.error = None;
        let saved = stack.clone();
        let check = cx.background_spawn(crate::runtime::enter(async move {
            Foundry::new(&saved, &token)?.check().await?;
            Account::FoundryToken { stack: saved }
                .store(&token)
                .map(drop)
        }));
        form.check_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = check.await;
            _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    this.connecting = None;
                    let location = Location::Foundry(stack.clone());
                    cx.emit(SourcePickerEvent::FoundryAccount(Account::FoundryToken {
                        stack,
                    }));
                    cx.emit(SourcePickerEvent::Switch(location));
                }
                Err(e) => {
                    if let Some(form) = &mut this.connecting {
                        form.check_task = None;
                        form.error = Some(format!("{e:#}").into());
                    }
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub(crate) fn can_save(&self) -> bool {
        self.adding
            .as_ref()
            .is_some_and(|form| form.check_task.is_none())
    }

    pub(crate) fn others(&self) -> impl Iterator<Item = &Location> {
        self.sources.iter().filter(|s| **s != self.current)
    }

    pub(crate) fn other_source(&self) -> Option<&Location> {
        let [a, b] = self.sources.as_slice() else {
            return None;
        };
        Some(if *a == self.current { b } else { a })
    }

    pub fn remove_source(&mut self, location: &Location, cx: &mut Context<Self>) {
        if *location != self.current {
            self.sources.retain(|s| s != location);
            cx.emit(SourcePickerEvent::Changed);
            cx.notify();
        }
    }

    pub fn start_adding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://host.tailnet.ts.net"));
        if self.open || !self.has_current() {
            input.update(cx, |input, cx| input.focus(window, cx));
        }
        self.open = true;
        self.opening = None;
        let enter = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.add_server(window, cx),
            InputEvent::Change => {
                if let Some(form) = this.adding.as_mut()
                    && form.input.read(cx).value().as_ref() != form.submitted
                {
                    form.error = None;
                    form.check_task = None;
                    cx.notify();
                }
            }
            _ => {}
        });
        self.adding = Some(Adding {
            input,
            error: None,
            submitted: String::new(),
            check_task: None,
            _enter: enter,
        });
        cx.notify();
    }

    pub fn add_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(adding) = &mut self.adding else {
            return;
        };
        if adding.check_task.is_some() {
            return;
        }
        adding.submitted = adding.input.read(cx).value().to_string();
        let url = match lake::base_url(&adding.submitted) {
            Ok(url) => url,
            Err(e) => {
                adding.error = Some(e.to_string().into());
                cx.notify();
                return;
            }
        };
        let location = Location::Lake(url.clone());
        if self.sources.contains(&location) {
            cx.emit(SourcePickerEvent::Switch(location));
            return;
        }
        adding.error = None;
        let check = cx.background_spawn(crate::runtime::enter(async move {
            Source::Lake(Lake::new(&url, true)?).check().await
        }));
        adding.check_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = check.await;
            _ = this.update_in(cx, |this, _, cx| match result {
                Ok(()) => {
                    cx.emit(SourcePickerEvent::Switch(location));
                }
                Err(e) => {
                    if let Some(adding) = &mut this.adding {
                        adding.check_task = None;
                        adding.error = Some(format!("{e:#}").into());
                    }
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.open;
        self.open = true;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(response) = picker.await else { return };
            _ = this.update(cx, |this, cx| match response {
                Ok(Some(paths)) => {
                    if let Some(path) = paths.into_iter().next() {
                        this.open_file(path, cx);
                    }
                }
                Err(e) => {
                    this.open = true;
                    this.opening = Some(Opening {
                        error: Some(e.to_string().into()),
                        check_task: None,
                    });
                    cx.notify();
                }
                Ok(None) => this.open = was_open,
            });
        })
        .detach();
    }

    pub fn open_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let location = Location::DuckDbFile(path.clone());
        if self.sources.contains(&location) {
            cx.emit(SourcePickerEvent::Switch(location));
            return;
        }
        self.adding = None;
        let check = cx.background_spawn(crate::runtime::enter(async move {
            Source::DuckDbFile(DuckDbFile::new(path)).check().await
        }));
        self.opening = Some(Opening {
            error: None,
            check_task: Some(cx.spawn(async move |this, cx| {
                let result = check.await;
                _ = this.update(cx, |this, cx| match result {
                    Ok(()) => {
                        this.opening = None;
                        cx.emit(SourcePickerEvent::Switch(location));
                    }
                    Err(e) => {
                        this.open = true;
                        this.opening = Some(Opening {
                            error: Some(format!("{e:#}").into()),
                            check_task: None,
                        });
                        cx.notify();
                    }
                });
            })),
        });
        cx.notify();
    }
}

impl Render for SourcePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        if !self.has_current() {
            return self.first_source(cx);
        }
        Popover::new("sources")
            .anchor(Anchor::BottomLeft)
            .open(self.open)
            .when_some(self.adding.as_ref(), |menu, form| {
                menu.track_focus(&form.input.focus_handle(cx))
            })
            .when_some(self.connecting.as_ref(), |menu, form| {
                menu.track_focus(&form.token.focus_handle(cx))
            })
            .on_open_change({
                let view = view.clone();
                move |open, _, cx| {
                    _ = view.update(cx, |this, cx| {
                        this.open = *open;
                        if !open {
                            this.reset();
                        }
                        cx.notify();
                    });
                }
            })
            .trigger(
                Button::new("source")
                    .secondary_button()
                    .icon(icon(&self.current))
                    .label(self.current.name())
                    .max_w(px(240.))
                    .dropdown_caret(true)
                    .loading(
                        self.opening
                            .as_ref()
                            .is_some_and(|o| o.check_task.is_some())
                            || self
                                .connecting
                                .as_ref()
                                .is_some_and(|c| c.check_task.is_some()),
                    )
                    .tooltip(Command::Sources.hint_for(&self.current.address())),
            )
            .content(move |_, window, cx| match view.upgrade() {
                Some(this) => this
                    .read(cx)
                    .render_source_menu(this.downgrade(), window, cx),
                None => div().into_any_element(),
            })
            .into_any_element()
    }
}

impl SourcePicker {
    fn first_source(&self, cx: &Context<Self>) -> AnyElement {
        use crate::art::duck::{Duck, DuckArt};
        use crate::art::lab::Lab;
        use gpui_kit::assets::IconName as Symbol;

        let theme = tokens(cx);
        let view = cx.entity().downgrade();
        let symbol = |name: Symbol| {
            Icon::new(name)
                .text_color(theme.accent())
                .into_any_element()
        };
        let choice = |id: &'static str,
                      label: &'static str,
                      icon: AnyElement,
                      run: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            gpui_kit::base::Button::new(id)
                .accessibility_label(label)
                .flex()
                .items_center()
                .gap_3()
                .w_full()
                .px_5()
                .py_4()
                .rounded(px(12.))
                .bg(theme.panel())
                .focus_visible(|style| style.bg(theme.hover()))
                .hover(|style| style.bg(theme.hover()))
                .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
                .child(icon)
                .child(div().flex_1().font_weight(FontWeight::MEDIUM).child(label))
                .child(
                    Icon::new(IconName::ChevronRight)
                        .small()
                        .text_color(theme.text_muted()),
                )
        };
        let heading = |label: &'static str| {
            div()
                .text_size(px(26.))
                .font_weight(FontWeight::BOLD)
                .mb_3()
                .child(label)
        };
        let body = v_flex().w(px(380.)).gap_2p5();
        let back = Button::new("back-to-sources")
            .inline_button()
            .label("Back")
            .icon(IconName::ArrowLeft)
            .on_click(cx.listener(|this, _, _, cx| this.close(cx)));
        let content = if let Some(form) = &self.connecting {
            body.child(heading("Connect Palantir Foundry"))
                .child(Self::render_foundry_form(form, view, cx))
                .child(back)
        } else if let Some(form) = &self.adding {
            body.child(heading("Add a Mallard server"))
                .child(Self::render_server_form(form, view, cx))
                .child(back)
        } else {
            body.items_center()
                .child(heading("Where is your data?"))
                .child(choice(
                    "connect-foundry",
                    "Connect Palantir Foundry",
                    Lab::Palantir.into_any_element(),
                    Self::request_foundry,
                ))
                .child(choice(
                    "open-duckdb-file",
                    "Open a DuckDB file",
                    symbol(Symbol::File),
                    Self::choose_file,
                ))
                .when_some(self.opening.as_ref(), |el, opening| {
                    el.child(
                        div()
                            .text_sm()
                            .text_color(if opening.error.is_some() {
                                theme.danger()
                            } else {
                                theme.text_muted()
                            })
                            .child(opening.error.clone().unwrap_or_else(|| "Opening…".into())),
                    )
                })
                .child(choice(
                    "add-server",
                    "Add a Mallard server",
                    symbol(Symbol::Database),
                    Self::start_adding,
                ))
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_5()
            .child(DuckArt::new(Duck::Explore, px(180.), false, 0))
            .child(content)
            .into_any_element()
    }

    fn render_source_menu(&self, view: WeakEntity<Self>, window: &Window, cx: &App) -> AnyElement {
        let theme = tokens(cx);
        let rows = self
            .sources
            .iter()
            .enumerate()
            .map(|(ix, location)| {
                let is_current = *location == self.current;
                let (name, address) = (location.name(), location.address());
                let (choose, remove) = (view.clone(), view.clone());
                let moves = format!("Remove. Tabs on it move to {}.", self.current.name());
                let details = v_flex()
                    .id("source-address")
                    .flex_1()
                    .min_w_0()
                    .tooltip(crate::app::layout::full_text(address.clone()))
                    .child(div().text_sm().truncate().child(name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(theme.text_muted())
                            .child(address.clone()),
                    );
                ListItem::new(("source", ix))
                    .confirmed(is_current)
                    .when(is_current, |item| item.check_icon(IconName::Check))
                    .accessibility_label(address)
                    .on_click({
                        let location = location.clone();
                        move |_, _, cx| {
                            _ = choose.update(cx, |_, cx| {
                                cx.emit(SourcePickerEvent::Switch(location.clone()))
                            });
                        }
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .child(
                                Icon::new(icon(location))
                                    .small()
                                    .flex_none()
                                    .text_color(theme.text_muted()),
                            )
                            .child(details)
                            .when(!is_current, |row| {
                                let location = location.clone();
                                row.child(
                                    Button::new(("remove-source", ix))
                                        .inline_button()
                                        .icon(gpui_kit::assets::IconName::Trash)
                                        .tooltip(moves)
                                        .accessibility_label(format!("Remove {name}"))
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            _ = remove.update(cx, |_, cx| {
                                                cx.emit(SourcePickerEvent::Remove(location.clone()))
                                            });
                                        }),
                                )
                            }),
                    )
            })
            .collect::<Vec<_>>();
        let action = |id: &'static str,
                      icon: gpui_kit::assets::IconName,
                      label: &'static str,
                      run: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let view = view.clone();
            ListItem::new(id)
                .child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(Icon::new(icon).small())
                        .child(label),
                )
                .on_click(move |_, window, cx| {
                    _ = view.update(cx, |this, cx| run(this, window, cx));
                })
        };
        let add = match &self.adding {
            None => action(
                "add-server",
                gpui_kit::assets::IconName::Plus,
                "Add server…",
                Self::start_adding,
            )
            .into_any_element(),
            Some(adding) => Self::render_server_form(adding, view.clone(), cx),
        };
        let file_error = self
            .opening
            .as_ref()
            .and_then(|o| o.error.clone())
            .map(|error| {
                div()
                    .id("open-file-error")
                    .test_support()
                    .px_2()
                    .pb_1()
                    .text_xs()
                    .text_color(theme.danger())
                    .child(error)
            });
        v_flex()
            .w(px(340.))
            .gap_0p5()
            .child(
                h_flex()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(crate::art::icon::Mark(px(16.)))
                    .child("Sources"),
            )
            .child(
                v_flex()
                    .id("source-list")
                    .min_h_0()
                    .max_h(window.viewport_size().height - px(200.))
                    .child(v_flex().flex_none().children(rows))
                    .overflow_y_scrollbar(),
            )
            .child(div().my_1().h_px().bg(theme.border()))
            .child(add)
            .child(action(
                "open-duckdb-file",
                gpui_kit::assets::IconName::FolderOpen,
                "Open DuckDB file…",
                Self::choose_file,
            ))
            .children(file_error)
            .child(match &self.connecting {
                None => action(
                    "connect-foundry",
                    gpui_kit::assets::IconName::Plug,
                    "Connect Foundry…",
                    Self::request_foundry,
                )
                .into_any_element(),
                Some(form) => Self::render_foundry_form(form, view.clone(), cx),
            })
            .into_any_element()
    }

    fn render_server_form(adding: &Adding, view: WeakEntity<Self>, cx: &App) -> AnyElement {
        let theme = tokens(cx);
        v_flex()
            .p_1()
            .gap_1p5()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Input::new(&adding.input)
                            .aria_label("Mallard server URL")
                            .small()
                            .flex_1(),
                    )
                    .child(
                        Button::new("add-server-confirm")
                            .primary_button()
                            .label(if adding.error.is_some() {
                                "Try again"
                            } else {
                                "Add"
                            })
                            .tooltip(keys::label("enter"))
                            .loading(adding.check_task.is_some())
                            .on_click(move |_, window, cx| {
                                _ = view.update(cx, |this, cx| this.add_server(window, cx));
                            }),
                    ),
            )
            .children(adding.error.clone().map(|error| {
                div()
                    .id("add-server-error")
                    .test_support()
                    .text_xs()
                    .text_color(theme.danger())
                    .child(error)
            }))
            .into_any_element()
    }

    fn render_foundry_form(form: &Connecting, view: WeakEntity<Self>, cx: &App) -> AnyElement {
        let theme = tokens(cx);
        let field = |text: &'static str| div().text_xs().text_color(theme.text_muted()).child(text);
        let checking = form.check_task.is_some();
        v_flex()
            .id("foundry-form")
            .test_support()
            .p_1()
            .gap_1()
            .child(field("Foundry stack URL"))
            .child(
                Input::new(&form.url)
                    .id("foundry-source-url")
                    .aria_label("Foundry stack URL")
                    .small(),
            )
            .child(field("Foundry token"))
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Input::new(&form.token)
                            .id("foundry-source-token")
                            .aria_label("Foundry token")
                            .small()
                            .flex_1(),
                    )
                    .child(
                        Button::new("connect-foundry-confirm")
                            .primary_button()
                            .label("Connect")
                            .tooltip(keys::label("enter"))
                            .loading(checking)
                            .on_click(move |_, window, cx| {
                                _ = view.update(cx, |this, cx| this.save_foundry(window, cx));
                            }),
                    ),
            )
            .children(form.error.clone().map(|error| {
                div()
                    .id("foundry-error")
                    .test_support()
                    .text_xs()
                    .text_color(theme.danger())
                    .child(error)
            }))
            .into_any_element()
    }
}
