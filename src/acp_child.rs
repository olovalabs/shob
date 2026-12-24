use crate::{
    ChatMessage, ChatTool, ToolState, WorkerStream, agent_bridge::AgentEvent, subagent_chat::Worker,
};
use std::sync::Arc;

#[derive(Clone, Default)]
pub(crate) struct Child {
    session: Option<String>,
    pub stream: WorkerStream,
}

pub(crate) fn launch(tool: &mut ChatTool, input: &str, ordinal: usize) {
    let Some(id) = tool.id.clone() else { return };
    let args = serde_json::from_str::<serde_json::Value>(input).unwrap_or_default();
    let title = ["name", "description", "agent"]
        .into_iter()
        .filter_map(|key| args[key].as_str())
        .find(|s| !s.trim().is_empty())
        .map(|s| crate::clip_tool_text(s, 96).0)
        .unwrap_or_else(|| format!("Subagent {ordinal}"));
    tool.workers.push(Worker {
        id,
        title,
        status: "pending".into(),
        detached: false,
        activity: None,
        transcript: None,
        result: None,
    });
    let mut child = Child::default();
    if let Some(prompt) = args["prompt"].as_str().filter(|s| !s.is_empty()) {
        child.push(AgentEvent::WorkerPrompt(prompt.to_owned()));
    }
    tool.acp_child = Some(Box::new(child));
}

impl Child {
    fn push(&mut self, event: AgentEvent) {
        let stream = &mut self.stream;
        if stream.bytes == usize::MAX {
            return;
        }
        let bytes = WorkerStream::retained_bytes(stream.bytes, &stream.messages, &event);
        if stream.messages.len() >= WorkerStream::MAX_ROWS || bytes > WorkerStream::MAX_BYTES {
            stream.bytes = usize::MAX;
            crate::finish_chat_tools(&mut stream.messages);
            stream.messages.push(Arc::new(ChatMessage::new(
                crate::ChatRole::Status,
                "Subagent transcript truncated".into(),
            )));
            return;
        }
        stream.bytes = bytes;
        WorkerStream::apply(&mut stream.messages, event, false);
    }
}

pub(crate) fn receipt(tool: &mut ChatTool, state: ToolState) {
    let Some(child) = &mut tool.acp_child else {
        return;
    };
    let worker = &mut tool.workers[0];
    let session = tool
        .output
        .strip_prefix("The subagent is working in the background (sessionID: ")
        .and_then(|s| s.split_once(')'))
        .map(|(id, _)| id)
        .filter(|id| !id.is_empty() && id.len() <= 512);
    if state == ToolState::Failed {
        worker.status = "failed".into();
    } else if let Some(session) = session {
        child.session = Some(session.to_owned());
        worker.status = "running".into();
        return;
    } else if state == ToolState::Running {
        worker.status = "running".into();
        return;
    } else {
        worker.status = "completed".into();
    }
    if !tool.output.is_empty() {
        worker.result = Some(tool.output.to_string());
    }
}

// OpenCode multiplexes child calls on the parent ACP stream as <sessionID>:<toolCallId>.
pub(crate) fn session(event: &AgentEvent) -> Option<&str> {
    let id = match event {
        AgentEvent::AcpToolStart { id: Some(id), .. }
        | AgentEvent::ToolStart { id: Some(id), .. }
        | AgentEvent::ToolUpdate { id: Some(id), .. }
        | AgentEvent::ToolEnd { id: Some(id), .. } => id,
        AgentEvent::ToolDetails { tool_id, .. } => tool_id,
        _ => return None,
    };
    id.split_once(':')
        .map(|(session, _)| session)
        .filter(|s| s.starts_with("ses_"))
}

pub(crate) fn owner(messages: &[Arc<ChatMessage>], event: &AgentEvent) -> Option<usize> {
    let session = session(event)?;
    messages.iter().rposition(|msg| {
        msg.tool
            .as_ref()
            .and_then(|tool| tool.acp_child.as_ref())
            .is_some_and(|child| child.session.as_deref() == Some(session))
    })
}

pub(crate) fn route(tool: &mut ChatTool, mut event: AgentEvent) {
    let child = tool.acp_child.as_mut().unwrap();
    let worker = &mut tool.workers[0];
    if let AgentEvent::AcpToolStart { name, .. } | AgentEvent::ToolStart { name, .. } = &mut event {
        if let Some((title, action)) = name.rsplit_once(": ") {
            worker.title = crate::clip_tool_text(title, 96).0;
            *name = action.to_owned();
        }
        worker.activity = Some(crate::clip_tool_text(name, 96).0);
    }
    child.push(event);
}
