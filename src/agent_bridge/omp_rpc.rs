use super::{AgentEvent, PiRun, Value};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::io::{self, Write};

pub(super) const RECORD_LIMIT: u64 = 32 * 1024 * 1024;

pub(super) fn handshake(pipe: &mut impl Write) -> io::Result<()> {
    pipe.write_all(concat!(
        "{\"type\":\"negotiate_protocol\",\"protocolVersion\":2,\"id\":\"shob-protocol\"}\n",
        r#"{"type":"set_event_filter","id":"shob-stream","messageUpdates":"delta","events":["agent_start","message_start","message_update","message_end","queue_update","tool_execution_start","tool_execution_update","tool_execution_end","auto_retry_start","auto_retry_end","compaction_start","compaction_end","extension_error"]}"#,
        "\n{\"type\":\"get_available_commands\",\"id\":\"shob-hook\"}\n",
    ).as_bytes())
}

// OMP v2 splits large results across consecutive base64 frames. Never pass a
// shortened v1 snapshot to a tool, approval dialog or transcript as authoritative.
#[derive(Default)]
pub(super) struct Chunks {
    id: String,
    next: u64,
    count: u64,
    length: usize,
    bytes: Vec<u8>,
}

impl Chunks {
    pub(super) fn accept(&mut self, frame: Value) -> Result<Option<Value>, &'static str> {
        const INVALID: &str = "Invalid Shob RPC chunk sequence";
        if frame["type"] != "rpc_chunk" {
            return if self.next == 0 {
                Ok(Some(frame))
            } else {
                Err(INVALID)
            };
        }
        let id = frame["chunkId"].as_str().ok_or(INVALID)?;
        let index = frame["index"].as_u64().ok_or(INVALID)?;
        let count = frame["count"].as_u64().ok_or(INVALID)?;
        let length = frame["byteLength"].as_u64().ok_or(INVALID)?;
        if index != self.next
            || index >= count
            || id.len() > 128
            || length > RECORD_LIMIT
            || count > length
        {
            return Err(INVALID);
        }
        if index == 0 {
            self.id = id.to_owned();
            self.count = count;
            self.length = length as usize;
            self.bytes.reserve(self.length);
        } else if id != self.id || count != self.count || length != self.length as u64 {
            return Err(INVALID);
        }
        let data = frame["data"].as_str().ok_or(INVALID)?;
        if data.is_empty() || data.len() > (self.length - self.bytes.len()).div_ceil(3) * 4 {
            return Err(INVALID);
        }
        STANDARD
            .decode_vec(data, &mut self.bytes)
            .map_err(|_| INVALID)?;
        self.next += 1;
        if self.bytes.len() > self.length {
            return Err(INVALID);
        }
        if self.next < count {
            return Ok(None);
        }
        if self.bytes.len() != self.length {
            return Err(INVALID);
        }
        let value = serde_json::from_slice(&self.bytes).map_err(|_| INVALID)?;
        *self = Self::default();
        Ok(Some(value))
    }
}

pub(super) fn tools(record: &Value, session: Option<&std::path::Path>) -> Option<Vec<AgentEvent>> {
    let name = record["toolName"].as_str()?;
    let id = record["toolCallId"].as_str()?;
    let key = match record["type"].as_str()? {
        "tool_execution_start" | "tool_execution_update" => "partialResult",
        "tool_execution_end" => "result",
        _ => return None,
    };
    let details = &record[key]["details"];
    match name {
        "task" | "wait" => {
            let workers = crate::subagent_chat::structured(name, details, session);
            if workers.is_empty() {
                return None;
            }
            let mut events = super::decode_tool_event(record)
                .into_iter()
                .collect::<Vec<_>>();
            events.push(AgentEvent::Subagents {
                tool_id: id.into(),
                workers,
            });
            Some(events)
        }
        "todo" if key == "partialResult" => Some(Vec::new()),
        "todo" if record["isError"] != true => {
            use crate::agent_protocol::task_list::{NAME, Task, TaskList, TaskPhase, TaskStatus};
            let mut tasks = Vec::new();
            let mut phases = Vec::new();
            for phase in details["phases"].as_array()? {
                let start = tasks.len();
                for task in phase["tasks"].as_array().into_iter().flatten() {
                    let status = match task["status"].as_str() {
                        Some("pending") => TaskStatus::Pending,
                        Some("in_progress") => TaskStatus::InProgress,
                        Some("completed") => TaskStatus::Completed,
                        _ => continue,
                    };
                    if let Some(text) = task["content"].as_str() {
                        tasks.push(Task {
                            text: text.into(),
                            status,
                        });
                    }
                }
                if tasks.len() > start {
                    phases.push(TaskPhase {
                        name: phase["name"].as_str().unwrap_or_default().into(),
                        start,
                    });
                }
            }
            if phases.iter().all(|phase| phase.name.is_empty()) {
                phases.clear();
            }
            Some(vec![AgentEvent::ToolEnd {
                id: Some(id.into()),
                name: NAME.into(),
                output: serde_json::to_string(&TaskList { tasks, phases }).ok()?,
                failed: false,
            }])
        }
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Completion {
    waiting: bool,
    error: Option<String>,
    aborted: bool,
}

impl Completion {
    // A prompt can yield while background tasks still own the session. Conversely,
    // a late session_settled from the previous prompt must not finish the new one.
    pub(super) fn observe(
        &mut self,
        record: &Value,
        prompt: u64,
        run: &mut PiRun,
        cancelled: bool,
    ) -> Option<Vec<AgentEvent>> {
        match record["type"].as_str()? {
            "prompt_result" => {
                if record["id"]
                    .as_str()
                    .and_then(|id| id.strip_prefix("shob-"))
                    .and_then(|id| id.parse::<u64>().ok())
                    != Some(prompt)
                {
                    return Some(Vec::new());
                }
                self.aborted = record["status"] == "aborted";
                if record["status"] == "error" {
                    self.error = Some(
                        record["error"]["message"]
                            .as_str()
                            .unwrap_or("Shob request failed")
                            .to_owned(),
                    );
                }
                self.waiting = record["sessionSettled"] == false;
                if self.waiting {
                    return Some(Vec::new());
                }
            }
            "session_settled" if !self.waiting => return Some(Vec::new()),
            "session_settled" => {}
            "response"
                if record["command"] == "prompt"
                    && record["success"] == true
                    && record["data"]["agentInvoked"] == false => {}
            _ => return None,
        }
        let outcome = std::mem::take(self);
        let events = run.settle(cancelled || outcome.aborted);
        if let Some(error) = outcome.error
            && !cancelled
        {
            return Some(vec![AgentEvent::Error(error), AgentEvent::Done]);
        }
        Some(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prompt_result_waits_for_background_work_and_ignores_stale_settlement() {
        let mut state = Completion::default();
        let mut run = PiRun::default();
        let mut feed = |frame: Value| state.observe(&frame, 2, &mut run, false).unwrap();
        let settled = json!({"type":"session_settled"});
        assert!(
            feed(json!({"type":"prompt_result","id":"shob-1","status":"completed"})).is_empty()
        );
        assert!(feed(settled.clone()).is_empty());
        assert!(feed(json!({"type":"prompt_result","id":"shob-2","status":"error","error":{"message":"busy"},"sessionSettled":false})).is_empty());
        assert!(
            matches!(&feed(settled.clone())[..], [AgentEvent::Error(e), AgentEvent::Done] if e == "busy")
        );
        assert!(feed(settled).is_empty());
        assert!(matches!(
            &feed(
                json!({"type":"prompt_result","id":"shob-2","status":"aborted","sessionSettled":true})
            )[..],
            [AgentEvent::Cancelled, AgentEvent::Done]
        ));
    }

    #[test]
    fn todo_snapshots_keep_active_work_and_omit_abandoned_items() {
        let frame = json!({
            "type":"tool_execution_end","toolName":"todo","toolCallId":"list",
            "result":{"details":{"phases":[
                {"name":"Plan","tasks":[{"status":"completed","content":"scoped"}]},
                {"name":"Skip","tasks":[{"status":"abandoned","content":"discarded"}]},
                {"name":"Build","tasks":[{"status":"in_progress","content":"running"}]}]}}
        });
        let events = tools(&frame, None).unwrap();
        let [AgentEvent::ToolEnd { name, output, .. }] = &events[..] else {
            panic!()
        };
        assert_eq!(name, crate::agent_protocol::task_list::NAME);
        assert_eq!(
            serde_json::from_str::<Value>(output).unwrap(),
            json!({
                "tasks":[{"status":"completed","text":"scoped"},{"status":"in_progress","text":"running"}],
                "phases":[{"name":"Plan","start":0},{"name":"Build","start":1}]
            })
        );
    }

    #[test]
    fn chunks_preserve_split_utf8_and_reject_gaps_and_oversize() {
        let data = r#"{"text":"é"}"#.as_bytes();
        let frame = |index, bytes: &[u8]| json!({"type":"rpc_chunk","chunkId":"rpc-1","index":index,"count":2,"byteLength":data.len(),"data":STANDARD.encode(bytes)});
        let mut chunks = Chunks::default();
        assert!(chunks.accept(frame(1, &data[10..])).is_err());
        let mut huge = frame(0, &data[..10]);
        huge["byteLength"] = json!(RECORD_LIMIT + 1);
        assert!(chunks.accept(huge).is_err());
        assert!(chunks.accept(frame(0, &data[..10])).unwrap().is_none());
        assert_eq!(
            chunks.accept(frame(1, &data[10..])).unwrap(),
            Some(json!({"text":"é"}))
        );
    }
}
