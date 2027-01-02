use super::*;
use std::cell::RefCell;
use std::collections::HashMap;

const MAX_INSPECT_MESSAGES: usize = 16_384;
const TOP: usize = 10;

#[derive(Default, Clone, Copy, PartialEq)]
enum Group {
    Files,
    Tools,
    #[default]
    Messages,
}

#[derive(Default)]
pub(super) struct Inspector {
    group: Group,
    instructions: Option<gpui::Entity<InputState>>,
    error: Option<String>,
    pending: RefCell<Option<gpui::Task<()>>>,
    report: Option<Box<Report>>,
}

#[derive(Clone, Copy, PartialEq)]
struct Stamp {
    count: usize,
    running: bool,
    attached: bool,
    latest: Option<u64>,
    tokens: Option<u64>,
}

struct Report {
    stamp: Stamp,
    transcript: Transcript,
    active: Result<Active, String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Active {
    anchored: bool,
    used_tokens: u64,
    context_window: u64,
    #[serde(default)]
    conversation_only: bool,
    system_prompt_tokens: Option<u64>,
    system_context_tokens: Option<u64>,
    system_tools_tokens: Option<u64>,
    instruction_files_tokens: Option<u64>,
    skills_tokens: Option<u64>,
    messages_tokens: Option<u64>,
}

#[derive(Default)]
struct Transcript {
    total: usize,
    files: Vec<(String, usize)>,
    tools: Vec<(String, usize)>,
    messages: Vec<(String, usize)>,
}

fn weight(message: &ChatMessage) -> usize {
    if matches!(message.role, ChatRole::Status | ChatRole::Error) {
        return 0;
    }
    let raw = raw_message(0, message);
    let bytes = raw.text.len()
        + raw.tool.map_or(0, |tool| {
            tool.name.len() + tool.input.len() + tool.output.len()
        });
    bytes.div_ceil(4)
}

pub(super) fn message_label(message: &ChatMessage) -> String {
    let tokens = weight(message);
    if tokens == 0 {
        MISSING.into()
    } else {
        format!("~{} tok", number(Some(tokens)))
    }
}

fn rank(rows: HashMap<&str, usize>) -> Vec<(String, usize)> {
    let mut rows: Vec<_> = rows.into_iter().collect();
    rows.sort_unstable_by(|(a, x), (b, y)| y.cmp(x).then_with(|| a.cmp(b)));
    rows.into_iter()
        .take(TOP)
        .map(|(key, value)| (clip_tool_text(key, 180).0, value))
        .collect()
}

fn analyze(messages: &[Arc<ChatMessage>], offset: usize) -> Transcript {
    let mut files = HashMap::new();
    let mut tools = HashMap::new();
    let mut largest = Vec::with_capacity(TOP + 1);
    let mut total = 0;
    for (index, message) in messages.iter().enumerate() {
        let tokens = weight(message);
        if tokens == 0 {
            continue;
        }
        total += tokens;
        let position = largest.partition_point(|&(_, size)| size >= tokens);
        if position < TOP {
            largest.insert(position, (index, tokens));
            largest.truncate(TOP);
        }
        let Some(tool) = message.tool.as_ref() else {
            continue;
        };
        *tools.entry(tool.name.as_str()).or_default() += tokens;
        if let Some(diff) = &tool.display.diff
            && !diff.files.is_empty()
        {
            // Split a single call's payload across its targets, not once per file.
            let count = diff.files.len();
            for (n, file) in diff.files.iter().enumerate() {
                if !file.path.is_empty() {
                    *files.entry(file.path.as_str()).or_default() +=
                        tokens / count + usize::from(n < tokens % count);
                }
            }
        } else if matches!(
            tool.display.activity(),
            ToolActivity::Read
                | ToolActivity::Write
                | ToolActivity::Edit
                | ToolActivity::Move
                | ToolActivity::Delete
        ) && let Some(path) = tool.display.activity_detail.as_deref()
        {
            *files.entry(path).or_default() += tokens;
        }
    }
    let messages = largest
        .into_iter()
        .map(|(index, tokens)| {
            let message = &messages[index];
            let label = if let Some(tool) = &message.tool {
                clip_tool_text(&tool.name, 100).0
            } else {
                let prefix = &message.text[..message
                    .text
                    .floor_char_boundary(message.text.len().min(240))];
                format!("{} · {}", role_name(message.role), first_line(prefix))
            };
            (format!("#{}  {label}", offset + index + 1), tokens)
        })
        .collect();
    Transcript {
        total,
        files: rank(files),
        tools: rank(tools),
        messages,
    }
}

fn contribution(label: SharedString, units: u64, total: u64, tokens: ThemeTokens) -> Div {
    let share = (units as f32 / total.max(1) as f32).min(1.);
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .text_size(px(12.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(tokens.text_secondary)
                        .child(label),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(tokens.text_primary)
                        .child(number(Some(units))),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(4.))
                .bg(tokens.card_border)
                .rounded_full()
                .child(
                    div()
                        .w(gpui::relative(share))
                        .h_full()
                        .rounded_full()
                        .bg(tokens.chart_accent),
                ),
        )
}

impl Inspector {
    fn controls(&self, pane: &TerminalPane, tokens: ThemeTokens, cx: &Context<AppState>) -> Div {
        let pane_id = pane.id;
        let chat = &pane.chat;
        let mut controls = div().flex().flex_col().gap(px(6.)).text_size(px(12.));
        if chat.bridge.as_ref().is_some_and(ModelBridge::is_compacting) {
            return controls.child("Compacting context…");
        }
        if let Some(message) = chat.messages.last().filter(|m| {
            matches!(m.role, ChatRole::Status | ChatRole::Error)
                && (m.text.starts_with("Context compacted")
                    || m.text.starts_with("Could not compact"))
        }) {
            controls = controls.child(clip_tool_text(&message.text, 320).0);
        }
        if let Some(error) = &self.error {
            controls = controls.child(error.clone());
        }
        if let Some(input) = &self.instructions {
            return controls
                .child("Summarize older context using the current model? This may incur charges. The transcript stays intact.")
                .child(Input::new(input).small())
                .child(div().flex().gap(px(6.))
                    .child(Button::new(("confirm-compact", pane_id)).small().label("Compact now")
                        .on_click(cx.listener(move |app, _, _, cx| {
                            let Some(pane) = app.pane_ref(pane_id) else { return };
                            let Some(input) = &pane.chat.context_view.inspector.instructions else { return };
                            let result = compact(pane, app.agent_working_directory_ref(pane), input.read(cx).value().trim());
                            if let Some(pane) = app.pane_mut(pane_id) {
                                let inspector = &mut pane.chat.context_view.inspector;
                                inspector.error = result.err();
                                if inspector.error.is_none() {
                                    inspector.instructions = None;
                                    inspector.pending.get_mut().take();
                                    inspector.report = None;
                                }
                                cx.notify();
                            }
                        })))
                    .child(Button::new(("cancel-compact", pane_id)).small().label("Cancel")
                        .on_click(cx.listener(move |app, _, _, cx| {
                            if let Some(pane) = app.pane_mut(pane_id) {
                                let inspector = &mut pane.chat.context_view.inspector;
                                inspector.instructions = None;
                                inspector.error = None;
                                cx.notify();
                            }
                        }))));
        }
        if chat.bridge.is_none()
            || chat
                .selected_model
                .as_ref()
                .is_some_and(agent_auth::AgentModel::is_acp)
        {
            return controls
                .text_color(tokens.text_muted)
                .child("Compaction requires a connected native chat.");
        }
        controls.child(
            Button::new(("compact-context", pane_id))
                .small()
                .label("Compact context…")
                .on_click(cx.listener(move |app, _, window, cx| {
                    if let Some(pane) = app.pane_mut(pane_id) {
                        pane.chat.context_view.inspector.instructions = Some(cx.new(|cx| {
                            InputState::new(window, cx)
                                .placeholder("What should the summary preserve? (optional)")
                                .max_bytes(4096)
                        }));
                        cx.notify();
                    }
                })),
        )
    }

    fn schedule(&self, app: &AppState, pane: &TerminalPane, cx: &mut Context<AppState>) {
        let chat = &pane.chat;
        let stamp = Stamp {
            count: chat.messages.len(),
            running: chat.running,
            attached: chat.bridge.is_some(),
            latest: chat.context_usage.latest_at,
            tokens: chat.context_usage.tokens(),
        };
        if chat.bridge.as_ref().is_some_and(ModelBridge::is_compacting)
            || self.pending.borrow().is_some()
            || self
                .report
                .as_ref()
                .is_some_and(|r| stamp.running || r.stamp == stamp)
        {
            return;
        }
        let start = stamp.count.saturating_sub(MAX_INSPECT_MESSAGES);
        let messages = chat.messages[start..].to_vec();
        let generation = pane.generation.clone();
        let pane_id = pane.id;
        let query = app.agent_query(pane_id, serde_json::json!({"type":"get_context_breakdown"}));
        *self.pending.borrow_mut() = Some(cx.spawn(async move |state, cx| {
            let transcript = cx
                .background_executor()
                .spawn(async move { analyze(&messages, start) })
                .await;
            let active = async {
                let data = query?
                    .recv()
                    .await
                    .map_err(|_| "Agent disconnected".to_string())??;
                if data.is_null() {
                    return Err("No active model context.".into());
                }
                serde_json::from_value(data).map_err(|err| err.to_string())
            }
            .await;
            let _ = state.update(cx, |app, cx| {
                if let Some(pane) = app.pane_mut(pane_id).filter(|p| p.generation == generation) {
                    let inspector = &mut pane.chat.context_view.inspector;
                    inspector.pending.get_mut().take();
                    inspector.report = Some(Box::new(Report {
                        stamp,
                        transcript,
                        active,
                    }));
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn render(
        &self,
        app: &AppState,
        pane: &TerminalPane,
        tokens: ThemeTokens,
        cx: &mut Context<AppState>,
    ) -> Div {
        self.schedule(app, pane, cx);
        let pane_id = pane.id;
        let pending = self.pending.borrow().is_some();
        let section = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .text_color(tokens.text_primary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child("Context inspector"),
                    )
                    .child(
                        div()
                            .id(("refresh-context", pane_id))
                            .role(gpui::Role::Button)
                            .aria_label("Refresh context breakdown")
                            .text_size(px(12.))
                            .text_color(tokens.link)
                            .child(if pending { "Analyzing…" } else { "Refresh" })
                            .when(!pending, |button| {
                                button.cursor_pointer().on_click(cx.listener(
                                    move |app, _, _, cx| {
                                        if let Some(pane) = app.pane_mut(pane_id) {
                                            pane.chat.context_view.inspector.report = None;
                                            cx.notify();
                                        }
                                    },
                                ))
                            }),
                    ),
            );
        let active = self
            .report
            .as_ref()
            .and_then(|r| r.active.as_ref().ok())
            .filter(|_| {
                !pending
                    && !pane.chat.running
                    && !pane
                        .chat
                        .bridge
                        .as_ref()
                        .is_some_and(ModelBridge::is_compacting)
            });
        let usage = &pane.chat.context_usage;
        let (used, limit, source) = match active {
            Some(a) => (
                Some(a.used_tokens),
                Some(a.context_window),
                if a.anchored {
                    "Provider-calibrated"
                } else if a.conversation_only {
                    "Conversation estimate"
                } else {
                    "Tokenizer estimate"
                },
            ),
            None => (usage.tokens(), usage.limit(), "Last reported"),
        };
        let limit = limit.filter(|n| *n > 0);
        let meter = match used.zip(limit) {
            Some((used, limit)) => {
                let percent = used as f64 * 100. / limit as f64;
                let capacity = if used > limit {
                    format!("{} over limit", number(Some(used - limit)))
                } else {
                    format!("{} remaining", number(Some(limit - used)))
                };
                contribution(
                    format!("{source} · {percent:.1}%").into(),
                    used,
                    limit,
                    tokens,
                )
                .child(
                    div()
                        .text_color(tokens.text_secondary)
                        .child(format!("{} token limit · {capacity}", number(Some(limit)))),
                )
            }
            None => div().text_color(tokens.text_secondary).child(format!(
                "{source} · {} / {} tokens",
                number(used),
                number(limit)
            )),
        };
        let section = section.child(meter).child(self.controls(pane, tokens, cx));
        let Some(report) = &self.report else {
            return section;
        };
        let data = &report.transcript;
        let section = match &report.active {
            Ok(_) if active.is_none() => section,
            Ok(active) => {
                let rows = [
                    ("Messages", active.messages_tokens),
                    ("Instruction files", active.instruction_files_tokens),
                    ("Tool definitions", active.system_tools_tokens),
                    ("Skills", active.skills_tokens),
                    ("System prompt", active.system_prompt_tokens),
                    ("System context", active.system_context_tokens),
                ];
                section
                    .when(active.conversation_only, |section| {
                        section.child(
                            div()
                                .text_size(px(12.))
                                .text_color(tokens.text_muted)
                                .child("The Rust worker does not report a per-category split."),
                        )
                    })
                    .children(rows.into_iter().filter_map(|(label, n)| {
                        Some(contribution(label.into(), n?, active.used_tokens, tokens))
                    }))
            }
            Err(error) => section.child(
                div()
                    .text_size(px(12.))
                    .text_color(tokens.text_muted)
                    .child(format!(
                        "Active split unavailable: {}",
                        clip_tool_text(error, 160).0
                    )),
            ),
        };
        let (rows, empty) = match self.group {
            Group::Files => (&data.files, "No file reads or edits in this snapshot."),
            Group::Tools => (&data.tools, "No tool calls in this snapshot."),
            Group::Messages => (&data.messages, "No transcript content yet."),
        };
        let scope = if report.stamp.count > MAX_INSPECT_MESSAGES {
            "Recent transcript"
        } else {
            "Transcript"
        };
        section.child(div().mt(px(8.)).font_weight(gpui::FontWeight::MEDIUM)
                .child(format!("{scope} · ~{} tokens", number(Some(data.total)))))
            .child(div().text_size(px(11.)).text_color(tokens.text_muted)
                .child("Largest contributors at ~4 bytes/token, before compaction. Views overlap; multi-file calls are split evenly."))
            .child(div().flex().gap(px(4.)).children([(Group::Messages, "Messages"), (Group::Files, "Files"), (Group::Tools, "Tools")].map(|(group, label)| {
                let selected = group == self.group;
                div().id(label).role(gpui::Role::Button).aria_label(label).cursor_pointer().rounded(px(6.)).px(px(10.)).py(px(5.)).text_size(px(12.))
                    .bg(if selected { tokens.pill_active_bg } else { tokens.pill_inactive_bg })
                    .text_color(if selected { tokens.pill_active_fg } else { tokens.pill_inactive_fg })
                    .child(label).on_click(cx.listener(move |app, _, _, cx| {
                        if let Some(pane) = app.pane_mut(pane_id) {
                            pane.chat.context_view.inspector.group = group;
                            cx.notify();
                        }
                    }))
            })))
            .when(rows.is_empty(), |s| s.child(div().text_color(tokens.text_muted).child(empty)))
            .children(rows.iter().map(|(name, units)| contribution(name.clone().into(), *units as u64, data.total as u64, tokens)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_bridge::AgentEvent;

    #[test]
    fn repeated_reads_aggregate_and_policy_status_is_not_billed_as_prompt_text() {
        let mut messages = vec![Arc::new(ChatMessage::new(
            ChatRole::Status,
            "local".repeat(200),
        ))];
        for id in ["a", "b"] {
            push_chat_event_at(
                &mut messages,
                AgentEvent::ToolStart {
                    id: Some(id.into()),
                    name: "read".into(),
                    input: r#"{"path":"src/a.rs"}"#.into(),
                },
                None,
            );
            push_chat_event_at(
                &mut messages,
                AgentEvent::ToolEnd {
                    id: Some(id.into()),
                    name: "read".into(),
                    output: "12345678".into(),
                    failed: false,
                },
                None,
            );
        }
        let report = analyze(&messages, 10);
        assert_eq!(report.tools, [("read".into(), 16)]);
        assert_eq!(report.files, [("src/a.rs".into(), 16)]);
        assert_eq!(report.total, 16);
        assert_eq!(
            report.messages,
            [("#12  read".into(), 8), ("#13  read".into(), 8)]
        );
    }
}
