use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use gpui::{App, AppContext, Context, Entity, WeakEntity, Window};
use nsh_core::prelude::{view as container, *};
use nsh_platform_gpui::{AppView, ComponentContext, NativeComponent};

use super::{Page, color, preview};
use crate::{
    AppState, ConversationLayout, PaneNode, PanelSurface, Session, SessionKind, TerminalPane,
};

#[derive(Clone, PartialEq)]
pub(crate) struct Workspace {
    screen: Screen,
    pane_bg: gpui::Hsla,
    border: gpui::Hsla,
    focused_border: gpui::Hsla,
    shadow: gpui::Hsla,
    chat_bg: gpui::Hsla,
}

#[derive(Clone, PartialEq)]
enum Screen {
    Blank,
    Empty,
    Terminal(Tree),
    Agent {
        owner: usize,
        layout: ConversationLayout,
        panel: Option<Pane>,
    },
}

#[derive(Clone, PartialEq)]
struct Pane {
    id: usize,
    focused: bool,
    tool: bool,
    padded: bool,
    preview_tab: bool,
    preview: Option<preview::Snapshot>,
    chat: bool,
    composer: bool,
    #[cfg(embedded_browser)]
    browser: bool,
}

impl Pane {
    fn new(state: &AppState, pane: &TerminalPane, cx: &App) -> Self {
        let preview = preview::Snapshot::new(state, pane, cx);
        Self {
            id: pane.id,
            focused: state.focused_pane_id == Some(pane.id),
            tool: pane.tool_panel,
            padded: !pane.one_mode && !pane.tool_panel,
            preview_tab: pane.preview_tab().is_some(),
            chat: preview.is_none() && pane.chat.active,
            preview,
            composer: pane.shows_composer(cx),
            #[cfg(embedded_browser)]
            browser: pane.tool_panel && pane.mounted_browser().is_some(),
        }
    }
}

#[derive(Clone, PartialEq)]
enum Tree {
    Leaf(Pane),
    Plan(usize),
    Split(Arc<Split>),
}

struct Split {
    id: usize,
    horizontal: bool,
    first: Tree,
    second: Tree,
    sizing: Arc<Sizing>,
}

// The engine owns drag geometry, including between dynamic layout reconciliations.
// The host only carries this handle forward while the split remains mounted.
#[derive(Default)]
struct Sizing {
    extent: AtomicU32,
    leading: AtomicU32,
    ratio: AtomicU32,
}

impl PartialEq for Split {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Tree {
    fn split(id: usize, horizontal: bool, first: Self, second: Self, old: Option<&Split>) -> Self {
        let sizing = old.map_or_else(|| Arc::new(Sizing::default()), |s| s.sizing.clone());
        Self::Split(Arc::new(Split {
            id,
            horizontal,
            first,
            second,
            sizing,
        }))
    }

    fn regular(state: &AppState, pane: &TerminalPane, cx: &App, old: Option<&Self>) -> Self {
        let leaf = Self::Leaf(Pane::new(state, pane, cx));
        if pane.chat.active && pane.chat.plan_tab_selected && !pane.tool_panel_hidden {
            let previous = old.and_then(|t| t.previous(pane.id, true));
            if let Some(s) = previous
                && s.first == leaf
            {
                return Self::Split(s.clone());
            }
            Self::split(
                pane.id,
                true,
                leaf,
                Self::Plan(pane.id),
                previous.map(Arc::as_ref),
            )
        } else {
            leaf
        }
    }

    fn previous(&self, id: usize, plan: bool) -> Option<&Arc<Split>> {
        match self {
            Self::Split(s) if s.id == id && matches!(s.second, Self::Plan(_)) == plan => Some(s),
            _ => None,
        }
    }

    fn from_node(
        state: &AppState,
        session: &Session,
        node: &PaneNode,
        cx: &App,
        old: Option<&Self>,
    ) -> Option<Self> {
        match node {
            PaneNode::Leaf(id) => state
                .pane_ref(*id)
                .filter(|pane| !pane.tool_panel && !pane.one_mode)
                .map(|pane| Self::regular(state, pane, cx, old)),
            PaneNode::Split {
                id,
                axis,
                left,
                right,
            } => {
                if !left.has_terminal_layout_pane(session) {
                    return Self::from_node(state, session, right, cx, old);
                }
                if !right.has_terminal_layout_pane(session) {
                    return Self::from_node(state, session, left, cx, old);
                }
                let horizontal = *axis == gpui::Axis::Horizontal;
                let previous = old.and_then(|t| t.previous(*id, false));
                let first = Self::from_node(state, session, left, cx, previous.map(|s| &s.first))?;
                let second =
                    Self::from_node(state, session, right, cx, previous.map(|s| &s.second))?;
                if let Some(s) = previous
                    && s.horizontal == horizontal
                    && s.first == first
                    && s.second == second
                {
                    return Some(Self::Split(s.clone()));
                }
                Some(Self::split(
                    *id,
                    horizontal,
                    first,
                    second,
                    previous.map(Arc::as_ref),
                ))
            }
        }
    }

    fn pane(&self, id: usize) -> Option<&Pane> {
        match self {
            Self::Leaf(pane) if pane.id == id => Some(pane),
            Self::Split(s) => s.first.pane(id).or_else(|| s.second.pane(id)),
            _ => None,
        }
    }
}

fn screen(state: &AppState, window: &Window, cx: &App, old: Option<&Screen>) -> Screen {
    if !state.startup_loaded || state.active_view != crate::ActiveView::Workspace {
        return Screen::Blank;
    }
    let Some(session) = state.active_session() else {
        return Screen::Empty;
    };
    if session.kind == SessionKind::Agent {
        let Some(pane) = state.one_mode_pane(session) else {
            return Screen::Blank;
        };
        if !pane.chat.active || pane.diff_preview.is_some() || pane.markdown_preview.is_some() {
            return Screen::Terminal(Tree::Leaf(Pane::new(state, pane, cx)));
        }
        let layout = state.conversation_layout(pane, window, cx);
        let panel = match layout.surface {
            Some(PanelSurface::Pane(id)) => state.pane_ref(id).map(|tab| Pane::new(state, tab, cx)),
            _ => None,
        };
        return Screen::Agent {
            owner: pane.id,
            layout,
            panel,
        };
    }
    let regular = |pane: &&TerminalPane| !pane.one_mode && !pane.tool_panel;
    let Some(first) = session.panes.iter().find(regular) else {
        return Screen::Empty;
    };
    let old = match old {
        Some(Screen::Terminal(tree)) => Some(tree),
        _ => None,
    };
    if let Some(pane) = session
        .maximized_pane_id
        .and_then(|id| state.pane_ref(id))
        .filter(regular)
    {
        Screen::Terminal(Tree::regular(state, pane, cx, old))
    } else if let Some(tree) = &session.pane_tree {
        Tree::from_node(state, session, tree, cx, old).map_or(Screen::Blank, Screen::Terminal)
    } else {
        Screen::Terminal(Tree::regular(state, first, cx, old))
    }
}

impl Screen {
    fn pane(&self, id: usize) -> Option<&Pane> {
        match self {
            Self::Terminal(tree) => tree.pane(id),
            Self::Agent { panel, .. } => panel.as_ref().filter(|p| p.id == id),
            _ => None,
        }
    }

    fn has_chat(&self, id: usize) -> bool {
        match self {
            Self::Agent { owner, layout, .. } if *owner == id => {
                !layout.empty && layout.chat_width > gpui::px(0.)
            }
            _ => self.pane(id).is_some_and(|pane| pane.chat),
        }
    }

    fn has_composer(&self, id: usize) -> bool {
        match self {
            Self::Agent { owner, layout, .. } if *owner == id => {
                !layout.worker && layout.chat_width > gpui::px(0.)
            }
            _ => self.pane(id).is_some_and(|pane| pane.composer),
        }
    }
}

pub(crate) fn layout(state: &AppState, window: &Window, cx: &App) -> Workspace {
    let old = state.desktop.as_ref().map(|d| d.layout.borrow());
    let previous = old.as_ref().map(|layout| &layout.workspace.screen);
    let screen = screen(state, window, cx, previous);
    if previous != Some(&screen) {
        state.mounted_chat_panes.borrow_mut().retain(|&id| {
            if screen.has_chat(id) {
                return true;
            }
            if let Some(pane) = state.pane_ref(id) {
                pane.chat.view_visible.set(false);
            }
            false
        });
        state
            .composer_drop_bounds
            .borrow_mut()
            .retain(|(id, _)| screen.has_composer(*id));
    }
    let tokens = state.tokens(cx);
    Workspace {
        screen,
        pane_bg: tokens.pane_bg,
        border: tokens.pane_border,
        focused_border: tokens.pane_border_focused,
        shadow: tokens.shadow.opacity(0.22),
        chat_bg: tokens.chat().background,
    }
}

pub(super) fn view(workspace: Workspace) -> impl IntoElement {
    match &workspace.screen {
        Screen::Blank => container().size_full(),
        Screen::Empty => container().size_full().child(Slot::Empty.at(0).size_full()),
        Screen::Terminal(tree) => workspace.tree(tree),
        Screen::Agent {
            owner,
            layout,
            panel,
        } => workspace.agent(*owner, *layout, panel.as_ref()),
    }
}

pub(super) fn preview_body(id: usize) -> impl IntoElement {
    Slot::Preview.at(id).size_full()
}

pub(super) fn files_sidebar(id: usize) -> impl IntoElement {
    Slot::FilesSidebar.at(id).size_full()
}

impl Workspace {
    fn tree(&self, tree: &Tree) -> View {
        match tree {
            Tree::Leaf(pane) => {
                let mut frame = container().size_full();
                if pane.padded {
                    frame = frame.p(px(4.));
                }
                frame.child(self.pane(pane))
            }
            Tree::Plan(id) => container()
                .size_full()
                .flex_col()
                .child(Slot::PlanTab.at(*id).w_full().h(px(36.)).flex_none())
                .child(Slot::Plan.at(*id).w_full().flex_1().min_h(px(0.))),
            Tree::Split(s) => {
                let horizontal = s.horizontal;
                let plan = matches!(s.second, Tree::Plan(_));
                let min = if horizontal { 100. } else { 70. };
                let initial = f32::from_bits(s.sizing.ratio.load(Relaxed));
                let ratio = signal(if initial == 0. { 0.5 } else { initial });
                let side = |first: bool| {
                    let frame = container()
                        .relative()
                        .flex_1()
                        .flex_grow(move || if first { ratio.get() } else { 1. - ratio.get() });
                    if horizontal {
                        let frame = frame.h_full().min_w(px(min));
                        if plan { frame } else { frame.max_w(px(3000.)) }
                    } else {
                        frame.w_full().min_h(px(min)).max_h(px(3000.))
                    }
                };
                let slot = if plan {
                    Slot::PlanGrip
                } else if horizontal {
                    Slot::ColumnGrip
                } else {
                    Slot::RowGrip
                };
                let grip = slot.at(s.id).absolute();
                let grip = if horizontal {
                    grip.left(px(-4.)).top(px(0.)).w(px(8.)).h_full()
                } else {
                    grip.top(px(-4.)).left(px(0.)).h(px(8.)).w_full()
                };
                let metrics = s.sizing.clone();
                let grip = grip.on_native_event(move |event: &NativeEvent| {
                    let Some(delta) = event.data.as_f64() else {
                        return;
                    };
                    let extent = f32::from_bits(metrics.extent.load(Relaxed));
                    if extent <= min * 2. {
                        return;
                    }
                    let leading = f32::from_bits(metrics.leading.load(Relaxed));
                    let size = (leading + delta as f32).clamp(min, extent - min);
                    let fraction = size / extent;
                    metrics.ratio.store(fraction.to_bits(), Relaxed);
                    ratio.set(fraction);
                });
                let extent = s.sizing.clone();
                let leading = s.sizing.clone();
                let span = move |bounds: &Bounds<Points>| {
                    if horizontal {
                        bounds.size.width.0
                    } else {
                        bounds.size.height.0
                    }
                };
                let frame = container()
                    .size_full()
                    .key(format!("split-{}-{plan}", s.id));
                let frame = if horizontal {
                    frame.flex_row()
                } else {
                    frame.flex_col()
                };
                frame
                    .on_layout(move |b: &Bounds<Points>| {
                        extent.extent.store(span(b).to_bits(), Relaxed)
                    })
                    .child(
                        side(true)
                            .on_layout(move |b: &Bounds<Points>| {
                                leading.leading.store(span(b).to_bits(), Relaxed)
                            })
                            .child(self.tree(&s.first)),
                    )
                    .child(side(false).child(self.tree(&s.second)).child(grip))
            }
        }
    }

    fn pane(&self, pane: &Pane) -> View {
        let id = pane.id;
        let mut frame = container()
            .size_full()
            .flex_col()
            .overflow_hidden()
            .bg(color(self.pane_bg));
        #[cfg(embedded_browser)]
        if pane.browser {
            return frame.child(Slot::Browser.at(id).size_full());
        }
        if !pane.tool {
            frame = frame
                .rounded(px(10.))
                .border(px(0.5))
                .border_color(color(if pane.focused {
                    self.focused_border
                } else {
                    self.border
                }))
                .shadow([BoxShadow {
                    color: color(self.shadow).into(),
                    blur: px(8.),
                    offset_y: px(2.),
                    ..Default::default()
                }]);
        }
        if !pane.tool || pane.preview_tab {
            frame = frame.child(
                Slot::PaneHeader
                    .at(id)
                    .w_full()
                    .h(px(if pane.preview_tab { 36. } else { 28. }))
                    .flex_none(),
            );
        }
        let body = container()
            .w_full()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden();
        let body = if let Some(snapshot) = &pane.preview {
            body.child(preview::view(snapshot.clone()))
        } else {
            body.child(Slot::PaneBody.at(id).size_full())
        };
        frame.child(body).child(pane.composer.then(|| {
            Slot::PaneComposer
                .at(id)
                .w_full()
                .min_h(px(30.))
                .flex_none()
        }))
    }

    fn agent(&self, owner: usize, layout: ConversationLayout, panel: Option<&Pane>) -> View {
        let mut row = container()
            .size_full()
            .relative()
            .flex_row()
            .overflow_hidden();
        if layout.chat_width > gpui::px(0.) {
            let mut chat = container()
                .relative()
                .h_full()
                .flex_col()
                .overflow_hidden()
                .bg(color(self.chat_bg));
            chat = if layout.surface.is_some() {
                chat.w(px(layout.chat_width.into())).flex_none()
            } else {
                chat.w_full()
            };
            let mut body = container()
                .relative()
                .flex_1()
                .w_full()
                .min_h(px(0.))
                .flex_col()
                .items_center();
            let transcript = Slot::Conversation.at(owner).w_full().min_h(px(0.));
            if layout.empty {
                body = body
                    .justify_center()
                    .gap(px(20.))
                    .child(transcript.min_h(px(1.)));
            } else {
                body = body.child(transcript.flex_1());
            }
            if !layout.worker {
                let width = if layout.ascii {
                    688.
                } else {
                    crate::agent_appearance::COLUMN_WIDTH.into()
                };
                body = body.child(
                    Slot::Composer
                        .at(owner)
                        .w_full()
                        .max_w(px(width))
                        .min_h(px(30.))
                        .flex_none(),
                );
            }
            if layout.info_visible {
                body = body.child(Slot::Info.at(owner).absolute().inset(px(0.)));
            }
            row = row.child(
                chat.child(
                    Slot::ConversationHeader
                        .at(owner)
                        .w_full()
                        .h(px(40.))
                        .flex_none(),
                )
                .child(
                    layout
                        .ascii
                        .then(|| Slot::Glow.at(owner).absolute().inset(px(0.))),
                )
                .child(body)
                .child(
                    (!layout.worker && !layout.empty)
                        .then(|| Slot::Scrollbar.at(owner).absolute().inset(px(0.))),
                ),
            );
        }
        if layout.surface.is_some() {
            let body = container()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_hidden();
            let body = if let Some(panel) = panel {
                body.child(self.pane(panel))
            } else {
                body.child(Slot::ToolSurface.at(owner).size_full())
            };
            row = row
                .child(
                    container()
                        .h_full()
                        .flex_1()
                        .min_w(px(0.))
                        .flex_col()
                        .overflow_hidden()
                        .child(Slot::ToolTabs.at(owner).w_full().h(px(36.)).flex_none())
                        .child(body),
                )
                .child(Slot::ToolDivider.at(owner).absolute().inset(px(0.)));
        }
        row
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Slot {
    Empty,
    PaneHeader,
    PaneBody,
    PaneComposer,
    Preview,
    FilesSidebar,
    ConversationHeader,
    Conversation,
    Composer,
    Glow,
    Info,
    Scrollbar,
    ToolTabs,
    ToolSurface,
    ToolDivider,
    PlanTab,
    Plan,
    ColumnGrip,
    RowGrip,
    PlanGrip,
    #[cfg(embedded_browser)]
    Browser,
}

impl Slot {
    const ALL: &[Self] = &[
        Self::Empty,
        Self::PaneHeader,
        Self::PaneBody,
        Self::PaneComposer,
        Self::Preview,
        Self::FilesSidebar,
        Self::ConversationHeader,
        Self::Conversation,
        Self::Composer,
        Self::Glow,
        Self::Info,
        Self::Scrollbar,
        Self::ToolTabs,
        Self::ToolSurface,
        Self::ToolDivider,
        Self::PlanTab,
        Self::Plan,
        Self::ColumnGrip,
        Self::RowGrip,
        Self::PlanGrip,
        #[cfg(embedded_browser)]
        Self::Browser,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Empty => "shob.workspace.empty",
            Self::PaneHeader => "shob.workspace.pane-header",
            Self::PaneBody => "shob.workspace.pane-body",
            Self::PaneComposer => "shob.workspace.pane-composer",
            Self::Preview => "shob.workspace.preview",
            Self::FilesSidebar => "shob.workspace.files-sidebar",
            Self::ConversationHeader => "shob.workspace.conversation-header",
            Self::Conversation => "shob.workspace.conversation",
            Self::Composer => "shob.workspace.composer",
            Self::Glow => "shob.workspace.glow",
            Self::Info => "shob.workspace.info",
            Self::Scrollbar => "shob.workspace.scrollbar",
            Self::ToolTabs => "shob.workspace.tool-tabs",
            Self::ToolSurface => "shob.workspace.tool-surface",
            Self::ToolDivider => "shob.workspace.tool-divider",
            Self::PlanTab => "shob.workspace.plan-tab",
            Self::Plan => "shob.workspace.plan",
            Self::ColumnGrip => "shob.workspace.column-grip",
            Self::RowGrip => "shob.workspace.row-grip",
            Self::PlanGrip => "shob.workspace.plan-grip",
            #[cfg(embedded_browser)]
            Self::Browser => "shob.workspace.browser",
        }
    }

    fn at(self, id: usize) -> NativeView {
        native(self.name())
            .key(format!("{}-{id}", self.name()))
            .prop("id", serde_json::Value::from(id))
    }
}

pub(super) fn register(view: &AppView, state: &WeakEntity<AppState>) {
    for &slot in Slot::ALL {
        let state = state.clone();
        view.register_component(
            slot.name(),
            Rc::new(move |component| {
                Box::new(Widget {
                    state: state.clone(),
                    slot,
                    component,
                    id: None,
                    view: None,
                })
            }),
        );
    }
}

struct Widget {
    state: WeakEntity<AppState>,
    slot: Slot,
    component: ComponentContext,
    id: Option<usize>,
    view: Option<Entity<WidgetView>>,
}

impl NativeComponent for Widget {
    fn set_prop(
        &mut self,
        name: &str,
        value: Option<&serde_json::Value>,
        _: &mut Window,
        _: &mut App,
    ) {
        if name == "id" {
            let id = value.and_then(|v| v.as_u64()).map(|v| v as usize);
            if self.id != id {
                self.id = id;
                self.view = None;
            }
        }
    }

    fn takes_pointer(&self) -> bool {
        !matches!(
            self.slot,
            Slot::Glow | Slot::Info | Slot::Scrollbar | Slot::ToolDivider
        )
    }

    fn render(&mut self, _: &mut Window, cx: &mut App) -> Option<gpui::AnyElement> {
        use gpui::{IntoElement as _, Styled as _};
        let state = self.state.upgrade()?;
        let id = self.id?;
        if state.read(cx).desktop.as_ref()?.layout.borrow().page != Page::Workspace {
            return None;
        }
        let view = self.view.get_or_insert_with(|| {
            cx.new(|cx| WidgetView {
                state: self.state.clone(),
                id,
                slot: self.slot,
                component: self.component.clone(),
                height: Rc::new(Cell::new(gpui::px(0.))),
                drag: Rc::new(Cell::new(false)),
                _workspace: cx.observe(&state, |_, _, cx| cx.notify()),
            })
        });
        Some(
            view.clone()
                .cached(gpui::StyleRefinement::default().size_full())
                .into_any_element(),
        )
    }
}

struct WidgetView {
    state: WeakEntity<AppState>,
    id: usize,
    slot: Slot,
    component: ComponentContext,
    height: Rc<Cell<gpui::Pixels>>,
    drag: Rc<Cell<bool>>,
    _workspace: gpui::Subscription,
}

impl gpui::Render for WidgetView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement as _, ParentElement as _, Styled as _};
        use gpui_component::ActiveTheme as _;

        #[cfg(test)]
        super::ISLAND_BUILDS.with(|count| count.set(count.get() + 1));
        let content = self
            .state
            .update(cx, |state, cx| self.content(state, window, cx))
            .ok()
            .flatten();
        gpui::div()
            .size_full()
            .key_context("Root")
            .font_family(cx.theme().font_family.clone())
            .children(content)
    }
}

impl WidgetView {
    // Measure native, auto-growing controls at their assigned width. NSH uses
    // the intrinsic height on its next layout; an unchanged size posts nothing.
    fn measured(&self, child: impl gpui::IntoElement) -> gpui::AnyElement {
        use gpui::{IntoElement as _, ParentElement as _, Styled as _};
        let component = self.component.clone();
        let height = self.height.clone();
        gpui::div()
            .relative()
            .w_full()
            .flex_none()
            .child(child)
            .child(
                gpui::canvas(
                    move |bounds, _, _| {
                        let next = bounds.size.height;
                        if height.replace(next) != next {
                            component.set_size(0., next.into());
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }

    fn content(
        &self,
        state: &AppState,
        window: &mut Window,
        cx: &mut Context<AppState>,
    ) -> Option<gpui::AnyElement> {
        #[cfg(embedded_browser)]
        use gpui::InteractiveElement as _;
        use gpui::{IntoElement as _, ParentElement as _, Styled as _, div, px};

        let desktop = state.desktop.as_ref()?.layout.borrow();
        let screen = &desktop.workspace.screen;
        let id = self.id;
        match self.slot {
            Slot::Empty => {
                return matches!(screen, Screen::Empty)
                    .then(|| state.render_empty_terminal(cx).into_any_element());
            }
            Slot::ColumnGrip | Slot::RowGrip | Slot::PlanGrip => return Some(self.grip(cx)),
            _ => {}
        }
        let pane = state.pane_ref(id)?;
        if let Screen::Agent { owner, layout, .. } = screen
            && *owner == id
        {
            return Some(match self.slot {
                Slot::ConversationHeader => state
                    .render_conversation_header(
                        id,
                        layout.wide,
                        layout.info_visible,
                        state.tokens(cx),
                        cx,
                    )
                    .into_any_element(),
                Slot::Glow if layout.ascii => crate::ascii_glow::render().into_any_element(),
                Slot::Conversation if layout.empty => {
                    self.measured(state.render_agent_welcome(id, cx))
                }
                Slot::Conversation if layout.chat_width > px(0.) => {
                    state.render_agent_chat(pane, window, cx)
                }
                Slot::Composer if screen.has_composer(id) => {
                    self.measured(state.render_shob_input_bar(pane, layout.empty, window, cx))
                }
                Slot::Info if layout.info_visible => state
                    .render_focused_agent_info(pane, window, cx)
                    .into_any_element(),
                Slot::Scrollbar if !layout.empty && !layout.worker => {
                    state.focused_scrollbar(pane, cx)?
                }
                Slot::ToolTabs => state.render_panel_tabs(pane, layout.surface?, cx),
                Slot::ToolSurface if !matches!(layout.surface, Some(PanelSurface::Pane(_))) => {
                    state.render_conversation_surface(pane, *layout, window, cx)?
                }
                Slot::ToolDivider if layout.surface.is_some() => state
                    .render_tool_panel_chat_divider(
                        id,
                        layout.width,
                        layout.chat_width,
                        state.tokens(cx),
                        cx,
                    )
                    .into_any_element(),
                _ => return None,
            });
        }
        let current = screen.pane(id)?;
        Some(match self.slot {
            Slot::PaneHeader => {
                let maximized =
                    pane.one_mode || state.active_session()?.maximized_pane_id == Some(id);
                state
                    .render_pane_header(pane, maximized, cx)?
                    .into_any_element()
            }
            Slot::PaneBody if current.preview.is_none() => {
                state.render_pane_body(pane, window, cx).into_any_element()
            }
            Slot::PaneComposer if current.composer => {
                self.measured(state.render_pane_composer(pane, window, cx))
            }
            Slot::Preview if current.preview.is_some() => {
                preview::render_body(state, pane, window, cx)
            }
            Slot::FilesSidebar if pane.files_active => {
                preview::render_files_sidebar(state, pane, window, cx)
            }
            Slot::PlanTab if pane.chat.plan_tab_selected => {
                let tokens = state.tokens(cx);
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .px(px(7.))
                    .border_b_1()
                    .border_color(tokens.border_subtle)
                    .child(state.render_plan_tab(pane, true, tokens, cx))
                    .into_any_element()
            }
            Slot::Plan if pane.chat.plan_tab_selected => {
                state.render_plan_surface(pane, window, cx)
            }
            #[cfg(embedded_browser)]
            Slot::Browser => {
                let browser = pane.mounted_browser()?;
                div()
                    .id(("tool-panel-browser", id))
                    .debug_selector(|| "tool-panel-browser".into())
                    .track_focus(&browser.focus)
                    .size_full()
                    .child(browser.view.clone())
                    .into_any_element()
            }
            _ => return None,
        })
    }

    fn grip(&self, cx: &App) -> gpui::AnyElement {
        use gpui::{
            InteractiveElement as _, IntoElement as _, ParentElement as _, Styled as _, div, px,
        };
        use gpui_component::ActiveTheme as _;
        let horizontal = self.slot != Slot::RowGrip;
        let drag = self.drag.clone();
        let moving = drag.clone();
        let release = drag.clone();
        let component = self.component.clone();
        let mut grip =
            div()
                .size_full()
                .occlude()
                .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    drag.set(true);
                });
        grip = if horizontal {
            grip.cursor_col_resize()
        } else {
            grip.cursor_row_resize()
        };
        if self.slot == Slot::PlanGrip {
            grip = grip.child(
                div()
                    .absolute()
                    .left(px(4.))
                    .w(px(1.))
                    .h_full()
                    .bg(cx.theme().border),
            );
        }
        grip.child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                        if !phase.capture() || !moving.get() {
                            return;
                        }
                        if event.pressed_button != Some(gpui::MouseButton::Left) {
                            moving.set(false);
                            return;
                        }
                        cx.stop_propagation();
                        let delta = if horizontal {
                            event.position.x - bounds.center().x
                        } else {
                            event.position.y - bounds.center().y
                        };
                        component.emit("resize", serde_json::Value::from(f32::from(delta)));
                    });
                    window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, _, cx| {
                        if phase.capture()
                            && event.button == gpui::MouseButton::Left
                            && release.replace(false)
                        {
                            cx.stop_propagation();
                        }
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
        .into_any_element()
    }
}
