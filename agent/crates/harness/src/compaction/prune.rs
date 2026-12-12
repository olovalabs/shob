//! Threshold compaction first tries a local checkpoint. Manual compaction
//! always honors the requested summary and focus instructions.

use std::io;
use std::sync::Arc;

use agent::message::AgentMessage;
use ai::types::Content;

use super::compaction::{checkpoint, prepare_projected};
use super::CompactionSettings;
use super::{
    compact, estimate_tokens, CompactResult, CompactionError, CompactionLlmOptions,
    CompactionPreparation,
};
use crate::error::SessionResult;
use crate::messages::COMPACTION_SUMMARY_ROLE;
use crate::session::types::{BranchBounds, EntryOrder, EntryQuery, SessionTree};

const MAX_RESULTS: usize = 128;
const MIN_RESULT_BYTES: usize = 2048;
const PREVIEW_EDGE_BYTES: usize = 256;
const MAX_CHECKPOINT_MESSAGES: usize = 512;
const MAX_CHECKPOINT_BYTES: usize = 512 * 1024;

/// Reuse the projected branch instead of loading the pre-compaction transcript.
/// Only the most recent checkpoint can contribute prior file-operation metadata.
pub(crate) async fn prepare_automatic(
    messages: Vec<AgentMessage>,
    settings: CompactionSettings,
    tokens_before: i64,
    view: Arc<dyn SessionTree>,
) -> SessionResult<Option<CompactionPreparation>> {
    if messages.is_empty() {
        return Ok(None);
    }
    let previous = if matches!(messages.first(), Some(AgentMessage::Custom(c)) if c.role == COMPACTION_SUMMARY_ROLE)
    {
        let entries = view
            .find_entries_on_branch(
                &EntryQuery {
                    entry_type: Some("compaction"),
                    order: Some(EntryOrder::NewestFirst),
                    limit: Some(1),
                    ..Default::default()
                },
                &BranchBounds::default(),
            )
            .await?;
        if let Some(previous) = entries.first() {
            if view.get_leaf_id().await?.as_deref() == Some(previous.id()) {
                return Ok(None);
            }
        }
        entries
    } else {
        Vec::new()
    };
    Ok(Some(prepare_projected(
        messages,
        settings,
        tokens_before,
        &previous,
    )))
}

/// Shorten only reproducible observations. Keep the complete call/result
/// envelope, failure diagnostics, signed text, images and stateful tools.
fn shorten(message: &mut AgentMessage) -> Option<i64> {
    let AgentMessage::ToolResult(result) = message else {
        return None;
    };
    if result.is_error
        || !result.added_tool_names.is_empty()
        || !matches!(
            result.tool_name.as_str(),
            "read" | "grep" | "find" | "ls" | "ast_search"
        )
    {
        return None;
    }
    let [Content::Text(block)] = result.content.as_mut_slice() else {
        return None;
    };
    let text = &block.text;
    if text.len() < MIN_RESULT_BYTES || block.text_signature.is_some() {
        return None;
    }
    let mut head = PREVIEW_EDGE_BYTES;
    let mut tail = text.len() - PREVIEW_EDGE_BYTES;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    let preview = format!(
        "{}\n[Older tool output: {} bytes omitted; re-run if needed.]\n{}",
        &text[..head],
        tail - head,
        &text[tail..]
    );
    let saved = (text.len() - preview.len()) / 4;
    block.text = preview;
    Some(saved as i64)
}

// Token estimates omit tool details and treat all images alike. Bound the
// serialized checkpoint too, without allocating a second copy to measure it.
struct Remaining(usize);

impl io::Write for Remaining {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(data.len())
            .ok_or(io::ErrorKind::WriteZero)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn prune(prep: &mut CompactionPreparation, window: i64) -> bool {
    let history = prep.messages_to_summarize.len() + prep.turn_prefix_messages.len();
    let total = history + prep.retained_tail.len();
    // The token cut can precede a newly injected notice. Never shorten the
    // last tool batch before an assistant has had a chance to consume it.
    let protected = prep
        .messages_to_summarize
        .iter()
        .chain(&prep.turn_prefix_messages)
        .chain(&prep.retained_tail)
        .rev()
        .position(AgentMessage::is_assistant)
        .map_or(0, |after| total - after - 1);
    let saved: i64 = prep
        .messages_to_summarize
        .iter_mut()
        .chain(&mut prep.turn_prefix_messages)
        .take(protected)
        .filter_map(shorten)
        .take(MAX_RESULTS)
        .sum();
    // Leave headroom for the summary envelope and estimation error. Use the
    // original provider usage, not a fresh estimate that drops prompt/tools.
    let target =
        window - prep.settings.reserve_tokens - prep.settings.reserve_tokens.clamp(256, 2048);
    if saved == 0 || prep.tokens_before - saved > target || total > MAX_CHECKPOINT_MESSAGES {
        return false;
    }
    if serde_json::to_writer(
        Remaining(MAX_CHECKPOINT_BYTES),
        &(
            &prep.previous_summary,
            &prep.messages_to_summarize,
            &prep.turn_prefix_messages,
            &prep.retained_tail,
            &prep.file_ops.read,
            &prep.file_ops.written,
            &prep.file_ops.edited,
        ),
    )
    .is_err()
    {
        return false;
    }
    // A provider may have counted fewer tokens than bytes/4 for this output.
    // The remaining projected text must also fit independently of that credit.
    let summary_tokens = prep
        .previous_summary
        .as_ref()
        .map_or(0, |s| s.len().div_ceil(4) as i64);
    let remaining: i64 = prep
        .messages_to_summarize
        .iter()
        .chain(&prep.turn_prefix_messages)
        .chain(&prep.retained_tail)
        .map(estimate_tokens)
        .sum();
    remaining + summary_tokens <= target
}

pub(crate) async fn compact_automatic(
    mut prep: CompactionPreparation,
    opts: &CompactionLlmOptions,
) -> Result<CompactResult, CompactionError> {
    if opts.signal.is_cancelled() {
        return Err(CompactionError::aborted("Compaction cancelled"));
    }
    if !prune(&mut prep, opts.model.context_window as i64) {
        return compact(&prep, opts).await;
    }
    if opts.signal.is_cancelled() {
        return Err(CompactionError::aborted("Compaction cancelled"));
    }
    let mut tail = prep.messages_to_summarize;
    tail.reserve(prep.turn_prefix_messages.len() + prep.retained_tail.len());
    tail.extend(prep.turn_prefix_messages);
    tail.extend(prep.retained_tail);
    let summary = prep.previous_summary.unwrap_or_else(|| {
        "Older tool outputs were shortened. The conversation and recent results follow.".into()
    });
    Ok(checkpoint(
        summary,
        prep.tokens_before,
        None,
        tail,
        &prep.file_ops,
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::compaction::{build_session_context, estimate_context_tokens};
    use crate::messages::create_compaction_summary_message;
    use crate::session::types::{CompactionEntry, Entry, EntryBase};
    use ai::providers::faux::{FauxProvider, FauxScript};
    use ai::types::{
        Api, AssistantMessage, StopReason, ToolResultMessage, ToolResultRole, UserMessage,
    };

    fn call(id: &str) -> AgentMessage {
        let mut assistant = AssistantMessage::empty(Api::Faux, "faux", "faux", 1);
        assistant.stop_reason = StopReason::ToolUse;
        assistant.usage.input = 12_000;
        assistant.content.push(Content::tool_call(
            id,
            "read",
            serde_json::json!({"path": id}),
        ));
        assistant.into()
    }

    fn result(id: &str, text: String) -> AgentMessage {
        ToolResultMessage {
            role: ToolResultRole,
            tool_call_id: id.into(),
            tool_name: "read".into(),
            content: vec![Content::text(text)],
            details: Some(serde_json::json!({"offset": 1})),
            usage: None,
            added_tool_names: Vec::new(),
            is_error: false,
            timestamp: 2,
        }
        .into()
    }

    fn preparation() -> CompactionPreparation {
        let messages = vec![
            create_compaction_summary_message("keep this constraint", 8_000, 0),
            UserMessage::new("active request", 1).into(),
            call("old.rs"),
            result("old.rs", format!("head{}tail", "界".repeat(12_000))),
            call("current.rs"),
            result("current.rs", "important".repeat(500)),
        ];
        let settings = CompactionSettings {
            enabled: true,
            reserve_tokens: 1024,
            keep_recent_tokens: 512,
        };
        let tokens = estimate_context_tokens(&messages).tokens;
        prepare_projected(messages, settings, tokens, &[])
    }

    #[tokio::test]
    async fn local_checkpoint_round_trips_pairs_and_recent_work_without_summary_request() {
        let provider = FauxProvider::new(FauxScript::new());
        let mut model = provider.default_model().clone();
        model.context_window = 12_000;
        let opts = CompactionLlmOptions {
            model,
            provider: provider.clone(),
            api_key: None,
            signal: Default::default(),
            thinking_level: None,
            retry: None,
            custom_instructions: None,
            stream_options: Default::default(),
        };
        let prep = preparation();
        let tokens_before = prep.tokens_before;
        let compacted = compact_automatic(prep, &opts).await.unwrap();
        assert_eq!(provider.state().call_count.load(Ordering::Relaxed), 0);
        assert!(compacted.usage.is_none());
        assert_eq!(compacted.tokens_before, tokens_before);
        let entry = Entry::Compaction(CompactionEntry {
            base: EntryBase {
                entry_type: "compaction".into(),
                id: "c".into(),
                seq: 1,
                parent_id: None,
                timestamp: 1,
            },
            summary: compacted.summary,
            retained_tail: compacted.retained_tail,
            tokens_before,
            details: Some(serde_json::to_value(compacted.details).unwrap()),
            usage: None,
        });
        let restored: Entry = serde_json::from_slice(&serde_json::to_vec(&entry).unwrap()).unwrap();
        let ctx = build_session_context(&[restored]);
        assert_eq!(
            ctx.messages[0],
            create_compaction_summary_message("keep this constraint", tokens_before, 1)
        );
        assert_eq!(
            ctx.messages[1],
            AgentMessage::User(UserMessage::new("active request", 1))
        );
        let AgentMessage::Assistant(a) = &ctx.messages[2] else {
            panic!()
        };
        let Content::ToolCall(c) = &a.content[0] else {
            panic!()
        };
        let AgentMessage::ToolResult(t) = &ctx.messages[3] else {
            panic!()
        };
        assert_eq!(c.id, t.tool_call_id);
        assert_eq!(t.details, Some(serde_json::json!({"offset": 1})));
        let preview = Content::text_only(&t.content, "");
        assert!(
            preview.starts_with("head")
                && preview.ends_with("tail")
                && preview.len() < MIN_RESULT_BYTES
        );
        assert_eq!(
            ctx.messages[5],
            result("current.rs", "important".repeat(500))
        );
        assert!(estimate_context_tokens(&ctx.messages).tokens < 11_000);
        opts.signal.cancel();
        assert_eq!(
            compact_automatic(preparation(), &opts)
                .await
                .unwrap_err()
                .code
                .as_str(),
            "aborted"
        );
    }

    #[tokio::test]
    async fn insufficient_savings_summarize_prefix_without_losing_previous_checkpoint() {
        let provider = FauxProvider::new(FauxScript::new().with_text("early progress"));
        let mut model = provider.default_model().clone();
        model.context_window = 4096;
        let opts = CompactionLlmOptions {
            model,
            provider: provider.clone(),
            api_key: None,
            signal: Default::default(),
            thinking_level: None,
            retry: None,
            custom_instructions: None,
            stream_options: Default::default(),
        };
        let result = compact_automatic(preparation(), &opts).await.unwrap();
        assert_eq!(provider.state().call_count.load(Ordering::Relaxed), 1);
        assert!(result.summary.contains("keep this constraint"));
        assert!(result.summary.contains("early progress"));
        assert!(result.summary.contains("old.rs"));
        assert_eq!(result.retained_tail.len(), 2);
    }

    #[test]
    fn never_shortens_errors_stateful_tools_or_unconsumed_output() {
        let mut msg = result("id", "e".repeat(3000));
        let AgentMessage::ToolResult(t) = &mut msg else {
            panic!()
        };
        t.is_error = true;
        assert_eq!(shorten(&mut msg), None);
        let AgentMessage::ToolResult(t) = &mut msg else {
            panic!()
        };
        t.is_error = false;
        t.tool_name = "edit".into();
        assert_eq!(shorten(&mut msg), None);
        let mut prep = preparation();
        prep.retained_tail.clear();
        let original = prep.turn_prefix_messages.clone();
        assert!(!prune(&mut prep, 12_000));
        assert_eq!(prep.turn_prefix_messages, original);
        let mut prep = preparation();
        let AgentMessage::ToolResult(t) = &mut prep.retained_tail[1] else {
            panic!()
        };
        t.details = Some(serde_json::Value::String("x".repeat(MAX_CHECKPOINT_BYTES)));
        assert!(!prune(&mut prep, 12_000));
    }
}
