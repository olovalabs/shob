//! Token-efficiency layer: prompt-cache hygiene, a tool-result cache, anchor
//! edits, output minimization, cheap-task routing, and per-turn measurement.
//!
//! Design and reference analysis live in `src/token_efficiency/README.md`.
//!
//! # Shape
//!
//! The decisions live in pure functions over plain data ([`hooks`], [`cache`],
//! [`anchors`], [`minimize`]) so they can be tested without building a harness.
//! This module is the only place that names shob types, and it is deliberately
//! thin: it maps `AgentToolResult` → text → the pure decision →
//! `AfterToolCallResult`.
//!
//! # Wiring
//!
//! `AgentLoopConfig` already runs both hooks
//! (`agent/crates/agent/src/agent_loop.rs`). `before_tool_call` already reached
//! the harness through `SessionOptions`; this work added the matching
//! `after_tool_call` wire, because the loop supported it but embedded hosts could
//! not reach it. The upstream diff is three small pieces:
//!
//! - `SessionOptions::after_tool_call` + `with_after_tool_call`
//!   (`agent/crates/embedded/src/lib.rs`)
//! - `cli::session::build_with_tool_hooks`, threaded into
//!   `AgentHarnessOptions::after_tool_call` (`agent/crates/cli/src/session.rs`)
//! - `SessionTitleRequest::spawn_routed` for cheap-model title generation
//!
//! Test seams ([`fsprobe::testing::FakeFs`]) keep the tests hermetic and let the
//! replay benchmark drive the real cache without touching the disk; production
//! uses [`fsprobe::OsFileProbe`].

#![allow(dead_code)]

pub mod anchors;
pub mod bench;
pub mod bench_main;
pub mod cache;
pub mod config;
pub mod fsprobe;
pub mod hash;
pub mod hooks;
pub mod metrics;
pub mod minimize;
pub mod prefix;
pub mod routing;

pub use config::TokenEfficiencySettings;
pub use hooks::{After, Before, TokenEfficiency};
pub use metrics::{MetricsSink, Summary, TurnRow};
#[allow(unused_imports)]
pub use prefix::{PrefixGuard, PrefixSnapshot};

use std::sync::Arc;

use embedded::{
    AfterToolCallResult, AgentMessage, BeforeToolCallResult, Content, TextContentOrImage,
};

/// Build the `after_tool_call` hook for one conversation.
///
/// Nested results are program inputs, not deliveries to the model. Never
/// minimize them or let them seed the parent's read/search history.
pub fn after_tool_call(layer: Arc<TokenEfficiency>) -> embedded::AfterToolCall {
    Arc::new(move |context, cancel| {
        let tool = context.tool_call.name.as_str();
        let args = context.args;
        if !context.is_error {
            hooks::note_write(&layer, tool, args);
        }
        let direct = !context.is_error
            && !cancel.is_cancelled()
            && !embedded::is_child_execution()
            && embedded::nested_parent().is_none();
        let replacement = direct_text(direct, &context.result.content).and_then(|text| {
            match hooks::observe_delivery(
                &layer,
                tool,
                args,
                text,
                &context.result.details,
                &context.tool_call.id,
                |id| delivered(&context.context.messages, id, tool, text),
            ) {
                After::Continue => None,
                After::Anchor(tag) => Some(AfterToolCallResult {
                    content: Some(vec![TextContentOrImage::text(anchored_read(text, &tag))]),
                    ..AfterToolCallResult::default()
                }),
                After::Replace(body) => Some(AfterToolCallResult {
                    content: Some(vec![TextContentOrImage::text(body)]),
                    ..AfterToolCallResult::default()
                }),
            }
        });
        Box::pin(std::future::ready(replacement))
    })
}

fn direct_text(direct: bool, content: &[TextContentOrImage]) -> Option<&str> {
    match content {
        [TextContentOrImage::Text(block)] if direct => Some(&block.text),
        _ => None,
    }
}

const ANCHOR_FOOTER: &str = "\n\n[Edit anchor: ";

fn anchored_read(text: &str, tag: &str) -> String {
    format!("{text}{ANCHOR_FOOTER}{tag}]")
}

fn has_anchor(body: &str, source: &str) -> bool {
    body.strip_prefix(source)
        .and_then(|suffix| suffix.strip_prefix(ANCHOR_FOOTER))
        .and_then(|tag| tag.strip_suffix(']'))
        .is_some_and(|tag| tag.len() == 4 && tag.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn delivered_text<'a>(messages: &'a [AgentMessage], call_id: &str, tool: &str) -> Option<&'a str> {
    messages
        .iter()
        .rev()
        .take(128)
        .find_map(|message| match message {
            AgentMessage::ToolResult(result)
                if !result.is_error
                    && result.tool_call_id == call_id
                    && result.tool_name == tool =>
            {
                match result.content.as_slice() {
                    [Content::Text(block)] => Some(block.text.as_str()),
                    _ => None,
                }
            }
            _ => None,
        })
}

fn delivered(messages: &[AgentMessage], call_id: &str, tool: &str, text: &str) -> bool {
    delivered_text(messages, call_id, tool)
        .is_some_and(|body| body == text || tool == "read" && has_anchor(body, text))
}

/// Keep the approved edit when the permission hook returns an implicit allow.
/// A denial, termination or explicit replacement from the hook takes priority.
fn approved_edit(
    decision: Option<BeforeToolCallResult>,
    rewritten: serde_json::Value,
) -> BeforeToolCallResult {
    let mut result = decision.unwrap_or(BeforeToolCallResult {
        block: false,
        reason: None,
        terminate: false,
        args: None,
    });
    if !result.block && !result.terminate && result.args.is_none() {
        result.args = Some(rewritten);
    }
    result
}

/// Compose this layer's `before_tool_call` in front of an existing hook.
///
/// Order matters and is deliberate:
///
/// 1. This layer runs first, so an anchor edit is expanded *before* the approval
///    gate sees it. The gate is then judging the `oldText`/`newText` that will
///    actually be written, not an anchor it cannot display.
/// 2. Only invalid anchor edits are refused here. The gate runs on every
///    executable call, including repeated reads and searches, and its veto wins.
pub fn compose_before_hook(
    layer: Arc<TokenEfficiency>,
    existing: Option<embedded::BeforeToolCall>,
) -> embedded::BeforeToolCall {
    Arc::new(move |call, cancelled| {
        let decision = if embedded::is_child_execution() || embedded::nested_parent().is_some() {
            Before::Continue
        } else {
            hooks::intercept_visible(&layer, &call.tool_call.name, call.args, |id, source| {
                delivered_text(&call.context.messages, id, "read")
                    .is_some_and(|body| has_anchor(body, source))
            })
        };
        match decision {
            Before::ShortCircuit(message) => {
                return Box::pin(async move {
                    Some(BeforeToolCallResult {
                        block: true,
                        reason: Some(message),
                        terminate: false,
                        args: None,
                    })
                });
            }
            Before::Continue => {}
            Before::Rewrite(rewritten) => {
                // The gate must judge the arguments that will actually be used.
                let Some(gate) = existing.clone() else {
                    return Box::pin(async move {
                        Some(BeforeToolCallResult {
                            block: false,
                            reason: None,
                            terminate: false,
                            args: Some(rewritten),
                        })
                    });
                };
                let rebuilt = embedded::BeforeToolCallContext {
                    assistant_message: call.assistant_message,
                    tool_call: call.tool_call,
                    args: &rewritten,
                    context: call.context,
                };
                let decision = gate(rebuilt, cancelled);
                return Box::pin(async move { Some(approved_edit(decision.await, rewritten)) });
            }
        }

        match &existing {
            Some(gate) => gate(call, cancelled),
            None => Box::pin(async { None }),
        }
    })
}

/// Build the layer for a new conversation, or `None` when every feature is off.
///
/// `None` rather than an inert instance, so the hooks are never installed: a
/// layer that does nothing should not sit on the tool path taking a lock per
/// call.
pub fn layer_for_workspace(
    cwd: &std::path::Path,
    settings: TokenEfficiencySettings,
) -> Option<Arc<TokenEfficiency>> {
    if settings.is_inert() {
        return None;
    }
    let root = std::path::absolute(cwd).ok()?;
    Some(Arc::new(TokenEfficiency::with_probe(
        settings,
        Arc::new(fsprobe::WorkspaceProbe(root)),
    )))
}

/// The process-wide metrics sink. One per process because the JSONL file is
/// append-only and shared; rows are keyed by conversation in their `turn`
/// sequence rather than by a session id, which is enough to eyeball a run and
/// keeps the layer free of session plumbing.
static METRICS: std::sync::Mutex<Option<MetricsSink>> = std::sync::Mutex::new(None);

/// Record one turn. Cheap and failure-tolerant: a metrics problem must never
/// disturb the conversation it is measuring.
pub fn record_turn(row: TurnRow) {
    let Ok(mut slot) = METRICS.lock() else {
        return;
    };
    slot.get_or_insert_with(|| MetricsSink::in_memory(64))
        .record(row);
    drop(slot);
    // Diagnostic rows may be dropped under disk backpressure; the live totals are exact.
    let _ = METRICS_WRITER.try_send(row);
}

static METRICS_WRITER: std::sync::LazyLock<std::sync::mpsc::SyncSender<TurnRow>> =
    std::sync::LazyLock::new(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel(64);
        let _ = std::thread::Builder::new()
            .name("shob-usage-log".into())
            .spawn(move || {
                let path = MetricsSink::default_path(&crate::paths::data_dir());
                for row in rx {
                    MetricsSink::append(&path, row);
                }
            });
        tx
    });

/// A snapshot of the current session's metrics, for the UI.
pub fn metrics_summary() -> Option<Summary> {
    METRICS
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(|sink| sink.summary().clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token_efficiency::fsprobe::testing::FakeFs;

    #[test]
    fn approved_anchor_edit_reaches_executor_without_overriding_denials() {
        let patch = serde_json::json!({"path": "lib.rs", "edits": []});
        assert_eq!(approved_edit(None, patch.clone()).args, Some(patch.clone()));
        let deny = BeforeToolCallResult {
            block: true,
            reason: Some("denied".into()),
            terminate: false,
            args: None,
        };
        let denied = approved_edit(Some(deny), patch);
        assert!(denied.block);
        assert!(denied.args.is_none());
    }

    fn layer() -> (Arc<TokenEfficiency>, Arc<FakeFs>) {
        let fs = Arc::new(FakeFs::new());
        let layer = Arc::new(TokenEfficiency::with_probe(
            TokenEfficiencySettings::default(),
            fs.clone(),
        ));
        (layer, fs)
    }

    #[test]
    fn nested_and_multiblock_results_are_never_replaced() {
        let text = TextContentOrImage::text("body");
        let image = TextContentOrImage::Image(
            serde_json::from_value(serde_json::json!({
                "type":"image", "data":"AA==", "mimeType":"image/png"
            }))
            .unwrap(),
        );
        assert_eq!(direct_text(false, std::slice::from_ref(&text)), None);
        assert_eq!(direct_text(true, &[text, image]), None);
    }

    #[test]
    fn dedupe_requires_the_previous_full_successful_result_in_history() {
        let (layer, _) = layer();
        let args = serde_json::json!({"path":"src"});
        let body = "a.rs\n".repeat(100);
        let message = |text: &str, error: bool| -> AgentMessage {
            serde_json::from_value(serde_json::json!({
                "kind":"tool_result", "role":"toolResult", "toolCallId":"previous",
                "toolName":"ls", "content":[{"type":"text","text":text}],
                "isError":error, "timestamp":0
            }))
            .unwrap()
        };
        let observe = |messages: &[AgentMessage]| {
            hooks::observe_delivery(
                &layer,
                "ls",
                &args,
                &body,
                &serde_json::Value::Null,
                "previous",
                |id| delivered(messages, id, "ls", &body),
            )
        };
        assert_eq!(observe(&[]), After::Continue);
        assert_eq!(observe(&[]), After::Continue);
        assert_eq!(observe(&[message(&body, true)]), After::Continue);
        assert_eq!(
            observe(&[message("compacted preview", false)]),
            After::Continue
        );
        assert!(matches!(
            observe(&[message(&body, false)]),
            After::Replace(_)
        ));
    }

    #[test]
    fn the_layer_is_shared_across_hooks() {
        let (layer, fs) = layer();
        let body = "a.rs\n".repeat(100);
        fs.write("/a.rs", &body);
        let args = serde_json::json!({ "path": "/a.rs" });
        hooks::observe_result(&layer, "read", &args, &body, false);

        let clone = Arc::clone(&layer);
        assert!(matches!(
            hooks::observe_result(&clone, "read", &args, &body, false),
            After::Replace(_)
        ));
        assert_eq!(layer.counters().read_hits, 1);
    }

    #[test]
    fn turn_advancement_is_measured_in_turns() {
        let (layer, fs) = layer();
        let body = "a.rs\n".repeat(100);
        fs.write("/a.rs", &body);
        let args = serde_json::json!({ "path": "/a.rs" });

        layer.begin_turn(1);
        hooks::observe_result(&layer, "read", &args, &body, false);
        layer.begin_turn(2);
        assert!(matches!(
            hooks::observe_result(&layer, "read", &args, &body, false),
            After::Replace(stub) if stub.contains("turn 1")
        ));
    }
}
