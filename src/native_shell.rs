pub(crate) mod preview;
pub(crate) mod settings;
mod sidebar;
pub(crate) mod workspace;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, Hsla, IntoElement, Render, WeakEntity, Window,
};
use nsh_platform_gpui::{App as NshApp, AppOptions, AppView, NativeComponent, Root as NshRoot};
use smol::channel::{Receiver, Sender, bounded};

use crate::AppState;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Page {
    Splash,
    Workspace,
    Settings,
}

#[derive(Clone, PartialEq)]
pub(crate) struct Layout {
    pub sidebar: sidebar::Presentation,
    pub settings: Option<settings::Snapshot>,
    pub workspace: workspace::Workspace,
    pub toast: Option<Toast>,
    pub overlays: Overlays,
    pub title: Option<(gpui::SharedString, gpui::SharedString, Hsla)>,
    pub page: Page,
    pub sidebar_width: f32,
    pub drawer_width: f32,
    pub scrim: Hsla,
    pub title_inset: f32,
    pub background: Hsla,
    pub title_background: Hsla,
}

struct ShellContext {
    initial: Layout,
    changes: Receiver<Layout>,
    actions: Sender<Action>,
    title_bounds: Receiver<TitleBounds>,
}

enum Action {
    Settings(settings::Action),
    Sidebar(sidebar::Action),
    RefreshDiff(usize, u64),
    FocusPreview(usize, u64),
    DismissToast(gpui::SharedString),
}

fn dispatch(action: Action) {
    let host = nsh_core::element::engine_context::<ShellContext>().expect("Shob desktop");
    let _ = host.actions.try_send(action);
}

fn color(c: Hsla) -> nsh_core::Hsla {
    nsh_core::prelude::hsla(c.h, c.s, c.l, c.a)
}

#[derive(Clone, PartialEq)]
pub(crate) struct Toast {
    message: gpui::SharedString,
    width: f32,
    background: Hsla,
    border: Hsla,
    foreground: Hsla,
    hover: Hsla,
    icon: Hsla,
}

impl Toast {
    pub(crate) fn new(
        state: &AppState,
        window: &Window,
        tokens: crate::ThemeTokens,
    ) -> Option<Self> {
        Some(Self {
            message: state.voice_dictation.toast.clone()?,
            width: (f32::from(window.viewport_size().width) - 28.).clamp(0., 284.),
            background: tokens.card_bg,
            border: tokens.card_border,
            foreground: tokens.text_primary,
            hover: tokens.card_hover,
            icon: tokens.text_secondary,
        })
    }

    fn view(self) -> impl nsh_core::element::IntoElement {
        use self::color;
        use nsh_core::prelude::*;
        view()
            .absolute()
            .right(px(14.))
            .bottom(px(14.))
            .max_w(px(self.width))
            .accessibility_live_region(|| nsh_core::LiveRegion::Polite)
            .rounded(px(10.))
            .border_1()
            .border_color(color(self.border))
            .bg(color(self.background))
            .p(px(9.))
            .pl(px(12.))
            .flex_row()
            .gap(px(8.))
            .child(
                text(self.message.to_string())
                    .min_w(px(0.))
                    .text_size(px(12.))
                    .text_color(color(self.foreground)),
            )
            .child(
                view()
                    .size(px(18.))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .hover(|style| style.bg(color(self.hover)))
                    .role(nsh_core::AccessibilityRole::Button)
                    .label("Dismiss dictation message")
                    .focusable(true)
                    .on_press(move || dispatch(Action::DismissToast(self.message.clone())))
                    .child(text("×").text_color(color(self.icon))),
            )
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Overlay {
    Project,
    Snooze,
    Bot,
    Menu,
    History,
    Image,
    Auth,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Overlays([bool; 7]);

impl Overlays {
    pub(crate) fn new(state: &AppState, page: Page) -> Self {
        if page != Page::Workspace {
            return Self([false; 7]);
        }
        Self([
            state.sidebar_project_picker.is_some(),
            state.sidebar_custom_snooze.is_some(),
            state.bot_form.is_some(),
            state.terminal_context_menu.is_some(),
            state.history_search.is_some(),
            state.image_viewer.is_some(),
            state.open_agent_auth_pane().is_some(),
        ])
    }

    pub(crate) fn visible(self) -> impl Iterator<Item = Overlay> {
        Overlay::ALL
            .into_iter()
            .filter(move |slot| self.0[*slot as usize])
    }
}

impl Overlay {
    const ALL: [Self; 7] = [
        Self::Project,
        Self::Snooze,
        Self::Bot,
        Self::Menu,
        Self::History,
        Self::Image,
        Self::Auth,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Project => "shob.project-picker",
            Self::Snooze => "shob.snooze",
            Self::Bot => "shob.bot-form",
            Self::Menu => "shob.terminal-menu",
            Self::History => "shob.history",
            Self::Image => "shob.image",
            Self::Auth => "shob.auth",
        }
    }

    pub(crate) fn render(
        self,
        state: &AppState,
        window: &mut Window,
        cx: &mut Context<AppState>,
    ) -> AnyElement {
        match self {
            Self::Project => state.sidebar_project_picker.as_ref().map(|p| {
                state
                    .render_project_picker_modal(p, window, cx)
                    .into_any_element()
            }),
            Self::Snooze => state.sidebar_custom_snooze.as_ref().map(|s| {
                state
                    .render_sidebar_custom_snooze(s, state.tokens(cx), cx)
                    .into_any_element()
            }),
            Self::Bot => state
                .bot_form
                .as_ref()
                .map(|f| state.render_bot_form(f, cx).into_any_element()),
            Self::Menu => Some(state.render_terminal_context_menu_layer(cx)),
            Self::History => Some(state.render_history_search_layer(cx)),
            Self::Image => Some(state.render_image_viewer_layer(cx)),
            Self::Auth => Some(state.render_agent_auth_layer(window, cx)),
        }
        .unwrap_or_else(|| gpui::Empty.into_any_element())
    }
}

type TitleBounds = gpui::Bounds<gpui::Pixels>;

pub(crate) struct DesktopSurface {
    pub view: Entity<AppView>,
    pub failed: bool,
    layout: RefCell<Layout>,
    _action_task: gpui::Task<()>,
    _layout_commit: gpui::Subscription,
    title_bounds: Sender<TitleBounds>,
    last_title_bounds: Rc<Cell<Option<TitleBounds>>>,
    changes: Sender<Layout>,
    _failure_task: gpui::Task<()>,
}

impl DesktopSurface {
    // Window buttons, update actions and traffic lights determine the free title area.
    pub(crate) fn title_anchor(&self) -> AnyElement {
        use gpui::Styled;
        let bounds = self.last_title_bounds.clone();
        let sender = self.title_bounds.clone();
        gpui::canvas(
            move |rect, _, _| {
                if bounds.replace(Some(rect)) != Some(rect) {
                    let _ = sender.force_send(rect);
                }
            },
            |_, _, _, _| {},
        )
        .flex_1()
        .min_w_0()
        .h_full()
        .into_any_element()
    }

    pub fn update(&self, layout: Layout) {
        if *self.layout.borrow() != layout {
            self.layout.replace(layout.clone());
            let _ = self.changes.force_send(layout);
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum IslandKind {
    Logo,
    Sidebar(sidebar::Slot),
    Titlebar,
    Toggle,
    NewThread,
    DrawerDismiss,
    Settings(settings::Slot),
    Overlay(Overlay),
}

impl IslandKind {
    fn all() -> impl Iterator<Item = Self> {
        [
            Self::Logo,
            Self::Titlebar,
            Self::Toggle,
            Self::NewThread,
            Self::DrawerDismiss,
        ]
        .into_iter()
        .chain(sidebar::Slot::ALL.map(Self::Sidebar))
        .chain(settings::Slot::ALL.map(Self::Settings))
        .chain(Overlay::ALL.map(Self::Overlay))
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Logo => "shob.brand",
            Self::Sidebar(slot) => slot.name(),
            Self::Titlebar => "shob.titlebar",
            Self::Toggle => "shob.toggle",
            Self::NewThread => "shob.new-thread",
            Self::DrawerDismiss => "shob.dismiss-drawer",
            Self::Settings(slot) => slot.name(),
            Self::Overlay(slot) => slot.name(),
        }
    }
}

struct Desktop;

impl nsh_core::element::Component for Desktop {
    type Props = ();
    type Event = nsh_core::element::NoEvent;

    fn view(
        _: (),
        _: nsh_core::element::Scope<Self::Event>,
    ) -> impl nsh_core::element::IntoElement {
        use self::color;
        use nsh_core::prelude::*;

        let context = engine_context::<ShellContext>().expect("Shob desktop layout context");
        let layout = signal(
            context
                .changes
                .try_recv()
                .unwrap_or_else(|_| context.initial.clone()),
        );
        let title_bounds = signal(TitleBounds::default());
        let positions = context.title_bounds.clone();
        spawn(async move {
            while let Ok(rect) = positions.recv().await {
                title_bounds.set(rect);
            }
        });
        let title = computed(move || layout.with(|l| l.title.clone()));
        let overlays = computed(move || layout.with(|l| l.overlays));
        spawn(async move {
            while let Ok(current) = context.changes.recv().await {
                layout.set(current);
            }
        });
        let chrome = computed(move || {
            layout.with(|l| {
                (
                    l.page,
                    l.sidebar_width,
                    l.drawer_width,
                    l.title_inset,
                    l.background,
                    l.title_background,
                    l.scrim,
                )
            })
        });
        let sidebar = computed(move || layout.with(|l| l.sidebar.clone()));
        let workspace = computed(move || layout.with(|l| l.workspace.clone()));
        let toast = computed(move || layout.with(|l| l.toast.clone()));
        let render_sidebar =
            move || dynamic(move || sidebar.with(|_| layout.with_untracked(sidebar::view)));
        view()
            .size_full()
            .child(dynamic(move || {
                chrome.get();
                let current = layout.get_untracked();
                let mut column = view()
                    .size_full()
                    .flex_col()
                    .bg(color(current.background))
                    .child(
                        view()
                            .w_full()
                            .h(px(current.title_inset))
                            .flex_shrink_0()
                            .bg(color(current.title_background)),
                    );
                let content = match current.page {
                    Page::Splash => view()
                        .size_full()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .child(
                            native(IslandKind::Logo.name())
                                .key(IslandKind::Logo.name())
                                .size(px(96.0)),
                        ),
                    Page::Settings => {
                        view()
                            .size_full()
                            .flex_1()
                            .min_h(px(0.0))
                            .child(dynamic(move || {
                                layout.with(|l| l.settings.as_ref().map(|_| settings::view(l)))
                            }))
                    }
                    Page::Workspace => {
                        let sidebar = (current.sidebar_width > 0.0).then(|| {
                            view()
                                .h_full()
                                .w(px(current.sidebar_width))
                                .flex_shrink_0()
                                .child(render_sidebar())
                        });
                        let toolbar = (current.sidebar_width <= 0.0 && current.drawer_width <= 0.0)
                            .then(|| {
                                view()
                                    .absolute()
                                    .left(px(0.))
                                    .top(px(0.))
                                    .flex_row()
                                    .items_center()
                                    .pl(px(9.))
                                    .gap(px(4.))
                                    .w(px(crate::COLLAPSED_TOOLBAR_WIDTH))
                                    .h(px(f32::from(crate::SIDEBAR_CHROME_HEIGHT)))
                                    .child(native(IslandKind::Toggle.name()).size(px(28.)))
                                    .child(native(IslandKind::NewThread.name()).size(px(28.)))
                            });
                        let drawer = (current.drawer_width > 0.0).then(|| {
                            view()
                                .absolute()
                                .left(px(0.0))
                                .top(px(0.0))
                                .size_full()
                                .key("compact-drawer")
                                .flex_row()
                                .bg(color(current.scrim))
                                .child(
                                    view()
                                        .h_full()
                                        .w(px(current.drawer_width))
                                        .flex_shrink_0()
                                        .child(render_sidebar()),
                                )
                                .child(
                                    native(IslandKind::DrawerDismiss.name())
                                        .key(IslandKind::DrawerDismiss.name())
                                        .h_full()
                                        .min_w(px(0.0))
                                        .flex_1(),
                                )
                        });
                        view()
                            .size_full()
                            .relative()
                            .flex_1()
                            .min_h(px(0.0))
                            .flex_row()
                            .child(sidebar)
                            .child(
                                view()
                                    .h_full()
                                    .min_w(px(0.0))
                                    .flex_1()
                                    .flex_col()
                                    .child(
                                        view()
                                            .relative()
                                            .w_full()
                                            .h(px(38.))
                                            .flex_shrink_0()
                                            .child(native(IslandKind::Titlebar.name()).size_full())
                                            .child(dynamic(move || {
                                                title.get().map(move |(project, session, fg)| {
                                                    let rect = title_bounds.get();
                                                    view()
                                                        .absolute()
                                                        .pointer_events(
                                                            nsh_core::PointerEvents::None,
                                                        )
                                                        .left(px(f32::from(rect.left())
                                                            - current.sidebar_width))
                                                        .w(px(f32::from(rect.size.width)))
                                                        .h_full()
                                                        .justify_center()
                                                        .overflow_hidden()
                                                        .child(
                                                            text(format!("{project} — {session}"))
                                                                .text_size(px(12.5))
                                                                .truncate()
                                                                .text_color(color(fg)),
                                                        )
                                                })
                                            })),
                                    )
                                    .child(
                                        view()
                                            .flex_1()
                                            .min_h(px(0.0))
                                            .w_full()
                                            .p(px(4.0))
                                            .overflow_hidden()
                                            .child(dynamic(move || {
                                                workspace::view(workspace.get())
                                            })),
                                    ),
                            )
                            .child(toolbar)
                            .child(drawer)
                    }
                };
                column = column.child(content);
                column
            }))
            .child(dynamic(move || {
                overlays
                    .get()
                    .visible()
                    .map(|slot| {
                        native(slot.name())
                            .key(slot.name())
                            .absolute()
                            .top(px(0.))
                            .left(px(0.))
                            .size_full()
                    })
                    .collect::<Vec<_>>()
            }))
            .child(dynamic(move || toast.get().map(Toast::view)))
    }
}

struct Island {
    state: WeakEntity<AppState>,
    slot: IslandKind,
    view: Option<Entity<IslandView>>,
}

impl NativeComponent for Island {
    fn render(&mut self, _: &mut Window, cx: &mut App) -> Option<AnyElement> {
        use gpui::{InteractiveElement, ParentElement, Styled};
        let state = self.state.upgrade()?;
        let layout = state.read(cx).desktop.as_ref()?.layout.borrow();
        let visible = match self.slot {
            IslandKind::Logo => layout.page == Page::Splash,
            IslandKind::Sidebar(_) => {
                layout.page == Page::Workspace
                    && (layout.sidebar_width > 0.0 || layout.drawer_width > 0.0)
            }
            IslandKind::Toggle | IslandKind::NewThread => {
                layout.page == Page::Workspace
                    && layout.sidebar_width <= 0.0
                    && layout.drawer_width <= 0.0
            }
            IslandKind::DrawerDismiss => {
                layout.page == Page::Workspace && layout.drawer_width > 0.0
            }
            IslandKind::Titlebar => layout.page == Page::Workspace,
            IslandKind::Settings(_) => layout.page == Page::Settings,
            IslandKind::Overlay(slot) => layout.overlays.0[slot as usize],
        };
        drop(layout);
        if !visible {
            return None;
        }
        if matches!(self.slot, IslandKind::Logo) {
            return Some(
                gpui::div()
                    .id("startup-splash")
                    .debug_selector(|| "native-shell-splash".into())
                    .size_full()
                    .child(gpui::img("shob.png").size_full())
                    .into_any_element(),
            );
        }

        // A terminal or transcript frame needn't rebuild the desktop chrome.
        let view = self.view.get_or_insert_with(|| {
            cx.new(|cx| IslandView {
                state: self.state.clone(),
                slot: self.slot,
                _workspace: cx.observe(&state, |_, _, cx| cx.notify()),
            })
        });
        Some(
            view.clone()
                .cached(gpui::StyleRefinement::default().size_full())
                .into_any_element(),
        )
    }

    fn set_prop(&mut self, _: &str, _: Option<&serde_json::Value>, _: &mut Window, _: &mut App) {}
}

#[cfg(test)]
thread_local! {
    static ISLAND_BUILDS: Cell<usize> = const { Cell::new(0) };
}

struct IslandView {
    state: WeakEntity<AppState>,
    slot: IslandKind,
    _workspace: gpui::Subscription,
}

impl Render for IslandView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui::{InteractiveElement, ParentElement, Styled};
        use gpui_component::ActiveTheme as _;
        #[cfg(test)]
        ISLAND_BUILDS.with(|count| count.set(count.get() + 1));
        let content = self
            .state
            .update(cx, |state, cx| match self.slot {
                IslandKind::Logo => unreachable!(),
                IslandKind::Sidebar(slot) => slot.render(state, window, cx),
                IslandKind::Titlebar => state.render_workspace_titlebar(window, cx),
                IslandKind::Toggle => state.render_sidebar_toggle(false, state.tokens(cx), cx),
                IslandKind::NewThread => state.render_new_thread_button(
                    "titlebar-new-thread",
                    crate::SidebarTooltipSide::Bottom,
                    state.tokens(cx),
                    cx,
                ),
                IslandKind::DrawerDismiss => {
                    state.render_sidebar_drawer_dismiss(cx).into_any_element()
                }
                IslandKind::Settings(slot) => slot.render(state, window, cx),
                IslandKind::Overlay(slot) => slot.render(state, window, cx),
            })
            .ok();
        // Restore the host's Tab order and theme at the native boundary.
        gpui::div()
            .size_full()
            .key_context("Root")
            .font_family(cx.theme().font_family.clone())
            .children(content)
    }
}

pub(super) fn mount(state: &Entity<AppState>, window: &mut Window, cx: &mut App) {
    let initial = state.read(cx).desktop_layout(window, cx);
    let (changes, receiver) = bounded(1);
    let (actions, commands) = bounded(64);
    let (title_bounds, positions) = bounded(1);
    let context = ShellContext {
        initial: initial.clone(),
        actions,
        title_bounds: positions,
        changes: receiver,
    };
    let (failed, failures) = bounded(1);
    let weak = state.downgrade();
    let view = cx.new(|cx| {
        let options = AppOptions {
            title: "Shob".into(),
            app_id: "io.github.olovalabs.shob".into(),
            data_dir: Some(crate::paths::data_dir().join("native-shell")),
            cache: nsh_platform_gpui::CacheOptions::off(),
            transparent: true,
            context: nsh_core::element::EngineContext::default().with(context),
            ..Default::default()
        };
        let view = AppView::new(options, window, cx);
        workspace::register(&view, &weak);
        for slot in IslandKind::all() {
            let state = weak.clone();
            view.register_component(
                slot.name(),
                Rc::new(move |_| {
                    Box::new(Island {
                        state: state.clone(),
                        slot,
                        view: None,
                    })
                }),
            );
        }
        view.on_app_error(move |error| {
            if error.is_fatal() {
                eprintln!("Could not render Shob's native shell: {error:?}");
                let _ = failed.try_send(());
            }
        });
        view.load(NshApp::Rust(NshRoot::of::<Desktop>()));
        view
    });
    state.update(cx, |state, cx| {
        if state.desktop.is_none() {
            cx.observe_window_bounds(window, |_, _, cx| cx.notify())
                .detach();
        }
        let id = view.entity_id();
        let failure_task = cx.spawn(async move |this, cx| {
            if failures.recv().await.is_ok() {
                let _ = this.update(cx, |state, cx| {
                    let Some(desktop) = state
                        .desktop
                        .as_mut()
                        .filter(|desktop| desktop.view.entity_id() == id)
                    else {
                        return;
                    };
                    desktop.failed = true;
                    desktop.view.read(cx).stop();
                    cx.notify();
                });
            }
        });
        let action_task =
            cx.spawn_in(window, async move |this, cx| {
                while let Ok(action) = commands.recv().await {
                    if this
                        .update_in(cx, |state, window, cx| {
                            if state.desktop.as_ref().is_none_or(|desktop| {
                                desktop.failed || desktop.view.entity_id() != id
                            }) {
                                return;
                            }
                            match action {
                                Action::Settings(action)
                                    if state.active_view == crate::ActiveView::Settings =>
                                {
                                    action.apply(state, window, cx)
                                }
                                Action::Sidebar(action)
                                    if state.active_view == crate::ActiveView::Workspace =>
                                {
                                    action.apply(state, window, cx)
                                }
                                Action::FocusPreview(id, generation)
                                    if state.active_view == crate::ActiveView::Workspace
                                        && state.pane_ref(id).is_some_and(|p| {
                                            p.preview_generation == generation
                                                && p.markdown_preview.is_some()
                                        }) =>
                                {
                                    state.focus_pane(id, window, cx);
                                    cx.notify();
                                }
                                Action::RefreshDiff(id, generation)
                                    if state.active_view == crate::ActiveView::Workspace
                                        && state.pane_ref(id).is_some_and(|p| {
                                            p.preview_generation == generation
                                                && p.diff_preview.is_some()
                                        }) =>
                                {
                                    state.focus_pane(id, window, cx);
                                    state.refresh_project_diff(id, cx);
                                }
                                Action::DismissToast(message)
                                    if state.voice_dictation.toast.as_ref() == Some(&message) =>
                                {
                                    state.clear_dictation_toast();
                                    cx.notify();
                                }
                                _ => {}
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
        // GPUI Fast 0.1.22 can drop the enclosing window's subscription to a
        // cached child after a splice. Keep NSH commits visible to the host.
        let layout_commit = cx.observe(&view, |_, _, cx| cx.notify());
        state.desktop = Some(DesktopSurface {
            view,
            failed: false,
            layout: RefCell::new(initial),
            _action_task: action_task,
            _layout_commit: layout_commit,
            title_bounds,
            last_title_bounds: Rc::new(Cell::new(None)),
            changes,
            _failure_task: failure_task,
        });
        cx.notify();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resize_tests::{DrawFrame, TestAppContext, open_app_with};
    use gpui::{
        Bounds, Modifiers, MouseButton, Pixels, VisualContext, VisualTestContext, point, px, size,
    };
    use smol::stream::{self, StreamExt};

    mod chat_diff_tests {
        include!("native_shell/chat_diff_tests.rs");
    }

    #[track_caller]
    fn frame_where(
        cx: &mut VisualTestContext,
        shell: &Entity<AppView>,
        mut condition: impl FnMut(&mut VisualTestContext) -> Option<Bounds<Pixels>>,
    ) -> Bounds<Pixels> {
        // The engine publishes actual layout commits from a separate thread.
        let mut frames = stream::once(()).chain(cx.notifications(shell));
        let foreground = cx.foreground_executor().clone();
        let caller = std::panic::Location::caller();
        let wait = frames.find_map(|()| {
            cx.draw_commands();
            condition(cx)
        });
        foreground
            .block_test(smol::future::or(wait, async {
                smol::Timer::after(std::time::Duration::from_secs(15)).await;
                panic!("Native Shell did not commit the expected layout for {caller}");
            }))
            .expect("Native Shell was released before the layout committed")
    }

    #[test]
    fn native_shell_mounts_live_slots_with_workspace_input_and_settings() {
        let mut app = TestAppContext::new();
        app.executor().allow_parking();
        let (mut cx, state) = open_app_with(&mut app, |state, window, cx| {
            state.update(cx, |state, cx| {
                state.startup_loaded = false;
                cx.set_reduce_motion(true);
                // A real PTY can send unrelated PID/title/cwd updates while
                // the test is measuring transcript-only changes.
                let terminal = cx.new(|cx| {
                    crate::TerminalView::new(
                        std::io::sink(),
                        std::io::empty(),
                        crate::TerminalConfig::default(),
                        cx,
                    )
                });
                let pane = state.pane_mut(1).unwrap();
                pane.terminal = terminal;
                pane.terminal_subscription = None;
            });
            mount(&state, window, cx);
            state.into()
        });
        let shell = state.read_with(&cx, |state, _| state.desktop.as_ref().unwrap().view.clone());
        frame_where(&mut cx, &shell, |cx| cx.debug_bounds("native-shell-splash"));
        assert!(cx.debug_bounds("sidebar-settings-entry").is_none());
        cx.update_window_entity(&state, |state, _, cx| {
            state.startup_loaded = true;
            cx.notify();
        });
        let sidebar = frame_where(&mut cx, &shell, |cx| cx.debug_bounds("sidebar"));
        assert!(cx.debug_bounds("native-shell-splash").is_none());
        let scale = cx.update(|window, _| window.scale_factor());
        let title = point(sidebar.right() + px(140.), px(18.));
        for target in [1.25, 2., 1., scale] {
            cx.simulate_mouse_down(title, MouseButton::Left, Modifiers::none());
            cx.simulate_scale_factor_change(target);
            cx.draw_commands();
            cx.simulate_mouse_up(title, MouseButton::Left, Modifiers::none());
            cx.update_window_entity(&state, |state, _, cx| {
                state
                    .pane_ref(1)
                    .unwrap()
                    .terminal
                    .update(cx, |_, cx| cx.notify());
            });
            cx.draw_commands();
            assert_eq!(cx.update(|window, _| window.scale_factor()), target);
            let width = cx.debug_bounds("sidebar").unwrap().size.width;
            assert!((width - sidebar.size.width).abs() <= px(1.0 / target));
        }
        let grip = cx.debug_bounds("sidebar-resize-handle").unwrap().center();
        let drag = point(grip.x + px(70.0), grip.y);
        cx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(drag, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(drag, MouseButton::Left, Modifiers::none());
        frame_where(&mut cx, &shell, |cx| {
            let resized = cx.debug_bounds("sidebar")?;
            (resized.right() - sidebar.right() >= px(60.0)).then_some(resized)
        });

        let monitor = cx.debug_bounds("system-monitor").unwrap().center();
        cx.simulate_mouse_move(monitor, None, Modifiers::none());
        cx.draw_commands();
        cx.simulate_click(monitor, Modifiers::none());
        assert!(
            state.read_with(&cx, |state, _| state.system_monitor_open),
            "monitor hitbox at {monitor:?}"
        );
        cx.draw_commands();
        state.read_with(&cx, |state, cx| {
            assert!(
                state.desktop.as_ref().unwrap().layout.borrow().sidebar
                    == state.sidebar_presentation_layout(state.tokens(cx)),
                "monitor state did not reach the shell"
            );
        });
        frame_where(&mut cx, &shell, |cx| {
            cx.debug_bounds("system-monitor-panel")
        });
        // The new sidebar controls were mounted after the workspace but paint before it.
        cx.simulate_mouse_down(title, MouseButton::Left, Modifiers::none());
        cx.simulate_scale_factor_change(1.5);
        cx.draw_commands();
        cx.update_window_entity(&state, |state, _, cx| {
            state
                .pane_ref(1)
                .unwrap()
                .terminal
                .update(cx, |_, cx| cx.notify());
        });
        cx.draw_commands();
        assert!(cx.debug_bounds("system-monitor-panel").is_some());
        cx.simulate_mouse_up(title, MouseButton::Left, Modifiers::none());
        cx.simulate_scale_factor_change(scale);
        cx.draw_commands();
        cx.simulate_click(monitor, Modifiers::none());
        frame_where(&mut cx, &shell, |cx| {
            cx.debug_bounds("system-monitor-panel")
                .is_none()
                .then(|| cx.debug_bounds("sidebar"))
                .flatten()
        });
        assert!(!state.read_with(&cx, |state, _| state.system_monitor_open));
        let settings = cx.debug_bounds("sidebar-settings-entry").unwrap();
        cx.simulate_click(settings.center(), Modifiers::none());
        let search = frame_where(&mut cx, &shell, |cx| cx.debug_bounds("settings-nav-search"));
        assert!(cx.debug_bounds("sidebar").is_none());
        cx.simulate_click(search.center(), Modifiers::none());
        cx.simulate_keystrokes("tab shift-tab");
        cx.simulate_input("a page that does not exist");
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("settings-nav-no-results").is_some());
        cx.simulate_keystrokes("escape");
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("settings-nav-no-results").is_none());

        let close = cx.debug_bounds("settings-close-btn").unwrap().center();
        cx.simulate_click(close, Modifiers::none());
        frame_where(&mut cx, &shell, |cx| {
            cx.debug_bounds("sidebar-settings-entry")
        });
        cx.simulate_resize(size(px(670.0), px(500.0)));
        let toggle = frame_where(&mut cx, &shell, |cx| {
            cx.debug_bounds("sidebar")
                .is_none()
                .then(|| cx.debug_bounds("terminal-sidebar-toggle-btn"))
                .flatten()
        });
        cx.simulate_click(toggle.center(), Modifiers::none());
        frame_where(&mut cx, &shell, |cx| cx.debug_bounds("sidebar"));
        cx.simulate_keystrokes("escape");
        frame_where(&mut cx, &shell, |cx| {
            cx.debug_bounds("sidebar")
                .is_none()
                .then(|| cx.debug_bounds("terminal-sidebar-toggle-btn"))
                .flatten()
        });
        cx.update_window_entity(&state, |state, window, cx| {
            let pane_id = state.active_session().unwrap().panes[0].id;
            state.set_chat_mode(pane_id, true, window, cx);
        });
        let editor = frame_where(&mut cx, &shell, |cx| {
            cx.debug_bounds("agent-composer-input")
        });
        cx.simulate_click(editor.center(), Modifiers::none());
        cx.simulate_input("Still a native editor");
        state.read_with(&cx, |state, cx| {
            assert_eq!(state.active_view, crate::ActiveView::Workspace);
            let pane = state
                .pane_ref(state.active_session().unwrap().panes[0].id)
                .unwrap();
            assert_eq!(
                pane.input_state.as_ref().unwrap().read(cx).value().as_str(),
                "Still a native editor",
            );
            assert!(pane.chat.bridge.is_none());
        });

        check_drop_and_stream(&mut cx, &state);

        // Replace just the failed surface, not the state, draft, or pane.
        cx.update_window_entity(&state, |state, _, cx| {
            let desktop = state.desktop.as_mut().unwrap();
            desktop.failed = true;
            desktop.view.read(cx).stop();
            cx.notify();
        });
        cx.draw_commands();
        let retry = cx.debug_bounds("native-shell-reload").unwrap();
        cx.simulate_click(retry.center(), Modifiers::none());
        cx.run_until_parked();
        let replacement = state.read_with(&cx, |state, _| {
            let desktop = state.desktop.as_ref().unwrap();
            assert!(!desktop.failed);
            assert_ne!(desktop.view.entity_id(), shell.entity_id());
            desktop.view.clone()
        });
        frame_where(&mut cx, &replacement, |cx| {
            cx.debug_bounds("agent-composer-input")
        });
        state.read_with(&cx, |state, cx| {
            let pane = state.pane_ref(1).unwrap();
            assert_eq!(pane.attachments.len(), 1);
            assert_eq!(
                pane.input_state.as_ref().unwrap().read(cx).value().as_str(),
                "Still a native editor"
            );
            assert!(pane.chat.bridge.is_none());
        });
    }

    fn check_drop_and_stream(cx: &mut VisualTestContext, state: &Entity<AppState>) {
        use crate::{APP_ROOT_RENDERS, ChatMessage, ChatRole};
        use gpui::{ExternalPaths, FileDropEvent, InputEvent as _};
        use std::sync::Arc;

        let fixture = tempfile::Builder::new().suffix(".txt").tempfile().unwrap();
        for paints_between_events in [false, true] {
            cx.draw_commands();
            let position = cx.debug_bounds("shob-input-bar").unwrap().center();
            assert!(state.read_with(cx, |state, _| {
                state
                    .composer_drop_bounds
                    .borrow()
                    .iter()
                    .any(|(pane, bounds)| *pane == 1 && bounds.contains(&position))
            }));
            assert!(
                cx.debug_bounds("shob-window-file-drop")
                    .unwrap()
                    .contains(&position)
            );
            // Begin from pointer modality: GPUI suppresses drop hover after
            // keyboard-only input until the pointer moves.
            cx.simulate_mouse_move(position, None, Modifiers::none());
            cx.update(|window, cx| {
                assert!(!window.last_input_was_keyboard());
                window.dispatch_event(
                    FileDropEvent::Entered {
                        position,
                        paths: ExternalPaths([fixture.path().to_path_buf()].into_iter().collect()),
                    }
                    .to_platform_input(),
                    cx,
                );
            });
            if paints_between_events {
                cx.draw_commands();
            }
            // A window-level fallback would target this nonexistent pane.
            cx.update_window_entity(state, |state, _, _| {
                state.focused_pane_id = Some(usize::MAX);
            });
            cx.update(|window, cx| {
                assert!(cx.has_active_drag());
                window.dispatch_event(FileDropEvent::Submit { position }.to_platform_input(), cx);
            });
            state.read_with(cx, |state, _| {
                let pane = state.pane_ref(1).unwrap();
                assert_eq!(
                    pane.attachments.len(),
                    1,
                    "drop goes to the composer, not the focused pane"
                );
                assert_eq!(state.focused_pane_id, Some(pane.id));
                assert_eq!(
                    pane.attachments[0].path,
                    fixture.path().canonicalize().unwrap()
                );
            });
            if !paints_between_events {
                cx.update_window_entity(state, |state, _, cx| state.remove_attachment(1, 0, cx));
            }
        }
        let timed = crate::stream_timing::enabled();
        if timed {
            cx.draw_commands();
            cx.run_until_parked();
            cx.draw_commands();
            let roots = APP_ROOT_RENDERS.with(Cell::get);
            let islands = ISLAND_BUILDS.with(Cell::get);
            for _ in 0..12 {
                cx.run_until_parked();
                cx.draw_commands();
            }
            eprintln!(
                "NSH idle (12 forced frames): roots={} islands={}",
                APP_ROOT_RENDERS.with(Cell::get) - roots,
                ISLAND_BUILDS.with(Cell::get) - islands,
            );
        }
        cx.update_window_entity(state, |state, _, cx| {
            let pane = state.pane_mut(1).unwrap();
            pane.chat
                .messages
                .push(Arc::new(ChatMessage::new(ChatRole::User, "Fixture".into())));
            pane.chat.running = true;
            cx.notify();
        });
        cx.draw_commands();
        cx.run_until_parked();
        cx.draw_commands();
        let view = state.read_with(cx, |state, _| {
            state
                .pane_ref(1)
                .unwrap()
                .chat
                .view
                .borrow()
                .clone()
                .unwrap()
        });
        let root_notifications = Rc::new(Cell::new(0));
        let notifications = root_notifications.clone();
        let _observe = cx.update(|_, cx| {
            cx.observe(state, move |_, _| {
                notifications.set(notifications.get() + 1);
            })
        });
        // Flush hover, focus and geometry effects before measuring steady-state text.
        for _ in 0..3 {
            cx.draw_commands();
            cx.run_until_parked();
        }
        let count = if timed { 48 } else { 3 };
        let mut results = Vec::with_capacity(count);
        let stream_start = std::time::Instant::now();
        for text in ["A local fixture.", " More text.", " Still rendering."]
            .into_iter()
            .cycle()
            .take(count)
        {
            let start = std::time::Instant::now();
            let roots = APP_ROOT_RENDERS.with(Cell::get);
            let islands = ISLAND_BUILDS.with(Cell::get);
            let notifications = root_notifications.get();
            let renders = view.read_with(cx, |view, _| view.renders);
            cx.update_window_entity(state, |state, _, cx| {
                let chat = &mut state.pane_mut(1).unwrap().chat;
                crate::push_chat_event(
                    &mut chat.messages,
                    crate::agent_bridge::AgentEvent::Text(text.into()),
                );
                chat.notify_content(cx);
            });
            cx.draw_commands();
            crate::stream_timing::record_since("nsh.text_to_scene", start);
            assert!(view.read_with(cx, |view, _| view.renders) > renders);
            results.push((
                APP_ROOT_RENDERS.with(Cell::get) - roots,
                ISLAND_BUILDS.with(Cell::get) - islands,
                root_notifications.get() - notifications,
            ));
        }
        assert_eq!(
            results,
            vec![(0, 0, 0); count],
            "(root, island, notification) counts for content-only deltas"
        );
        if timed {
            crate::stream_timing::report_now();
            eprintln!(
                "NSH headless: {:.0} text updates/s",
                count as f64 / stream_start.elapsed().as_secs_f64()
            );
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let capture =
                    std::env::temp_dir().join(format!("shob-nsh-{}.png", std::process::id()));
                window.render_to_image().unwrap().save(&capture).unwrap();
                eprintln!("NSH scene: {}", capture.display());
            });
        }
    }
}
