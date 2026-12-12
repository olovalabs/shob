//! Threshold compaction first tries a local checkpoint. Manual compaction
//! always honors the requested summary and focus instructions.

use std::io;
use std::sync::Arc;

use agent::message::AgentMessage;
use ai::types::Content;

use super::compaction::{carry_checklist, checklist_footer, checkpoint, prepare_projected};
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
fn shorten(message: &mut AgentMessage, superseded: bool) -> Option<i64> {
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
    if block.text_signature.is_some() {
        return None;
    }
    if superseded && text.len() > PREVIEW_EDGE_BYTES {
        let notice = "[Read superseded by a newer full read below.]";
        let saved = (text.len() - notice.len()) / 4;
        block.text = notice.into();
        return Some(saved as i64);
    }
    if text.len() < MIN_RESULT_BYTES {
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Priority {
    Superseded,
    Ordinary,
    Modified,
}

// Only a complete, still-retained read can replace earlier source. A cached
// reference, outline or ranged read may itself depend on the older output.
fn read_priorities(
    prep: &CompactionPreparation,
    history: usize,
) -> [Priority; MAX_CHECKPOINT_MESSAGES] {
    let mut priorities = [Priority::Ordinary; MAX_CHECKPOINT_MESSAGES];
    let mut pending = std::collections::HashMap::new();
    let mut earlier = Vec::new();
    let mut refreshed = std::collections::HashSet::new();
    for (i, message) in prep
        .messages_to_summarize
        .iter()
        .chain(&prep.turn_prefix_messages)
        .chain(&prep.retained_tail)
        .enumerate()
    {
        match message {
            AgentMessage::Assistant(turn) => {
                pending.clear();
                for block in turn.content.iter().take(MAX_RESULTS) {
                    let Content::ToolCall(call) = block else {
                        continue;
                    };
                    if call.name != "read" || call.namespace.is_some() {
                        continue;
                    }
                    let Some(args) = call.arguments.as_object() else {
                        continue;
                    };
                    if args.len() != 1 {
                        continue;
                    }
                    if let Some(path) = args
                        .get("path")
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.is_empty() && s.len() <= 4096)
                    {
                        pending.insert(call.id.as_str(), path);
                    }
                }
            }
            AgentMessage::ToolResult(result) => {
                let Some(path) = pending.remove(result.tool_call_id.as_str()) else {
                    continue;
                };
                if result.is_error
                    || result.tool_name != "read"
                    || !result.added_tool_names.is_empty()
                {
                    continue;
                }
                let [Content::Text(block)] = result.content.as_slice() else {
                    continue;
                };
                if block.text_signature.is_some() {
                    continue;
                }
                if i < history {
                    earlier.push((i, path));
                } else if block.text.len() >= MIN_RESULT_BYTES
                    && !result.details.as_ref().is_some_and(|d| {
                        d["partial"] == true
                            || d["outline"] == true
                            || !d["truncation"].is_null()
                            || !d["next_offset"].is_null()
                    })
                {
                    refreshed.insert(path);
                }
            }
            _ => {}
        }
    }
    for (index, path) in earlier {
        let file = path.strip_suffix(":raw").unwrap_or(path);
        if refreshed.contains(path) {
            priorities[index] = Priority::Superseded;
        } else if prep.file_ops.edited.contains(file) || prep.file_ops.written.contains(file) {
            priorities[index] = Priority::Modified;
        }
    }
    priorities
}

fn prune(prep: &mut CompactionPreparation, window: i64) -> bool {
    let history = prep.messages_to_summarize.len() + prep.turn_prefix_messages.len();
    let total = history + prep.retained_tail.len();
    let priorities = (total <= MAX_CHECKPOINT_MESSAGES).then(|| read_priorities(prep, history));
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
    // Preserve edited source if pruning recoverable observations buys enough headroom.
    let target =
        window - prep.settings.reserve_tokens - prep.settings.reserve_tokens.clamp(256, 2048);
    let mut saved = 0;
    let mut count = 0;
    for priority in [Priority::Superseded, Priority::Ordinary, Priority::Modified] {
        if priorities.is_none() && priority != Priority::Ordinary {
            continue;
        }
        let before = saved;
        for (i, message) in prep
            .messages_to_summarize
            .iter_mut()
            .chain(&mut prep.turn_prefix_messages)
            .take(protected)
            .enumerate()
        {
            if priorities.as_ref().is_some_and(|p| p[i] != priority) {
                continue;
            }
            if let Some(credit) = shorten(message, priority == Priority::Superseded) {
                saved += credit;
                count += 1;
                if count == MAX_RESULTS {
                    break;
                }
            }
        }
        if saved > before
            && prep.tokens_before - saved <= target
            && priorities.is_some()
            && fits_checkpoint(prep, target)
        {
            return true;
        }
        if count == MAX_RESULTS {
            break;
        }
    }
    false
}

fn fits_checkpoint(prep: &CompactionPreparation, target: i64) -> bool {
    if serde_json::to_writer(
        Remaining(MAX_CHECKPOINT_BYTES),
        &(
            &prep.previous_summary,
            &prep.previous_checklist,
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
    let checklist_tokens = prep
        .previous_checklist
        .as_ref()
        .map_or(0, |list| checklist_footer(list).len().div_ceil(4) as i64);
    remaining + summary_tokens + checklist_tokens <= target
}

pub(crate) async fn compact_automatic(
    mut prep: CompactionPreparation,
    opts: &CompactionLlmOptions,
) -> Result<CompactResult, CompactionError> {
    if opts.signal.is_cancelled() {
        return Err(CompactionError::aborted("Compaction cancelled"));
    }
    let window = opts.model.context_window as i64;
    let local = if prep.tokens_before >= 64_000 {
        let (prepared, fits) = tokio::task::spawn_blocking(move || {
            let fits = prune(&mut prep, window);
            (prep, fits)
        })
        .await
        .map_err(|_| CompactionError::summarization_failed("Local compaction interrupted"))?;
        prep = prepared;
        fits
    } else {
        prune(&mut prep, window)
    };
    if !local {
        return compact(&prep, opts).await;
    }
    if opts.signal.is_cancelled() {
        return Err(CompactionError::aborted("Compaction cancelled"));
    }
    Ok(local_checkpoint(prep))
}

pub(crate) fn recover_overflow(
    mut prep: CompactionPreparation,
    window: i64,
) -> Option<CompactResult> {
    prune(&mut prep, window).then(|| local_checkpoint(prep))
}

fn local_checkpoint(prep: CompactionPreparation) -> CompactResult {
    let mut tail = prep.messages_to_summarize;
    tail.reserve(prep.turn_prefix_messages.len() + prep.retained_tail.len());
    tail.extend(prep.turn_prefix_messages);
    tail.extend(prep.retained_tail);
    let summary = prep.previous_summary.unwrap_or_else(|| {
        "Older tool outputs were shortened. The conversation and recent results follow.".into()
    });
    let active_checklist =
        carry_checklist(&tail, std::iter::empty(), prep.previous_checklist.as_ref());
    checkpoint(
        summary,
        prep.tokens_before,
        None,
        tail,
        &prep.file_ops,
        active_checklist,
    )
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
    fn local_pruning_keeps_the_edited_file_when_other_reads_free_enough_space() {
        let mut prep = preparation();
        prep.file_ops.edited.insert("old.rs".into());
        prep.turn_prefix_messages.push(call("unrelated.rs"));
        prep.turn_prefix_messages
            .push(result("unrelated.rs", "x".repeat(50_000)));
        prep.tokens_before = 24_000;
        assert!(prune(&mut prep, 18_000));
        let results = prep
            .messages_to_summarize
            .iter()
            .chain(&prep.turn_prefix_messages)
            .filter_map(|m| match m {
                AgentMessage::ToolResult(t) => Some(Content::text_only(&t.content, "").len()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(results[0] > 30_000 && results[1] < MIN_RESULT_BYTES);
    }

    #[test]
    fn checkpoint_drops_obsolete_full_reads_but_not_distinct_ranges_or_failed_refreshes() {
        for (partial, failed, superseded) in [
            (false, false, true),
            (true, false, false),
            (false, true, false),
        ] {
            let mut prep = preparation();
            let AgentMessage::Assistant(turn) = &mut prep.retained_tail[0] else {
                panic!()
            };
            let Content::ToolCall(read) = &mut turn.content[0] else {
                panic!()
            };
            read.arguments = serde_json::json!({"path":"old.rs"});
            if partial {
                read.arguments["offset"] = 5.into();
            }
            let AgentMessage::ToolResult(result) = &mut prep.retained_tail[1] else {
                panic!()
            };
            result.is_error = failed;
            let tail = prep.retained_tail.clone();
            assert!(prune(&mut prep, 12_000));
            assert_eq!(prep.retained_tail, tail);
            let old = prep
                .messages_to_summarize
                .iter()
                .chain(&prep.turn_prefix_messages)
                .find_map(|m| match m {
                    AgentMessage::ToolResult(t) => Some(Content::text_only(&t.content, "")),
                    _ => None,
                })
                .unwrap();
            assert_eq!(old.contains("superseded"), superseded);
            assert_eq!(old.contains("head"), !superseded);
        }
    }

    #[test]
    fn never_shortens_errors_stateful_tools_or_unconsumed_output() {
        let mut msg = result("id", "e".repeat(3000));
        let AgentMessage::ToolResult(t) = &mut msg else {
            panic!()
        };
        t.is_error = true;
        assert_eq!(shorten(&mut msg, false), None);
        let AgentMessage::ToolResult(t) = &mut msg else {
            panic!()
        };
        t.is_error = false;
        t.tool_name = "edit".into();
        assert_eq!(shorten(&mut msg, false), None);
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
