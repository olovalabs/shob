use super::AgentEvent;
use serde_json::Value;

#[derive(Default)]
pub(crate) struct NestedPreviews(Vec<NestedPreview>);

struct NestedPreview {
    parent: String,
    id: String,
    preview: String,
}

impl NestedPreviews {
    pub(crate) fn observe(&mut self, message: &Value) -> Option<AgentEvent> {
        const MAX_PENDING_PREVIEWS: usize = 4 * crate::agent_protocol::MAX_CODEMODE_CALLS;
        let id = message["toolCallId"].as_str()?;
        if message["type"] == "tool_execution_end" {
            if let Some(parent) = message["parentToolCallId"].as_str() {
                if message["isError"] != true
                    && parent.len() <= 512
                    && id.len() <= 512
                    && self.0.len() < MAX_PENDING_PREVIEWS
                    && let Some(preview) = message["result"]["content"]
                        .as_array()?
                        .iter()
                        .filter_map(|item| item["text"].as_str())
                        .find_map(crate::agent_protocol::CodemodeCall::output_preview)
                {
                    self.0.push(NestedPreview {
                        parent: parent.into(),
                        id: id.into(),
                        preview,
                    });
                }
                return None;
            }
            let report = codemode_report(message, &self.0);
            self.0.retain(|entry| entry.parent != id);
            return report;
        }
        codemode_report(message, &self.0)
    }
}

fn codemode_report(message: &Value, previews: &[NestedPreview]) -> Option<AgentEvent> {
    use crate::agent_protocol::{
        CodemodeCall, CodemodeCallState, CodemodeReport, MAX_CODEMODE_CALLS,
    };

    if message["toolName"] != "codemode" || message["parentToolCallId"].is_string() {
        return None;
    }
    let (key, elapsed_ms) = match message["type"].as_str()? {
        "tool_execution_update" => ("partialResult", None),
        "tool_execution_end" => ("result", Some(message["durationMs"].as_u64().unwrap_or(0))),
        _ => return None,
    };
    let parent_id = message["toolCallId"].as_str()?;
    let calls = message[key]["details"]["calls"]
        .as_array()?
        .iter()
        .take(MAX_CODEMODE_CALLS)
        .filter_map(|call| {
            let state = match call["status"].as_str()? {
                "running" if elapsed_ms.is_none() => CodemodeCallState::Running,
                "ok" => CodemodeCallState::Completed,
                "error" => CodemodeCallState::Failed,
                "cancelled" | "running" => CodemodeCallState::Cancelled,
                _ => return None,
            };
            let arguments = call["args"]
                .as_str()
                .and_then(|args| serde_json::from_str(args).ok());
            let mut call_report = CodemodeCall::running(call["name"].as_str()?, arguments.as_ref());
            call_report.state = state;
            call_report.elapsed_ms = call["durationMs"].as_u64();
            if state == CodemodeCallState::Completed
                && let Some(id) = call["id"].as_str()
                && let Some(entry) = previews
                    .iter()
                    .find(|entry| entry.parent == parent_id && entry.id == id)
            {
                call_report.preview = Some(entry.preview.clone());
            }
            if state == CodemodeCallState::Failed
                && let Some(error) = call["error"].as_str()
            {
                call_report.set_error(error);
            }
            Some(call_report)
        })
        .collect();
    Some(AgentEvent::Codemode {
        tool_id: parent_id.to_owned(),
        report: CodemodeReport { calls, elapsed_ms },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pi_codemode_previews_follow_call_identity_not_completion_order() {
        let mut previews = NestedPreviews::default();
        for (parent, id, text) in [
            ("other", "first", "unrelated"),
            ("script", "second", "beta"),
            ("script", "first", "alpha"),
        ] {
            assert!(
                previews
                    .observe(&json!({
                        "type": "tool_execution_end", "parentToolCallId": parent, "toolCallId": id,
                        "result": {"content": [{"type": "text", "text": text}]}
                    }))
                    .is_none()
            );
        }
        let event = previews.observe(&json!({
            "type": "tool_execution_end", "toolName": "codemode", "toolCallId": "script",
            "result": {"details": {"calls": [
                {"id": "first", "name": "read", "status": "ok"},
                {"id": "second", "name": "read", "status": "ok"}
            ]}}
        }));
        assert!(matches!(event, Some(AgentEvent::Codemode { report, .. })
            if report.calls.iter().map(|call| call.preview.as_deref()).eq([Some("alpha"), Some("beta")])));
        assert_eq!(previews.0.len(), 1);
    }
}
