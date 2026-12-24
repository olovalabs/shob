use super::*;
use crate::agent_bridge::{ContextUpdate, SessionContextUsage, SessionStats};
use gpui_component::Selectable as _;
use serde::Serialize;
use std::io::{self, BufWriter, Write};

mod analytics;
mod html;
mod inspector;

pub(super) fn compact(pane: &TerminalPane, cwd: &Path, instructions: &str) -> Result<(), String> {
    let chat = &pane.chat;
    if chat
        .selected_model
        .as_ref()
        .is_some_and(agent_auth::AgentModel::is_acp)
    {
        return Err("Context compaction is only available in native chat.".into());
    }
    if chat.running
        || !chat.follow_ups.is_empty()
        || chat.native_follow_up.is_some()
        || chat.auth_refresh_pending
        || chat
            .bridge
            .as_ref()
            .is_some_and(ModelBridge::model_switch_in_progress)
    {
        return Err("Wait for the current turn and queued prompts to finish.".into());
    }
    if !chat.bridge_needs_context
        && chat.bridge_model == chat.selected_model
        && chat.cwd.as_deref() == Some(cwd)
        && let Some(bridge) = &chat.bridge
    {
        return bridge.compact_context(instructions);
    }
    Err("Open an active native chat before compacting context.".into())
}

const PAGE_SIZE: usize = 64;
const MAX_PREVIEW_BYTES: usize = 12 * 1024;
const MAX_EXPANDED: usize = 8;
const MAX_EXPORT_MESSAGES: usize = 100_000;
const MISSING: &str = "—";
pub(crate) const CONTEXT_ICON: &str = "icons/context.svg";

#[derive(Clone, Default)]
pub(crate) struct ContextUsage {
    pub total: Option<crate::agent_protocol::AgentUsage>,
    latest: Option<crate::agent_protocol::AgentUsage>,
    snapshot: Option<ContextUpdate>,
    session_context: Option<SessionContextUsage>,
    latest_at: Option<u64>,
    spending: analytics::Spending,
}

impl ContextUsage {
    pub fn record(&mut self, usage: &crate::agent_protocol::AgentUsage, at: Option<u64>) {
        self.session_context = None;
        self.spending.record(usage);
        if usage.token_count() > 0 {
            self.latest = Some(usage.clone());
            self.latest_at = usage
                .response
                .as_ref()
                .and_then(|response| response.created_at)
                .or(at);
        }
        self.total = Some(self.including_response(usage));
    }

    pub(super) fn including_response(
        &self,
        usage: &crate::agent_protocol::AgentUsage,
    ) -> crate::agent_protocol::AgentUsage {
        let first = self.total.is_none();
        let mut total = self.total.clone().unwrap_or_default();
        total.input = total.input.saturating_add(usage.input);
        total.output = total.output.saturating_add(usage.output);
        total.cache_read = total.cache_read.saturating_add(usage.cache_read);
        total.cache_write = total.cache_write.saturating_add(usage.cache_write);
        total.reasoning = if first {
            usage.reasoning
        } else {
            total
                .reasoning
                .zip(usage.reasoning)
                .map(|(a, b)| a.saturating_add(b))
        };
        total.cost = if first {
            usage.cost
        } else {
            total.cost.zip(usage.cost).map(|(a, b)| a + b)
        };
        total
    }

    pub fn record_session_stats(&mut self, stats: &SessionStats, at: Option<u64>) {
        self.snapshot = None;
        self.session_context.clone_from(&stats.context);
        if self.session_context.is_some() {
            self.latest_at = at;
        }
        let usage = &stats.usage;
        if usage.token_count() == 0 && usage.cost.is_none() {
            return;
        }
        let existed = self.total.is_some();
        let total = self.total.get_or_insert_with(Default::default);
        if stats.baseline {
            // Reopening Pi and replaying Shob's transcript can report the same usage.
            total.input = total.input.max(usage.input);
            total.output = total.output.max(usage.output);
            total.cache_read = total.cache_read.max(usage.cache_read);
            total.cache_write = total.cache_write.max(usage.cache_write);
        } else {
            total.input = total.input.saturating_add(usage.input);
            total.output = total.output.saturating_add(usage.output);
            total.cache_read = total.cache_read.saturating_add(usage.cache_read);
            total.cache_write = total.cache_write.saturating_add(usage.cache_write);
        }
        // A Pi total doesn't establish pricing for responses that did not report it.
        if let Some(cost) = usage.cost {
            total.cost = if existed {
                total.cost.map(|previous| {
                    if stats.baseline {
                        previous.max(cost)
                    } else {
                        previous + cost
                    }
                })
            } else {
                Some(cost)
            };
        }
    }

    pub fn record_snapshot(&mut self, update: &ContextUpdate, at: Option<u64>) {
        self.session_context = None;
        self.snapshot = Some(update.clone());
        self.latest_at = at;
    }

    pub(super) fn has_usage(&self) -> bool {
        self.tokens().is_some_and(|tokens| tokens > 0)
    }

    pub(crate) fn tokens(&self) -> Option<u64> {
        if let Some(context) = &self.session_context {
            return context.tokens;
        }
        if let Some(update) = &self.snapshot {
            return Some(update.used);
        }
        self.latest.as_ref()?.token_count().try_into().ok()
    }

    pub(crate) fn limit(&self) -> Option<u64> {
        if let Some(context) = &self.session_context {
            return Some(context.limit);
        }
        if let Some(update) = &self.snapshot {
            return Some(update.size).filter(|size| *size > 0);
        }
        self.latest
            .as_ref()?
            .response
            .as_ref()?
            .context_limit
            .filter(|n| *n > 0)
    }

    pub(crate) fn usage_percent(&self) -> Option<u64> {
        Some((self.tokens()? as f64 * 100.0 / self.limit()? as f64).round() as u64)
    }

    fn percentage_label(&self) -> String {
        self.usage_percent()
            .map(|used| format!("{}%", number(Some(used))))
            .unwrap_or_else(|| MISSING.into())
    }

    pub(crate) fn cost_label(&self) -> String {
        if let Some(update) = &self.snapshot {
            return update.cost.as_ref().map_or_else(
                || MISSING.into(),
                |cost| {
                    if cost.currency == "USD" {
                        format!("${:.2}", cost.amount)
                    } else {
                        format!("{:.2} {}", cost.amount, cost.currency)
                    }
                },
            );
        }
        self.total
            .as_ref()
            .and_then(|usage| usage.cost)
            .map(|cost| format!("${cost:.2}"))
            .unwrap_or_else(|| MISSING.into())
    }

    fn badge_label(&self) -> Option<String> {
        Some(format!(
            "{} / {} · {}",
            number(Some(self.tokens()?)),
            number(self.limit()),
            self.percentage_label()
        ))
    }
}

struct ContextTooltip {
    host: gpui::WeakEntity<AppState>,
    pane_id: usize,
}

impl Render for ContextTooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let host = self.host.upgrade();
        let usage = host
            .as_ref()
            .and_then(|host| host.read(cx).pane_ref(self.pane_id))
            .map(|pane| &pane.chat.context_usage);
        let empty = ContextUsage::default();
        let usage = usage.unwrap_or(&empty);
        let muted = cx.theme().muted_foreground;
        let rows = [
            ("Tokens", number(usage.tokens())),
            ("Context limit", number(usage.limit())),
            ("Usage", usage.percentage_label()),
            ("Total cost", usage.cost_label()),
        ];
        div()
            .flex()
            .flex_col()
            .py(px(4.))
            .gap(px(2.))
            .text_size(px(12.))
            .children(rows.map(|(label, value)| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(14.))
                    .child(div().text_color(muted).child(label))
                    .child(div().font_weight(gpui::FontWeight::MEDIUM).child(value))
            }))
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct MessageCounts {
    all: usize,
    user: usize,
    assistant: usize,
}

impl MessageCounts {
    pub(super) fn update(&mut self, messages: &[Arc<ChatMessage>]) {
        if self.all > messages.len() {
            *self = Self::default();
        }
        for message in &messages[self.all..] {
            self.user += usize::from(message.role == ChatRole::User);
            self.assistant += usize::from(message.role == ChatRole::Assistant);
        }
        self.all = messages.len();
    }
}

// Inspector navigation is disposable; the open/selected tab and transcript are saved.
#[derive(Default)]
pub(super) struct ContextView {
    tools: bool,
    page: usize,
    expanded: std::collections::BTreeMap<usize, Option<SharedString>>,
    preview_pending: bool,
    exporting: bool,
    stream: analytics::Stream,
    inspector: inspector::Inspector,
}

pub(super) fn number<T: ToString>(n: Option<T>) -> String {
    let Some(n) = n else { return MISSING.into() };
    let digits = n.to_string();
    let (sign, digits) = digits
        .strip_prefix('-')
        .map_or(("", digits.as_str()), |rest| ("-", rest));
    let mut result = sign.to_owned();
    for (i, ch) in digits.chars().enumerate() {
        if i != 0 && (digits.len() - i).is_multiple_of(3) {
            result.push(',');
        }
        result.push(ch);
    }
    result
}

fn timestamp(ms: Option<u64>) -> String {
    ms.and_then(|ms| chrono::DateTime::from_timestamp_millis(ms.try_into().ok()?))
        .map(|when| when.format("%b %-d, %Y, %-I:%M %p UTC").to_string())
        .unwrap_or_else(|| MISSING.into())
}

fn role_name(role: ChatRole) -> &'static str {
    match role {
        ChatRole::User => "user",
        ChatRole::Assistant => "assistant",
        ChatRole::Thinking => "thinking",
        ChatRole::Status => "status",
        ChatRole::Tool => "tool",
        ChatRole::Error => "error",
        ChatRole::Plan => "plan",
    }
}

#[derive(Serialize)]
struct RawTool<'a> {
    id: Option<&'a str>,
    name: &'a str,
    input: &'a str,
    output: &'a str,
    state: ToolState,
    web_sources: &'a [String],
}

#[derive(Serialize)]
struct RawMessage<'a> {
    index: usize,
    role: &'static str,
    created_at: Option<u64>,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool: Option<RawTool<'a>>,
}

fn raw_message(index: usize, message: &ChatMessage) -> RawMessage<'_> {
    RawMessage {
        index: index + 1,
        role: message
            .notice
            .map_or_else(|| role_name(message.role), runtime_ui::Notice::label),
        created_at: message.source_timestamp,
        text: &message.text,
        tool: message.tool.as_ref().map(|tool| RawTool {
            id: tool.id.as_deref(),
            name: &tool.name,
            input: tool.display.input.as_ref(),
            output: match tool.workers.as_slice() {
                [worker] if tool.name == crate::agent_protocol::subagent_tool::NAME => {
                    worker.result.as_deref().unwrap_or(&tool.output)
                }
                _ => &tool.output,
            },
            state: tool.state,
            web_sources: &tool.web_sources,
        }),
    }
}

fn raw_preview(index: usize, message: &ChatMessage) -> String {
    let mut buffer = vec![0; MAX_PREVIEW_BYTES];
    let mut writer = io::Cursor::new(buffer.as_mut_slice());
    let truncated =
        serde_json::to_writer_pretty(&mut writer, &raw_message(index, message)).is_err();
    let size = writer.position() as usize;
    let mut text = String::from_utf8_lossy(&buffer[..size]).into_owned();
    if truncated {
        text.push_str("\n… Preview truncated. Export session for the full record.");
    }
    text
}

#[derive(Serialize)]
struct ExportInfo<'a> {
    id: &'a str,
    title: &'a str,
    created_at: Option<u64>,
    latest_response: Option<&'a crate::agent_protocol::AgentUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_snapshot: Option<&'a ContextUpdate>,
    last_activity: Option<u64>,
    totals: Option<&'a crate::agent_protocol::AgentUsage>,
}

#[derive(Clone, Copy)]
enum ExportFormat {
    Json,
    Html,
}

fn write_export(
    path: &Path,
    format: ExportFormat,
    info: ExportInfo<'_>,
    messages: &[Arc<ChatMessage>],
) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    let mut writer = BufWriter::new(temporary.as_file_mut());
    match format {
        ExportFormat::Html => html::write_report(&mut writer, &info, messages)?,
        ExportFormat::Json => write_json(&mut writer, &info, messages)?,
    }
    writer.flush()?;
    drop(writer);
    temporary.persist(path)?;
    Ok(())
}

fn write_json(
    mut writer: impl Write,
    info: &ExportInfo<'_>,
    messages: &[Arc<ChatMessage>],
) -> io::Result<()> {
    writer.write_all(b"{\n  \"session\": ")?;
    serde_json::to_writer_pretty(&mut writer, info)?;
    writer.write_all(b",\n  \"messages\": [")?;
    for (index, message) in messages.iter().enumerate() {
        writer.write_all(if index == 0 { b"\n    " } else { b",\n    " })?;
        serde_json::to_writer(&mut writer, &raw_message(index, message))?;
    }
    writer.write_all(b"\n  ]\n}\n")
}

impl AppState {
    pub(super) fn show_context_tab(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::workspace_state::ToolPanelTab;

        let mut tabs = self.ordered_tool_panel_tabs(pane_id);
        if !tabs.contains(&ToolPanelTab::Context) {
            tabs.push(ToolPanelTab::Context);
        }
        let position = tabs.iter().position(|tab| *tab == ToolPanelTab::Context);
        if let Some(pane) = self.pane_mut(pane_id).filter(|pane| pane.chat.active) {
            pane.tool_panel_order = tabs;
            pane.context_tab_open = true;
            pane.context_tab_selected = true;
            pane.subagents_tab_selected = false;
            AppState::set_plan_tab_selected(pane, false, cx);
            pane.tool_panel_hidden = false;
            pane.tool_panel_chooser = None;
            if let Some(position) = position {
                pane.tool_panel_scroll
                    .get_or_insert_with(gpui::ScrollHandle::new)
                    .scroll_to_item(position);
            }
            self.focus_pane(pane_id, window, cx);
            self.schedule_workspace_save(cx);
            cx.notify();
        }
    }

    pub(super) fn close_context_tab(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fallback_to_subagents = self.pane_ref(pane_id).is_some_and(|pane| {
            pane.context_tab_selected
                && pane.subagents_tab_open
                && self.selected_tool_panel(pane).is_none()
        });
        let fallback_to_plan = self.pane_ref(pane_id).is_some_and(|pane| {
            pane.context_tab_selected
                && !pane.subagents_tab_open
                && pane.chat.plan_tab.is_some()
                && self.selected_tool_panel(pane).is_none()
        });
        if let Some(pane) = self.pane_mut(pane_id) {
            pane.tool_panel_order
                .retain(|tab| *tab != crate::workspace_state::ToolPanelTab::Context);
            pane.context_tab_open = false;
            pane.context_tab_selected = false;
            pane.chat.context_view.tools = false;
            pane.chat.context_view.expanded.clear();
            pane.chat.context_view.inspector = Default::default();
            if fallback_to_subagents {
                self.show_subagents_tab(pane_id, window, cx);
            } else if fallback_to_plan {
                self.select_plan_tab(pane_id, window, cx);
            }
            self.schedule_workspace_save(cx);
            cx.notify();
        }
    }

    pub(super) fn context_ring(pane: &TerminalPane, color: Hsla) -> impl IntoElement {
        let used = pane
            .chat
            .context_usage
            .usage_percent()
            .unwrap_or(0)
            .min(100);
        div()
            .size(px(16.))
            .flex_none()
            .relative()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .border(px(2.0))
                    .border_color(if used == 100 {
                        color
                    } else {
                        color.opacity(0.45)
                    }),
            )
            .when((1..100).contains(&used), |ring| {
                ring.child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            let radius = px(7.0);
                            let center = bounds.center();
                            let angle = (used as f32 / 100.0) * std::f32::consts::TAU;
                            let mut path = gpui::PathBuilder::stroke(px(2.0));
                            path.move_to(gpui::point(center.x, center.y - radius));
                            path.arc_to(
                                gpui::point(radius, radius),
                                px(0.),
                                used > 50,
                                true,
                                gpui::point(
                                    center.x + radius * angle.sin(),
                                    center.y - radius * angle.cos(),
                                ),
                            );
                            if let Ok(path) = path.build() {
                                window.paint_path(path, color);
                            }
                        },
                    )
                    .size_full(),
                )
            })
    }

    pub(super) fn context_button(
        &self,
        pane_id: usize,
        tokens: ThemeTokens,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let pane = self.pane_ref(pane_id);
        let label = pane.and_then(|pane| pane.chat.context_usage.badge_label());
        let host = cx.weak_entity();
        div()
            .id(("agent-context-toggle", pane_id))
            .debug_selector(|| "agent-context-toggle".into())
            .role(gpui::Role::Button)
            .aria_label("View context usage")
            .h(px(32.0))
            .min_w(px(32.0))
            .px(px(8.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(|style| style.bg(tokens.pane_header_btn_hover))
            .children(pane.map(|pane| Self::context_ring(pane, tokens.text_secondary)))
            .when_some(label, |button, label| {
                button.child(
                    div()
                        .id(("agent-context-usage", pane_id))
                        .debug_selector(|| "agent-context-usage".into())
                        .whitespace_nowrap()
                        .text_size(px(11.0))
                        .text_color(tokens.text_secondary)
                        .child(label),
                )
            })
            .tooltip(move |window, cx| {
                let detail = cx.new(|cx: &mut Context<ContextTooltip>| {
                    if let Some(app) = host.upgrade() {
                        cx.observe(&app, |_, _, cx| cx.notify()).detach();
                    }
                    ContextTooltip {
                        host: host.clone(),
                        pane_id,
                    }
                });
                gpui_component::tooltip::Tooltip::element(move |_, _| detail.clone())
                    .build(window, cx)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    if let Some(pane) = this.pane_mut(pane_id) {
                        pane.chat.context_view.tools = false;
                    }
                    this.show_context_tab(pane_id, window, cx);
                }),
            )
    }

    fn toggle_context_message(&mut self, pane_id: usize, index: usize, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        let view = &mut pane.chat.context_view;
        if view.expanded.remove(&index).is_some() {
            cx.notify();
            return;
        }
        if view.preview_pending {
            return;
        }
        let Some(message) = pane.chat.messages.get(index).cloned() else {
            return;
        };
        if view.expanded.len() == MAX_EXPANDED {
            view.expanded.pop_first();
        }
        view.expanded.insert(index, None);
        view.preview_pending = true;
        let generation = pane.generation.clone();
        cx.notify();
        cx.spawn(async move |state, cx| {
            let preview = cx
                .background_executor()
                .spawn(async move { raw_preview(index, &message) })
                .await;
            let _ = state.update(cx, |this, cx| {
                if let Some(pane) = this
                    .pane_mut(pane_id)
                    .filter(|pane| pane.generation == generation)
                {
                    let view = &mut pane.chat.context_view;
                    view.preview_pending = false;
                    if let Some(entry) = view.expanded.get_mut(&index) {
                        *entry = Some(preview.into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn export_context(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        if pane.chat.context_view.exporting {
            return;
        }
        if pane.chat.messages.len() > MAX_EXPORT_MESSAGES {
            window.push_notification(
                Notification::new()
                    .message("This session is too large to export.")
                    .with_type(NotificationType::Error),
                cx,
            );
            return;
        }
        pane.chat.context_view.exporting = true;
        let generation = pane.generation.clone();
        let choice = window.prompt(
            gpui::PromptLevel::Info,
            "Export conversation",
            Some("Choose JSON for raw records or HTML for an offline report. Both include reasoning and tool output, which may contain sensitive information."),
            &[
                gpui::PromptButton::Cancel("Cancel".into()),
                gpui::PromptButton::Ok("JSON".into()),
                gpui::PromptButton::Ok("HTML".into()),
            ],
            cx,
        );
        cx.notify();
        cx.spawn_in(window, async move |state, cx| {
            let selected = match choice.await {
                Ok(1) => Some((ExportFormat::Json, "JSON", "json")),
                Ok(2) => Some((ExportFormat::Html, "HTML", "html")),
                _ => None,
            };
            let destination = if let Some((format, name, extension)) = selected {
                rfd::AsyncFileDialog::new()
                    .set_file_name(format!("shob-session.{extension}"))
                    .add_filter(name, &[extension])
                    .save_file()
                    .await
                    .map(|path| (format, path))
            } else {
                None
            };
            let result = if let Some((format, path)) = destination {
                let snapshot = state
                    .update(cx, |this, _| {
                        let pane = this
                            .pane_ref(pane_id)
                            .filter(|pane| pane.generation == generation)?;
                        let &(project, session, _) = this.pane_index.get(&pane_id)?;
                        let session = &this.projects[project].sessions[session];
                        let chat = &pane.chat;
                        if chat.messages.len() > MAX_EXPORT_MESSAGES {
                            return None;
                        }
                        Some((
                            session.uid.clone(),
                            this.conversation_header_title(session),
                            chat.created_at,
                            chat.context_usage.clone(),
                            chat.messages.clone(),
                        ))
                    })
                    .ok()
                    .flatten();
                if let Some((id, title, created_at, usage, messages)) = snapshot {
                    Some(
                        cx.background_executor()
                            .spawn(async move {
                                write_export(
                                    path.path(),
                                    format,
                                    ExportInfo {
                                        id: &id,
                                        title: title.as_ref(),
                                        created_at,
                                        latest_response: usage.latest.as_ref(),
                                        context_snapshot: usage.snapshot.as_ref(),
                                        last_activity: usage.latest_at,
                                        totals: usage.total.as_ref(),
                                    },
                                    &messages,
                                )
                            })
                            .await,
                    )
                } else {
                    Some(Err(io::Error::other(
                        "The session is no longer available or is too large to export.",
                    )))
                }
            } else {
                None
            };
            let _ = cx.update(|window, cx| {
                let _ = state.update(cx, |this, cx| {
                    if let Some(pane) = this
                        .pane_mut(pane_id)
                        .filter(|pane| pane.generation == generation)
                    {
                        pane.chat.context_view.exporting = false;
                        cx.notify();
                    }
                    if let Some(Err(error)) = result {
                        window.push_notification(
                            Notification::new()
                                .message(format!("Could not export session: {error}"))
                                .with_type(NotificationType::Error),
                            cx,
                        );
                    }
                });
            });
        })
        .detach();
    }

    pub(super) fn render_context_surface(
        &self,
        pane: &TerminalPane,
        title: SharedString,
        wide: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane_id = pane.id;
        let tokens = self.tokens(cx);
        let chat = &pane.chat;
        let view = &chat.context_view;
        let mut tabs = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .p(px(8.))
            .border_b_1()
            .border_color(tokens.border_subtle);
        for (id, label, tools) in [
            ("context-overview", "Overview", false),
            ("context-tools", "Tools", true),
        ] {
            let selected = view.tools == tools;
            tabs = tabs.child(
                div().debug_selector(move || id.into()).child(
                    Button::new((id, pane_id))
                        .small()
                        .label(label)
                        .when(selected, |button| button.selected(true))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(pane) = this.pane_mut(pane_id) {
                                pane.chat.context_view.tools = tools;
                                cx.notify();
                            }
                        })),
                ),
            );
        }
        let surface = div()
            .id(("agent-context-surface", pane_id))
            .debug_selector(|| "agent-context-surface".into())
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(tokens.pane_bg)
            .child(tabs);
        if view.tools {
            return surface
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .p(px(12.))
                        .overflow_hidden()
                        .child(agent_tools::dock(pane_id, window, cx)),
                )
                .into_any_element();
        }
        let counts = chat.context_counts();
        let ctx = &chat.context_usage;
        let latest = ctx.latest.as_ref();
        let response = latest.and_then(|usage| usage.response.as_ref());
        let cli_model = chat.selected_model.as_ref().filter(|model| model.is_acp());
        let fields = [
            ("Session", title.to_string()),
            ("Turn status", chat.status.label().into()),
            (
                "Connection",
                if chat.bridge.is_some() {
                    "Session attached"
                } else {
                    "Disconnected"
                }
                .into(),
            ),
            (
                "Follow-up queue",
                if chat.follow_ups_paused {
                    format!("{} paused", chat.follow_ups.len())
                } else {
                    number(Some(chat.follow_ups.len()))
                },
            ),
            (
                "Recovery drafts",
                if chat.running {
                    MISSING.into()
                } else {
                    number(Some(
                        usize::from(chat.recovery_prompts.turn.is_some())
                            + usize::from(chat.recovery_prompts.follow_up.is_some()),
                    ))
                },
            ),
            ("Messages", number(Some(counts.all))),
            (
                "Provider",
                response
                    .map(|model| model.provider.as_str())
                    .or_else(|| cli_model.map(|model| model.provider.as_str()))
                    .map(|id| self.agent_catalog.provider_name(id))
                    .unwrap_or_else(|| MISSING.into()),
            ),
            (
                "Model",
                response
                    .map(|model| model.model_name.as_deref().unwrap_or(&model.model))
                    .or_else(|| {
                        cli_model
                            .map(|model| model_label(model, &self.agent_catalog.acp_model_names))
                    })
                    .unwrap_or(MISSING)
                    .into(),
            ),
            ("User Messages", number(Some(counts.user))),
            ("Assistant Messages", number(Some(counts.assistant))),
            ("Session Created", timestamp(chat.created_at)),
            ("Last Activity", timestamp(ctx.latest_at)),
        ];
        let stat = |(label, value): &(&str, String)| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .line_height(px(18.))
                .child(
                    div()
                        .text_color(tokens.text_muted)
                        .child((*label).to_owned()),
                )
                .child(
                    div()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(tokens.text_primary)
                        .child(value.clone()),
                )
        };
        let pages = counts.all.div_ceil(PAGE_SIZE).max(1);
        let page = view.page.min(pages - 1);
        let start = page * PAGE_SIZE;
        let end = (start + PAGE_SIZE).min(counts.all);
        let mono = cx.theme().mono_font_family.clone();
        let inspector = view.inspector.render(self, pane, tokens, cx);
        let page_button = |label, target| {
            div()
                .id(label)
                .cursor_pointer()
                .hover(|row| row.text_color(tokens.text_primary))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(pane) = this.pane_mut(pane_id) {
                        pane.chat.context_view.page = target;
                        pane.chat.context_view.expanded.clear();
                        cx.notify();
                    }
                }))
        };
        surface.child(div().id(("context-overview-scroll", pane_id))
            .flex_1().min_h_0().overflow_y_scrollbar()
            .child(div().px(px(24.)).pt(px(22.)).pb(px(40.)).flex().flex_col().gap(px(40.)).text_size(px(13.))
                .child(analytics::render(chat, tokens))
                .child(inspector)
                .child(div().flex().flex_col().gap(px(14.))
                    .children(fields.chunks(if wide { 2 } else { 1 }).map(|row| div().flex().gap(px(16.)).children(row.iter().map(stat)))))
                .child(div().flex().flex_col().gap(px(8.)).text_color(tokens.text_muted)
                    .child(div().flex().items_center().justify_between()
                        .child("Raw messages")
                        .child(div().id(("context-export", pane_id)).debug_selector(|| "context-export".into()).role(gpui::Role::Button).aria_label("Export session")
                            .flex().items_center().gap(px(5.)).cursor_pointer().hover(|row| row.text_color(tokens.text_primary))
                            .child(svg().path("icons/download.svg").size(px(13.)).text_color(tokens.text_muted))
                            .child(if view.exporting { "Exporting…" } else { "Export session" })
                            .on_click(cx.listener(move |this, _, window, cx| this.export_context(pane_id, window, cx)))))
                    .when(pages > 1, |this| this.child(div().flex().gap(px(12.)).items_center()
                        .when(page > 0, |row| row.child(page_button("Previous", page.saturating_sub(1))))
                        .child(format!("{}–{} of {}", number(Some(start + 1)), number(Some(end)), number(Some(counts.all))))
                        .when(page + 1 < pages, |row| row.child(page_button("Next", page + 1)))))
                    .when(start < end, |this| this.child(div().border_1().border_color(tokens.border_subtle).rounded(px(8.)).overflow_hidden()
                        .children(chat.messages[start..end].iter().enumerate().map(|(offset, message)| {
                            let index = start + offset;
                            let id = message.tool.as_ref().and_then(|tool| tool.id.clone()).unwrap_or_else(|| format!("#{}", index + 1));
                            div().when(offset > 0, |row| row.border_t_1().border_color(tokens.border_subtle))
                                .child(div().id(("context-message", index)).debug_selector(move || format!("context-message-{index}"))
                                    .h(px(30.)).px(px(12.)).flex().items_center().justify_between().gap(px(10.)).cursor_pointer()
                                    .hover(|row| row.bg(tokens.card_hover))
                                    .child(div().min_w_0().truncate().text_color(tokens.text_primary).child(format!("{} • {id}", role_name(message.role))))
                                    .child(div().flex_none().flex().items_center().gap(px(12.))
                                        .child(inspector::message_label(message))
                                        .when(wide, |row| row.child(timestamp(message.source_timestamp)))
                                        .child(svg().path("icons/chevron-grabber-vertical.svg").size(px(12.)).text_color(tokens.text_muted)))
                                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_context_message(pane_id, index, cx))))
                                .when_some(view.expanded.get(&index), |row, preview| {
                                    row.child(div().p(px(12.)).border_t_1().border_color(tokens.border_subtle).bg(tokens.card_bg)
                                        .font_family(mono.clone()).text_size(px(12.)).text_color(tokens.text_secondary)
                                        .child(TextView::plain(SharedString::from(format!("raw-context-{pane_id}-{index}")), preview.clone().unwrap_or_else(|| "Loading…".into()), window, cx)))
                                })
                        })))))))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_bridge::AgentEvent;

    #[test]
    fn context_uses_the_latest_measured_response_after_restore() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("conversation.jsonl");
        let mut log = conversations::Log::at_path(path.clone(), u64::MAX);
        log.append_user_at("Hello", Some(100));
        log.append_event_at(
            &AgentEvent::Usage(crate::agent_protocol::AgentUsage {
                input: 20_000,
                cost: Some(0.03),
                ..Default::default()
            }),
            Some(200),
        );
        log.append_event_at(&AgentEvent::Text("Welcome".into()), Some(300));
        log.append_event_at(
            &AgentEvent::Usage(crate::agent_protocol::AgentUsage {
                input: 161,
                output: 136,
                cache_read: 5_888,
                reasoning: Some(12),
                cost: Some(0.0),
                response: Some(Box::new(crate::agent_protocol::ResponseContext {
                    provider: "actual-provider".into(),
                    model: "actual-model".into(),
                    model_name: Some("Actual Model".into()),
                    context_limit: Some(200_000),
                    created_at: Some(250),
                })),
                ..Default::default()
            }),
            Some(400),
        );
        log.append_event_at(
            &AgentEvent::Usage(crate::agent_protocol::AgentUsage {
                cost: Some(0.01),
                ..Default::default()
            }),
            Some(500),
        );
        log.flush();

        let restored = conversations::restore(&path);
        let usage = restored.usage;
        let latest = usage.latest.as_ref().unwrap();
        assert_eq!(
            latest.token_count(),
            6_185,
            "reasoning must not be counted twice"
        );
        assert_eq!(latest.reasoning, Some(12));
        assert_eq!(latest.response.as_ref().unwrap().model, "actual-model");
        assert_eq!(usage.latest_at, Some(250));
        assert_eq!(usage.usage_percent(), Some(3));
        assert_eq!(usage.badge_label().as_deref(), Some("6,185 / 200,000 · 3%"));
        assert_eq!(usage.total.as_ref().unwrap().cost, Some(0.04));
        let mut missing_limit = ContextUsage::default();
        missing_limit.record(
            &crate::agent_protocol::AgentUsage {
                input: 450,
                ..Default::default()
            },
            None,
        );
        assert_eq!(missing_limit.badge_label().as_deref(), Some("450 / — · —"));
        assert_eq!(
            (
                restored.counts.all,
                restored.counts.user,
                restored.counts.assistant
            ),
            (2, 1, 1)
        );
    }

    #[test]
    fn pi_stats_replay_preserves_live_totals_and_historical_transcript() {
        use crate::agent_protocol::AgentUsage;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("conversation.jsonl");
        let mut log = conversations::Log::at_path(path.clone(), u64::MAX);
        log.append_user_at("First question", Some(100));
        log.append_event(&AgentEvent::Text("First answer".into()));
        let first_usage = AgentUsage {
            input: 20,
            output: 10,
            cost: Some(0.1),
            ..Default::default()
        };
        log.append_event(&AgentEvent::Usage(first_usage.clone()));
        log.append_event(&AgentEvent::SessionStats(SessionStats {
            baseline: true,
            usage: first_usage,
            context: Some(SessionContextUsage {
                tokens: Some(30),
                limit: 100,
            }),
        }));
        log.append_event(&AgentEvent::Usage(AgentUsage {
            input: 5,
            output: 2,
            ..Default::default()
        }));
        log.append_event(&AgentEvent::SessionStats(SessionStats {
            baseline: false,
            usage: AgentUsage {
                input: 2,
                output: 3,
                cost: Some(0.05),
                ..Default::default()
            },
            context: Some(SessionContextUsage {
                tokens: None,
                limit: 100,
            }),
        }));
        log.flush();

        let restored = conversations::restore(&path);
        assert_eq!(restored.counts.all, 2);
        let usage = &restored.usage;
        assert_eq!(
            usage.tokens(),
            None,
            "Pi does not measure the new context until another response"
        );
        assert_eq!(usage.limit(), Some(100));
        let totals = usage.total.as_ref().unwrap();
        assert_eq!((totals.input, totals.output), (27, 15));
        assert_eq!(
            totals.cost, None,
            "a partial Pi cost must not turn unknown pricing into a known total"
        );
    }

    #[test]
    fn cli_snapshots_replace_context_and_cost_without_creating_usage_deltas() {
        use crate::agent_bridge::ContextCost;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("conversation.jsonl");
        let mut log = conversations::Log::at_path(path.clone(), u64::MAX);
        for (used, amount, at) in [(6_000, 0.25, 100), (1_000, 0.50, 200)] {
            log.append_event_at(
                &AgentEvent::ContextUpdate(ContextUpdate {
                    used,
                    size: 10_000,
                    cost: Some(ContextCost {
                        amount,
                        currency: "credits".into(),
                    }),
                }),
                Some(at),
            );
        }
        log.flush();

        let restored = conversations::restore(&path);
        let mut usage = restored.usage;
        assert_eq!(usage.badge_label().as_deref(), Some("1,000 / 10,000 · 10%"));
        assert_eq!(usage.cost_label(), "0.50 credits");
        assert_eq!(usage.latest_at, Some(200));
        assert!(usage.latest.is_none() && usage.total.is_none());
        assert!(restored.messages.is_empty());

        usage.record_snapshot(
            &ContextUpdate {
                used: 0,
                size: 10_000,
                cost: None,
            },
            Some(300),
        );
        assert_eq!(usage.usage_percent(), Some(0));
        assert_eq!(usage.cost_label(), MISSING);
    }

    #[test]
    fn export_keeps_full_transcript_when_the_inspector_preview_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let text = "🙂".repeat(MAX_PREVIEW_BYTES);
        let messages = vec![Arc::new(ChatMessage::new(ChatRole::User, text.clone()))];
        let preview = raw_preview(0, &messages[0]);
        assert!(preview.ends_with("Export session for the full record."));
        write_export(
            &path,
            ExportFormat::Json,
            ExportInfo {
                id: "abc",
                title: "Greeting",
                created_at: Some(10),
                latest_response: None,
                context_snapshot: None,
                last_activity: None,
                totals: None,
            },
            &messages,
        )
        .unwrap();
        let exported: serde_json::Value =
            serde_json::from_reader(std::fs::File::open(path).unwrap()).unwrap();
        assert_eq!(exported["session"]["title"], "Greeting");
        assert_eq!(exported["messages"][0]["role"], "user");
        assert_eq!(exported["messages"][0]["text"], text);
    }
}
