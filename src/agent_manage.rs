//! Live, pane-scoped management. Requests never pass through the prompt or conversation log.
use std::time::Duration;

use gpui::{
    AnyView, App, AppContext as _, Context, Div, ElementId, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, WeakEntity, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Disableable as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    AppState,
    theme::{ThemeTokens, active_tokens},
};

mod memory;
mod servers;
mod skills;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Memory,
    Skills,
    Mcp,
}

impl Tab {
    fn action(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Skills => "skills",
            Self::Mcp => "mcp",
        }
    }
}

#[derive(Deserialize)]
struct Reply {
    context: String,
    note: Option<String>,
    #[serde(flatten)]
    data: Data,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Data {
    Memory(memory::Memory),
    Skills(skills::Catalog),
    Search(skills::Search),
    Review(skills::Review),
    Mcp(servers::Servers),
}

#[derive(Deserialize, PartialEq)]
struct Pages {
    page: usize,
    more: bool,
    total: usize,
}

struct Confirm {
    message: String,
    label: &'static str,
    action: &'static str,
    params: Value,
}

struct Manage {
    owner: WeakEntity<AppState>,
    pane_id: usize,
    tab: Tab,
    reply: Option<Reply>,
    error: Option<String>,
    confirm: Option<Confirm>,
    request: Option<Task<()>>,
    monitor: Option<Task<()>>,
    scroll: ScrollHandle,
    lesson: Entity<InputState>,
    query: Entity<InputState>,
    _enter: gpui::Subscription,
    search: Option<String>,
    server: Option<servers::Form>,
}

fn field(
    placeholder: &'static str,
    max: usize,
    window: &mut Window,
    cx: &mut Context<Manage>,
) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .max_bytes(max)
    })
}

pub(crate) fn panel(
    owner: WeakEntity<AppState>,
    pane_id: usize,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    cx.new(|cx| {
        let query = field(
            "Search the registry or enter @scope/name@version",
            256,
            window,
            cx,
        );
        let enter = cx.subscribe(&query, |this: &mut Manage, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. })
                && this.tab == Tab::Skills
                && this.request.is_none()
                && this.confirm.is_none()
            {
                this.discover(cx);
            }
        });
        let mut this = Manage {
            owner,
            pane_id,
            tab: Tab::Memory,
            reply: None,
            error: None,
            confirm: None,
            request: None,
            monitor: None,
            scroll: ScrollHandle::new(),
            lesson: field("Search or remember a lesson…", 4096, window, cx),
            query,
            _enter: enter,
            search: None,
            server: None,
        };
        this.refresh(cx);
        this
    })
    .into()
}

async fn receive(rx: crate::agent_bridge::QueryReply) -> Result<Reply, String> {
    let mut raw = rx
        .recv()
        .await
        .map_err(|_| "The chat disconnected. Refresh to reconnect.")??;
    if let Value::String(message) = raw["fault"].take() {
        return Err(message);
    }
    serde_json::from_value(raw)
        .map_err(|_| "Unexpected worker response. Update the bundled agent.".into())
}

impl Manage {
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.search = None;
        self.send(self.tab.action(), json!({}), cx);
    }

    fn send(&mut self, action: &'static str, params: Value, cx: &mut Context<Self>) {
        self.query_worker(action, params, false, cx);
    }

    fn query_worker(
        &mut self,
        action: &'static str,
        mut params: Value,
        poll: bool,
        cx: &mut Context<Self>,
    ) {
        self.monitor = None;
        if !poll {
            self.error = None;
            if let Some(reply) = &mut self.reply {
                reply.note = None;
                params["context"] = Value::String(reply.context.clone());
            }
        }
        let command = json!({"type":"shob_manage", "action":action, "params":params});
        let response = self
            .owner
            .upgrade()
            .ok_or_else(|| "This pane has closed.".to_owned())
            .and_then(|owner| owner.read(cx).agent_query(self.pane_id, command));
        let rx = match response {
            Ok(rx) => rx,
            Err(error) => {
                self.error = Some(error);
                cx.notify();
                return;
            }
        };
        let task = cx.spawn(async move |this, cx| {
            let response = cx.background_executor().spawn(async move {
                smol::future::race(receive(rx), async {
                    smol::Timer::after(Duration::from_secs(60)).await;
                    Err("No response yet. The operation may still finish. Refresh before retrying.".into())
                }).await
            }).await;
            let _ = this.update(cx, |this, cx| {
                if !poll { this.request = None; }
                match response {
                    Ok(mut reply) => {
                        if action == "mcpAdd" { this.server = None; }
                        if poll && let Some(old) = &mut this.reply {
                            if old.context == reply.context && matches!((&old.data, &reply.data), (Data::Mcp(a), Data::Mcp(b)) if a == b) {
                                this.schedule_monitor(cx);
                                return;
                            }
                            reply.note = old.note.take();
                        }
                        this.reply = Some(reply);
                        this.schedule_monitor(cx);
                    }
                    Err(error) => this.error = Some(error),
                }
                if !poll { this.scroll.set_offset(Default::default()); }
                cx.notify();
            });
        });
        if poll {
            self.monitor = Some(task);
        } else {
            self.request = Some(task);
            cx.notify();
        }
    }

    fn schedule_monitor(&mut self, cx: &mut Context<Self>) {
        if self.tab != Tab::Mcp || self.server.is_some() || self.confirm.is_some() {
            return;
        }
        let Some(Data::Mcp(servers)) = self.reply.as_ref().map(|reply| &reply.data) else {
            return;
        };
        let page = servers.pages.page.to_string();
        self.monitor = Some(cx.spawn(async move |this, cx| {
            smol::Timer::after(Duration::from_secs(6)).await;
            let _ = this.update(cx, |this, cx| {
                this.query_worker("mcp", json!({"page":page}), true, cx)
            });
        }));
    }

    fn review(
        &mut self,
        message: String,
        label: &'static str,
        action: &'static str,
        params: Value,
        cx: &mut Context<Self>,
    ) {
        self.monitor = None;
        self.error = None;
        self.confirm = Some(Confirm {
            message,
            label,
            action,
            params,
        });
        cx.notify();
    }

    fn pagination(&self, pages: &Pages, action: &'static str, cx: &Context<Self>) -> Div {
        let page = pages.page;
        let button = |label: &'static str, index: usize| {
            Button::new(label)
                .small()
                .label(label)
                .disabled(self.request.is_some())
                .on_click(cx.listener(move |this, _, _, cx| {
                    let mut p = json!({"page":index.to_string()});
                    if let Some(query) = &this.search
                        && action == "skillSearch"
                    {
                        p["value"] = json!(query);
                    }
                    this.send(action, p, cx);
                }))
        };
        row()
            .when(page > 1, |row| row.child(button("Previous", page - 1)))
            .when(page > 1 || pages.more, |row| {
                row.child(format!("Page {page}"))
            })
            .when(pages.more, |row| row.child(button("Next", page + 1)))
    }

    fn confirmation(&self, confirm: &Confirm, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let destructive = matches!(confirm.action, "memoryClear" | "skillRemove" | "mcpRemove");
        card(t)
            .child(heading("Review change", t))
            .child(confirm.message.clone())
            .child(
                row()
                    .child(
                        Button::new("manage-cancel")
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm = None;
                                this.schedule_monitor(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("manage-accept")
                            .small()
                            .label(confirm.label)
                            .when(destructive, |button| button.danger())
                            .when(!destructive, |button| button.primary())
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(confirm) = this.confirm.take() {
                                    this.send(confirm.action, confirm.params, cx);
                                }
                            })),
                    ),
            )
    }
}

fn heading(text: impl Into<SharedString>, t: ThemeTokens) -> Div {
    div()
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.text_primary)
        .child(text.into())
}

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(px(6.))
}
fn column() -> Div {
    div().w_full().min_w_0().flex().flex_col().gap(px(10.))
}
fn card(t: ThemeTokens) -> Div {
    column()
        .p(px(12.))
        .gap(px(7.))
        .rounded(px(9.))
        .bg(t.card_bg)
        .border_1()
        .border_color(t.card_border)
}

fn button(id: impl Into<ElementId>, label: &'static str) -> Button {
    Button::new(id).small().label(label)
}

impl Render for Manage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *active_tokens(cx);
        let busy = self.request.is_some();
        let mut nav = row().flex_none();
        for (tab, label) in [
            (Tab::Memory, "Memory"),
            (Tab::Skills, "Skills"),
            (Tab::Mcp, "MCP servers"),
        ] {
            nav = nav.child(
                button(tab.action(), label)
                    .selected(tab == self.tab)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.tab != tab {
                            this.tab = tab;
                            this.reply = None;
                            this.server = None;
                            this.confirm = None;
                            this.refresh(cx);
                        }
                    })),
            );
        }
        let mut body = column().pr(px(8.));
        if let Some(confirm) = &self.confirm {
            body = body.child(self.confirmation(confirm, t, cx));
        } else if let Some(form) = &self.server {
            body = body.child(self.server_form(form, t, cx));
        } else if let Some(reply) = &self.reply {
            let page = match &reply.data {
                Data::Memory(memory) => self.memory(memory, t, cx),
                Data::Skills(skills) => self.skills(skills, t, cx),
                Data::Search(results) => self.results(results, t, cx),
                Data::Review(skill) => self.skill_review(skill, t, cx),
                Data::Mcp(servers) => self.servers(servers, t, cx),
            };
            body = body.child(page);
        }
        let note = self.reply.as_ref().and_then(|reply| reply.note.as_ref());
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .text_size(px(12.))
            .text_color(t.text_secondary)
            .child(
                nav.child(div().flex_1()).child(
                    button("manage-refresh", if busy { "Working…" } else { "Refresh" })
                        .ghost()
                        .disabled(busy || self.confirm.is_some() || self.server.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                ),
            )
            .when_some(self.error.as_ref(), |panel, error| {
                panel.child(div().text_color(t.block_failure).child(error.clone()))
            })
            .when_some(
                note.filter(|_| self.error.is_none() && self.confirm.is_none()),
                |panel, note| panel.child(div().text_color(t.block_success).child(note.clone())),
            )
            .child(
                div()
                    .id("manage-contents")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .vertical_scrollbar(&self.scroll)
                    .child(body),
            )
    }
}
