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

mod desktop;
mod goals;
mod history;
pub(crate) use history::travel_branch;
mod memory;
mod plugins;
mod security;
mod servers;
mod settings;
mod sharing;
mod skills;
mod usage;
mod voice;

pub(crate) use voice::voice_recording;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Tab {
    Sharing(sharing::Intent),
    Advisor,
    Settings,
    Plugins,
    History,
    Usage,
    Voice,
    Goals,
    Security,
    Desktop,
    Memory,
    Skills,
    Mcp,
}

impl Tab {
    pub(crate) fn command(command: &str) -> Option<Self> {
        Some(match command {
            "/manage" | "/memory" => Self::Memory,
            "/runtime-settings" => Self::Settings,
            "/advisor configure" => Self::Advisor,
            "/plugins" | "/plugin" | "/marketplace" => Self::Plugins,
            "/mcp" => Self::Mcp,
            "/history" | "/rewind" | "/checkpoint" | "/checkpoints" => Self::History,
            "/usage" => Self::Usage,
            "/live" | "/dictation" => Self::Voice,
            "/goal" | "/goals" => Self::Goals,
            "/security" => Self::Security,
            "/desktop" | "/computer" => Self::Desktop,
            _ => Self::Sharing(sharing::Intent::command(command)?),
        })
    }

    fn action(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Skills => "skills",
            Self::Mcp => "mcp",
            Self::Settings | Self::Advisor => "settings",
            Self::Plugins => "plugins",
            Self::History => "history",
            Self::Usage => "usage",
            Self::Voice => "voice",
            Self::Goals => "goals",
            Self::Security => "security",
            Self::Desktop => "desktop",
            Self::Sharing(_) => "sharing",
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
    Settings(settings::Panel),
    Plugins(plugins::Panel),
    History(history::Panel),
    Usage(usage::Panel),
    Voice(voice::Panel),
    Goals(goals::Panel),
    Security(security::Panel),
    Desktop(desktop::Panel),
    Sharing(sharing::Panel),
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
    settings: settings::Fields,
    plugins: plugins::Fields,
    history: history::Fields,
    usage: usage::Fields,
    voice: voice::Fields,
    goals: goals::Fields,
    desktop: desktop::Fields,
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
    selected_panel(owner, pane_id, Tab::Memory, window, cx)
}

pub(crate) fn selected_panel(
    owner: WeakEntity<AppState>,
    pane_id: usize,
    tab: Tab,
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
        let handle = cx.weak_entity();
        window.defer(cx, move |_, cx| {
            let _ = handle.update(cx, |this, cx| this.refresh(cx));
        });
        let settings = settings::Fields::new(window, cx);
        let tab = if tab == Tab::Advisor {
            settings
                .query
                .update(cx, |field, cx| field.set_value("advisor.", window, cx));
            Tab::Settings
        } else {
            tab
        };
        Manage {
            owner,
            pane_id,
            tab,
            settings,
            plugins: plugins::Fields::new(window, cx),
            history: history::Fields::new(window, cx),
            usage: usage::Fields::new(window, cx),
            voice: voice::Fields::new(window, cx),
            goals: goals::Fields::new(window, cx),
            desktop: desktop::Fields::new(window, cx),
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
        }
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
        if self.tab == Tab::Settings {
            self.refresh_settings(cx);
            return;
        }
        self.search = None;
        self.send(self.tab.action(), json!({}), cx);
    }

    fn send(&mut self, action: &'static str, params: Value, cx: &mut Context<Self>) {
        if action == "connectAgent" {
            self.connect_agent(params, cx);
            return;
        }
        if matches!(action, "historyFork" | "historyRewind") {
            self.open_history_branch(action, params, cx);
            return;
        }
        if matches!(action, "voiceLive" | "voiceDictate") && !self.claim_voice(cx) {
            return;
        }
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
            if action == "voice" {
                params = self.voice_params();
            }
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
            .and_then(|owner| {
                let app = owner.read(cx);
                let (binding, ready) = app.management_binding(self.pane_id)?;
                if !ready {
                    return Err("Refresh to connect the bundled agent in this chat.".into());
                }
                let rx = app.agent_query(self.pane_id, command)?;
                Ok((rx, (action == "sharingAccept").then_some(binding)))
            });
        let (rx, sharing_binding) = match response {
            Ok(rx) => rx,
            Err(error) => {
                if self.tab == Tab::Voice {
                    self.leave_voice(cx);
                }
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
                        if let Data::Mcp(servers) = &mut reply.data
                            && let Some(url) = servers.take_browser_url()
                        {
                            cx.open_url(&url);
                        }
                        if matches!(action, "mcpAdd" | "mcpEdit") { this.server = None; }
                        if poll && let Some(old) = &mut this.reply {
                            if old.context == reply.context && match (&old.data, &reply.data) {
                                (Data::Mcp(a), Data::Mcp(b)) => a == b,
                                (Data::Goals(a), Data::Goals(b)) => a == b,
                                (Data::Sharing(a), Data::Sharing(b)) => a == b,
                                (Data::Security(a), Data::Security(b)) => a == b,
                                _ => false,
                            } {
                                this.schedule_monitor(cx);
                                return;
                            }
                            reply.note = old.note.take();
                        }
                        this.reply = Some(reply);
                        if !poll && matches!(this.tab, Tab::Sharing(_)) {
                            this.sharing_received(sharing_binding, cx);
                        }
                        if this.request.is_none() {
                            this.schedule_monitor(cx);
                        }
                    }
                    Err(error) => {
                        if this.tab == Tab::Voice { this.leave_voice(cx); }
                        this.error = Some(error);
                    }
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
        if self.server.is_some() || self.confirm.is_some() {
            return;
        }
        if self.tab == Tab::Voice {
            self.monitor_voice(cx);
            return;
        }
        let (action, params) = match self.reply.as_ref().map(|reply| &reply.data) {
            Some(Data::Mcp(servers)) => ("mcp", servers.monitor_params()),
            Some(Data::Goals(goals)) if goals.monitor => ("goals", json!({})),
            Some(Data::Sharing(panel)) if panel.monitor() => ("sharing", json!({})),
            Some(Data::Security(panel)) if panel.monitor() => ("security", json!({})),
            _ => return,
        };
        self.monitor = Some(cx.spawn(async move |this, cx| {
            smol::Timer::after(Duration::from_secs(if action == "sharing" { 2 } else { 6 })).await;
            let _ = this.update(cx, |this, cx| this.query_worker(action, params, true, cx));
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
        let destructive = matches!(
            confirm.action,
            "memoryClear"
                | "skillRemove"
                | "mcpRemove"
                | "pluginsRemove"
                | "pluginsSourceRemove"
                | "goalsDrop"
                | "securityCancel"
                | "historyForget"
        );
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
            (Tab::Settings, "Settings"),
            (Tab::Plugins, "Plugins"),
            (Tab::History, "History"),
            (Tab::Usage, "Usage"),
            (Tab::Goals, "Goals"),
            (Tab::Security, "Security"),
            (Tab::Voice, "Voice"),
            (Tab::Desktop, "Desktop"),
            (Tab::Sharing(sharing::Intent::Open), "Sharing"),
        ] {
            nav = nav.child(
                button(tab.action(), label)
                    .debug_selector(move || format!("manage-tab-{}", tab.action()))
                    .selected(tab == self.tab)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.tab != tab {
                            if this.tab == Tab::Voice {
                                this.leave_voice(cx);
                            }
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
                Data::Settings(data) => self.render_settings(data, cx),
                Data::Plugins(data) => self.render_plugins(data, cx),
                Data::History(data) => self.render_history(data, cx),
                Data::Usage(data) => self.render_usage(data, cx),
                Data::Voice(data) => self.render_voice(data, cx),
                Data::Goals(data) => self.render_goals(data, cx),
                Data::Security(data) => self.render_security(data, cx),
                Data::Desktop(data) => self.render_desktop(data, cx),
                Data::Sharing(data) => self.render_sharing(data, t, cx),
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
                        .debug_selector(|| "manage-refresh".to_owned())
                        .ghost()
                        .disabled(busy || self.confirm.is_some() || self.server.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.connect_and_refresh(cx))),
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
