use std::path::Path;

use embedded::EventQueue;
use serde_json::{Value, json};
use smol::channel::Receiver;
use smol::future::race;

use super::{
    AUTH_MESSAGE, AgentEvent, Approvals, CANCEL_TIMEOUT, Effort, MAX_MODELS, Model, Probe, Wire,
    approval, emit, with_timeout,
};

use crate::agent_bridge::{RpcResponseModel, decode_usage_with_model};

pub(super) struct Session {
    wire: Wire,
    model: Option<RpcResponseModel>,
    selected: Option<String>,
    models: Option<Vec<Model>>,
    pub(super) effort: Effort,
    _gate: Option<tempfile::TempDir>,
}

impl Session {
    pub(super) async fn open(path: &Path, cwd: &Path) -> Result<Self, String> {
        let gate = smol::unblock(|| -> std::io::Result<_> {
            let dir = tempfile::tempdir()?;
            std::fs::write(
                dir.path().join("permissions.mjs"),
                include_str!("../../assets/integrations/pi-permissions.mjs"),
            )?;
            Ok(dir)
        })
        .await
        .map_err(super::error_string)?;
        let mut args: Vec<std::ffi::OsString> = BASE_ARGS.iter().map(Into::into).collect();
        args.extend([
            "--tools".into(),
            "read,grep,find,ls,bash,edit,write,codemode".into(),
            "--extension".into(),
            gate.path().join("permissions.mjs").into_os_string(),
        ]);
        let wire = Wire::spawn(path, args, cwd).await?;
        let mut session = Self {
            wire,
            model: None,
            selected: None,
            models: None,
            effort: Effort::default(),
            _gate: Some(gate),
        };
        let commands = session.call(json!({"type": "get_commands"})).await?;
        if !commands["commands"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|command| {
                command["name"] == "shob-tool-permission-v1" && command["source"] == "extension"
            })
        {
            return Err(
                "Pi did not load Shob’s tool approval hook. Update Pi before using tools in Shob."
                    .into(),
            );
        }
        Ok(session)
    }

    pub(super) async fn open_probe(path: &Path, cwd: &Path) -> Result<Self, String> {
        let args: Vec<_> = BASE_ARGS.iter().copied().chain(["--no-tools"]).collect();
        let wire = Wire::spawn(path, args, cwd).await?;
        Ok(Self {
            wire,
            model: None,
            selected: None,
            models: None,
            effort: Effort::default(),
            _gate: None,
        })
    }

    pub(super) async fn open_omp_cleanup(
        path: &Path,
        cwd: &Path,
        model: &str,
    ) -> Result<Self, String> {
        let mut args = [
            "--mode=rpc",
            "--no-session",
            "--no-tools",
            "--approval-mode=always-ask",
            "--no-extensions",
            "--no-skills",
            "--no-rules",
            "--no-context-files",
            "--no-title",
            "--no-prewalk",
            "--thinking=off",
        ]
        .map(str::to_owned)
        .to_vec();
        if !model.is_empty() {
            args.push(format!("--model={model}"));
        }
        Ok(Self {
            wire: Wire::spawn(path, args, cwd).await?,
            model: None,
            selected: (!model.is_empty()).then(|| model.to_owned()),
            models: None,
            effort: Effort::default(),
            _gate: None,
        })
    }

    pub(super) fn is_alive(&mut self) -> bool {
        self.wire.is_alive()
    }

    pub(super) async fn probe(path: &Path, cwd: &Path) -> Result<Probe, String> {
        let mut session = Self::open_probe(path, cwd).await?;
        session.discover_probe().await
    }

    pub(super) async fn discover_probe(&mut self) -> Result<Probe, String> {
        self.models().await?;
        let state = self.discover_effort().await?;
        let model = &state["model"];
        let current = model["provider"]
            .as_str()
            .zip(model["id"].as_str())
            .map(|(provider, id)| format!("{provider}/{id}"));
        self.selected = current;
        Ok(Probe {
            models: self.models.clone().unwrap_or_default(),
            current: self.selected.clone(),
            effort: self.effort.clone(),
        })
    }

    pub(super) fn cached_probe(&self) -> Option<Probe> {
        Some(Probe {
            models: self.models.clone()?,
            current: self.selected.clone(),
            effort: self.effort.clone(),
        })
    }

    pub(super) async fn models(&mut self) -> Result<Vec<Model>, String> {
        let data = self.call(json!({"type": "get_available_models"})).await?;
        let available = data["models"]
            .as_array()
            .ok_or("Pi did not return a model list.")?;
        let mut models = Vec::new();
        for model in available {
            let Some(provider) = model["provider"]
                .as_str()
                .filter(|s| !s.is_empty() && !s.contains('/'))
            else {
                continue;
            };
            let Some(id) = model["id"].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            if provider.len() + id.len() > 511
                || provider.chars().chain(id.chars()).any(char::is_control)
            {
                continue;
            }
            let id = format!("{provider}/{id}");
            if models.iter().any(|model: &Model| model.id == id) {
                continue;
            }
            let name = model["name"].as_str().filter(|name| {
                !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
            });
            let name = name.map_or_else(|| id.clone(), |name| format!("{name} ({provider})"));
            models.push(Model { id, name });
            if models.len() == MAX_MODELS {
                break;
            }
        }
        if models.is_empty() {
            return Err(AUTH_MESSAGE.into());
        }
        self.models = Some(models.clone());
        Ok(models)
    }

    pub(super) async fn select(&mut self, id: &str) -> Result<(), String> {
        if id.is_empty() || self.selected.as_deref() == Some(id) {
            return Ok(());
        }
        let (provider, model_id) = id.split_once('/').ok_or("Invalid Pi model ID.")?;
        let model = self
            .call(json!({"type": "set_model", "provider": provider, "modelId": model_id}))
            .await?;
        self.model = RpcResponseModel::from_pi_model(&model);
        self.selected = Some(id.to_owned());
        Ok(())
    }

    pub(super) fn selected_model(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub(super) async fn discover_effort(&mut self) -> Result<Value, String> {
        let state = self.call(json!({"type": "get_state"})).await?;
        let id = state["thinkingLevel"].as_str();
        let available = self
            .call(json!({"type": "get_available_thinking_levels"}))
            .await
            .unwrap_or_default();
        let mut choices = Vec::new();
        for level in available["levels"]
            .as_array()
            .into_iter()
            .flatten()
            .take(16)
        {
            if let Some(level) = level.as_str().filter(|level| {
                matches!(
                    *level,
                    "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                )
            }) {
                choices.push(Model {
                    id: level.into(),
                    name: level.into(),
                });
            }
        }
        let current = id
            .filter(|id| choices.iter().any(|choice| choice.id == *id))
            .map(str::to_owned);
        self.effort = Effort {
            choices,
            default: current.clone(),
            current,
        };
        Ok(state)
    }

    pub(super) async fn set_effort(&mut self, level: &str) -> Result<(), String> {
        self.call(json!({"type": "set_thinking_level", "level": level}))
            .await?;
        self.effort.current = Some(level.into());
        Ok(())
    }

    pub(super) async fn clean_up_dictation(
        &mut self,
        id: &str,
        transcript: &str,
    ) -> Result<String, String> {
        self.select(id).await?;
        self.set_effort("off").await?;
        let state = self.call(json!({"type": "get_state"})).await?;
        let model = &state["model"];
        let model_matches = if id.is_empty() {
            model["id"].as_str().is_some_and(|id| !id.is_empty())
        } else {
            id.split_once('/')
                .is_some_and(|(provider, id)| model["provider"] == provider && model["id"] == id)
        };
        if state["thinkingLevel"] != "off" || !model_matches {
            return Err("The agent could not select this model with thinking off.".into());
        }
        let prompt = format!(
            "{}\n\nRaw transcript:\n{transcript}",
            embedded::DICTATION_CLEANUP_INSTRUCTIONS,
        );
        let id = self
            .start(json!({"type": "prompt", "message": prompt}))
            .await?;
        let mut accepted = false;
        let mut settled = false;
        let mut cleaned = None;
        while !accepted || !settled {
            let message = self.wire.read().await?;
            match message["type"].as_str() {
                Some("response") if message["id"] == id => {
                    result(message)?;
                    accepted = true;
                }
                Some("message_end") if message["message"]["role"] == "assistant" => {
                    let reply = &message["message"];
                    if reply["stopReason"] != "stop" {
                        return Err("Pi did not finish the cleanup response.".into());
                    }
                    let mut text = String::new();
                    for block in reply["content"].as_array().into_iter().flatten() {
                        if block["type"] == "text"
                            && let Some(part) = block["text"].as_str()
                        {
                            if text.len().saturating_add(part.len()) > embedded::MAX_DICTATION_BYTES
                            {
                                return Err("Pi's cleanup response was too long.".into());
                            }
                            text.push_str(part);
                        }
                    }
                    cleaned = Some(text);
                }
                Some("extension_ui_request" | "tool_execution_start") => {
                    return Err("Pi requested an unexpected action during cleanup.".into());
                }
                Some("agent_settled") => settled = true,
                _ => {}
            }
        }
        cleaned
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
            .ok_or_else(|| "Pi returned no cleaned transcript.".into())
    }

    pub(super) async fn turn(
        &mut self,
        prompt: String,
        events: &EventQueue<AgentEvent>,
        approvals: &Approvals,
        stop: &Receiver<()>,
    ) -> Result<(), String> {
        let id = with_timeout(
            CANCEL_TIMEOUT,
            self.start(json!({"type": "prompt", "message": prompt})),
        )
        .await?;
        let mut accepted = false;
        let mut settled = false;
        let mut streamed_text = false;
        let mut error = None;
        let mut previews = NestedPreviews::default();
        loop {
            let message = race(async { Some(self.wire.read().await) }, async {
                let _ = stop.recv().await;
                None
            })
            .await;
            let Some(message) = message else {
                with_timeout(CANCEL_TIMEOUT, self.call(json!({"type": "abort"}))).await?;
                return Ok(());
            };
            let message = message?;
            if let Some(params) = permission_request(&message) {
                let outcome = race(async { Some(approval(&params, approvals).await) }, async {
                    let _ = stop.recv().await;
                    None
                })
                .await;
                let confirmed = outcome
                    .as_ref()
                    .is_some_and(|outcome| outcome["optionId"] == "allow");
                with_timeout(CANCEL_TIMEOUT, self.wire.write(json!({
                    "type": "extension_ui_response", "id": message["id"], "confirmed": confirmed,
                }))).await?;
                if outcome.is_none() {
                    with_timeout(CANCEL_TIMEOUT, self.call(json!({"type": "abort"}))).await?;
                    return Ok(());
                }
                continue;
            }
            self.dismiss_dialog(&message).await?;
            if let Some(event) = previews.observe(&message) {
                emit(events, event).await;
            }
            if let Some(event) = tool_event(&message) {
                emit(events, event).await;
            }
            match message["type"].as_str() {
                Some("response") if message["id"] == id => {
                    let data = result(message)?;
                    if data["disposition"] == "handled" {
                        return Ok(());
                    }
                    accepted = true;
                }
                Some("message_start") if message["message"]["role"] == "assistant" => {
                    streamed_text = false;
                }
                Some("message_update") => {
                    let event = &message["assistantMessageEvent"];
                    if let Some(delta) = event["delta"].as_str() {
                        match event["type"].as_str() {
                            Some("text_delta") => {
                                streamed_text = true;
                                emit(events, AgentEvent::Text(delta.into())).await;
                            }
                            Some("thinking_delta") => {
                                emit(events, AgentEvent::Thinking(delta.into())).await
                            }
                            _ => {}
                        }
                    }
                }
                Some("message_end") if message["message"]["role"] == "assistant" => {
                    let message = &message["message"];
                    error = (message["stopReason"] == "error").then(|| {
                        short_error(&message["errorMessage"], "Pi could not complete this turn.")
                    });
                    if !streamed_text && error.is_none() {
                        for block in message["content"].as_array().into_iter().flatten() {
                            if block["type"] == "text"
                                && let Some(text) = block["text"].as_str()
                            {
                                emit(events, AgentEvent::Text(text.into())).await;
                            }
                        }
                    }
                    if let Some(usage) = decode_usage_with_model(message, self.model.as_ref()) {
                        emit(events, AgentEvent::Usage(usage)).await;
                    }
                }
                Some("agent_settled") => settled = true,
                _ => {}
            }
            if accepted && settled {
                return error.map_or(Ok(()), Err);
            }
        }
    }

    async fn call(&mut self, command: Value) -> Result<Value, String> {
        let id = self.start(command).await?;
        loop {
            let message = self.wire.read().await?;
            self.dismiss_dialog(&message).await?;
            if message["type"] == "response" && message["id"] == id {
                return result(message);
            }
        }
    }

    async fn start(&mut self, mut command: Value) -> Result<String, String> {
        self.wire.next_id += 1;
        let id = format!("shob-{}", self.wire.next_id);
        command["id"] = json!(id);
        self.wire.write(command).await?;
        Ok(id)
    }

    async fn dismiss_dialog(&mut self, message: &Value) -> Result<(), String> {
        if message["type"] == "extension_ui_request"
            && matches!(
                message["method"].as_str(),
                Some("select" | "confirm" | "input" | "editor")
            )
            && let Some(id) = message["id"].as_str()
        {
            with_timeout(
                CANCEL_TIMEOUT,
                self.wire
                    .write(json!({"type": "extension_ui_response", "id": id, "cancelled": true})),
            )
            .await?;
        }
        Ok(())
    }
}

const BASE_ARGS: &[&str] = &[
    "--mode",
    "rpc",
    "--no-session",
    "--no-extensions",
    "--no-mcp",
    "--no-approve",
];

fn permission_request(message: &Value) -> Option<Value> {
    if message["type"] != "extension_ui_request"
        || message["method"] != "confirm"
        || message["title"] != "shob/tool-permission/v1"
        || !message["id"].is_string()
    {
        return None;
    }
    let tool: Value = serde_json::from_str(message["message"].as_str()?).ok()?;
    let name = tool["name"].as_str()?;
    let kind = match name {
        "read" | "ls" => "read",
        "grep" | "find" => "search",
        _ => "other",
    };
    Some(json!({
        "toolCall": {"toolCallId": tool["id"].as_str()?, "title": name, "kind": kind,
            "rawInput": tool["detail"]},
        "options": [{"kind": "allow_once", "optionId": "allow"}, {"kind": "reject_once", "optionId": "deny"}]
    }))
}

#[derive(Default)]
struct NestedPreviews(Vec<NestedPreview>);

struct NestedPreview {
    parent: String,
    id: String,
    preview: String,
}

impl NestedPreviews {
    fn observe(&mut self, message: &Value) -> Option<AgentEvent> {
        const MAX_PENDING_PREVIEWS: usize = 4 * embedded::MAX_CODEMODE_CALLS;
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
                        .find_map(embedded::CodemodeCall::output_preview)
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
    use embedded::{CodemodeCall, CodemodeCallState, CodemodeReport, MAX_CODEMODE_CALLS};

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

fn tool_event(message: &Value) -> Option<AgentEvent> {
    if message["parentToolCallId"].is_string() {
        return None;
    }
    let id = Some(message["toolCallId"].as_str()?.to_owned());
    let name = message["toolName"].as_str()?.to_owned();
    let output = |key: &str| {
        let result = &message[key];
        let has_shell = name == "codemode"
            && result["details"]["calls"].as_array().is_some_and(|calls| {
                calls
                    .iter()
                    .take(embedded::MAX_CODEMODE_CALLS)
                    .any(|call| call["name"] == "bash")
            });
        result["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .map(|text| {
                if has_shell {
                    codemode_output(text)
                } else {
                    text.into()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    match message["type"].as_str()? {
        "tool_execution_start" => Some(AgentEvent::ToolStart {
            id,
            name,
            input: message["args"].to_string(),
        }),
        "tool_execution_update" => {
            let output = output("partialResult");
            (name != "codemode" || !output.is_empty()).then_some(AgentEvent::ToolUpdate {
                id,
                name,
                output,
            })
        }
        "tool_execution_end" => {
            let output = output("result");
            Some(AgentEvent::ToolEnd {
                id,
                name,
                output,
                failed: message["isError"] == true,
            })
        }
        _ => None,
    }
}

fn codemode_output(text: &str) -> std::borrow::Cow<'_, str> {
    fn shell_output(line: &str) -> Option<String> {
        let line = line.trim();
        if line.len() > 128 * 1024 || !line.starts_with('{') || !line.ends_with('}') {
            return None;
        }
        let mut result: Value = serde_json::from_str(line).ok()?;
        let exit = result["exit_code"].as_i64()?;
        result["wall_time_seconds"].as_f64()?;
        let Value::String(mut output) = result["output"].take() else {
            return None;
        };
        output.truncate(output.trim_end_matches(['\r', '\n']).len());
        if exit != 0 {
            if !output.is_empty() {
                output.push('\n');
            }
            output.push_str(&format!("Exit code: {exit}"));
        }
        if result["truncated"] == true {
            if !output.is_empty() {
                output.push('\n');
            }
            output.push_str("Shell output was truncated.");
            if let Some(path) = result["full_output_path"].as_str() {
                output.push_str(" Full output: ");
                output.push_str(path);
            }
        }
        Some(output)
    }

    let mut normalized = String::new();
    let mut copied = 0;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if let Some(output) = shell_output(line) {
            normalized.push_str(&text[copied..offset]);
            normalized.push_str(output.trim_end_matches('\n'));
            if line.ends_with('\n') {
                normalized.push('\n');
            }
            copied = offset + line.len();
        }
        offset += line.len();
    }
    if copied == 0 {
        return text.into();
    }
    normalized.push_str(&text[copied..]);
    normalized.into()
}

fn result(mut response: Value) -> Result<Value, String> {
    if response["success"] == true {
        Ok(response["data"].take())
    } else {
        Err(short_error(&response["error"], "Pi rejected the request."))
    }
}

fn short_error(value: &Value, fallback: &str) -> String {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .chars()
        .take(500)
        .collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::acp_agents::{PI_ID, by_id};
    use crate::acp_session::{PermissionMode, Response, SETUP_TIMEOUT, probe_with_cache};
    use std::os::unix::fs::PermissionsExt;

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

    #[test]
    fn pi_codemode_shell_snapshot_displays_stdout_without_unwrapping_other_json() {
        let message = json!({
            "type": "tool_execution_end", "toolName": "codemode", "toolCallId": "script",
            "result": {
                "details": {"calls": [{"name": "bash"}]},
                "content": [{"text": "Script completed\n{\"output\":\"lint\\nbuild\\n\",\"exit_code\":3,\"wall_time_seconds\":0.2}\n{\"output\":\"unrelated\"}"}]
            }
        });
        let Some(AgentEvent::ToolEnd { output, .. }) = tool_event(&message) else {
            panic!("expected final Codemode tool event");
        };
        assert_eq!(
            output,
            "Script completed\nlint\nbuild\nExit code: 3\n{\"output\":\"unrelated\"}"
        );
    }

    #[test]
    fn native_pi_rpc_refuses_a_session_without_the_approval_hook() {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("pi");
        std::fs::write(
            &executable,
            r#"#!/bin/sh
IFS= read -r line
case "$line" in *'"type":"get_commands"'*) ;; *) exit 1 ;; esac
printf '%s\n' '{"type":"response","id":"shob-1","success":true,"data":{"commands":[]}}'
"#,
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let result = smol::block_on(with_timeout(
            SETUP_TIMEOUT,
            Session::open(&executable, root.path()),
        ));
        assert!(
            matches!(result, Err(error) if error.contains("did not load Shob’s tool approval hook"))
        );
    }

    #[test]
    fn native_pi_rpc_controls_effort_and_denies_unapproved_tools() {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("pi");
        std::fs::write(&executable, r#"#!/bin/sh
set -eu
expect() {
    IFS= read -r line
    while [ "$#" -gt 0 ]; do
        case "$line" in *"$1"*) ;; *) exit 1 ;; esac
        shift
    done
}
if [ "$*" = '--mode rpc --no-session --no-extensions --no-mcp --no-approve --no-tools' ]; then
    IFS= read -r first
    case "$first" in
        *'"type":"set_model"'*)
            case "$first" in *'"modelId":"team/example"'*) ;; *) exit 1 ;; esac
            case "$first" in *'"provider":"local"'*) ;; *) exit 1 ;; esac
            printf '%s\n' '{"type":"response","id":"shob-1","success":true,"data":{"provider":"local","id":"team/example"}}'
            expect '"type":"set_thinking_level"' '"level":"off"'
            printf '%s\n' '{"type":"response","id":"shob-2","success":true}'
            expect '"type":"get_state"'
            printf '%s\n' '{"type":"response","id":"shob-3","success":true,"data":{"model":{"provider":"local","id":"team/example"},"thinkingLevel":"off"}}'
            expect '"type":"prompt"' 'Raw transcript:\nhello world'
            printf '%s\n' '{"type":"response","id":"shob-4","success":true}'
            printf '%s\n' '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"Not the final response"}}'
            printf '%s\n' '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"Hello, world!"}]}}'
            printf '%s\n' '{"type":"agent_settled"}'
            exit 0
            ;;
        *'"type":"get_available_models"'*) ;;
        *) exit 1 ;;
    esac
    printf '%s\n' '{"type":"response","command":"get_available_models","id":"shob-1","success":true,"data":{"models":[{"provider":"local","id":"team/example","name":"Example"}]}}'
    expect '"type":"get_state"' '"id":"shob-2"'
    printf '%s\n' '{"type":"response","id":"shob-2","success":true,"data":{"model":{"provider":"local","id":"team/example"},"thinkingLevel":"low"}}'
    expect '"type":"get_available_thinking_levels"' '"id":"shob-3"'
    printf '%s\n' '{"type":"response","id":"shob-3","success":true,"data":{"levels":["low","medium"]}}'
    exit 0
fi
test "$#" -eq 10
test "$5" = --no-mcp
test "$7" = --tools
test "$8" = read,grep,find,ls,bash,edit,write,codemode
test "$9" = --extension
test -f "${10}"
expect '"type":"get_commands"' '"id":"shob-1"'
printf '%s\n' '{"type":"response","id":"shob-1","success":true,"data":{"commands":[{"name":"shob-tool-permission-v1","source":"extension"}]}}'
expect '"type":"set_model"' '"provider":"local"' '"modelId":"team/example"'
printf '%s\n' '{"type":"response","command":"set_model","id":"shob-2","success":true,"data":{"provider":"local","id":"team/example","name":"Example","contextWindow":1000}}'
expect '"type":"set_thinking_level"' '"level":"medium"'
printf '%s\n' '{"type":"response","command":"set_thinking_level","id":"shob-3","success":true}'
expect '"type":"prompt"' '"message":"Hello"'
printf '%s\n' '{"type":"response","command":"prompt","id":"shob-4","success":true,"data":{"disposition":"started"}}'
printf '%s\n' '{"type":"tool_execution_start","toolCallId":"script","toolName":"codemode","args":{"code":"return await tools.write({path: \"example\", content: \"x\"});"}}'
printf '%s\n' '{"type":"tool_execution_start","toolCallId":"script/1","parentToolCallId":"script","toolName":"write"}'
printf '%s\n' '{"type":"extension_ui_request","id":"gate","method":"confirm","title":"shob/tool-permission/v1","message":"{\"id\":\"script/1\",\"name\":\"write\",\"detail\":\"example\"}"}'
expect '"type":"extension_ui_response"' '"id":"gate"' '"confirmed":false'
printf '%s\n' '{"type":"tool_execution_end","toolCallId":"script/1","parentToolCallId":"script","toolName":"write","isError":true}'
printf '%s\n' '{"type":"tool_execution_end","toolCallId":"script","toolName":"codemode","isError":true,"durationMs":20,"result":{"content":[{"type":"text","text":"Script failed: Tool call not approved in Shob"}],"details":{"calls":[{"name":"write","args":"{\"path\":\"example\"}","status":"error","durationMs":10,"error":"Tool call not approved in Shob"}]}}}'
printf '%s\n' '{"type":"agent_end"}'
printf '%s\n' '{"type":"extension_ui_request","id":"dialog","method":"confirm"}'
expect '"type":"extension_ui_response"' '"id":"dialog"' '"cancelled":true'
printf '%s\n' '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"Pi reply"}}'
printf '%s\n' '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","provider":"local","model":"team/example","usage":{"input":50,"output":5,"cacheRead":10,"cacheWrite":0,"cost":{"total":0}},"content":[{"type":"text","text":"Pi reply"}]}}'
printf '%s\n' '{"type":"agent_settled"}'
"#).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();

        smol::block_on(with_timeout(SETUP_TIMEOUT, async {
            let agent = by_id(PI_ID).unwrap();
            let probe = probe_with_cache(agent, executable.clone(), Some(root.path()), false).await?;
            assert_eq!(probe.models[0].name, "Example (local)");
            assert_eq!(probe.current.as_deref(), Some("local/team/example"));
            assert_eq!(probe.effort.selected(None).unwrap().id, "low");
            let mut cleanup = Session::open_probe(&executable, root.path()).await?;
            assert_eq!(
                cleanup.clean_up_dictation(&probe.models[0].id, "hello world").await?,
                "Hello, world!",
            );
            let mut session = Session::open(&executable, root.path()).await?;
            session.select(&probe.models[0].id).await?;
            session.set_effort("medium").await?;
            let events = EventQueue::default();
            let (_cancel, stop) = smol::channel::bounded(1);
            let (sender, requests) = smol::channel::bounded(1);
            let (approvals, _changes) = Approvals::new(sender, PermissionMode::Auto);
            let (result, ()) = smol::future::zip(session.turn("Hello".into(), &events, &approvals, &stop), async {
                let request = requests.recv().await.unwrap();
                assert_eq!(request.title, "write");
                assert_eq!(request.detail.as_deref(), Some("example"));
                request.reply.try_send(Response::Deny).unwrap();
            }).await;
            result?;
            assert!(
                matches!(&events.drain().0[..], [AgentEvent::ToolStart { name, .. }, AgentEvent::Codemode { tool_id, report }, AgentEvent::ToolEnd { name: end, failed: true, output, .. }, AgentEvent::Text(text), AgentEvent::Usage(usage)]
                    if name == "codemode" && end == name && output.contains("not approved")
                        && tool_id == "script" && report.elapsed_ms == Some(20)
                        && matches!(&report.calls[..], [call] if call.name == "write" && call.state == embedded::CodemodeCallState::Failed && call.elapsed_ms == Some(10)
                            && call.target.as_deref() == Some("example") && call.error.as_deref() == Some("Tool call not approved in Shob"))
                        && text == "Pi reply" && usage.token_count() == 65 && usage.cost.is_none()
                        && usage.response.as_ref().is_some_and(|model| model.context_limit == Some(1000)))
            );
            Ok(())
        }))
        .unwrap();
    }
}
