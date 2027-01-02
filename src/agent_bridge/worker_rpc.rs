use super::{AgentEvent, RpcTurn, Value};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};

pub(super) const RECORD_LIMIT: u64 = 32 * 1024 * 1024;

pub(super) fn handshake(pipe: &mut impl Write, subagents: bool) -> io::Result<()> {
    pipe.write_all(concat!(
        "{\"type\":\"negotiate_protocol\",\"protocolVersion\":2,\"id\":\"shob-protocol\"}\n",
        r#"{"type":"set_event_filter","id":"shob-stream","messageUpdates":"delta","events":["agent_start","message_start","message_update","message_end","queue_update","tool_execution_start","tool_execution_update","tool_execution_end","auto_retry_start","auto_retry_end","retry_fallback_succeeded","compaction_start","compaction_end","extension_error","ttsr_triggered","advisor_catchup_start","advisor_catchup_end"]}"#,
        "\n",
    ).as_bytes())?;
    if subagents {
        pipe.write_all(b"{\"type\":\"set_subagent_subscription\",\"id\":\"shob-subagents\",\"level\":\"events\"}\n")?;
    }
    pipe.write_all(b"{\"type\":\"get_available_commands\",\"id\":\"shob-hook\"}\n")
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

#[derive(Default)]
pub(super) struct WorkerStreams {
    children: HashMap<String, WorkerStream>,
    launches: HashSet<String>,
    routes: HashMap<String, WorkerRoute>,
}

struct WorkerRoute {
    launch: String,
    detached: bool,
}

#[derive(Default)]
struct WorkerStream {
    run: RpcTurn,
    previews: crate::acp_session::NestedPreviews,
}

impl WorkerStreams {
    const MAX_ACTIVE: usize = 128;

    fn stream(&mut self, id: &str) -> Option<&mut WorkerStream> {
        if id.is_empty() || id.len() > 512 {
            return None;
        }
        if self.children.len() < Self::MAX_ACTIVE && !self.children.contains_key(id) {
            self.children.insert(id.to_owned(), WorkerStream::default());
        }
        self.children.get_mut(id)
    }

    pub(super) fn clear(&mut self) {
        self.routes.retain(|_, route| route.detached);
        self.children.retain(|id, _| self.routes.contains_key(id));
        self.launches.clear();
    }

    pub(super) fn delta(&mut self, id: String, event: AgentEvent) -> Option<AgentEvent> {
        self.stream(&id)?.run.observe_delta(&event);
        Some(AgentEvent::WorkerEvent {
            id,
            event: Box::new(event),
        })
    }

    pub(super) fn decode(
        &mut self,
        record: &Value,
        session: Option<&std::path::Path>,
    ) -> Option<Vec<AgentEvent>> {
        match record["type"].as_str()? {
            "subagent_event" => {
                let payload = &record["payload"];
                let id = payload["id"].as_str()?;
                let stream = self.stream(id)?;
                return Some(
                    stream
                        .decode(&payload["event"])
                        .into_iter()
                        .map(|event| AgentEvent::WorkerEvent {
                            id: id.to_owned(),
                            event: Box::new(event),
                        })
                        .collect(),
                );
            }
            "subagent_lifecycle" | "subagent_progress" => {
                let payload = &record["payload"];
                let entry = payload.get("progress").unwrap_or(payload);
                let id = entry["id"].as_str()?;
                if id.is_empty() || id.len() > 512 {
                    return None;
                }
                let lifecycle = record["type"] == "subagent_lifecycle";
                if lifecycle {
                    self.children.remove(id);
                }
                let detached = payload["detached"] == true;
                let route = self.routes.get(id).or_else(|| {
                    id.rsplit_once('.')
                        .and_then(|(parent, _)| self.routes.get(parent))
                });
                let owner = payload["parentToolCallId"]
                    .as_str()
                    .filter(|s| !s.is_empty());
                let (launch, detached) = if let Some(route) = route {
                    (route.launch.clone(), detached || route.detached)
                } else {
                    // An inline eval cell owns its own display, not a root task row.
                    let owner = owner.filter(|owner| detached || self.launches.contains(*owner))?;
                    (owner.to_owned(), detached)
                };
                if lifecycle && entry["status"] != "started" {
                    self.routes.remove(id);
                } else if self.routes.len() < Self::MAX_ACTIVE && !self.routes.contains_key(id) {
                    self.routes.insert(
                        id.to_owned(),
                        WorkerRoute {
                            launch: launch.clone(),
                            detached,
                        },
                    );
                }
                let mut workers = crate::subagent_chat::runtime_workers(payload, session);
                if detached {
                    workers.iter_mut().for_each(|worker| worker.detached = true);
                }
                return Some(vec![AgentEvent::Subagents {
                    tool_id: launch,
                    workers,
                }]);
            }
            "tool_execution_start"
                if matches!(record["toolName"].as_str(), Some("task" | "subagent")) =>
            {
                if let Some(id) = record["toolCallId"].as_str()
                    && self.launches.len() < Self::MAX_ACTIVE
                {
                    self.launches.insert(id.to_owned());
                }
            }
            "tool_execution_end"
                if matches!(record["toolName"].as_str(), Some("task" | "subagent")) =>
            {
                if let Some(id) = record["toolCallId"].as_str() {
                    self.launches.remove(id);
                }
            }
            _ => {}
        }
        tools(record, session)
    }
}

impl WorkerStream {
    fn decode(&mut self, record: &Value) -> Vec<AgentEvent> {
        let preview = self.previews.observe(record);
        if record["parentToolCallId"].is_string() {
            return Vec::new();
        }
        let message = &record["message"];
        match record["type"].as_str() {
            Some("message_start") if message["role"] == "user" => {
                let text = crate::subagent_chat::message_text(message, crate::ChatRole::User);
                if text.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![AgentEvent::WorkerPrompt(text)]
                }
            }
            Some("message_start" | "message_update") => self.run.decode(record, None),
            Some("message_end") if message["role"] == "assistant" => {
                let mut events = self.run.finish_message(message);
                events.push(AgentEvent::Done);
                events
            }
            Some("tool_execution_start" | "tool_execution_update" | "tool_execution_end") => {
                let mut events =
                    tools(record, None).unwrap_or_else(|| self.run.decode(record, None));
                if let Some(preview) = preview {
                    events.insert(0, preview);
                }
                events
            }
            _ => Vec::new(),
        }
    }
}

fn tools(record: &Value, session: Option<&std::path::Path>) -> Option<Vec<AgentEvent>> {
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
            // Background snapshots keep arriving after the launch tool has ended.
            // A ToolUpdate would create a second, permanently running tool card.
            let mut events = Vec::with_capacity(2);
            if record["type"] != "tool_execution_update"
                && let Some(event) = super::decode_tool_event(record)
            {
                events.push(event);
            }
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

    fn child(streams: &mut WorkerStreams, id: &str, event: Value) -> Vec<AgentEvent> {
        let frame = json!({"type":"subagent_event","payload":{"id":id,"event":event}});
        streams
            .decode(&frame, None)
            .unwrap()
            .into_iter()
            .map(|wrapped| {
                let AgentEvent::WorkerEvent { id: owner, event } = wrapped else {
                    panic!("child event escaped to the parent");
                };
                assert_eq!(owner, id);
                *event
            })
            .collect()
    }

    #[test]
    fn interleaved_workers_reconcile_only_their_own_assistant_message() {
        let mut streams = WorkerStreams::default();
        let mut feed = |id: &str, event| child(&mut streams, id, event);
        let user = json!({"role":"user","content":[{"type":"text","text":"check"},{"type":"image","data":"ignored"},{"type":"text","text":"this"}]});
        assert!(matches!(
            &feed("A", json!({"type":"message_start","message":user}))[..],
            [AgentEvent::WorkerPrompt(text)] if text == "check\n\nthis"
        ));
        assert!(feed("A", json!({"type":"message_end","message":user})).is_empty());
        let delta = |kind, text| json!({"type":"message_update","assistantMessageEvent":{"type":kind,"delta":text}});
        let end = |text| json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":text}],"usage":{"output":7}}});
        assert!(matches!(
            &feed("A", delta("thinking_delta", "why"))[..],
            [AgentEvent::Thinking(text)] if text == "why"
        ));
        feed("A", delta("text_delta", "ca"));
        feed("B", delta("text_delta", "other"));
        assert!(matches!(
            &feed("A", end("café"))[..],
            [AgentEvent::Text(text), AgentEvent::Done] if text == "fé"
        ));
        assert!(matches!(&feed("B", end("other"))[..], [AgentEvent::Done]));
        assert!(matches!(
            &feed("A", end("next"))[..],
            [AgentEvent::Text(text), AgentEvent::Done] if text == "next"
        ));
        for kind in [
            "agent_settled",
            "usage_update",
            "auto_retry_start",
            "extension_error",
        ] {
            assert!(feed("A", json!({"type":kind,"usage":{"output":9}})).is_empty());
        }
    }

    #[test]
    fn worker_drafts_execution_and_supplements_stay_scoped() {
        let mut streams = WorkerStreams::default();
        let mut feed = |event| child(&mut streams, "A", event);
        let update =
            |event| json!({"type":"message_update","messageId":"m","assistantMessageEvent":event});
        feed(update(
            json!({"type":"toolcall_start","contentIndex":0,"block":{"id":"edit","name":"write"}}),
        ));
        let input = json!({"path":"a.rs","content":"abc"});
        assert!(matches!(
            &feed(update(json!({"type":"toolcall_delta","contentIndex":0,"delta":input.to_string()})))[..],
            [AgentEvent::ToolDraft { tool_id, .. }] if tool_id == "edit"
        ));
        assert!(matches!(
            &feed(json!({"type":"tool_execution_start","toolCallId":"edit","toolName":"write","args":input}))[..],
            [AgentEvent::ToolStart { id: Some(id), .. }] if id == "edit"
        ));
        assert!(matches!(
            &feed(json!({"type":"tool_execution_end","toolCallId":"edit","toolName":"write",
                "result":{"details":{"path":"a.rs","diff":"+abc"}}}))[..],
            [AgentEvent::ToolDiff { files, .. }, AgentEvent::ToolEnd { .. }] if files[0].1 == "+abc"
        ));
        assert!(matches!(
            &feed(json!({"type":"tool_execution_update","toolCallId":"sh","toolName":"bash",
                "partialResult":{"content":[{"type":"text","text":"live"}]}}))[..],
            [AgentEvent::ToolUpdate { output, .. }] if output == "live"
        ));
        assert!(matches!(
            &feed(json!({"type":"tool_execution_end","toolCallId":"sh","toolName":"bash",
                "result":{"details":{"exitCode":7}},"isError":true}))[..],
            [AgentEvent::ToolEnd { failed: true, .. }, AgentEvent::ShellResult { outcome, .. }] if outcome.exit_code == Some(7)
        ));
    }

    #[test]
    fn lifecycle_releases_worker_state_and_reused_ids_do_not_inherit_text() {
        let mut streams = WorkerStreams::default();
        let delta = json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"prefix"}});
        for n in 0..WorkerStreams::MAX_ACTIVE {
            child(&mut streams, &n.to_string(), delta.clone());
        }
        assert!(streams.stream("overflow").is_none());
        assert!(
            streams
                .decode(
                    &json!({"type":"subagent_lifecycle","payload":{"id":"0","status":"completed"}}),
                    None,
                )
                .is_none()
        );
        let end = json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"prefix again"}]}});
        assert!(matches!(
            &child(&mut streams, "0", end)[..],
            [AgentEvent::Text(text), AgentEvent::Done] if text == "prefix again"
        ));
    }

    #[test]
    fn inline_task_progress_and_completion_are_scoped_to_the_launch() {
        let mut streams = WorkerStreams::default();
        streams.decode(
            &json!({"type":"tool_execution_start","toolName":"task","toolCallId":"launch"}),
            None,
        );
        let progress = json!({"type":"subagent_progress","payload":{"parentToolCallId":"launch","detached":false,
            "progress":{"id":"A","status":"running","toolCount":1,"stage":"Reading"}}});
        let events = streams.decode(&progress, None).unwrap();
        assert!(
            matches!(&events[..], [AgentEvent::Subagents { workers, .. }]
            if workers[0].activity.as_deref() == Some("1 tool · Reading"))
        );
        let end = json!({"type":"subagent_lifecycle","payload":{"id":"A","parentToolCallId":"launch","status":"completed"}});
        assert!(
            matches!(&streams.decode(&end, None).unwrap()[..], [AgentEvent::Subagents { workers, .. }]
            if workers[0].status_label() == "Completed")
        );
        streams.decode(
            &json!({"type":"tool_execution_end","toolName":"task","toolCallId":"launch"}),
            None,
        );
        assert!(streams.decode(&progress, None).is_none());
    }

    #[test]
    fn detached_subagent_progress_updates_the_launch_without_interrupting_parent_text() {
        let session = Some(std::path::Path::new("/sessions/parent.jsonl"));
        let mut messages = Vec::new();
        let mut streams = WorkerStreams::default();
        let mut feed = |frame: Value| {
            for event in streams.decode(&frame, session).unwrap() {
                crate::push_chat_event(&mut messages, event);
            }
        };
        feed(
            json!({"type":"tool_execution_end","toolName":"task","toolCallId":"launch",
            "result":{"details":{"progress":[{"id":"A","status":"pending"},{"id":"B","status":"pending"}]}}}),
        );
        feed(
            json!({"type":"subagent_progress","payload":{"detached":true,"parentToolCallId":"launch",
            "progress":{"id":"A","status":"running","currentToolIntent":"Inspecting files"}}}),
        );
        feed(
            json!({"type":"subagent_lifecycle","payload":{"detached":true,"parentToolCallId":"launch",
            "id":"B","status":"aborted"}}),
        );
        feed(
            json!({"type":"tool_execution_update","toolName":"task","toolCallId":"launch",
            "partialResult":{"details":{"progress":[{"id":"B","status":"running"}]}}}),
        );
        assert_eq!(messages.len(), 1);
        let rows = crate::subagent_chat::rows(&messages);
        assert_eq!(rows[0].worker.activity.as_deref(), Some("Inspecting files"));
        assert_eq!(rows[1].worker.status_label(), "Cancelled");
        assert!(
            streams
                .decode(
                    &json!({"type":"subagent_lifecycle","payload":{
            "detached":true,"id":"orphan","status":"started"}}),
                    session
                )
                .is_none()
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
