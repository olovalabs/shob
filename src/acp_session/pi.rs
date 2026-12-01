use std::path::Path;

use embedded::EventQueue;
use serde_json::{Value, json};
use smol::channel::Receiver;
use smol::future::race;

use super::{
    AUTH_MESSAGE, AgentEvent, CANCEL_TIMEOUT, MAX_MODELS, Model, Wire, emit, with_timeout,
};

use crate::agent_bridge::{RpcResponseModel, decode_usage_with_model};

pub(super) struct Session {
    wire: Wire,
    model: Option<RpcResponseModel>,
}

impl Session {
    pub(super) async fn open(path: &Path, cwd: &Path) -> Result<Self, String> {
        // Pi RPC does not send host tool permission requests.
        let wire = Wire::spawn(
            path,
            &[
                "--mode",
                "rpc",
                "--no-session",
                "--no-tools",
                "--no-mcp",
                "--no-approve",
            ],
            cwd,
        )
        .await?;
        Ok(Self { wire, model: None })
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
        Ok(models)
    }

    pub(super) async fn select(&mut self, id: &str) -> Result<(), String> {
        if id.is_empty() {
            return Ok(());
        }
        let (provider, model_id) = id.split_once('/').ok_or("Invalid Pi model ID.")?;
        let model = self
            .call(json!({"type": "set_model", "provider": provider, "modelId": model_id}))
            .await?;
        self.model = RpcResponseModel::from_pi_model(&model);
        Ok(())
    }

    pub(super) async fn turn(
        &mut self,
        prompt: String,
        events: &EventQueue<AgentEvent>,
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
            self.dismiss_dialog(&message).await?;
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
    use crate::acp_session::{SETUP_TIMEOUT, probe};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn native_pi_rpc_discovers_and_selects_models_and_waits_for_the_settled_event() {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("pi");
        std::fs::write(&executable, r#"#!/bin/sh
set -eu
test "$*" = '--mode rpc --no-session --no-tools --no-mcp --no-approve'
expect() {
    IFS= read -r line
    while [ "$#" -gt 0 ]; do
        case "$line" in *"$1"*) ;; *) exit 1 ;; esac
        shift
    done
}
expect '"type":"get_available_models"' '"id":"shob-1"'
printf '%s\n' '{"type":"response","command":"get_available_models","id":"shob-1","success":true,"data":{"models":[{"provider":"local","id":"team/example","name":"Example"}]}}'
expect '"type":"set_model"' '"provider":"local"' '"modelId":"team/example"'
printf '%s\n' '{"type":"response","command":"set_model","id":"shob-2","success":true,"data":{"provider":"local","id":"team/example","name":"Example","contextWindow":1000}}'
expect '"type":"prompt"' '"message":"Hello"'
printf '%s\n' '{"type":"response","command":"prompt","id":"shob-3","success":true,"data":{"disposition":"started"}}'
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
            let models = probe(agent, executable.clone(), Some(root.path())).await?;
            assert_eq!(models[0].id, "local/team/example");
            let mut session = Session::open(&executable, root.path()).await?;
            assert_eq!(session.models().await?[0].name, "Example (local)");
            session.select(&models[0].id).await?;
            let events = EventQueue::default();
            let (_cancel, stop) = smol::channel::bounded(1);
            session.turn("Hello".into(), &events, &stop).await?;
            assert!(
                matches!(&events.drain().0[..], [AgentEvent::Text(text), AgentEvent::Usage(usage)]
                    if text == "Pi reply" && usage.token_count() == 65 && usage.cost.is_none()
                        && usage.response.as_ref().is_some_and(|model| model.context_limit == Some(1000)))
            );
            Ok(())
        }))
        .unwrap();
    }
}
