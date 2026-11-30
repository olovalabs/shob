use embedded::{MAX_BATCH_CALLS, MAX_BATCH_OUTPUT_BYTES};
use gpui::{
    Div, InteractiveElement, KeyDownEvent, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use serde::Deserialize;
use serde_json::Value;

use crate::{
    ChatTool, ThemeTokens, ToolActivity, ToolState, UiHost, chat_copy_button, chat_output_expander,
    chat_tool_output_block, clip_tool_text, first_line, grep_count_label, grep_text_match_count,
    is_shell_tool, shell_command, summarize_tool_activity, tool_activity_chevron,
    tool_activity_file, tool_activity_icon, tool_activity_label, tool_activity_row,
    tool_content_body, tool_edit_counts, tool_edit_stat, tool_failure_label, tool_output_fields,
    tool_view,
};

pub fn is_batch(name: &str) -> bool {
    name.eq_ignore_ascii_case("batch")
}

#[derive(Clone, Default)]
pub struct BatchCalls {
    requested: usize,
    views: Vec<Call>,
    summary: SharedString,
}

#[derive(Clone)]
struct Call {
    title: SharedString,
    subtitle: SharedString,
    query: Option<SharedString>,
    change_counts: Option<(usize, usize)>,
    arguments: SharedString,
    arguments_preview: SharedString,
    arguments_truncated: bool,
}

pub fn calls(input: Option<&Value>) -> BatchCalls {
    let Some(calls) = input
        .and_then(|input| input.get("calls"))
        .and_then(Value::as_array)
    else {
        return BatchCalls::default();
    };
    let views: Vec<Call> = calls
        .iter()
        .take(MAX_BATCH_CALLS)
        .map(|call| {
            let name = call.get("tool").and_then(Value::as_str).unwrap_or("tool");
            let view = tool_view(name, "", Some(call));
            let arguments = call.as_object().map(|object| {
                object
                    .iter()
                    .filter(|(key, _)| key.as_str() != "tool")
                    .collect::<std::collections::BTreeMap<_, _>>()
            });
            let (arguments, arguments_preview, arguments_truncated) =
                tool_output_fields(serde_json::to_string_pretty(&arguments).unwrap_or_default());
            let change_counts = if !arguments_truncated
                && matches!(view.title.as_str(), "Edit" | "Patch")
            {
                tool_content_body(name, Some(call)).and_then(|diff| tool_edit_counts(name, &diff))
            } else {
                None
            };
            Call {
                title: view.title.into(),
                subtitle: if is_shell_tool(name) {
                    clip_tool_text(&shell_command("", Some(call)), 300).0.into()
                } else {
                    view.subtitle.into()
                },
                query: view.query,
                change_counts,
                arguments,
                arguments_preview,
                arguments_truncated,
            }
        })
        .collect();
    BatchCalls {
        summary: counted_titles(views.iter().map(|call| call.title.as_str())),
        requested: calls.len(),
        views,
    }
}

pub fn failure_preview(output: &str) -> Option<String> {
    let output = output.trim_start().trim_start_matches("schema error: ");
    let diagnostics = output
        .strip_prefix("Invalid arguments for \"batch\".")
        .or_else(|| output.strip_prefix("Validation failed for tool \"batch\":"))?;
    let diagnostic = first_line(diagnostics.trim_start()).trim_start_matches("- ");
    if let Some(limit) = diagnostic
        .strip_prefix("\"calls\": has more than ")
        .or_else(|| {
            diagnostic
                .strip_prefix("calls: ")
                .and_then(|message| message.rsplit_once(" has more than "))
                .map(|(_, limit)| limit)
        })
        && let Some(limit) = limit
            .strip_suffix(" items")
            .and_then(|limit| limit.parse::<usize>().ok())
    {
        return Some(format!(
            "This batch exceeded the {limit}-call limit. Split the calls into smaller batches."
        ));
    }
    Some(format!(
        "Invalid batch arguments. {}",
        clip_tool_text(diagnostic, 240).0
    ))
}

#[derive(Deserialize)]
struct ResultContent {
    #[serde(default)]
    content: Vec<TextBlock>,
    #[serde(default)]
    details: Value,
}

#[derive(Deserialize)]
struct TextBlock {
    text: Option<String>,
}

#[derive(Deserialize)]
struct ResultItem {
    index: usize,
    tool: String,
    is_error: bool,
    #[serde(default)]
    skipped: bool,
    error: Option<String>,
    result: Option<ResultContent>,
}

pub struct BatchResult {
    items: [Option<BatchItem>; MAX_BATCH_CALLS],
    complete: bool,
    summary: SharedString,
    failed: usize,
    skipped: usize,
}

struct BatchItem {
    title: SharedString,
    failed: bool,
    skipped: bool,
    output: SharedString,
    preview: SharedString,
    omitted_bytes: usize,
    match_count: Option<u64>,
}

impl BatchResult {
    fn new(items: [Option<BatchItem>; MAX_BATCH_CALLS], complete: bool) -> Self {
        Self {
            summary: counted_titles(items.iter().flatten().map(|item| item.title.as_str())),
            failed: items.iter().flatten().filter(|item| item.failed).count(),
            skipped: items.iter().flatten().filter(|item| item.skipped).count(),
            items,
            complete,
        }
    }

    pub fn failed_count(&self) -> usize {
        self.failed
    }

    pub fn skipped_count(&self) -> usize {
        self.skipped
    }

    pub fn parse(output: &str) -> Option<Self> {
        if output.len() > MAX_BATCH_OUTPUT_BYTES {
            return None;
        }
        let output = output.trim();
        let mut remaining = output.strip_prefix('[')?.trim_start();
        let mut items = [const { None }; MAX_BATCH_CALLS];
        // Older transcripts can end mid-result at the transcript size cap.
        let truncated = output.ends_with("… (truncated)");
        for _ in 0..MAX_BATCH_CALLS {
            let mut stream =
                serde_json::Deserializer::from_str(remaining).into_iter::<ResultItem>();
            let Some(Ok(item)) = stream.next() else {
                break;
            };
            let slot = items.get_mut(item.index)?;
            if slot.is_some() {
                return None;
            }
            let details = item.result.as_ref().map(|result| &result.details);
            let match_count = match details.and_then(|details| details.get("totals_exact")) {
                Some(Value::Bool(true)) if !item.is_error && crate::is_grep_tool(&item.tool) => {
                    details
                        .and_then(|details| details.get("returned_matches"))
                        .and_then(Value::as_u64)
                }
                _ => None,
            };
            let text_fallback = !item.is_error && details.is_none_or(Value::is_null);
            let legacy_skip = item
                .error
                .as_deref()
                .and_then(|error| error.strip_prefix("validation error: Not run: "));
            let skipped =
                item.skipped || (item.is_error && item.result.is_none() && legacy_skip.is_some());
            let output = if skipped {
                legacy_skip
                    .map(str::to_owned)
                    .or(item.error)
                    .unwrap_or_default()
            } else {
                item.error.unwrap_or_else(|| {
                    item.result
                        .into_iter()
                        .flat_map(|result| result.content)
                        .filter_map(|block| block.text)
                        .collect::<Vec<_>>()
                        .join("\n")
                })
            };
            let match_count = match_count.or_else(|| {
                text_fallback
                    .then(|| grep_text_match_count(&item.tool, &output))
                    .flatten()
            });
            let char_end = output
                .char_indices()
                .nth(500)
                .map_or(output.len(), |(at, _)| at);
            let end = output[..char_end]
                .match_indices('\n')
                .nth(1)
                .map_or(char_end, |(at, _)| at);
            let omitted_bytes = output.len() - end;
            let output = SharedString::from(output);
            let preview = if omitted_bytes > 0 {
                format!("{}…", &output[..end]).into()
            } else {
                output.clone()
            };
            *slot = Some(BatchItem {
                title: crate::tool_title(&item.tool).into(),
                failed: item.is_error && !skipped,
                skipped,
                output,
                preview,
                omitted_bytes,
                match_count,
            });
            remaining = remaining[stream.byte_offset()..].trim_start();
            if remaining == "]" {
                return Some(Self::new(items, true));
            }
            let Some(next) = remaining.strip_prefix(',') else {
                break;
            };
            remaining = next.trim_start();
        }
        truncated.then(|| Self::new(items, false))
    }
}

pub fn known_count(tool: &ChatTool) -> Option<usize> {
    let count = tool.display.batch_calls.requested.max(
        tool.batch_result
            .as_ref()
            .and_then(|result| result.items.iter().rposition(Option::is_some))
            .map_or(0, |last| last + 1),
    );
    (count > 0).then_some(count)
}

fn counted_titles<'a>(mut titles: impl Iterator<Item = &'a str>) -> SharedString {
    let Some(first) = titles.next() else {
        return SharedString::default();
    };
    summarize_tool_activity(std::iter::once(first).chain(titles))
        .1
        .into()
}

pub fn counts(tool: &ChatTool) -> SharedString {
    if !tool.display.batch_calls.summary.is_empty() {
        tool.display.batch_calls.summary.clone()
    } else {
        tool.batch_result
            .as_ref()
            .map_or_else(SharedString::default, |result| result.summary.clone())
    }
}

pub fn running_count(tool: &ChatTool) -> Option<usize> {
    let count = known_count(tool)?;
    let running = (0..count.min(MAX_BATCH_CALLS))
        .filter(|&index| {
            tool.batch_result
                .as_ref()
                .is_none_or(|result| result.items[index].is_none())
        })
        .count();
    (running > 0).then_some(running)
}

pub fn has_pending_file_writes(tool: &ChatTool) -> bool {
    tool.display
        .batch_calls
        .views
        .iter()
        .enumerate()
        .any(|(index, call)| {
            ToolActivity::from_title(&call.title).writes_files()
                && tool
                    .batch_result
                    .as_ref()
                    .is_none_or(|result| result.items[index].is_none())
        })
}

pub fn activity_details(tool: &ChatTool) -> String {
    (0..known_count(tool).unwrap_or(0).min(MAX_BATCH_CALLS))
        .map(|index| {
            let (title, target) = call_label(tool, index);
            let query = tool
                .display
                .batch_calls
                .views
                .get(index)
                .and_then(|call| call.query.as_deref());
            if target.is_empty() {
                title.to_owned()
            } else {
                match query {
                    Some(query) => format!("{title} · {target} · {query}"),
                    None => format!("{title} · {target}"),
                }
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn call_label(tool: &ChatTool, index: usize) -> (&str, &str) {
    let call = tool.display.batch_calls.views.get(index);
    let item = tool
        .batch_result
        .as_ref()
        .and_then(|result| result.items[index].as_ref());
    (
        call.map(|call| call.title.as_str())
            .or_else(|| item.map(|item| item.title.as_str()))
            .unwrap_or("Tool"),
        call.map(|call| call.subtitle.as_str()).unwrap_or_default(),
    )
}

pub fn details(
    mut body: Div,
    pane_id: usize,
    message_index: usize,
    tool: &ChatTool,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Div {
    let result = tool.batch_result.as_ref();
    for index in 0..known_count(tool).unwrap_or(0).min(MAX_BATCH_CALLS) {
        let call = tool.display.batch_calls.views.get(index);
        let item = result.and_then(|result| result.items[index].as_ref());
        let title = call
            .map(|call| call.title.clone())
            .or_else(|| item.map(|item| item.title.clone()))
            .unwrap_or_else(|| "Tool".into());
        let expanded = tool.expanded_calls[index];
        let failed = item.is_some_and(|item| item.failed);
        let status = match item {
            Some(item) if item.skipped => Some("Not run".into()),
            Some(item) if item.failed => Some(tool_failure_label(&title, &item.output)),
            Some(_) => None,
            None if tool.state == ToolState::Running => None,
            None if tool.state == ToolState::Failed => Some("Not run".into()),
            None => Some("No result".into()),
        };
        let match_count = item.and_then(|item| item.match_count);
        let running = item.is_none() && tool.state == ToolState::Running;
        let label = tool_activity_label(
            &title,
            call.map_or("", |call| call.subtitle.as_str()),
            call.and_then(|call| call.query.as_deref())
                .filter(|_| match_count.is_none()),
            running,
        );
        let tooltip = label.clone();
        let header = tool_activity_row(tokens)
            .id(SharedString::from(format!(
                "tool-call-{pane_id}-{message_index}-{index}"
            )))
            .debug_selector(move || format!("tool-call-{message_index}-{index}"))
            .tab_index(0)
            .hover(move |style| style.text_color(tokens.chat().foreground))
            .focus_visible(move |style| style.text_color(tokens.chat().foreground))
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
            })
            .on_mouse_down(
                MouseButton::Left,
                host.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_chat_batch_call(pane_id, message_index, index, cx);
                }),
            )
            .on_key_down(host.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    this.toggle_chat_batch_call(pane_id, message_index, index, cx);
                }
            }))
            .child(tool_activity_icon(ToolActivity::from_title(&title).icon()))
            .child(
                call.and_then(|call| {
                    tool_activity_file(
                        pane_id,
                        format!("tool-file-{pane_id}-{message_index}-{index}").into(),
                        &title,
                        &call.subtitle,
                        running,
                        tokens,
                        host,
                    )
                })
                .unwrap_or_else(|| div().min_w_0().truncate().child(label)),
            )
            .when_some(
                item.filter(|item| !item.failed && !item.skipped)
                    .and(call.and_then(|call| call.change_counts)),
                |row, counts| row.child(tool_edit_stat(counts, tokens)),
            )
            .when_some(match_count, |row, count| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .child(format!("· {}", grep_count_label(count))),
                )
            })
            .when_some(status, |row, status| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .when(failed, |status| status.text_color(tokens.block_failure))
                        .child(format!("· {status}")),
                )
            })
            .child(tool_activity_chevron(expanded, tokens))
            .when_some(
                item.filter(|item| expanded && !item.output.is_empty()),
                |row, item| {
                    row.child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(chat_copy_button(
                                format!("call-copy-{pane_id}-{message_index}-{index}").into(),
                                item.output.clone(),
                                "Copy output".into(),
                                tokens,
                            )),
                    )
                },
            );
        let mut row = div().w_full().min_w_0().flex().flex_col().child(header);
        if expanded {
            if let Some(call) =
                call.filter(|call| !matches!(call.arguments.as_str(), "{}" | "null"))
            {
                row = row.child(
                    div()
                        .pl(px(20.0))
                        .py(px(6.0))
                        .debug_selector(move || {
                            format!("tool-call-arguments-{message_index}-{index}")
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(px(11.0))
                                .text_color(tokens.text_muted)
                                .child("Arguments")
                                .child(chat_copy_button(
                                    format!(
                                        "call-arguments-copy-{pane_id}-{message_index}-{index}"
                                    )
                                    .into(),
                                    call.arguments.clone(),
                                    "Copy arguments".into(),
                                    tokens,
                                )),
                        )
                        .child(chat_tool_output_block(
                            format!("call-arguments-{pane_id}-{message_index}-{index}").into(),
                            if tool.show_full {
                                call.arguments.clone()
                            } else {
                                call.arguments_preview.clone()
                            },
                            false,
                            tokens,
                        )),
                );
            }
            if let Some(item) = item.filter(|item| !item.output.is_empty()) {
                row = row.child(
                    div()
                        .pl(px(20.0))
                        .py(px(6.0))
                        .debug_selector(move || format!("tool-call-output-{message_index}-{index}"))
                        .child(chat_tool_output_block(
                            format!("call-output-{pane_id}-{message_index}-{index}").into(),
                            if tool.show_full {
                                item.output.clone()
                            } else {
                                item.preview.clone()
                            },
                            item.failed,
                            tokens,
                        )),
                );
            } else if item.is_some() {
                row = row.child(
                    div()
                        .pl(px(20.0))
                        .py(px(6.0))
                        .text_size(px(12.0))
                        .text_color(tokens.text_muted)
                        .child("No output"),
                );
            }
            let hidden_bytes = call
                .filter(|call| call.arguments_truncated)
                .map_or(0, |call| {
                    call.arguments
                        .len()
                        .saturating_sub(call.arguments_preview.len())
                })
                + item.map_or(0, |item| item.omitted_bytes);
            if hidden_bytes > 0 {
                row = row.child(chat_output_expander(
                    format!("call-more-{pane_id}-{message_index}-{index}").into(),
                    hidden_bytes,
                    tool.show_full,
                    tokens,
                    host.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_chat_tool_show_full(pane_id, message_index, cx);
                    }),
                ));
            }
        }
        body = body.child(row);
    }
    if result.is_none() && tool.state != ToolState::Running && !tool.output.is_empty() {
        body = body
            .child(div().flex().justify_end().child(chat_copy_button(
                format!("calls-error-copy-{pane_id}-{message_index}").into(),
                tool.output.clone(),
                "Copy output".into(),
                tokens,
            )))
            .child(chat_tool_output_block(
                format!("calls-error-{pane_id}-{message_index}").into(),
                if tool.show_full {
                    tool.output.clone()
                } else {
                    tool.preview.clone()
                },
                tool.state == ToolState::Failed,
                tokens,
            ))
            .when(tool.preview_truncated, |body| {
                body.child(chat_output_expander(
                    format!("calls-error-more-{pane_id}-{message_index}").into(),
                    tool.output.len().saturating_sub(tool.preview.len()),
                    tool.show_full,
                    tokens,
                    host.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_chat_tool_show_full(pane_id, message_index, cx);
                    }),
                ))
            });
    }
    let notice = match result {
        Some(result) if !result.complete => {
            Some("Some results were truncated in the saved conversation.")
        }
        None if tool.state == ToolState::Unknown => Some("Execution ended without a result."),
        _ => None,
    };
    body.when_some(notice, |body, notice| {
        body.child(
            div()
                .text_size(px(12.0))
                .text_color(tokens.text_muted)
                .child(notice),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_validation_preview_explains_the_limit_without_echoing_arguments() {
        for output in [
            "schema error: Validation failed for tool \"batch\":\n  - calls: [{\"tool\":\"read\"}] has more than 4 items\n\nReceived arguments:\n{}",
            "schema error: Invalid arguments for \"batch\".\n- \"calls\": has more than 4 items\nCorrect these fields using the advertised tool parameters, then call the tool again.",
        ] {
            assert_eq!(
                failure_preview(output).as_deref(),
                Some("This batch exceeded the 4-call limit. Split the calls into smaller batches.")
            );
        }
    }

    #[test]
    fn batch_search_counts_require_exact_metadata() {
        let result = BatchResult::parse(r#"[
            {"index":0,"tool":"grep","is_error":false,"result":{"details":{"totals_exact":true,"returned_matches":12}}},
            {"index":1,"tool":"grep","is_error":false,"result":{"details":{"totals_exact":false,"returned_matches":3}}},
            {"index":2,"tool":"grep","is_error":false,"result":{"content":[{"text":"No matches found"}]}},
            {"index":3,"tool":"read","is_error":false,"result":{"details":{"totals_exact":true,"returned_matches":7}}},
            {"index":4,"tool":"grep","is_error":true,"result":{"details":{"totals_exact":true,"returned_matches":7}}}
        ]"#).unwrap();
        assert_eq!(
            result.items[..5]
                .iter()
                .map(|item| item.as_ref().unwrap().match_count)
                .collect::<Vec<_>>(),
            [Some(12), None, Some(0), None, None]
        );
    }

    #[test]
    fn batch_call_keeps_arguments_separate_from_its_target() {
        let input =
            serde_json::json!({"calls":[{"tool":"read","path":"src/deep/main.rs","offset":10}]});
        let batch = calls(Some(&input));
        let call = &batch.views[0];
        assert_eq!(call.subtitle.as_str(), "src/deep/main.rs");
        let arguments: Value = serde_json::from_str(&call.arguments).unwrap();
        assert_eq!(
            arguments,
            serde_json::json!({"path":"src/deep/main.rs","offset":10})
        );
    }

    #[test]
    fn batch_results_decode_text_and_keep_failures_at_their_call_index() {
        let first = r#"{"index":0,"tool":"find","is_error":false,"result":{"content":[{"type":"text","text":"a.rs\nb.rs"}],"details":{"performance":{}}}}"#;
        let second = r#"{"index":4,"tool":"read","is_error":true,"error":"File not found"}"#;
        let legacy_skip = r#"{"index":2,"tool":"bash","is_error":true,"error":"validation error: Not run: Use a standalone shell call."}"#;
        let skip = r#"{"index":3,"tool":"bash","is_error":true,"skipped":true,"error":"Use a standalone shell call."}"#;
        let parsed =
            BatchResult::parse(&format!("[{first},{second},{legacy_skip},{skip}]")).unwrap();
        assert!(parsed.complete);
        assert_eq!(
            parsed.summary.as_str(),
            "Searched once, ran 2 commands, read 1 file"
        );
        assert_eq!(parsed.failed_count(), 1);
        assert_eq!(parsed.skipped_count(), 2);
        for index in [2, 3] {
            let item = parsed.items[index].as_ref().unwrap();
            assert!(item.skipped);
            assert!(!item.failed);
            assert_eq!(item.output.as_str(), "Use a standalone shell call.");
        }
        let input = serde_json::json!({"calls": [
            {"tool": "read"}, {"tool": "write"}, {"tool": "bash"},
            {"tool": "read_file"}, {"tool": "shell"}
        ]});
        assert_eq!(
            calls(Some(&input)).summary.as_str(),
            "Read 2 files, wrote 1 file, ran 2 commands"
        );
        assert!(parsed.items[4].as_ref().unwrap().failed);
        assert_eq!(
            parsed.items[0].as_ref().unwrap().output.as_ref(),
            "a.rs\nb.rs"
        );
        assert_eq!(
            parsed.items[4].as_ref().unwrap().output.as_ref(),
            "File not found"
        );

        let restored = BatchResult::parse(&format!("[{first},{{… (truncated)")).unwrap();
        assert!(!restored.complete);
        assert!(restored.items[0].is_some());
        assert!(restored.items[1].is_none());
        assert!(BatchResult::parse("batch requires 1–4 calls").is_none());
    }
}
