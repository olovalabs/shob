//! Mirrors `findValidCutPoints`/`findTurnStartIndex`/`findCutPoint` from
//! `packages/agent/src/harness/compaction/compaction.ts` (lines 312–422).
//!
//! A "valid cut point" is an entry index at which it is safe to *start
//! retaining* history: a turn-starting message (user, assistant, bashExecution,
//! custom, branchSummary, compactionSummary) — **NEVER a toolResult**, whose
//! meaning depends on a preceding assistant tool call — or a `branch_summary`
//! entry. `find_cut_point` then walks back from the end accumulating estimated
//! tokens until the recent-context budget is met, and picks the smallest valid
//! cut at or beyond that index; if the cut lands inside a turn (a non-user
//! message) it also returns the turn's start so compaction can summarize the
//! turn prefix separately (the split-turn two-LLM-call path, invariant §10).

use std::collections::HashSet;

use agent::message::AgentMessage;
use ai::types::Content;

use crate::compaction::tokens::estimate_tokens;
use crate::messages::{
    BASH_EXECUTION_ROLE, BRANCH_SUMMARY_ROLE, COMPACTION_SUMMARY_ROLE, CUSTOM_ROLE,
};
use crate::session::types::Entry;

// Run the same cut algorithm on projected history and on public entry ranges
// without manufacturing a second tree of synthetic entries.
#[derive(Clone, Copy)]
enum Row<'a> {
    Message(&'a AgentMessage),
    BranchSummary,
    Compaction,
    State,
}

fn row(entry: &Entry) -> Row<'_> {
    match entry {
        Entry::Message(m) => Row::Message(&m.message),
        Entry::BranchSummary(_) => Row::BranchSummary,
        Entry::Compaction(_) => Row::Compaction,
        _ => Row::State,
    }
}

fn valid_cuts<'a>(start: usize, end: usize, at: impl Fn(usize) -> Row<'a>) -> Vec<usize> {
    let mut cuts = Vec::new();
    let mut pending = HashSet::new();
    for i in start..end {
        let item = at(i);
        let valid = match item {
            Row::BranchSummary
            | Row::Message(AgentMessage::User(_) | AgentMessage::Assistant(_)) => true,
            Row::Message(AgentMessage::Custom(c)) => matches!(
                c.role.as_str(),
                BASH_EXECUTION_ROLE | CUSTOM_ROLE | BRANCH_SUMMARY_ROLE | COMPACTION_SUMMARY_ROLE
            ),
            _ => false,
        };
        // An injected message between parallel results is not a safe cut.
        if valid && pending.is_empty() {
            cuts.push(i);
        }
        match item {
            Row::Message(AgentMessage::Assistant(a)) => {
                for block in &a.content {
                    if let Content::ToolCall(call) = block {
                        pending.insert(call.id.as_str());
                    }
                }
            }
            Row::Message(AgentMessage::ToolResult(t)) => {
                pending.remove(t.tool_call_id.as_str());
            }
            Row::Compaction => pending.clear(),
            _ => {}
        }
    }
    cuts
}

/// Collect the indices in `[start_index, end_index)` that are valid cut points.
/// Mirrors `findValidCutPoints`.
pub fn find_valid_cut_points(
    entries: &[Entry],
    start_index: usize,
    end_index: usize,
) -> Vec<usize> {
    valid_cuts(start_index, end_index.min(entries.len()), |i| {
        row(&entries[i])
    })
}

/// Find the user-visible message that starts the turn containing `entry_index`.
/// Mirrors `findTurnStartIndex`: walk back to the first `branch_summary`, or a
/// message whose role is `user`/`bashExecution`; return `-1` (here `None`) if
/// none found before `start_index`.
pub fn find_turn_start_index(
    entries: &[Entry],
    entry_index: usize,
    start_index: usize,
) -> Option<usize> {
    (start_index..=entry_index)
        .rev()
        .find(|&i| starts_turn(row(&entries[i])))
}

fn starts_turn(item: Row<'_>) -> bool {
    match item {
        Row::BranchSummary | Row::Message(AgentMessage::User(_)) => true,
        Row::Message(AgentMessage::Custom(c)) => {
            matches!(c.role.as_str(), BASH_EXECUTION_ROLE | BRANCH_SUMMARY_ROLE)
        }
        _ => false,
    }
}

/// Cut point selected for compaction. Mirrors `CutPointResult`. Fields use
/// `Option<usize>` where TS uses `-1` as "no turn start".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CutPointResult {
    /// Index of the first entry retained after compaction.
    pub first_kept_entry_index: usize,
    /// Index of the turn-start entry when the cut splits a turn.
    pub turn_start_index: Option<usize>,
    /// Whether the selected cut point splits an in-progress turn.
    pub is_split_turn: bool,
}

/// Find the compaction cut point that keeps approximately the requested
/// recent-token budget. Mirrors `findCutPoint`.
pub fn find_cut_point(
    entries: &[Entry],
    start_index: usize,
    end_index: usize,
    keep_recent_tokens: i64,
) -> CutPointResult {
    select_cut(
        start_index,
        end_index.min(entries.len()),
        keep_recent_tokens,
        |i| row(&entries[i]),
    )
}

pub(super) fn message_cut_point(
    messages: &[AgentMessage],
    keep_recent_tokens: i64,
) -> CutPointResult {
    select_cut(0, messages.len(), keep_recent_tokens, |i| {
        Row::Message(&messages[i])
    })
}

fn select_cut<'a>(
    start_index: usize,
    end_index: usize,
    keep_recent_tokens: i64,
    at: impl Fn(usize) -> Row<'a>,
) -> CutPointResult {
    let cut_points = valid_cuts(start_index, end_index, &at);

    if cut_points.is_empty() {
        return CutPointResult {
            first_kept_entry_index: start_index,
            turn_start_index: None,
            is_split_turn: false,
        };
    }

    let mut accumulated_tokens = 0i64;
    let mut cut_index = cut_points[0];

    for i in (start_index..end_index).rev() {
        let Row::Message(message) = at(i) else {
            continue;
        };
        accumulated_tokens += estimate_tokens(message);
        if accumulated_tokens >= keep_recent_tokens {
            // An oversized final tool batch has no later cut. Retain its
            // assistant and results, not the entire conversation.
            let next = cut_points.partition_point(|&c| c < i);
            cut_index = cut_points[next.min(cut_points.len() - 1)];
            break;
        }
    }

    let turn_start_index = if starts_turn(at(cut_index)) {
        None
    } else {
        cut_points
            .iter()
            .rev()
            .copied()
            .find(|&i| i < cut_index && starts_turn(at(i)))
    };
    while cut_index > start_index && matches!(at(cut_index - 1), Row::State) {
        cut_index -= 1;
    }
    let is_split_turn = turn_start_index.is_some();

    CutPointResult {
        first_kept_entry_index: cut_index,
        turn_start_index,
        is_split_turn,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::types::{EntryBase, MessageEntry};
    use ai::types::{UserContent, UserMessage};

    fn base(seq: u64) -> EntryBase {
        EntryBase {
            entry_type: "message".into(),
            id: format!("e{seq}"),
            seq,
            parent_id: None,
            timestamp: seq as i64,
        }
    }

    fn user_msg(text: &str, seq: u64) -> Entry {
        Entry::Message(MessageEntry {
            base: base(seq),
            message: AgentMessage::User(UserMessage::new(
                UserContent::Text(text.into()),
                seq as i64,
            )),
            terminate: None,
        })
    }

    #[test]
    fn no_cut_points_returns_start() {
        // Empty slice → start_index == end_index == 0.
        let r = find_cut_point(&[], 0, 0, 100);
        assert_eq!(r.first_kept_entry_index, 0);
        assert!(!r.is_split_turn);
    }

    #[test]
    fn valid_cut_points_exclude_tool_result() {
        // user, assistant(toolCall implicit), toolResult, user.
        let mut assistant =
            ai::types::AssistantMessage::empty(ai::types::Api::Faux, "faux", "faux", 2);
        assistant.stop_reason = ai::types::StopReason::Stop;
        let entries = vec![
            user_msg("hi", 1),
            Entry::Message(MessageEntry {
                base: base(2),
                message: AgentMessage::Assistant(Box::new(assistant)),
                terminate: None,
            }),
            Entry::Message(MessageEntry {
                base: base(3),
                message: AgentMessage::ToolResult(Box::new(ai::types::ToolResultMessage {
                    role: ai::types::ToolResultRole,
                    tool_call_id: "c1".into(),
                    tool_name: "read".into(),
                    content: vec![ai::types::Content::text("out")],
                    details: None,
                    usage: None,
                    added_tool_names: Vec::new(),
                    is_error: false,
                    timestamp: 3,
                })),
                terminate: None,
            }),
            user_msg("again", 4),
        ];
        let cuts = find_valid_cut_points(&entries, 0, entries.len());
        // indices 0 (user), 1 (assistant), 3 (user) — NOT 2 (toolResult).
        assert_eq!(cuts, vec![0, 1, 3]);

        let mut entries = entries;
        let Entry::Message(call) = &mut entries[1] else {
            unreachable!()
        };
        let AgentMessage::Assistant(a) = &mut call.message else {
            unreachable!()
        };
        a.content = vec![
            Content::tool_call("c1", "read", serde_json::json!({})),
            Content::tool_call("c2", "read", serde_json::json!({})),
        ];
        let mut result = entries[2].clone();
        let Entry::Message(m) = &mut result else {
            unreachable!()
        };
        let AgentMessage::ToolResult(tool) = &mut m.message else {
            unreachable!()
        };
        tool.tool_call_id = "c2".into();
        entries.push(result);
        assert_eq!(
            find_valid_cut_points(&entries, 0, entries.len()),
            vec![0, 1]
        );
        let cut = find_cut_point(&entries, 0, entries.len(), 1);
        assert_eq!(cut.first_kept_entry_index, 1);
        assert_eq!(cut.turn_start_index, Some(0));
        entries.push(user_msg("next", 6));
        assert_eq!(
            find_cut_point(&entries, 0, entries.len(), 1).first_kept_entry_index,
            5
        );
    }
}
