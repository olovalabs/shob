//! Tool-free queries for the installed CLIs. Interactive Pi turns use RpcAgentBridge.
use std::path::Path;

use serde_json::{Value, json};

use super::{AUTH_MESSAGE, Effort, MAX_MODELS, Model, Probe, Wire, error_string};
use crate::acp_agents::DictationCleanup;

const PI_ARGS: &[&str] = &[
    "--mode",
    "rpc",
    "--offline",
    "--no-session",
    "--no-tools",
    "--no-extensions",
    "--no-mcp",
    "--no-approve",
    "--no-context-files",
    "--no-prompt-templates",
    "--no-skills",
    "--no-themes",
];

impl Effort {
    pub(crate) fn from_pi(state: &Value, levels: &Value) -> Self {
        // OMP's selector list includes auto and respects session ceilings. Pi has a separate RPC.
        let advertised = state["thinkingLevels"]
            .as_array()
            .or_else(|| levels["levels"].as_array());
        let mut choices = Vec::new();
        for level in advertised.into_iter().flatten().take(super::MAX_EFFORTS) {
            if let Some(level) = level.as_str()
                && crate::agent_auth::native_effort(level)
                && !choices.iter().any(|choice: &Model| choice.id == level)
            {
                choices.push(Model {
                    id: level.into(),
                    name: level.into(),
                });
            }
        }
        let current = [&state["configuredThinkingLevel"], &state["thinkingLevel"]]
            .into_iter()
            .filter_map(Value::as_str)
            .find(|id| choices.iter().any(|choice| choice.id == *id))
            .map(str::to_owned);
        Self {
            choices,
            default: current.clone(),
            current,
        }
    }
}

pub(super) async fn probe(path: &Path) -> Result<Probe, String> {
    let scratch = smol::unblock(tempfile::tempdir)
        .await
        .map_err(error_string)?;
    let mut wire = Wire::spawn(path, PI_ARGS, scratch.path()).await?;
    let data = wire.pi_call("get_available_models").await?;
    let available = data["models"]
        .as_array()
        .ok_or("Pi did not return a model list.")?;
    let mut models = Vec::new();
    for model in available {
        let Some((provider, id)) = model_parts(model) else {
            continue;
        };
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
    let state = wire.pi_call("get_state").await?;
    Ok(Probe {
        models,
        current: model_parts(&state["model"]).map(|(provider, id)| format!("{provider}/{id}")),
        effort: wire.pi_effort(&state).await?,
    })
}

fn model_parts(model: &Value) -> Option<(&str, &str)> {
    let provider = model["provider"]
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains('/'))?;
    let id = model["id"].as_str().filter(|s| !s.is_empty())?;
    if provider.len() + id.len() > 511 || provider.chars().chain(id.chars()).any(char::is_control) {
        return None;
    }
    Some((provider, id))
}

fn pi_args(model: &str) -> Result<Vec<String>, String> {
    let mut args: Vec<_> = PI_ARGS.iter().copied().map(String::from).collect();
    if !model.is_empty() {
        let (provider, id) = model.split_once('/').ok_or("Invalid Pi model ID.")?;
        args.extend([
            "--provider".into(),
            provider.into(),
            "--model".into(),
            id.into(),
        ]);
    }
    Ok(args)
}

pub(super) async fn effort(path: &Path, model: &str) -> Result<Effort, String> {
    let scratch = smol::unblock(tempfile::tempdir)
        .await
        .map_err(error_string)?;
    let mut wire = Wire::spawn(path, pi_args(model)?, scratch.path()).await?;
    let state = wire.pi_state(model).await?;
    wire.pi_effort(&state).await
}

impl Wire {
    async fn pi_call(&mut self, command: &str) -> Result<Value, String> {
        self.write(json!({"type": command, "id": command})).await?;
        loop {
            let message = self.read().await?;
            match message["type"].as_str() {
                Some("response") if message["id"] == command => return result(message),
                Some("extension_ui_request" | "tool_execution_start") => {
                    return Err("Unexpected action during a tool-free query.".into());
                }
                _ => {}
            }
        }
    }

    async fn pi_effort(&mut self, state: &Value) -> Result<Effort, String> {
        let levels = if state["thinkingLevels"].is_array() {
            Value::Null
        } else {
            self.pi_call("get_available_thinking_levels").await?
        };
        Ok(Effort::from_pi(state, &levels))
    }

    async fn pi_state(&mut self, model: &str) -> Result<Value, String> {
        let state = self.pi_call("get_state").await?;
        // CLI model selection permits fuzzy matches. Never send private text to a substitute.
        let selected = &state["model"];
        let matches = if model.is_empty() {
            selected["id"].as_str().is_some_and(|id| !id.is_empty())
        } else {
            model.split_once('/').is_some_and(|(provider, id)| {
                selected["provider"] == provider && selected["id"] == id
            })
        };
        if !matches {
            return Err("The agent could not select this model.".into());
        }
        Ok(state)
    }
}

fn result(mut response: Value) -> Result<Value, String> {
    if response["success"] == true {
        Ok(response["data"].take())
    } else {
        Err(response["error"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Pi rejected the request.")
            .chars()
            .take(500)
            .collect())
    }
}

pub(super) async fn clean_up_dictation(
    path: &Path,
    cwd: &Path,
    mode: DictationCleanup,
    model: &str,
    transcript: &str,
) -> Result<String, String> {
    let args = match mode {
        DictationCleanup::PiRpc => {
            let mut args = pi_args(model)?;
            args.extend(["--thinking".into(), "off".into()]);
            args
        }
        DictationCleanup::WorkerRpc => {
            let mut args: Vec<_> = [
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
            .into_iter()
            .map(String::from)
            .collect();
            if !model.is_empty() {
                args.push(format!("--model={model}"));
            }
            args
        }
        _ => unreachable!(),
    };
    let mut wire = Wire::spawn(path, args, cwd).await?;
    if wire.pi_state(model).await?["thinkingLevel"] != "off" {
        return Err("The agent could not turn off thinking.".into());
    }
    let prompt = format!(
        "{}\n\nRaw transcript:\n{transcript}",
        crate::agent_tasks::DICTATION_CLEANUP_INSTRUCTIONS,
    );
    wire.write(json!({"type": "prompt", "id": "cleanup", "message": prompt}))
        .await?;
    let mut accepted = false;
    let mut settled = false;
    let mut cleaned = None;
    while !accepted || !settled {
        let message = wire.read().await?;
        match message["type"].as_str() {
            Some("response") if message["id"] == "cleanup" => {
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
                        if text.len().saturating_add(part.len())
                            > crate::agent_tasks::MAX_DICTATION_BYTES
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rpc_effort_uses_the_configured_selector_and_honors_model_limits() {
        let levels = json!({"levels":["off", "low", "high", "persistent", "high", "invalid"]});
        let pi = Effort::from_pi(&json!({"thinkingLevel":"persistent"}), &levels);
        assert_eq!(pi.choices.len(), 4);
        assert_eq!(pi.selected(None).unwrap().id, "persistent");
        assert!(!pi.supports("auto"));

        let state = json!({
            "thinkingLevels":["off", "auto", "low"],
            "configuredThinkingLevel":"auto", "thinkingLevel":"low"
        });
        let omp = Effort::from_pi(&state, &levels);
        assert_eq!(omp.selected(None).unwrap().id, "auto");
        assert_eq!(omp.default.as_deref(), Some("auto"));
        assert!(!omp.supports("high"));
        assert_eq!(
            Effort::from_pi(&json!({"thinkingLevels":[]}), &levels),
            Effort::default()
        );
    }

    #[cfg(unix)]
    #[test]
    fn installed_pi_probes_outside_the_project_and_cleans_only_with_the_selected_model() {
        use crate::acp_agents::{PI_ID, by_id};
        use crate::acp_session::{SETUP_TIMEOUT, probe_with_cache, with_timeout};
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("pi");
        std::fs::write(root.path().join("project-config"), b"").unwrap();
        std::fs::write(&executable, r#"#!/bin/sh
set -eu
test ! -f project-config
case " $* " in *' --no-tools '*) ;; *) exit 1 ;; esac
case " $* " in *' --no-extensions '*) ;; *) exit 1 ;; esac
expect() {
    IFS= read -r line
    for pattern in "$@"; do
        case "$line" in *"$pattern"*) ;; *) exit 1 ;; esac
    done
}
case " $* " in
    *' --provider local --model team/example '*|*' --provider local --model team '*) ;;
    *' --model '*) exit 1 ;;
    *)
        expect '"type":"get_available_models"'
        printf '%s\n' '{"type":"response","id":"get_available_models","success":true,"data":{"models":[{"provider":"local","id":"team/example","name":"Example"}]}}'
        ;;
esac
expect '"type":"get_state"'
case " $* " in
    *' --thinking off '*)
        printf '%s\n' '{"type":"response","id":"get_state","success":true,"data":{"model":{"provider":"local","id":"team/example"},"thinkingLevel":"off"}}'
        expect '"type":"prompt"' 'Raw transcript:\nhello world'
        printf '%s\n' '{"type":"response","id":"cleanup","success":true}'
        printf '%s\n' '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"Not the final response"}}'
        printf '%s\n' '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"Hello, world!"}]}}'
        printf '%s\n' '{"type":"agent_settled"}'
        ;;
    *)
        printf '%s\n' '{"type":"response","id":"get_state","success":true,"data":{"model":{"provider":"local","id":"team/example"},"thinkingLevel":"low"}}'
        expect '"type":"get_available_thinking_levels"'
        printf '%s\n' '{"type":"response","id":"get_available_thinking_levels","success":true,"data":{"levels":["low","medium"]}}'
        ;;
esac
"#).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        smol::block_on(with_timeout(SETUP_TIMEOUT, async {
            let agent = by_id(PI_ID).unwrap();
            let probe =
                probe_with_cache(agent, executable.clone(), Some(root.path()), true).await?;
            assert_eq!(probe.models[0].name, "Example (local)");
            assert_eq!(probe.current.as_deref(), Some("local/team/example"));
            assert_eq!(probe.effort.selected(None).unwrap().id, "low");
            let model = &probe.models[0].id;
            assert_eq!(effort(&executable, model).await?, probe.effort);
            let scratch = tempfile::tempdir().unwrap();
            let cleaned = clean_up_dictation(
                &executable,
                scratch.path(),
                DictationCleanup::PiRpc,
                model,
                "hello world",
            )
            .await?;
            assert_eq!(cleaned, "Hello, world!");
            let substitute = clean_up_dictation(
                &executable,
                scratch.path(),
                DictationCleanup::PiRpc,
                "local/team",
                "hello world",
            )
            .await;
            assert!(substitute.is_err());
            Ok(())
        }))
        .unwrap();
    }
}
