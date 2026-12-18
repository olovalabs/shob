//! Bounded, display-only projections of Shob's pre-execution tool-call stream.
use crate::{agent_bridge::AgentEvent, chat_diff};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_OPEN: usize = 8;
const MAX_INPUT: usize = 48 * 1024;
const REFRESH: Duration = Duration::from_millis(33);

#[derive(Clone)]
pub(crate) struct Draft {
    pub(crate) preview: Arc<chat_diff::Preview>,
}

impl std::fmt::Debug for Draft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Draft")
            .field("files", &self.preview.files.len())
            .finish()
    }
}

impl Draft {
    pub(crate) fn retained_bytes(&self) -> usize {
        self.preview
            .files
            .iter()
            .map(|file| {
                file.path.len()
                    + file.patch.len()
                    + file
                        .rows
                        .iter()
                        .map(|row| row.text.len() + std::mem::size_of::<chat_diff::Row>())
                        .sum::<usize>()
            })
            .sum()
    }
}

#[derive(Default)]
pub(crate) struct Stream {
    open: HashMap<usize, Call>,
    issued: Vec<String>,
}

struct Call {
    message: Option<String>,
    id: String,
    name: String,
    raw: bool,
    input: String,
    truncated: bool,
    published: Option<(Instant, usize, bool)>,
}

impl Call {
    fn snapshot(&mut self, now: Instant, flush: bool) -> Option<AgentEvent> {
        if self.published.is_some_and(|(then, len, truncated)| {
            (len == self.input.len() && truncated == self.truncated)
                || (!flush && now.saturating_duration_since(then) < REFRESH)
        }) {
            return None;
        }
        self.published = Some((now, self.input.len(), self.truncated));
        let args = if self.raw {
            serde_json::json!({ "input": &self.input })
        } else {
            partial_args(&self.input)?
        };
        let mut preview = chat_diff::Preview::draft_input(&self.name, &args)?;
        // Special writes (e.g. to Shob's reply, process or peer URLs) are not
        // source files. A pathless write may still turn into one of those.
        if preview.files.iter().any(|file| {
            file.path.is_empty() || file.path.contains("://") || file.path.contains('\0')
        }) {
            return None;
        }
        preview.truncated |= self.truncated;
        Some(AgentEvent::ToolDraft {
            tool_id: self.id.clone(),
            name: self.name.clone(),
            draft: Draft {
                preview: Arc::new(preview),
            },
        })
    }
}

impl Stream {
    pub(crate) fn observe(&mut self, record: &Value, now: Instant) -> Option<AgentEvent> {
        let event = &record["assistantMessageEvent"];
        let index = usize::try_from(event["contentIndex"].as_u64()?).ok()?;
        let message = record["messageId"].as_str();
        let kind = event["type"].as_str()?;
        let full = || {
            event["partial"]["content"]
                .get(index)
                .or_else(|| record["message"]["content"].get(index))
        };
        match kind {
            "toolcall_start" => {
                let block = event.get("block").or_else(full)?;
                self.start(index, message, block);
                None
            }
            "toolcall_delta" => {
                // Older full-projection versions can carry the tool's identity
                // on the first non-empty increment rather than a usable start.
                if !self.open.contains_key(&index) {
                    self.start(index, message, full()?);
                }
                let call = self
                    .open
                    .get_mut(&index)
                    .filter(|call| call.message.as_deref() == message)?;
                let delta = event["delta"].as_str()?;
                if !call.truncated {
                    let take =
                        delta.floor_char_boundary(delta.len().min(MAX_INPUT - call.input.len()));
                    call.input.push_str(&delta[..take]);
                    call.truncated = take < delta.len();
                }
                self.publish(index, now, false)
            }
            "toolcall_end" => {
                let call = self.open.get(&index)?;
                if call.message.as_deref() != message {
                    return None;
                }
                let matching = event["toolCall"]["id"]
                    .as_str()
                    .is_none_or(|id| id == call.id);
                let preview = if matching {
                    self.publish(index, now, true)
                } else {
                    None
                };
                let call = self.open.remove(&index)?;
                if matching {
                    preview
                } else if self.issued.contains(&call.id) {
                    self.forget(&call.id);
                    Some(AgentEvent::ToolDraftAbandoned { tool_id: call.id })
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn start(&mut self, index: usize, message: Option<&str>, block: &Value) -> Option<()> {
        let name = block["name"]
            .as_str()
            .filter(|name| crate::agent_bridge::is_diff_tool(name))?;
        let id = block["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 512)?;
        if self.open.len() == MAX_OPEN
            || self.open.contains_key(&index)
            || self.issued.iter().any(|issued| issued == id)
            || message.is_some_and(|message| message.len() > 512)
        {
            return None;
        }
        self.open.insert(
            index,
            Call {
                message: message.map(str::to_owned),
                id: id.into(),
                name: name.to_ascii_lowercase(),
                raw: block["customWireName"].is_string(),
                input: String::new(),
                truncated: false,
                published: None,
            },
        );
        Some(())
    }

    fn publish(&mut self, index: usize, now: Instant, flush: bool) -> Option<AgentEvent> {
        let event = self.open.get_mut(&index)?.snapshot(now, flush)?;
        if let AgentEvent::ToolDraft { tool_id, .. } = &event
            && !self.issued.contains(tool_id)
        {
            if self.issued.len() == MAX_OPEN {
                return None;
            }
            self.issued.push(tool_id.clone());
        }
        Some(event)
    }

    pub(crate) fn forget(&mut self, id: &str) {
        self.open.retain(|_, call| call.id != id);
        self.issued.retain(|issued| issued != id);
    }

    pub(crate) fn abandon(&mut self) -> impl Iterator<Item = AgentEvent> {
        self.open.clear();
        std::mem::take(&mut self.issued)
            .into_iter()
            .map(|tool_id| AgentEvent::ToolDraftAbandoned { tool_id })
    }
}

/// Close a syntactically incomplete JSON argument for rendering only. Real
/// tool dispatch still consumes Shob's own canonical arguments, not this value.
fn partial_args(source: &str) -> Option<Value> {
    match serde_json::from_str::<Value>(source) {
        Ok(value) => return value.is_object().then_some(value),
        Err(error) if !error.is_eof() => return None,
        Err(_) => (),
    }
    let bytes = source.as_bytes();
    let mut stack = Vec::new();
    let mut checkpoint = None;
    let mut offset = 0;
    let mut in_string = false;
    while offset < bytes.len() {
        match (in_string, bytes[offset]) {
            (true, b'\\') => {
                let Some(end) = escape_end(bytes, offset) else {
                    break;
                };
                offset = end;
                continue;
            }
            (_, b'"') => in_string = !in_string,
            (false, b) => match b {
                b'{' | b'[' => {
                    if stack.len() == 16 {
                        return None;
                    }
                    stack.push(if b == b'{' { '}' } else { ']' });
                    checkpoint = Some((offset + 1, stack.clone()));
                }
                b'}' | b']' => {
                    stack.pop()?;
                }
                b',' => checkpoint = Some((offset, stack.clone())),
                _ => (),
            },
            _ => (),
        }
        offset += 1;
    }
    let current = source.get(..offset)?.trim_end();
    let finish = |prefix: &str, suffix: &str, stack: &[char]| {
        let mut candidate = String::from(prefix);
        candidate.push_str(suffix);
        candidate.extend(stack.iter().rev());
        serde_json::from_str::<Value>(&candidate)
            .ok()
            .filter(Value::is_object)
    };
    if in_string {
        // Do not trim spaces that are part of the actual streamed string.
        let prefix = source.get(..offset)?;
        finish(prefix, "\"", &stack).or_else(|| finish(prefix, "\":null", &stack))
    } else if current.ends_with(':') {
        finish(current, "null", &stack)
    } else {
        finish(current.trim_end_matches(','), "", &stack)
    }
    .or_else(|| {
        let (offset, stack) = checkpoint?;
        finish(&source[..offset], "", &stack)
    })
}

fn escape_end(bytes: &[u8], slash: usize) -> Option<usize> {
    let first = *bytes.get(slash + 1)?;
    if first != b'u' {
        return matches!(
            first,
            b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't'
        )
        .then_some(slash + 2);
    }
    let quad = |start| {
        let hex = std::str::from_utf8(bytes.get(start..start + 4)?).ok()?;
        u16::from_str_radix(hex, 16).ok()
    };
    let first = quad(slash + 2)?;
    if (0xD800..=0xDBFF).contains(&first) {
        (bytes.get(slash + 6..slash + 8)? == b"\\u"
            && (0xDC00..=0xDFFF).contains(&quad(slash + 8)?))
        .then_some(slash + 12)
    } else {
        (!(0xDC00..=0xDFFF).contains(&first)).then_some(slash + 6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn start(index: usize, id: &str, name: &str) -> Value {
        json!({"type":"message_update", "messageId":"main", "assistantMessageEvent":{
            "type":"toolcall_start", "contentIndex":index, "block":{"type":"toolCall","id":id,"name":name,"arguments":{}}
        }})
    }

    fn delta(index: usize, chunk: &str) -> Value {
        json!({"type":"message_update", "messageId":"main", "assistantMessageEvent":{
            "type":"toolcall_delta", "contentIndex":index, "delta":chunk
        }})
    }

    fn preview(event: AgentEvent) -> Arc<chat_diff::Preview> {
        let AgentEvent::ToolDraft { draft, .. } = event else {
            panic!("not a draft")
        };
        draft.preview
    }

    #[test]
    fn tool_draft_preserves_open_strings_and_waits_for_unicode_escapes() {
        assert_eq!(
            partial_args(r#"{"path":"a.rs","content":"let x = 1;\u000Afoo"#).unwrap()["content"],
            "let x = 1;\nfoo"
        );
        assert_eq!(
            partial_args(r#"{"path":"a.rs","content":"line \uD83D"#).unwrap()["content"],
            "line "
        );
        assert_eq!(
            partial_args(r#"{"path":"a.rs","content":"line \uD83D\uDE00"#).unwrap()["content"],
            "line 😀"
        );
        assert_eq!(
            partial_args(r#"{"path":"a.rs","content":"line "#).unwrap()["content"],
            "line "
        );
        assert_eq!(
            partial_args(r#"{"path":"a.rs","edits":[{"old_text":"before","new_text":"af"#).unwrap()
                ["edits"][0]["new_text"],
            "af"
        );
        assert!(partial_args(r#"{"path":"a.rs","content":!bad}"#).is_none());
    }

    #[test]
    fn tool_draft_rpc_coalesces_and_keeps_calls_separate() {
        let now = Instant::now();
        let mut stream = Stream::default();
        assert!(stream.observe(&start(0, "write", "write"), now).is_none());
        assert!(stream.observe(&start(1, "edit", "edit"), now).is_none());
        let first = preview(
            stream
                .observe(&delta(0, r#"{"path":"site.svelte","content":"<p>One"#), now)
                .unwrap(),
        );
        assert_eq!(first.files[0].rows[0].text.as_str(), "<p>One");
        assert!(!first.applied);
        assert!(
            stream
                .observe(&delta(0, r#"</p>\n<p>Two"#), now + Duration::from_millis(1))
                .is_none()
        );
        let editing = preview(
            stream
                .observe(
                    &delta(1, r#"{"path":"main.rs","old_text":"old","new_text":"other"#),
                    now,
                )
                .unwrap(),
        );
        assert_eq!(editing.files[0].path, "main.rs");
        assert_eq!(editing.files[0].rows[0].text.as_str(), "old");
        assert_eq!(editing.files[0].rows[1].text.as_str(), "other");

        let flush = json!({"type":"message_update", "messageId":"main", "assistantMessageEvent":{
            "type":"toolcall_end", "contentIndex":0, "toolCall":{"id":"write","name":"write"}
        }});
        let final_draft = preview(
            stream
                .observe(&flush, now + Duration::from_millis(2))
                .unwrap(),
        );
        assert_eq!(final_draft.files[0].rows[1].text.as_str(), "<p>Two");
        stream.forget("write");
        assert!(
            matches!(stream.abandon().collect::<Vec<_>>().as_slice(), [AgentEvent::ToolDraftAbandoned { tool_id }] if tool_id == "edit")
        );
    }

    #[test]
    fn tool_draft_ignores_control_urls_and_bounds_latest_code_rows() {
        let now = Instant::now();
        let mut stream = Stream::default();
        stream.observe(&start(0, "reply", "write"), now);
        assert!(
            stream
                .observe(
                    &delta(0, r#"{"path":"out://reply","content":"Not file code"#),
                    now
                )
                .is_none()
        );

        let contents = (1..=35).map(|n| format!("line {n}\n")).collect::<String>();
        let draft = chat_diff::Preview::draft_input(
            "write",
            &json!({"path":"test.rs", "content":contents}),
        )
        .unwrap();
        assert_eq!(draft.files[0].rows.len(), chat_diff::DRAFT_ROWS);
        assert_eq!(draft.files[0].rows[0].number, Some(24));
        assert_eq!(draft.files[0].rows.last().unwrap().text.as_str(), "line 35");
        assert!(draft.truncated && draft.files[0].counts.is_none());

        let payload = "[src/a.ts#AB12]\nPUT 3\n+const one = 1;\n[src/b.ts#CDEF]\nCUT 5";
        let edit = chat_diff::Preview::draft_input("edit", &json!({"input":payload})).unwrap();
        assert_eq!(edit.files.len(), 2);
        assert_eq!(edit.files[0].path, "src/a.ts");
        assert_eq!(edit.files[1].path, "src/b.ts");
        assert!(edit.files.iter().all(|file| file.counts.is_none()));
        assert!(
            edit.files[0]
                .rows
                .iter()
                .any(|row| row.text.as_str() == "const one = 1;")
        );
        assert_eq!(edit.files[1].rows[0].text.as_str(), "CUT 5");
    }

    #[test]
    fn tool_draft_history_ignores_ephemeral_events_but_keeps_execution() {
        let now = Instant::now();
        let mut stream = Stream::default();
        stream.observe(&start(0, "write", "write"), now);
        let change = stream
            .observe(
                &delta(0, r#"{"path":"site.svelte","content":"preview only"#),
                now,
            )
            .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("history.jsonl");
        let mut log = crate::conversations::Log::at_path(path.clone(), 65536);
        log.append_event(&change);
        for event in stream.abandon() {
            log.append_event(&event);
        }
        log.append_event(&AgentEvent::ToolStart {
            id: Some("write".into()),
            name: "write".into(),
            input: r#"{"path":"site.svelte","content":"real payload"}"#.into(),
        });
        log.flush();
        let saved = std::fs::read_to_string(path).unwrap();
        assert!(saved.contains("real payload"));
        assert!(!saved.contains("preview only") && !saved.contains("ToolDraft"));
    }
}
