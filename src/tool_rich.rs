use super::*;
use crate::agent_bridge::AgentEvent;
use serde::{Deserialize, Serialize};
use serde_json::Value;

mod structured;
pub(crate) use structured::Structured;
pub(super) fn structured(
    target: ChatRowTarget,
    index: usize,
    tool: &ChatTool,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Option<Div> {
    structured::render(target, index, tool, tokens, host)
}

pub(crate) const MAX_IMAGES: usize = 4;
const MAX_IMAGE_BYTES: usize = 1024 * 1024;
const MAX_MESSAGES: usize = 12;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Diagnostics {
    path: String,
    summary: String,
    error: bool,
    messages: Vec<String>,
}

impl Diagnostics {
    pub(crate) fn bytes(&self) -> usize {
        self.path.capacity()
            + self.summary.capacity()
            + self.messages.capacity() * size_of::<String>()
            + self.messages.iter().map(String::capacity).sum::<usize>()
    }
}

fn bounded(value: &Value, bytes: usize) -> String {
    let text = value.as_str().unwrap_or_default();
    text[..text.floor_char_boundary(bytes.min(text.len()))].to_owned()
}

pub(crate) fn supplements(record: &Value, event: &AgentEvent) -> Option<AgentEvent> {
    let (id, name, output, live) = match event {
        AgentEvent::ToolEnd {
            id: Some(id),
            name,
            output,
            ..
        } => (id, name, output, false),
        AgentEvent::ToolUpdate {
            id: Some(id),
            name,
            output,
        } if name == "eval" => (id, name, output, true),
        _ => return None,
    };
    if id.len() > 512 {
        return None;
    }
    let result = &record[if live { "partialResult" } else { "result" }];
    let mut diagnostics = Vec::new();
    if crate::agent_bridge::is_diff_tool(name) {
        let details = &result["details"];
        let entries = details["perFileResults"]
            .as_array()
            .filter(|v| !v.is_empty())
            .map_or(std::slice::from_ref(details), Vec::as_slice);
        for file in entries.iter().take(crate::chat_diff::MAX_FILES) {
            let d = &file["diagnostics"];
            if !d.is_object() {
                continue;
            }
            let mut messages = d["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .take(MAX_MESSAGES)
                .filter(|v| v.is_string())
                .map(|v| bounded(v, 480))
                .collect::<Vec<_>>();
            if let Some(servers) = d["unreported"].as_array() {
                for server in servers.iter().take(3) {
                    messages.push(format!("No fresh report from {}", bounded(server, 100)));
                }
            }
            let summary = bounded(&d["summary"], 200);
            let error = d["errored"] == true;
            if !messages.is_empty() || error {
                diagnostics.push(Diagnostics {
                    path: bounded(&file["path"], 300),
                    summary,
                    error,
                    messages,
                });
            }
        }
    }
    let images = image_data(if live {
        &result["details"]["images"]
    } else {
        &result["content"]
    });
    let structured = (name == "eval")
        .then(|| Structured::eval(&result["details"], live))
        .flatten()
        .or_else(|| {
            (!live)
                .then(|| Structured::read(name, &result["details"], output))
                .flatten()
        });
    (!diagnostics.is_empty() || !images.is_empty() || structured.is_some()).then(|| {
        AgentEvent::ToolDetails {
            tool_id: id.clone(),
            diagnostics,
            structured,
            images,
        }
    })
}

pub(crate) fn image_data(content: &Value) -> Vec<Arc<String>> {
    let mut remaining = MAX_IMAGE_BYTES;
    content
        .as_array()
        .into_iter()
        .flatten()
        .take(32)
        .filter_map(|block| {
            let block = if block["type"] == "content" {
                &block["content"]
            } else {
                block
            };
            if block["type"] != "image"
                || !matches!(
                    block["mimeType"].as_str(),
                    Some("image/jpeg" | "image/png" | "image/webp" | "image/gif")
                )
            {
                return None;
            }
            let data = block["data"].as_str()?;
            if data.is_empty() || data.len() > remaining {
                return None;
            }
            remaining -= data.len();
            Some(Arc::new(data.to_owned()))
        })
        .take(MAX_IMAGES)
        .collect()
}

pub(super) fn diagnostics(tool: &ChatTool, tokens: ThemeTokens) -> Option<Div> {
    if tool.diagnostics.is_empty() {
        return None;
    }
    let mut body = div()
        .w_full()
        .min_w_0()
        .px(px(12.))
        .py(px(5.))
        .text_size(px(12.))
        .debug_selector(|| "edit-diagnostics".into());
    for d in tool.diagnostics.iter() {
        let warning = if d.error {
            tokens.block_failure
        } else {
            tokens.block_warning
        };
        let summary = if d.summary.is_empty() {
            "Diagnostics"
        } else {
            &d.summary
        };
        let label = if tool.diagnostics.len() > 1 && !d.path.is_empty() {
            format!("{} · {summary}", file_name(&d.path))
        } else {
            summary.to_string()
        };
        body = body.child(div().truncate().text_color(warning).child(label));
        if tool.expanded {
            body = body.children(d.messages.iter().map(|message| {
                agent_appearance::Code(
                    div()
                        .py(px(2.))
                        .text_color(tokens.text_secondary)
                        .whitespace_normal()
                        .child(message.clone()),
                )
            }));
        }
    }
    Some(body)
}

pub(super) fn browser_action(args: &Value) -> String {
    let mut label = bounded(&args["action"], 48).replace('_', " ");
    if let Some(url) = args["url"]
        .as_str()
        .and_then(|url| url::Url::parse(url).ok())
        && let Some(host) = url.host_str()
    {
        label.push_str(" · ");
        label.push_str(host);
    } else if let Some(name) = args["target"]["name"].as_str() {
        label.push_str(" · ");
        label.push_str(&clip_tool_text(first_line(name), 80).0);
    } else if args["screenshot"] == true {
        label.push_str(" · screenshot");
    }
    label
}

pub(super) fn images(
    tool: &ChatTool,
    index: usize,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Option<Div> {
    if tool.images.is_empty() {
        return None;
    }
    let mut body = tool_activity_branch(tokens)
        .ml(px(8.))
        .py(px(3.))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.));
    for (slot, image) in tool.images.iter().enumerate() {
        if let Some(image) = image.upgrade() {
            body = body.child(image_button(image, index, slot, tokens, host));
        } else {
            body = body.child(
                div()
                    .text_size(px(12.))
                    .text_color(tokens.text_muted)
                    .child("Image preview expired"),
            );
        }
    }
    Some(body)
}

fn image_button(
    image: Arc<String>,
    index: usize,
    slot: usize,
    tokens: ThemeTokens,
    host: &UiHost,
) -> impl IntoElement {
    let thumb = attachments::preview::ToolImage::thumbnail(image.clone());
    let open = move |this: &mut AppState, window: &mut Window, cx: &mut Context<AppState>| {
        let previous_focus = window.focused(cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        this.image_viewer = Some(ImageViewerState {
            source: ImageViewerSource::Tool {
                data: image.clone(),
                focus,
                previous_focus,
            },
            name: "Tool image".into(),
            dimensions: None,
        });
        cx.notify();
    };
    let keyboard = open.clone();
    let click = open.clone();
    div()
        .id(SharedString::from(format!("tool-image-{index}-{slot}")))
        .debug_selector(move || {
            if slot == 0 {
                format!("tool-image-{index}")
            } else {
                format!("tool-image-{index}-{slot}")
            }
        })
        .tab_index(0)
        .role(gpui::Role::Button)
        .aria_label("Open full-size image")
        .w(px(136.))
        .max_w_full()
        .h(px(90.))
        .rounded(px(8.))
        .overflow_hidden()
        .border_1()
        .border_color(tokens.border_subtle)
        .hover(move |style| style.border_color(tokens.text_muted))
        .focus_visible(move |style| style.border_color(tokens.ring))
        .cursor_pointer()
        .on_click(host.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            click(this, window, cx);
        }))
        .on_key_down(
            host.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    keyboard(this, window, cx);
                }
            }),
        )
        .on_a11y_action(gpui::AccessibleAction::Click, {
            let open = host.listener(move |this, _: &(), window, cx| open(this, window, cx));
            move |_, window, cx| open(&(), window, cx)
        })
        .child(thumb)
}

pub(super) fn record_usage(messages: &mut [Arc<ChatMessage>], usage: &agent_protocol::AgentUsage) {
    if let (Some(last), Some(cost)) = (messages.last_mut(), usage.cost) {
        *Arc::make_mut(last).cost.get_or_insert(0.) += cost;
    }
}

// Compute once on settlement, not when the transcript remeasures its rows.
pub(super) fn turn_report(messages: &[Arc<ChatMessage>]) -> Option<SharedString> {
    let mut paths = HashSet::new();
    let mut additions = 0usize;
    let mut removals = 0usize;
    let mut counted = true;
    let mut tests = (0usize, 0usize, 0usize);
    let mut cost = None;
    for message in messages {
        if let Some(amount) = message.cost {
            cost = Some(cost.unwrap_or(0.) + amount);
        }
        let Some(tool) = &message.tool else {
            continue;
        };
        if let Some(diff) = tool
            .visible_diff()
            .filter(|_| tool.state == ToolState::Completed)
        {
            for file in &diff.files {
                if !file.path.is_empty() && paths.len() < 256 {
                    paths.insert(file.path.as_str());
                }
                if let Some((a, r)) = file.counts {
                    additions += a;
                    removals += r;
                } else {
                    counted = false;
                }
            }
        }
        if let Some((pass, fail, skip)) = tool.tests {
            tests.0 = tests.0.saturating_add(pass);
            tests.1 = tests.1.saturating_add(fail);
            tests.2 = tests.2.saturating_add(skip);
        }
    }
    let mut parts = Vec::new();
    if !paths.is_empty() {
        parts.push(match paths.len() {
            1 => "1 file".into(),
            256 => "256+ files".into(),
            n => format!("{n} files"),
        });
    }
    if counted && (additions != 0 || removals != 0) {
        parts.push(format!("+{additions} −{removals}"));
    }
    if tests.0 > 0 {
        parts.push(format!("{} passed", tests.0));
    }
    if tests.1 > 0 {
        parts.push(format!("{} failed", tests.1));
    }
    if tests.2 > 0 {
        parts.push(format!("{} skipped", tests.2));
    }
    if let Some(amount) = cost {
        parts.push(format!("${amount:.4}"));
    }
    (!parts.is_empty()).then(|| parts.join(" · ").into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn snapshot_is_transient_and_browser_headers_exclude_form_values_and_credentials() {
        let args = json!({"action":"type","text":"secret","url":"https://name:pass@example.org/login?token=hidden"});
        assert_eq!(browser_action(&args), "type · example.org");
        let event = AgentEvent::ToolEnd {
            id: Some("call".into()),
            name: "preview_browser".into(),
            output: String::new(),
            failed: false,
        };
        let mut record = json!({"result":{"content":[{"type":"image","mimeType":"image/jpeg","data":"encoded"}]}});
        let preview = supplements(&record, &event).unwrap();
        assert!(matches!(
            &preview,
            AgentEvent::ToolDetails { images, .. } if images.len() == 1
        ));
        assert!(!serde_json::to_string(&preview).unwrap().contains("encoded"));
        record["result"]["content"][0]["data"] = json!("a".repeat(MAX_IMAGE_BYTES + 1));
        assert!(supplements(&record, &event).is_none());
    }

    #[test]
    fn edits_preserve_diagnostics_and_turn_totals_count_a_path_once() {
        let mut messages = vec![Arc::new(ChatMessage::new(ChatRole::User, "Fix".into()))];
        for id in ["first", "second"] {
            push_chat_event(
                &mut messages,
                AgentEvent::ToolStart {
                    id: Some(id.into()),
                    name: "edit".into(),
                    input: r#"{"path":"a.rs","old_text":"a","new_text":"b"}"#.into(),
                },
            );
            let event = AgentEvent::ToolEnd {
                id: Some(id.into()),
                name: "edit".into(),
                output: "ok".into(),
                failed: false,
            };
            let record = json!({"result":{"details":{"perFileResults":[{"path":"a.rs","diagnostics":{"errored":true,"summary":"1 error","messages":["missing name"]}}]}}});
            push_chat_event(&mut messages, supplements(&record, &event).unwrap());
            push_chat_event(&mut messages, event);
            let edited = messages.last().unwrap().tool.as_ref().unwrap();
            assert!(!edited.expanded);
            assert_eq!(edited.diagnostics[0].messages, ["missing name"]);
        }
        record_usage(
            &mut messages,
            &agent_protocol::AgentUsage {
                cost: Some(0.025),
                ..Default::default()
            },
        );
        let report = turn_report(&messages).unwrap();
        assert!(
            report.starts_with("1 file · ") && report.ends_with("$0.0250"),
            "{report}"
        );
    }
}
