use super::*;
use gpui::{AnyView, WeakEntity};
use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};

type Mount = fn(WeakEntity<AppState>, usize, &mut Window, &mut App) -> AnyView;

struct Page {
    id: &'static str,
    title: &'static str,
    mount: Mount,
}

const PRIMARY: usize = 3;
const PAGES: &[Page] = &[
    Page {
        id: "tools-progress",
        title: "Activity",
        mount: agent_progress::panel,
    },
    Page {
        id: "tools-jobs",
        title: "Jobs",
        mount: agent_jobs::panel,
    },
    Page {
        id: "tools-history",
        title: "Changes",
        mount: agent_history::panel,
    },
    Page {
        id: "tools-dev",
        title: "Developer tools",
        mount: agent_devtools::panel,
    },
    Page {
        id: "tools-compare",
        title: "Compare",
        mount: agent_compare::panel,
    },
    Page {
        id: "tools-manage",
        title: "Manage",
        mount: agent_manage::panel,
    },
];

struct AgentTools {
    owner: WeakEntity<AppState>,
    pane_id: usize,
    selected: usize,
    panel: AnyView,
}

impl AppState {
    pub(crate) fn agent_query(
        &self,
        pane_id: usize,
        request: serde_json::Value,
    ) -> Result<agent_bridge::QueryReply, String> {
        self.pane_ref(pane_id)
            .and_then(|pane| pane.chat.bridge.as_ref())
            .ok_or_else(|| "Start a conversation with the bundled agent to connect.".to_owned())?
            .agent_query(request)
    }
}

pub(super) fn dock(
    pane_id: usize,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> impl IntoElement {
    let owner = cx.weak_entity();
    window.use_keyed_state(("context-tools", pane_id), cx, move |window, cx| {
        AgentTools::new(owner, pane_id, window, cx)
    })
}

pub(super) fn open_split(
    owner: WeakEntity<AppState>,
    pane_id: usize,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| AgentTools::new(owner, pane_id, window, cx));
    show_tools(view.into(), window, cx);
}

pub(super) fn open_management(
    owner: WeakEntity<AppState>,
    pane_id: usize,
    tab: agent_manage::Tab,
    window: &mut Window,
    cx: &mut App,
) {
    let view = agent_manage::selected_panel(owner, pane_id, tab, window, cx);
    show_tools(view, window, cx);
}

fn show_tools(view: AnyView, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, window, _| {
        let viewport = window.viewport_size();
        let width = (viewport.width - px(32.)).clamp(px(160.), px(1090.));
        let height = (viewport.height - px(155.)).clamp(px(120.), px(710.));
        dialog
            .title("Agent tools")
            .w(width)
            .margin_top(((viewport.height - height - px(96.)) / 2.).max(px(4.)))
            .child(div().w_full().h(height).min_h_0().child(view.clone()))
    });
}

impl Render for AgentTools {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *theme::active_tokens(cx);
        let mut nav = div()
            .id("agent-tools-navigation")
            .flex()
            .flex_none()
            .gap(px(4.))
            .w_full()
            .flex_wrap()
            .items_center()
            .pb(px(8.))
            .border_b_1()
            .border_color(tokens.border_subtle);
        for (i, page) in PAGES[..PRIMARY].iter().enumerate() {
            let selected = i == self.selected;
            let row = div()
                .id(page.id)
                .debug_selector(move || page.id.into())
                .role(gpui::Role::Button)
                .aria_label(page.title)
                .tab_index(0)
                .flex_none()
                .px(px(7.))
                .py(px(5.))
                .rounded(px(7.))
                .cursor_pointer()
                .hover(move |row| row.bg(tokens.sidebar_item_hover))
                .focus_visible(move |row| row.bg(tokens.sidebar_item_hover))
                .when(selected, |row| row.bg(tokens.sidebar_item_active))
                .text_size(px(13.))
                .text_color(if selected {
                    tokens.link
                } else {
                    tokens.text_primary
                })
                .child(
                    div()
                        .whitespace_nowrap()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(page.title),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.select(i, window, cx)))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        this.select(i, window, cx);
                    }
                }));
            nav = nav.child(row);
        }
        let owner = cx.weak_entity();
        let more = Button::new("tools-more-menu")
            .ghost()
            .small()
            .tooltip("More tools")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(13.))
                    .text_color(if self.selected >= PRIMARY {
                        tokens.link
                    } else {
                        tokens.text_secondary
                    })
                    .child(if self.selected >= PRIMARY {
                        PAGES[self.selected].title
                    } else {
                        "More"
                    })
                    .child(svg().path("icons/chevron-down.svg").size(px(12.))),
            )
            .dropdown_menu(move |mut menu, _, _| {
                for (i, page) in PAGES.iter().enumerate().skip(PRIMARY) {
                    let owner = owner.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            div()
                                .id(page.id)
                                .debug_selector(move || page.id.into())
                                .child(page.title)
                        })
                        .on_click(move |_, window, cx| {
                            let _ = owner.update(cx, |this, cx| this.select(i, window, cx));
                        }),
                    );
                }
                menu
            });
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(nav.child(div().debug_selector(|| "tools-more".into()).child(more)))
            .child(
                div()
                    .id("agent-tools-content")
                    .debug_selector(|| "agent-tools-content".into())
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.panel.clone()),
            )
    }
}

impl AgentTools {
    fn new(owner: WeakEntity<AppState>, pane_id: usize, window: &mut Window, cx: &mut App) -> Self {
        let panel = (PAGES[0].mount)(owner.clone(), pane_id, window, cx);
        Self {
            owner,
            pane_id,
            selected: 0,
            panel,
        }
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected == index {
            return;
        }
        self.selected = index;
        self.panel = (PAGES[index].mount)(self.owner.clone(), self.pane_id, window, cx);
        cx.notify();
    }
}
