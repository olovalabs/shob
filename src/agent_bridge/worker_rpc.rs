use super::{AgentEvent, RpcTurn, Value};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::io::{self, Write};

pub(super) const RECORD_LIMIT: u64 = 32 * 1024 * 1024;

pub(super) fn handshake(pipe: &mut impl Write) -> io::Result<()> {
    pipe.write_all(concat!(
        "{\"type\":\"negotiate_protocol\",\"protocolVersion\":2,\"id\":\"shob-protocol\"}\n",
        r#"{"type":"set_event_filter","id":"shob-stream","messageUpdates":"delta","events":["agent_start","message_start","message_update","message_end","queue_update","tool_execution_start","tool_execution_update","tool_execution_end","auto_retry_start","auto_retry_end","retry_fallback_succeeded","compaction_start","compaction_end","extension_error"]}"#,
        "\n{\"type\":\"get_available_commands\",\"id\":\"shob-hook\"}\n",
    ).as_bytes())
}

// Shob v2 splits large results across consecutive base64 frames. Never pass a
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
    pub(super) fn in_progress(&self) -> bool {
        self.next != 0
    }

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
    prompt: u64,
    state: TurnState,
}

#[derive(Default)]
enum TurnState {
    #[default]
    AwaitingResult,
    AwaitingSettlement(Outcome),
    Finished,
}

enum Outcome {
    Completed,
    Aborted,
    Failed(String),
}

impl Completion {
    // session_settled is unkeyed. Only honor it after the current prompt's
    // correlated result says that the session still has background work.
    pub(super) fn observe(
        &mut self,
        record: &Value,
        prompt: u64,
        run: &mut RpcTurn,
        cancelled: bool,
    ) -> Result<Option<Vec<AgentEvent>>, &'static str> {
        let kind = match record["type"].as_str() {
            Some("response")
                if record["command"] == "prompt" || record["command"] == "shob_plan_prompt" =>
            {
                "response"
            }
            Some(kind @ ("prompt_result" | "session_settled" | "agent_settled")) => kind,
            _ => return Ok(None),
        };
        if self.prompt != prompt {
            self.prompt = prompt;
            self.state = TurnState::AwaitingResult;
        }
        let request_id = record["id"]
            .as_str()
            .and_then(|id| id.strip_prefix("shob-"))
            .and_then(|id| id.parse::<u64>().ok());
        let outcome = match kind {
            "session_settled" if matches!(self.state, TurnState::AwaitingSettlement(_)) => {
                let TurnState::AwaitingSettlement(outcome) =
                    std::mem::replace(&mut self.state, TurnState::Finished)
                else {
                    unreachable!()
                };
                outcome
            }
            "prompt_result" | "response"
                if prompt != 0
                    && request_id == Some(prompt)
                    && matches!(self.state, TurnState::AwaitingResult) =>
            {
                if kind == "response" {
                    match record["success"].as_bool() {
                        Some(true) if record["data"]["agentInvoked"] == false => Outcome::Completed,
                        Some(true) => return Ok(Some(Vec::new())),
                        Some(false) => Outcome::Failed(
                            record["error"]
                                .as_str()
                                .unwrap_or("Shob rejected the prompt")
                                .into(),
                        ),
                        None => return Err("Invalid Shob prompt acknowledgement"),
                    }
                } else {
                    let outcome = match record["status"].as_str() {
                        Some("completed") => Outcome::Completed,
                        Some("aborted") => Outcome::Aborted,
                        Some("error") => Outcome::Failed(
                            record["error"]["message"]
                                .as_str()
                                .unwrap_or("Shob request failed")
                                .into(),
                        ),
                        _ => return Err("Invalid Shob prompt result status"),
                    };
                    match record["sessionSettled"].as_bool() {
                        Some(true) => outcome,
                        Some(false) => {
                            self.state = TurnState::AwaitingSettlement(outcome);
                            return Ok(Some(Vec::new()));
                        }
                        None => return Err("Shob prompt result is missing its settlement flag"),
                    }
                }
            }
            _ => return Ok(Some(Vec::new())),
        };
        self.state = TurnState::Finished;
        let events = run.settle(cancelled || matches!(outcome, Outcome::Aborted));
        if let Outcome::Failed(error) = outcome
            && !cancelled
        {
            return Ok(Some(vec![AgentEvent::Error(error), AgentEvent::Done]));
        }
        Ok(Some(events))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_old_omp_worker_cannot_turn_an_unsupported_plan_into_build() {
        let mut completion = Completion::default();
        let mut run = RpcTurn::default();
        let rejected = json!({
            "type":"response", "id":"shob-1", "command":"shob_plan_prompt",
            "success":false, "error":"Unknown command: shob_plan_prompt"
        });
        assert!(matches!(
            completion.observe(&rejected, 1, &mut run, false).unwrap().as_deref(),
            Some([AgentEvent::Error(error), AgentEvent::Done]) if error.contains("Unknown command")
        ));
    }

    #[test]
    fn prompt_result_waits_for_background_work_and_ignores_stale_settlement() {
        let mut state = Completion::default();
        let mut run = RpcTurn::default();
        let mut feed = |prompt, frame: Value, cancelled| {
            state
                .observe(&frame, prompt, &mut run, cancelled)
                .map(Option::unwrap)
        };
        let settled = json!({"type":"session_settled"});
        let ack = |id, invoked| json!({"type":"response","command":"prompt","id":id,"success":true,"data":{"agentInvoked":invoked}});
        let result = |id, status, settled| json!({"type":"prompt_result","id":id,"status":status,"error":{"message":"busy"},"sessionSettled":settled});
        assert!(feed(2, ack("shob-1", false), false).unwrap().is_empty());
        assert!(feed(2, ack("shob-2", true), false).unwrap().is_empty());
        assert!(feed(2, settled.clone(), false).unwrap().is_empty());
        assert!(
            feed(2, result("shob-2", "error", false), false)
                .unwrap()
                .is_empty()
        );
        assert!(
            feed(2, result("shob-2", "completed", true), false)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            &feed(2, settled.clone(), false).unwrap()[..],
            [AgentEvent::Error(e), AgentEvent::Done] if e == "busy"
        ));
        assert!(
            feed(2, result("shob-2", "completed", true), false)
                .unwrap()
                .is_empty()
        );
        assert!(feed(3, settled, false).unwrap().is_empty());
        assert!(matches!(
            &feed(3, result("shob-3", "completed", true), true).unwrap()[..],
            [AgentEvent::Cancelled, AgentEvent::Done]
        ));
        assert!(matches!(
            &feed(4, ack("shob-4", false), false).unwrap()[..],
            [AgentEvent::Done]
        ));
        assert!(matches!(
            &feed(5, json!({"type":"response","command":"prompt","id":"shob-5","success":false,"error":"admission rejected"}), false).unwrap()[..],
            [AgentEvent::Error(error), AgentEvent::Done] if error == "admission rejected"
        ));
        assert!(
            feed(
                6,
                json!({"type":"prompt_result","id":"shob-6","status":"completed"}),
                false
            )
            .is_err()
        );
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
