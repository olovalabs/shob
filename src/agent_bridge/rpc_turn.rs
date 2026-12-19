use super::{AgentEvent, RpcResponseModel, Value, decode_event_with_model};

/// A run can span multiple attempts, compactions and low-level agent_end events.
#[derive(Default)]
pub(super) struct RpcTurn {
    failure: Option<String>,
    aborted: bool,
    incomplete: Option<&'static str>,
    pub(super) retrying: bool,
    text: TextProjection,
    drafts: crate::tool_draft::Stream,
}

// Corrections are rare. Never duplicate an unbounded stream or re-emit matching text.
#[derive(Default)]
struct TextProjection {
    sent: String,
    split: bool,
}

impl TextProjection {
    const LIMIT: usize = 64 * 1024;

    fn reconcile(self, message: &Value) -> Option<AgentEvent> {
        if self.split || matches!(message["stopReason"].as_str(), Some("error" | "aborted")) {
            return None;
        }
        let blocks = message["content"].as_array()?;
        let mut visible = blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str());
        let first = visible.next()?;
        let text = match visible.next() {
            None => std::borrow::Cow::Borrowed(first),
            Some(second) => {
                let mut joined = String::new();
                for part in [first, second].into_iter().chain(visible) {
                    if joined.len() + part.len() > Self::LIMIT {
                        return None;
                    }
                    joined.push_str(part);
                }
                std::borrow::Cow::Owned(joined)
            }
        };
        if text == self.sent {
            return None;
        }
        if let Some(missing) = text.strip_prefix(&self.sent) {
            return Some(AgentEvent::Text(missing.to_owned()));
        }
        (text.len() <= Self::LIMIT).then(|| AgentEvent::CorrectText {
            previous_bytes: self.sent.len(),
            text: text.into_owned(),
        })
    }
}

impl RpcTurn {
    pub(super) fn settle(&mut self, cancelled: bool) -> Vec<AgentEvent> {
        let run = std::mem::take(self);
        // abort_retry may settle with aborted:false when it wins the race with abort.
        if cancelled || run.aborted {
            vec![AgentEvent::Cancelled, AgentEvent::Done]
        } else if let Some(error) = run.failure.or_else(|| run.incomplete.map(str::to_owned)) {
            vec![AgentEvent::Error(error), AgentEvent::Done]
        } else {
            vec![AgentEvent::Done]
        }
    }

    pub(super) fn observe_delta(&mut self, event: &AgentEvent) {
        if self.text.split {
            return;
        }
        match event {
            AgentEvent::Text(delta)
                if self.text.sent.len() + delta.len() <= TextProjection::LIMIT =>
            {
                self.text.sent.push_str(delta)
            }
            AgentEvent::Text(_) => self.text.split = true,
            AgentEvent::Thinking(_) | AgentEvent::ToolDraft { .. }
                if !self.text.sent.is_empty() =>
            {
                self.text.split = true
            }
            _ => {}
        }
    }

    pub(super) fn finish_message(&mut self, message: &Value) -> Vec<AgentEvent> {
        self.aborted = message["stopReason"] == "aborted";
        self.incomplete = match message["stopReason"].as_str() {
            Some("length") => {
                Some("Agent reached the output limit before completing the response.")
            }
            Some("deferred" | "pending") => Some("Agent stopped before the response was complete."),
            _ => None,
        };
        let mut events = Vec::new();
        if self.aborted || message["stopReason"] == "error" || self.incomplete.is_some() {
            events.extend(self.drafts.abandon());
        }
        events.extend(std::mem::take(&mut self.text).reconcile(message));
        events
    }

    pub(super) fn decode(
        &mut self,
        record: &Value,
        model: Option<&RpcResponseModel>,
    ) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        match record["type"].as_str().unwrap_or_default() {
            "message_start" if record["message"]["role"] == "assistant" => {
                events.extend(self.drafts.abandon());
                self.text = TextProjection::default()
            }
            "message_update" => {
                events = decode_event_with_model(record, model);
                if let Some(draft) = self.drafts.observe(record, std::time::Instant::now()) {
                    events.push(draft);
                }
                if let Some(event) = events.first() {
                    self.observe_delta(event);
                }
            }
            "message_end" if record["message"]["role"] == "assistant" => {
                let message = &record["message"];
                events = self.finish_message(message);
                self.failure = (message["stopReason"] == "error").then(|| {
                    message["errorMessage"]
                        .as_str()
                        .unwrap_or("Agent request failed")
                        .to_owned()
                });
                events.extend(decode_event_with_model(record, model));
            }
            "tool_execution_start" | "tool_execution_end" => {
                if let Some(id) = record["toolCallId"].as_str() {
                    self.drafts.forget(id);
                }
                events = decode_event_with_model(record, model);
            }
            "auto_retry_start" | "summarization_retry_scheduled" => {
                events.extend(self.drafts.abandon());
                self.retrying = true;
                let what = if record["type"] == "auto_retry_start" {
                    "request"
                } else {
                    "summary"
                };
                events.push(AgentEvent::Status(format!(
                    "Retrying {what} ({}/{}) in {}s…",
                    record["attempt"],
                    record["maxAttempts"],
                    record["delayMs"]
                        .as_u64()
                        .unwrap_or_default()
                        .div_ceil(1000)
                )));
            }
            "auto_retry_end" => {
                self.retrying = false;
                if record["success"] == true {
                    self.failure = None;
                } else {
                    self.failure = Some(
                        record["finalError"]
                            .as_str()
                            .unwrap_or("Agent exhausted its retries")
                            .to_owned(),
                    );
                }
            }
            "retry_fallback_succeeded" => {
                if let Some(model) = record["model"].as_str() {
                    events.push(AgentEvent::Status(format!(
                        "Provider fallback responded: {model}."
                    )));
                }
            }
            "summarization_retry_attempt_start" | "summarization_retry_finished" => {
                self.retrying = false
            }
            "compaction_start" if record["reason"] != "manual" => {
                events.push(AgentEvent::Status("Compacting conversation…".into()));
            }
            "compaction_end" if record["reason"] != "manual" => {
                if record["aborted"] == true {
                    events.push(AgentEvent::Status("Context compaction cancelled.".into()));
                } else if let Some(error) = record["errorMessage"].as_str() {
                    let message = format!(
                        "Could not compact context: {}",
                        error.chars().take(300).collect::<String>()
                    );
                    if record["reason"] == "overflow" {
                        self.failure = Some(message);
                    } else {
                        events.push(AgentEvent::Status(message));
                    }
                } else if record["willRetry"] == true {
                    events.push(AgentEvent::Status(
                        "Context compacted. Retrying request…".into(),
                    ));
                } else {
                    events.push(AgentEvent::Status("Context compacted.".into()));
                }
            }
            "agent_settled" => return self.settle(record["aborted"] == true),
            _ => events = decode_event_with_model(record, model),
        }
        events
    }
}
