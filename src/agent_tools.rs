use super::*;
use gpui::{AnyView, WeakEntity};
use gpui_component::button::ButtonVariants as _;

type Mount = fn(WeakEntity<AppState>, usize, &mut Window, &mut App) -> AnyView;

struct Page {
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    mount: Mount,
}

const PAGES: &[Page] = &[
    Page {
        id: "tools-progress",
        title: "Activity",
        subtitle: "Timeline, tasks and agents",
        mount: agent_progress::panel,
    },
    Page {
        id: "tools-jobs",
        title: "Jobs",
        subtitle: "Background processes",
        mount: agent_jobs::panel,
    },
    Page {
        id: "tools-history",
        title: "Changes",
        subtitle: "History and checkpoints",
        mount: agent_history::panel,
    },
    Page {
        id: "tools-dev",
        title: "Developer tools",
        subtitle: "Problems, symbols and debug",
        mount: agent_devtools::panel,
    },
    Page {
        id: "tools-compare",
        title: "Compare",
        subtitle: "Models and branches",
        mount: agent_compare::panel,
    },
    Page {
        id: "tools-manage",
        title: "Manage",
        subtitle: "Memory, skills and MCP",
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

    pub(crate) fn agent_tools_button(
        &self,
        pane_id: usize,
        tokens: ThemeTokens,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let owner = cx.weak_entity();
        div()
            .debug_selector(|| "agent-tools-button".into())
            .flex_none()
            .child(
                Button::new(("agent-tools", pane_id))
                    .ghost()
                    .compact()
                    .h(px(27.))
                    .px(px(7.))
                    .tooltip("Agent tools")
                    .cursor_pointer()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_color(tokens.text_secondary)
                            .child(
                                gpui_component::Icon::new(gpui_component::IconName::SquareTerminal)
                                    .size(px(15.)),
                            )
                            .child("Tools"),
                    )
                    .on_click(move |_, window, cx| open(owner.clone(), pane_id, window, cx)),
            )
    }
}

pub(super) fn open(owner: WeakEntity<AppState>, pane_id: usize, window: &mut Window, cx: &mut App) {
    let panel = (PAGES[0].mount)(owner.clone(), pane_id, window, cx);
    let view = cx.new(|_| AgentTools {
        owner,
        pane_id,
        selected: 0,
        panel,
    });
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *theme::active_tokens(cx);
        let compact = window.viewport_size().width < px(850.);
        let mut nav = div()
            .id("agent-tools-navigation")
            .flex()
            .flex_none()
            .gap(px(4.))
            .when(compact, |nav| {
                nav.w_full().overflow_x_scroll().pb(px(8.)).border_b_1()
            })
            .when(!compact, |nav| {
                nav.flex_col()
                    .w(px(202.))
                    .overflow_y_scroll()
                    .pr(px(12.))
                    .border_r_1()
            })
            .border_color(tokens.border_subtle);
        for (i, page) in PAGES.iter().enumerate() {
            let selected = i == self.selected;
            let row = div()
                .id(page.id)
                .debug_selector(move || page.id.into())
                .role(gpui::Role::Button)
                .aria_label(page.title)
                .tab_index(0)
                .flex_none()
                .px(px(10.))
                .py(px(8.))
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
                .when(!compact, |row| {
                    row.child(
                        div()
                            .mt(px(3.))
                            .text_size(px(11.))
                            .text_color(tokens.text_muted)
                            .child(page.subtitle),
                    )
                })
                .on_click(cx.listener(move |this, _, window, cx| this.select(i, window, cx)))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        this.select(i, window, cx);
                    }
                }));
            nav = nav.child(row);
        }
        div()
            .size_full()
            .flex()
            .gap(px(14.))
            .when(compact, |body| body.flex_col())
            .child(nav)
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
    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected == index {
            return;
        }
        self.selected = index;
        self.panel = (PAGES[index].mount)(self.owner.clone(), self.pane_id, window, cx);
        cx.notify();
    }
}
