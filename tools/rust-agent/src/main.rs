mod approval;
mod complete;
mod credential_import;
mod custom_providers;
mod mcp_config;
mod mcp_manager;
mod mcp_oauth;
mod mcp_transport;
mod providers;
mod session_import;
mod skill_listing;

use std::collections::HashSet;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use embedded::{BeforeToolCallResult, EmbeddedSession, SessionEvent, SessionOptions};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

use approval::ApprovalBroker;

const MAX_FRAME: u64 = 32 * 1024 * 1024;
const WIRE_FRAME: usize = 1024 * 1024;
const CHUNK: usize = WIRE_FRAME / 2;
const IDENTITY: &str = "You are Shob. When asked your name or agent identity, answer Shob.";

struct Options {
    model: Option<String>,
    directory: PathBuf,
    session: Option<String>,
    import: Option<PathBuf>,
    host_tools: Option<PathBuf>,
    prewarm: bool,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let mut model = None;
        let mut directory = None;
        let mut session = None;
        let mut import = None;
        let mut host_tools = None;
        let mut prewarm = false;
        while let Some(option) = args.next() {
            if option == "--prewarm" && !prewarm {
                prewarm = true;
                continue;
            }
            let value = args
                .next()
                .with_context(|| format!("Missing value for {option}"))?;
            ensure!(!value.is_empty(), "Empty value for {option}");
            match option.as_str() {
                "--model" if model.is_none() => model = Some(value),
                "--session-dir" if directory.is_none() => directory = Some(value.into()),
                "--session" if session.is_none() => {
                    ensure!(
                        value.len() <= 128
                            && value
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                        "Invalid session ID"
                    );
                    session = Some(value);
                }
                "--import-pi-session" if import.is_none() => import = Some(value.into()),
                "--host-tools" if host_tools.is_none() => host_tools = Some(value.into()),
                _ => bail!("Unexpected worker option {option:?}"),
            }
        }
        ensure!(
            import.is_none() || session.is_some(),
            "Import requires an explicit session ID"
        );
        ensure!(
            model.as_deref().is_none_or(|selector| selector
                .split_once('/')
                .is_some_and(|(p, m)| !p.is_empty() && !m.is_empty())),
            "Invalid model selector"
        );
        Ok(Self {
            model,
            directory: directory.context("Missing --session-dir")?,
            session,
            import,
            host_tools,
            prewarm,
        })
    }
}

fn spawn_reader() -> mpsc::Receiver<Result<Value>> {
    let (send, receive) = mpsc::channel(2);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(io::stdin().lock());
        let mut line = Vec::new();
        loop {
            line.clear();
            let frame = match Read::by_ref(&mut reader)
                .take(MAX_FRAME)
                .read_until(b'\n', &mut line)
            {
                Ok(0) => return,
                Ok(_) if line.last() == Some(&b'\n') => {
                    serde_json::from_slice(&line).context("Invalid worker command")
                }
                Ok(_) => Err(anyhow!("Worker command is too large or incomplete")),
                Err(error) => Err(error.into()),
            };
            let stop = frame.is_err();
            if send.blocking_send(frame).is_err() || stop {
                return;
            }
        }
    });
    receive
}

fn spawn_writer() -> (mpsc::Sender<Value>, std::thread::JoinHandle<Result<()>>) {
    let (send, mut receive) = mpsc::channel(approval::OUTPUT_CAPACITY);
    let writer = std::thread::spawn(move || {
        let mut output = io::BufWriter::new(io::stdout().lock());
        let mut line = Vec::new();
        let mut id = 0_u64;
        while let Some(frame) = receive.blocking_recv() {
            line.clear();
            serde_json::to_writer(&mut line, &frame)?;
            ensure!(
                line.len() < MAX_FRAME as usize,
                "Worker response exceeds the frame limit"
            );
            if line.len() < WIRE_FRAME {
                output.write_all(&line)?;
                output.write_all(b"\n")?;
            } else {
                id = id.checked_add(1).context("Worker frame IDs exhausted")?;
                let chunk_id = id.to_string();
                let count = line.len().div_ceil(CHUNK);
                for (index, chunk) in line.chunks(CHUNK).enumerate() {
                    serde_json::to_writer(
                        &mut output,
                        &json!({
                            "type":"rpc_chunk", "chunkId":chunk_id, "index":index, "count":count,
                            "byteLength":line.len(), "data":STANDARD.encode(chunk),
                        }),
                    )?;
                    output.write_all(b"\n")?;
                }
            }
            output.flush()?;
        }
        Ok(())
    });
    (send, writer)
}

async fn emit(output: &mpsc::Sender<Value>, record: Value) -> Result<()> {
    output
        .send(record)
        .await
        .map_err(|_| anyhow!("The desktop closed the response channel"))
}

async fn reply(
    output: &mpsc::Sender<Value>,
    request: &Value,
    result: Result<Value, String>,
) -> Result<()> {
    let id = &request["id"];
    let command = &request["type"];
    let response = match result {
        Ok(data) => {
            json!({"type":"response", "id":id, "command":command, "success":true, "data":data})
        }
        Err(error) => {
            json!({"type":"response", "id":id, "command":command, "success":false, "error":error})
        }
    };
    emit(output, response).await
}

struct Turn {
    request: Value,
    cancel: CancellationToken,
    started: bool,
    error: Option<String>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn project_directory(root: &Path, cwd: &Path) -> Result<PathBuf> {
    let cwd = cwd
        .to_str()
        .context("The Rust agent requires a UTF-8 working directory")?;
    let stripped = cwd.strip_prefix(['/', '\\']).unwrap_or(cwd);
    Ok(root.join(format!("--{}--", stripped.replace(['/', '\\', ':'], "-"))))
}

fn configure_session(
    options: &Options,
    cwd: &Path,
    broker: &Arc<ApprovalBroker>,
    output: &mpsc::Sender<Value>,
    turn_cancel: Arc<Mutex<Option<CancellationToken>>>,
    mcp: Arc<tokio::sync::Mutex<mcp_manager::Manager>>,
) -> Result<EmbeddedSession> {
    if let (Some(source), Some(id)) = (&options.import, &options.session) {
        let directory = project_directory(&options.directory, cwd)?;
        std::fs::create_dir_all(&directory)?;
        let target = directory.join(format!("1970-01-01T00-00-00-000Z_{id}.jsonl"));
        session_import::import_pi_session(source, &target, cwd)?;
    }
    let mut config = SessionOptions::new(cwd)
        .with_selector(options.model.as_deref())
        .with_session(options.session.as_deref())
        .with_session_dir(&options.directory)
        .with_append_system_prompt(IDENTITY);
    config.subagents = true;
    if let Some(path) = &options.host_tools {
        const MAX_DEFINITIONS: u64 = 64 * 1024;
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(MAX_DEFINITIONS + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_DEFINITIONS,
            "Desktop tool definitions are too large"
        );
        let definitions: Vec<embedded::ExternalToolDefinition> = serde_json::from_slice(&bytes)?;
        ensure!(definitions.len() <= 8, "Too many desktop tool definitions");
        config.host_tools = definitions
            .into_iter()
            .map(|definition| {
                let name = Arc::<str>::from(definition.name.as_str());
                let broker = Arc::clone(broker);
                let turn_cancel = Arc::clone(&turn_cancel);
                embedded::HostTool::new(definition, move |input| {
                    let cancel = turn_cancel
                        .lock()
                        .expect("turn cancellation lock poisoned")
                        .clone();
                    let name = Arc::clone(&name);
                    let broker = Arc::clone(&broker);
                    Box::pin(async move {
                        let cancel =
                            cancel.ok_or("No active desktop turn owns the tool request")?;
                        let payload = json!({"action":"execute", "name":&*name, "input":input});
                        let Value::Array(parts) = broker.request(payload, cancel).await? else {
                            return Err("Invalid desktop tool response".into());
                        };
                        parts
                            .into_iter()
                            .map(|mut part| match part["type"].as_str() {
                                Some("text") => {
                                    let Value::String(text) = part["text"].take() else {
                                        return Err("Invalid desktop tool response".into());
                                    };
                                    Ok(embedded::TextContentOrImage::text(text))
                                }
                                Some("image") if part["mimeType"] == "image/jpeg" => {
                                    serde_json::from_value(part)
                                        .map(embedded::TextContentOrImage::Image)
                                        .map_err(|_| "Invalid desktop tool image".into())
                                }
                                _ => Err("Invalid desktop tool response".into()),
                            })
                            .collect()
                    })
                })
            })
            .collect();
    }
    config
        .host_tools
        .push(mcp_manager::host_tool(mcp, Arc::clone(&turn_cancel))?);
    let broker = Arc::clone(broker);
    config.before_tool_call = Some(Arc::new(move |call, cancel| {
        let broker = Arc::clone(&broker);
        let child = embedded::current_child_execution();
        let turn_cancel = turn_cancel
            .lock()
            .expect("turn cancellation lock poisoned")
            .clone();
        let mut payload = json!({"action":"before", "toolCallId":call.tool_call.id, "name":call.tool_call.name, "input":call.args});
        Box::pin(async move {
            let scope = match child {
                Ok(Some(child)) => {
                    payload["agentId"] = json!(child.id());
                    payload["cwd"] = json!(child.cwd());
                    payload["taskToolCallId"] = json!(child.parent_tool_call_id());
                    Ok(child.cancellation().clone())
                }
                Ok(None) => turn_cancel
                    .ok_or_else(|| "No active desktop turn owns the tool request".to_owned()),
                Err(error) => Err(error.to_string()),
            };
            let result = match scope {
                Ok(scope) => tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err("Tool execution cancelled".into()),
                    _ = scope.cancelled() => Err("Agent operation cancelled".into()),
                    decision = broker.request(payload, scope.clone()) => {
                        if cancel.is_cancelled() || scope.is_cancelled() {
                            Err("Tool execution cancelled".into())
                        } else {
                            decision.map(|_| ())
                        }
                    }
                },
                Err(error) => Err(error),
            };
            result.err().map(|reason| BeforeToolCallResult {
                block: true,
                reason: Some(reason),
                ..Default::default()
            })
        })
    }));
    let output = output.clone();
    config.provider_request_hook = Some(Arc::new(move || {
        let _ = output.try_send(json!({"type":"extension_ui_request","method":"setStatus","statusKey":"shob-provider","statusText":"request"}));
    }));
    EmbeddedSession::spawn(config).map_err(anyhow::Error::msg)
}

fn take_prompt_images(value: Value) -> Result<Vec<embedded::ImageContent>, String> {
    const MAX_IMAGES: usize = 4;
    const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
    let images = match value {
        Value::Null => return Ok(Vec::new()),
        Value::Array(images) if images.len() <= MAX_IMAGES => images,
        _ => return Err("Attach at most four PNG or JPEG images.".into()),
    };
    let mut remaining = MAX_IMAGE_BYTES;
    images
        .into_iter()
        .map(|part| {
            if part["type"] != "image" {
                return Err("Invalid image attachment.".into());
            }
            let image: embedded::ImageContent =
                serde_json::from_value(part).map_err(|_| "Invalid image attachment.")?;
            let magic: &[u8] = match image.mime_type.as_str() {
                "image/png" => b"\x89PNG\r\n\x1a\n",
                "image/jpeg" => b"\xff\xd8\xff",
                _ => return Err("Only PNG and JPEG image attachments are supported.".into()),
            };
            if image.data.len() as u64 > remaining.div_ceil(3) * 4 {
                return Err("Image attachments exceed 8 MiB.".into());
            }
            let invalid = |_| "Invalid image attachment encoding.";
            let mut decoded = base64::read::DecoderReader::new(
                image.data.as_bytes(),
                &base64::engine::general_purpose::STANDARD,
            );
            let mut header = [0; 8];
            decoded
                .read_exact(&mut header[..magic.len()])
                .map_err(invalid)?;
            if &header[..magic.len()] != magic {
                return Err("Image data does not match its declared format.".into());
            }
            let decoded_bytes = magic.len() as u64
                + io::copy(&mut decoded.take(remaining + 1), &mut io::sink()).map_err(invalid)?;
            remaining = remaining
                .checked_sub(decoded_bytes)
                .ok_or("Image attachments exceed 8 MiB.")?;
            Ok(image)
        })
        .collect()
}

async fn serve(
    options: Options,
    output: &mpsc::Sender<Value>,
    broker: Arc<ApprovalBroker>,
) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let wake = Arc::new(Notify::new());
    let turn_cancel = Arc::new(Mutex::new(None));
    let mcp = Arc::new(tokio::sync::Mutex::new(mcp_manager::Manager::new(
        cwd.clone(),
    )));
    let mut session = configure_session(
        &options,
        &cwd,
        &broker,
        output,
        Arc::clone(&turn_cancel),
        Arc::clone(&mcp),
    )?;
    session.set_wake({
        let wake = Arc::clone(&wake);
        Arc::new(move || wake.notify_one())
    });
    let identity = loop {
        wake.notified().await;
        for event in session.poll() {
            match event {
                SessionEvent::Error(error) => bail!("{error}"),
                SessionEvent::Closed => bail!("The Rust agent closed during startup"),
                _ => {}
            }
        }
        if let Some(identity) = session.identity() {
            ensure!(
                options
                    .session
                    .as_ref()
                    .is_none_or(|expected| *expected == identity.id),
                "Rust agent could not restore the requested session"
            );
            if let Some((provider, model)) = options
                .model
                .as_deref()
                .and_then(|selector| selector.split_once('/'))
            {
                ensure!(
                    provider == identity.provider && model == identity.model,
                    "Rust agent could not select the requested model"
                );
            }
            break identity;
        }
    };
    let embedded::SessionIdentity {
        id,
        provider,
        model,
    } = identity;
    emit(output, json!({"type":"ready", "supportedProtocolVersions":[2], "maxFrameBytes":WIRE_FRAME,"maxReassembledFrameBytes":MAX_FRAME})).await?;
    let mut input = spawn_reader();
    let (start_send, mut start_receive) = mpsc::channel(1);
    let mut turn: Option<Turn> = None;
    let mut compact: Option<(Value, Option<String>)> = None;
    let mut filter: Option<HashSet<String>> = None;
    let mut levels = None;
    let mut protocol = false;
    let mut subagent_events = false;
    loop {
        tokio::select! {
            _ = wake.notified() => {
                for event in session.poll() {
                    match event {
                        SessionEvent::Error(error) => if let Some(turn) = turn.as_mut() {
                            turn.error = Some(error);
                        } else if let Some((_, failure)) = compact.as_mut() {
                            *failure = Some(error);
                        } else {
                            emit(output, json!({"type":"extension_ui_request", "method":"notify", "message":error})).await?;
                        },
                        SessionEvent::Closed => bail!("The Rust agent session closed"),
                        SessionEvent::ChildEvent { id, event } if subagent_events => {
                            if let Some(event) = event_frame(*event) {
                                emit(output, json!({"type":"subagent_event","payload":{"id":id,"event":event}})).await?;
                            }
                        }
                        SessionEvent::ChildLifecycle { parent_tool_call_id, progress } if subagent_events => {
                            emit(output, json!({"type":"subagent_lifecycle","payload":{
                                "parentToolCallId":parent_tool_call_id,"progress":progress
                            }})).await?;
                        }
                        SessionEvent::Done => if let Some(turn) = turn.take() {
                            let status = if turn.cancel.is_cancelled() { "aborted" } else if turn.error.is_some() { "error" } else { "completed" };
                            let mut result = json!({"type":"prompt_result", "id":turn.request["id"], "status":status, "agentInvoked":true, "sessionSettled":true});
                            if let Some(error) = &turn.error { result["error"] = json!({"message":error}); }
                            emit(output, result).await?;
                            emit(output, json!({"type":"session_settled"})).await?;
                        } else if let Some((request, error)) = compact.take() {
                            reply(output, &request, error.map_or(Ok(Value::Null), Err)).await?;
                        },
                        event => if let Some(frame) = event_frame(event)
                            && filter.as_ref().is_none_or(|types| frame["type"].as_str().is_some_and(|kind| types.contains(kind)))
                        {
                            emit(output, frame).await?;
                        },
                    }
                }
            }
            result = start_receive.recv() => {
                let result: Result<Value, String> = result.context("Agent start channel closed")?;
                let active = turn.as_mut().context("Received an unsolicited agent start reply")?;
                let start = result.and_then(|context| {
                    if active.cancel.is_cancelled() { return Err("The prompt was cancelled".into()); }
                    let suffix = context["suffix"].as_str().filter(|suffix| !suffix.is_empty()).map(Arc::from);
                    if let Some(level) = context["level"].as_str() { session.set_thinking_level(level)?; }
                    let images = take_prompt_images(active.request["images"].take())?;
                    let message = active.request["message"].as_str().ok_or("Invalid prompt message")?;
                    let planning = context["planning"].as_bool().ok_or("Missing desktop Plan Mode state")?;
                    session.send_prompt_with_images_in_mode(message, images, suffix, planning)
                });
                match start {
                    Ok(()) => {
                        active.started = true;
                        reply(output, &active.request, Ok(json!({"agentInvoked":true}))).await?;
                        emit(output, json!({"type":"agent_start"})).await?;
                    }
                    Err(error) => {
                        reply(output, &active.request, Err(error)).await?;
                        turn = None;
                    }
                }
            }
            request = input.recv() => {
                let Some(request) = request else { break; };
                let request = request?;
                if broker.respond(&request) { continue; }
                let result = match request["type"].as_str() {
                    Some("negotiate_protocol") if request["protocolVersion"] == 2 => {
                        protocol = true;
                        Ok(json!({"protocolVersion":2}))
                    }
                    Some("set_event_filter") if request["messageUpdates"] == "delta" => {
                        if let Some(events) = request["events"].as_array().filter(|events| events.len() <= 128)
                            && let Some(types) = events.iter().map(|event| event.as_str().filter(|kind| kind.len() <= 128).map(str::to_owned)).collect()
                        {
                            filter = Some(types);
                            Ok(json!({"messageUpdates":"delta"}))
                        } else {
                            Err("Invalid worker event filter".into())
                        }
                    }
                    Some("desktop_capabilities") => Ok(json!({"toolApproval":"host", "sessionFormat":4})),
                    Some("get_available_commands") => {
                        let commands: Vec<_> = skill_listing::discover(&cwd, None).await.into_iter()
                            .map(|(name, description)| json!({"name":format!("skill:{name}"), "description":description, "source":"skill"}))
                            .collect();
                        Ok(json!({"toolApproval":"host", "sessionFormat":4, "commands":commands}))
                    }
                    Some("get_state") => Ok(json!({"sessionId":id,"model":{"id":model,"provider":provider},"isStreaming":turn.as_ref().is_some_and(|t|t.started)})),
                    Some("get_available_models") => providers::available_models().map(|models| json!({"models":models})),
                    Some("set_subagent_subscription") => match request["level"].as_str() {
                        Some(level @ ("events" | "off")) => {
                            subagent_events = level == "events";
                            Ok(json!({"level":level}))
                        }
                        _ => Err("Invalid subagent subscription".into()),
                    },
                    Some("get_subagents") => request["rootSessionId"].as_str().ok_or_else(|| "Missing root session identity".to_owned()).and_then(|root| session.subagents(root)),
                    Some("cancel_subagent") => session.cancel_subagent(&request),
                    Some("steer_subagent") => session.steer_subagent(&request).await,
                    Some("shob_manage") if request["action"].as_str().is_some_and(|action| action.starts_with("mcp")) => {
                        let action = request["action"].as_str().unwrap_or_default();
                        let Ok(mut manager) = mcp.try_lock() else {
                            reply(output, &request, Ok(json!({"fault":"Wait for the current MCP operation to finish."}))).await?;
                            continue;
                        };
                        if action != "mcp" && (turn.is_some() || compact.is_some()) {
                            Ok(json!({"fault":"Wait for the current agent operation to finish."}))
                        } else {
                            let token = CancellationToken::new();
                            let _cancel = token.clone().drop_guard();
                            match tokio::time::timeout(std::time::Duration::from_secs(120), manager.manage(action, &request["params"], &token)).await {
                                Ok(Ok(mut panel)) => {
                                    panel["context"] = json!(id);
                                    Ok(panel)
                                }
                                Ok(Err(error)) => Ok(json!({"fault":error.to_string()})),
                                Err(_) => Ok(json!({"fault":"MCP management timed out."})),
                            }
                        }
                    }
                    Some("get_session_stats") if turn.is_none() && compact.is_none() => {
                        session.session_stats().await.map(|(stats, limit)| json!({
                            "tokens": {"input":stats.input,"output":stats.output,"cacheRead":stats.cache_read,"cacheWrite":stats.cache_write},
                            "cost":stats.cost_total,
                            "contextUsage":{"contextWindow":limit,"tokens":stats.context_tokens},
                        }))
                    }
                    Some("get_session_stats") => Err("Wait for the agent to finish before reading session usage".into()),
                    Some("get_context_breakdown") if turn.is_none() && compact.is_none() => {
                        session.context_usage().await.map(|(estimate, limit)| {
                            estimate.map_or(Value::Null, |estimate| json!({
                                "anchored":estimate.usage_tokens > 0, "usedTokens":estimate.tokens.max(0),
                                "contextWindow":limit, "conversationOnly":true,
                            }))
                        })
                    }
                    Some("get_context_breakdown") => Err("Wait for the agent to finish before inspecting context".into()),
                    Some("get_available_thinking_levels") => {
                        if levels.is_none() {
                            levels = embedded::chat_catalog().ok().and_then(|catalog| catalog.into_iter().find(|row| row.provider == provider && row.id == model)).map(|row| row.thinking_levels);
                        }
                        Ok(json!({"levels":levels}))
                    }
                    Some("extension_ui_response") => continue,
                    Some("set_thinking_level") => request["level"].as_str().ok_or_else(||"Invalid thinking level".to_owned()).and_then(|level| session.set_thinking_level(level)).map(|()|json!({"level":request["level"]})),
                    Some("prompt" | "compact") if !protocol => Err("Negotiate the Rust worker protocol first".into()),
                    Some("prompt" | "compact") if turn.is_some() || compact.is_some() => Err("An agent operation is already active".into()),
                    Some("compact") if !request["customInstructions"].is_null() && !request["customInstructions"].is_string() => Err("Invalid compaction instructions".into()),
                    Some("compact") => {
                        let custom = request["customInstructions"].as_str().filter(|text|!text.is_empty());
                        match session.compact(custom) {
                            Ok(()) => {
                                compact = Some((request, None));
                                continue;
                            }
                            Err(error) => Err(error),
                        }
                    }
                    Some("prompt") if !request["message"].is_string() => Err("Invalid prompt message".into()),
                    Some("prompt") => {
                        let cancel = CancellationToken::new();
                        *turn_cancel.lock().expect("turn cancellation lock poisoned") = Some(cancel.clone());
                        turn = Some(Turn { request, cancel:cancel.clone(), started:false, error:None });
                        let broker = Arc::clone(&broker);
                        let send = start_send.clone();
                        tokio::spawn(async move { let _ = send.send(broker.request(json!({"action":"start"}), cancel).await).await; });
                        continue;
                    }
                    Some("abort") => {
                        if let Some(turn) = &turn { turn.cancel.cancel(); }
                        session.cancel().map(|()| json!({"aborted":true}))
                    }
                    Some("steer") if turn.as_ref().is_some_and(|t| t.started && !t.cancel.is_cancelled()) => request["message"].as_str().ok_or_else(||"Invalid steering message".to_owned()).and_then(|text|session.steer(text)).map(|()|Value::Null),
                    Some("steer") => Err("Steering requires an active Rust turn".into()),
                    Some("ping") => Ok(json!({"ok":true})),
                    Some("stop") => { reply(output, &request, Ok(json!({"stopped":true}))).await?; break; }
                    _ => Err("Unsupported Rust worker command".into()),
                };
                reply(output, &request, result).await?;
            }
        }
    }
    if let Some(turn) = turn {
        turn.cancel.cancel();
    }
    Ok(())
}

fn event_frame(event: SessionEvent) -> Option<Value> {
    match event {
        SessionEvent::Text(delta) => Some(
            json!({"type":"message_update", "assistantMessageEvent":{"type":"text_delta","delta":delta}}),
        ),
        SessionEvent::Thinking(delta) => Some(
            json!({"type":"message_update", "assistantMessageEvent":{"type":"thinking_delta","delta":delta}}),
        ),
        SessionEvent::Status(message) => {
            Some(json!({"type":"extension_ui_request", "method":"notify", "message":message}))
        }
        SessionEvent::ToolStart { id, name, input } => Some(
            json!({"type":"tool_execution_start","toolCallId":id,"toolName":name,"args":serde_json::from_str(&input).unwrap_or(Value::String(input))}),
        ),
        SessionEvent::ToolUpdate { id, name, output } => Some(
            json!({"type":"tool_execution_update","toolCallId":id,"toolName":name,"partialResult":{"content":[{"type":"text","text":output}]}}),
        ),
        SessionEvent::ToolEnd {
            id,
            name,
            output,
            failed,
        } => Some(
            json!({"type":"tool_execution_end","toolCallId":id,"toolName":name,"isError":failed,"result":{"content":[{"type":"text","text":output}]}}),
        ),
        SessionEvent::Usage(usage) => Some(
            json!({"type":"message_end","message":{"role":"assistant","usage":{"input":usage.input,"output":usage.output,"cacheRead":usage.cache_read,"cacheWrite":usage.cache_write,"cost":{"total":usage.cost}}}}),
        ),
        SessionEvent::ToolDetails { .. }
        | SessionEvent::Codemode { .. }
        | SessionEvent::ChildEvent { .. }
        | SessionEvent::ChildLifecycle { .. }
        | SessionEvent::Error(_)
        | SessionEvent::Done
        | SessionEvent::Closed => None,
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("version") if args.next().is_none() => {
            println!("shob-rust/{}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("providers") if args.next().is_none() => providers::run(),
        Some("complete") => complete::run(args),
        Some("skills") => skill_listing::run(args.map(std::ffi::OsString::from)),
        Some("import-credentials") => {
            let source = args.next().context("Specify a source agent.db")?;
            let destination = args
                .next()
                .context("Specify a native configuration directory")?;
            let mut models = None;
            let mut unlock = false;
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--models" if models.is_none() => {
                        models = Some(args.next().context("Specify the source models.yml")?)
                    }
                    "--unlock-stdin" if !unlock => unlock = true,
                    _ => bail!("Unexpected credential import option"),
                }
            }
            let mut stdin = io::stdin().lock();
            let counts = credential_import::import_credentials(
                Path::new(&source),
                Path::new(&destination),
                models.as_deref().map(Path::new),
                unlock.then_some(&mut stdin as &mut dyn Read),
            )?;
            let mut report = json!({"imported": counts.imported, "skipped": counts.skipped});
            if models.is_some() {
                report["providersImported"] = json!(counts.providers_imported);
                report["providersSkipped"] = json!(counts.providers_skipped);
            }
            if counts.oauth_imported + counts.oauth_skipped != 0 {
                report["oauthImported"] = json!(counts.oauth_imported);
                report["oauthSkipped"] = json!(counts.oauth_skipped);
            }
            if counts.sealed_imported + counts.sealed_skipped != 0 {
                report["sealedImported"] = json!(counts.sealed_imported);
                report["sealedSkipped"] = json!(counts.sealed_skipped);
            }
            if !counts.oauth_unportable.is_empty() {
                report["oauthUnportable"] = json!(counts.oauth_unportable);
            }
            println!("{report}");
            Ok(())
        }
        Some("rpc") => {
            let options = Options::parse(args)?;
            if options.prewarm {
                let mut byte = [0];
                if io::stdin().lock().read(&mut byte)? == 0 {
                    return Ok(());
                }
                ensure!(byte == [b'\n'], "Invalid Rust worker activation byte");
            }
            let (output, writer) = spawn_writer();
            let broker = Arc::new(ApprovalBroker::new(output.clone()));
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let result = runtime.block_on(serve(options, &output, Arc::clone(&broker)));
            broker.close();
            drop(runtime);
            drop(broker);
            drop(output);
            let flushed = writer
                .join()
                .map_err(|_| anyhow!("The Rust worker writer panicked"))?;
            result.and(flushed)
        }
        _ => bail!("Unknown Rust worker request"),
    }
}
