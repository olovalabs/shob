use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use embedded::EventQueue;
use serde_json::{Value, json};
use smol::channel::{Receiver, Sender};
use smol::future::race;
use smol::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use smol::process::{Child, ChildStdin, ChildStdout, Command};

use crate::acp_agents::Agent;
use crate::agent_bridge::{
    AgentEvent, ContextCost, ContextUpdate, PermissionMode, coalesce_events, signal_wake,
};
use crate::agent_interaction::{self, Request, Response};

mod pi;

const MAX_FRAME: usize = 2 * 1024 * 1024;
const MAX_MODELS: usize = 512;
const SETUP_TIMEOUT: Duration = Duration::from_secs(12);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(3);
const AUTH_REQUIRED: i64 = -32000;
const AUTH_MESSAGE: &str = "Sign-in required. Open Settings → ACP Agents to sign in.";

pub(crate) fn requires_sign_in(error: &str) -> bool {
    error.ends_with(AUTH_MESSAGE)
}

fn format_prompt_error(agent: &Agent, error: String) -> String {
    // OpenCode also reports provider/model access failures as ACP auth errors.
    let error = if agent.id == "acp-opencode" && error == AUTH_MESSAGE {
        "The provider refused access to the selected model. Try a model your plan includes, or check the provider sign-in in OpenCode.".into()
    } else {
        error
    };
    agent.format_error(error)
}

#[derive(Clone, Debug)]
pub(crate) struct Model {
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Effort {
    pub(crate) choices: Vec<Model>,
    pub(crate) current: Option<String>,
    pub(crate) default: Option<String>,
}

impl Effort {
    fn supports(&self, id: &str) -> bool {
        self.choices.iter().any(|choice| choice.id == id)
    }

    pub(crate) fn selected<'a>(&'a self, preferred: Option<&str>) -> Option<&'a Model> {
        let id = preferred
            .filter(|id| self.supports(id))
            .or(self.current.as_deref())?;
        self.choices.iter().find(|choice| choice.id == id)
    }
}

pub(crate) struct Probe {
    pub(crate) models: Vec<Model>,
    pub(crate) current: Option<String>,
    pub(crate) effort: Effort,
}

struct Prompt {
    text: String,
    effort: Option<String>,
}

pub(crate) struct Bridge {
    prompts: Sender<Prompt>,
    effort: Mutex<Option<String>>,
    cancel: Sender<()>,
    events: Arc<EventQueue<AgentEvent>>,
    requests: Receiver<Request>,
    mode: Arc<AtomicU8>,
    mode_changed: Sender<()>,
    _task: smol::Task<()>,
}

struct Approvals {
    requests: Sender<Request>,
    mode: Arc<AtomicU8>,
    changed: Receiver<()>,
}

impl Approvals {
    fn new(requests: Sender<Request>, mode: PermissionMode) -> (Self, Sender<()>) {
        let (changed, incoming) = smol::channel::bounded(1);
        (
            Self {
                requests,
                mode: Arc::new(AtomicU8::new(mode.value())),
                changed: incoming,
            },
            changed,
        )
    }

    fn permits(&self, tool: &Value) -> bool {
        let Some(id) = tool["toolCallId"].as_str().filter(|id| !id.is_empty()) else {
            return false;
        };
        // Antigravity also uses request_permission to deliver user questions.
        if id.starts_with("interaction_") {
            return false;
        }
        let mode = self.mode.load(Ordering::Acquire);
        mode == PermissionMode::Full.value()
            || (mode == PermissionMode::Auto.value()
                && matches!(tool["kind"].as_str(), Some("read" | "search")))
    }
}

impl Bridge {
    pub(crate) fn spawn(
        agent: &'static Agent,
        cwd: PathBuf,
        model: String,
        mode: PermissionMode,
    ) -> Self {
        let (prompts, incoming) = smol::channel::bounded::<Prompt>(1);
        let (cancel, stop) = smol::channel::bounded(1);
        let (request_sender, requests) = smol::channel::bounded(1);
        let (approvals, mode_changed) = Approvals::new(request_sender, mode);
        let mode = approvals.mode.clone();
        let events = Arc::new(EventQueue::default());
        let output = events.clone();
        let task = smol::spawn(async move {
            let Ok(mut prompt) = incoming.recv().await else {
                return;
            };
            let opened = race(
                async { Some(open_selected(agent, &cwd, &model).await) },
                async {
                    let _ = stop.recv().await;
                    None
                },
            )
            .await;
            let mut session = match opened {
                Some(Ok(session)) => session,
                Some(Err(error)) => {
                    emit(&output, AgentEvent::Error(error)).await;
                    emit(&output, AgentEvent::Closed).await;
                    return;
                }
                None => {
                    emit(&output, AgentEvent::Done).await;
                    emit(&output, AgentEvent::Closed).await;
                    return;
                }
            };
            let mut had_override = false;
            loop {
                let result = race(
                    async {
                        Some(
                            with_timeout(
                                SETUP_TIMEOUT,
                                session.prepare(prompt.effort.as_deref(), had_override, &output),
                            )
                            .await,
                        )
                    },
                    async {
                        let _ = stop.recv().await;
                        None
                    },
                )
                .await;
                let result = match result {
                    Some(Ok(overridden)) => {
                        had_override = overridden;
                        session.turn(prompt.text, &output, &approvals, &stop).await
                    }
                    Some(Err(error)) => Err(error),
                    None => {
                        emit(&output, AgentEvent::Done).await;
                        emit(&output, AgentEvent::Closed).await;
                        return;
                    }
                };
                if let Err(error) = result {
                    emit(
                        &output,
                        AgentEvent::Error(format_prompt_error(agent, error)),
                    )
                    .await;
                    emit(&output, AgentEvent::Closed).await;
                    return;
                }
                let _ = stop.try_recv();
                emit(&output, AgentEvent::Done).await;
                let Some(text) = session.next_prompt(&incoming, &output).await else {
                    return;
                };
                prompt = text;
            }
        });
        Self {
            prompts,
            effort: Mutex::default(),
            cancel,
            events,
            requests,
            mode,
            mode_changed,
            _task: task,
        }
    }

    pub(crate) fn prompt(&self, prompt: String) -> Result<(), String> {
        self.prompts
            .try_send(Prompt {
                text: prompt,
                effort: self.effort.lock().unwrap().clone(),
            })
            .map_err(|_| "The ACP agent is busy or has closed.".into())
    }

    pub(crate) fn set_thinking_level(&self, level: &str) {
        *self.effort.lock().unwrap() = (!level.is_empty()).then(|| level.to_owned());
    }

    pub(crate) fn set_permission_mode(&self, mode: PermissionMode) {
        if self.mode.swap(mode.value(), Ordering::AcqRel) != mode.value() {
            let _ = self.mode_changed.try_send(());
        }
    }

    pub(crate) fn cancel(&self) {
        let _ = self.cancel.try_send(());
    }

    pub(crate) fn poll(&self) -> Vec<AgentEvent> {
        let (events, more) = self.events.drain();
        if more {
            signal_wake();
        }
        coalesce_events(events)
    }

    pub(crate) fn poll_requests(&self) -> Vec<Request> {
        self.requests
            .try_recv()
            .ok()
            .into_iter()
            .filter(Request::alive)
            .collect()
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.events.close();
        self.requests.close();
    }
}

async fn emit(events: &EventQueue<AgentEvent>, event: AgentEvent) {
    if events.send(event).await.is_ok() {
        signal_wake();
    }
}

pub(crate) async fn probe(
    agent: &'static Agent,
    path: PathBuf,
    cwd: Option<&Path>,
) -> Result<Probe, String> {
    let scratch = if cwd.is_none() {
        Some(
            smol::unblock(tempfile::tempdir)
                .await
                .map_err(error_string)?,
        )
    } else {
        None
    };
    let cwd = cwd
        .or_else(|| scratch.as_ref().map(tempfile::TempDir::path))
        .unwrap();
    let result = with_timeout(SETUP_TIMEOUT, async {
        if agent.uses_pi_rpc(&path) {
            return pi::Session::probe(&path, cwd).await;
        }
        let (session, catalog) = Session::open(agent, &path, cwd).await?;
        Ok(Probe {
            models: catalog.models,
            current: catalog.current,
            effort: session.effort,
        })
    })
    .await;
    if let Some(scratch) = scratch {
        smol::unblock(move || drop(scratch)).await;
    }
    result.map_err(|error| agent.format_error(error))
}

pub(crate) async fn probe_effort(
    agent: &'static Agent,
    cwd: &Path,
    model: &str,
) -> Result<Effort, String> {
    let path = smol::unblock(move || agent.detect())
        .await
        .ok_or("ACP agent no longer installed.")?;
    with_timeout(SETUP_TIMEOUT, async {
        if agent.uses_pi_rpc(&path) {
            let mut session = pi::Session::open_probe(&path, cwd).await?;
            session.select(model).await?;
            session.discover_effort().await?;
            return Ok(session.effort);
        }
        let (mut session, catalog) = Session::open(agent, &path, cwd).await?;
        session.select(&catalog, model).await?;
        Ok(session.effort)
    })
    .await
}

enum CliSession {
    Acp(Session),
    Pi(pi::Session),
}

impl CliSession {
    async fn next_prompt(
        &mut self,
        incoming: &Receiver<Prompt>,
        events: &EventQueue<AgentEvent>,
    ) -> Option<Prompt> {
        if let Self::Acp(session) = self {
            loop {
                let message = race(async { Ok(incoming.recv().await.ok()) }, async {
                    Err(session.wire.read().await)
                })
                .await;
                match message {
                    Ok(prompt) => return prompt,
                    Err(Ok(message)) => {
                        if with_timeout(
                            CANCEL_TIMEOUT,
                            session.handle_out_of_turn(&message, events),
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                    }
                    Err(Err(_)) => break,
                }
            }
        }
        incoming.recv().await.ok()
    }

    async fn prepare(
        &mut self,
        preferred: Option<&str>,
        had_override: bool,
        events: &EventQueue<AgentEvent>,
    ) -> Result<bool, String> {
        let effort = self.effort();
        if let Some(choice) = preferred.filter(|choice| !effort.supports(choice)) {
            emit(
                events,
                AgentEvent::Status(format!(
                    "The agent doesn't offer reasoning effort ‘{choice}’ for this model."
                )),
            )
            .await;
        }
        let preferred = preferred.filter(|choice| effort.supports(choice));
        let default = if had_override {
            effort.default.as_deref()
        } else {
            None
        };
        if let Some(target) = preferred
            .or(default)
            .filter(|target| effort.current.as_deref() != Some(*target))
            .map(str::to_owned)
        {
            match self {
                Self::Acp(session) => session.set_effort(&target).await?,
                Self::Pi(session) => session.set_effort(&target).await?,
            }
        }
        emit(events, AgentEvent::AcpEffort(self.effort().clone())).await;
        Ok(preferred.is_some())
    }

    fn effort(&self) -> &Effort {
        match self {
            Self::Acp(session) => &session.effort,
            Self::Pi(session) => &session.effort,
        }
    }

    async fn turn(
        &mut self,
        prompt: String,
        events: &EventQueue<AgentEvent>,
        approvals: &Approvals,
        stop: &Receiver<()>,
    ) -> Result<(), String> {
        match self {
            Self::Acp(session) => session.turn(prompt, events, approvals, stop).await,
            Self::Pi(session) => session.turn(prompt, events, approvals, stop).await,
        }
    }
}

async fn open_selected(agent: &'static Agent, cwd: &Path, id: &str) -> Result<CliSession, String> {
    let path = smol::unblock(move || agent.detect()).await.ok_or_else(|| {
        format!(
            "{} is no longer installed. Check Settings → ACP Agents.",
            agent.name
        )
    })?;
    with_timeout(SETUP_TIMEOUT, async {
        if agent.uses_pi_rpc(&path) {
            let mut session = pi::Session::open(&path, cwd).await?;
            session.select(id).await?;
            session.discover_effort().await?;
            return Ok(CliSession::Pi(session));
        }
        let (mut session, catalog) = Session::open(agent, &path, cwd).await?;
        session.select(&catalog, id).await?;
        Ok(CliSession::Acp(session))
    })
    .await
    .map_err(|error| agent.format_error(error))
}

async fn with_timeout<T>(
    duration: Duration,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    race(work, async {
        smol::Timer::after(duration).await;
        Err("The ACP agent did not respond in time.".into())
    })
    .await
}

fn error_string(error: impl std::fmt::Display) -> String {
    error.to_string()
}

struct Catalog {
    models: Vec<Model>,
    current: Option<String>,
    config_id: Option<String>,
}

impl Catalog {
    fn from_session(session: &Value) -> Self {
        if let Some(option) = session["configOptions"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|option| {
                option["type"] == "select"
                    && (option["category"] == "model" || option["id"] == "model")
            })
            && let Some(config_id) = option["id"].as_str()
        {
            let mut models = Vec::new();
            for choice in option["options"].as_array().into_iter().flatten() {
                if choice["options"].is_array() {
                    add_models(&mut models, &choice["options"], "value");
                } else {
                    add_model(&mut models, choice, "value");
                }
                if models.len() == MAX_MODELS {
                    break;
                }
            }
            return Self {
                models,
                current: option["currentValue"].as_str().map(str::to_owned),
                config_id: Some(config_id.into()),
            };
        }
        let legacy = &session["models"];
        let mut models = Vec::new();
        add_models(&mut models, &legacy["availableModels"], "modelId");
        Self {
            models,
            current: legacy["currentModelId"].as_str().map(str::to_owned),
            config_id: None,
        }
    }
}

fn add_models(models: &mut Vec<Model>, options: &Value, key: &str) {
    for choice in options.as_array().into_iter().flatten() {
        if models.len() == MAX_MODELS {
            break;
        }
        add_model(models, choice, key);
    }
}

fn add_model(models: &mut Vec<Model>, choice: &Value, key: &str) {
    if let Some(id) = choice[key]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control))
        && !models.iter().any(|model| model.id == id)
    {
        let name = choice["name"]
            .as_str()
            .filter(|name| {
                !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
            })
            .unwrap_or(id);
        models.push(Model {
            id: id.into(),
            name: name.into(),
        });
    }
}

fn existing_auth_method(
    agent: &Agent,
    methods: &Value,
    has_env: impl Fn(&str) -> bool,
) -> Option<&'static str> {
    agent.auth.iter().find_map(|&(id, keys)| {
        let advertised = methods.as_array().into_iter().flatten().any(|method| {
            method["id"] == id && matches!(method["type"].as_str(), None | Some("agent"))
        });
        (advertised && (keys.is_empty() || keys.iter().any(|key| has_env(key)))).then_some(id)
    })
}

struct Session {
    wire: Wire,
    id: String,
    effort: Effort,
    effort_id: Option<String>,
}

fn effort_option(options: &Value) -> (Option<String>, Effort) {
    let Some(option) = options
        .as_array()
        .into_iter()
        .flatten()
        .find(|option| option["type"] == "select" && option["category"] == "thought_level")
    else {
        return (None, Effort::default());
    };
    let Some(id) = option["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 512)
    else {
        return (None, Effort::default());
    };
    let mut choices = Vec::new();
    for choice in option["options"].as_array().into_iter().flatten() {
        for value in choice["options"]
            .as_array()
            .map_or(std::slice::from_ref(choice), Vec::as_slice)
        {
            if choices.len() >= 16 {
                break;
            }
            add_model(&mut choices, value, "value");
        }
        if choices.len() >= 16 {
            break;
        }
    }
    let current = option["currentValue"]
        .as_str()
        .filter(|current| choices.iter().any(|choice| choice.id == *current))
        .map(str::to_owned);
    (
        Some(id.to_owned()),
        Effort {
            choices,
            default: current.clone(),
            current,
        },
    )
}

impl Session {
    async fn open(agent: &Agent, path: &Path, cwd: &Path) -> Result<(Self, Catalog), String> {
        let mut wire = Wire::spawn(path, agent.args, cwd).await?;
        let init = wire
            .call(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {},
                    "clientInfo": {"name": "shob", "version": env!("CARGO_PKG_VERSION")}
                }),
            )
            .await?;
        if init["protocolVersion"] != 1 {
            return Err("The agent does not support ACP protocol version 1.".into());
        }
        let params = json!({"cwd": cwd, "mcpServers": []});
        let mut response = wire.call("session/new", params.clone()).await;
        if response.as_ref().is_err_and(|error| error == AUTH_MESSAGE)
            && let Some(method) = existing_auth_method(agent, &init["authMethods"], |key| {
                std::env::var(key).is_ok_and(|value| !value.trim().is_empty())
            })
        {
            wire.call("authenticate", json!({"methodId": method}))
                .await?;
            response = wire.call("session/new", params).await;
        }
        let response = response?;
        let id = response["sessionId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("The ACP agent did not return a session ID.")?
            .to_owned();
        let (effort_id, effort) = effort_option(&response["configOptions"]);
        Ok((
            Self {
                wire,
                id,
                effort,
                effort_id,
            },
            Catalog::from_session(&response),
        ))
    }

    async fn select(&mut self, catalog: &Catalog, id: &str) -> Result<(), String> {
        if id.is_empty() || catalog.current.as_deref() == Some(id) {
            return Ok(());
        }
        if !catalog.models.iter().any(|model| model.id == id) {
            return Err("The selected model is no longer available in the ACP agent.".into());
        }
        let (method, params) = match &catalog.config_id {
            Some(config_id) => (
                "session/set_config_option",
                json!({"sessionId": self.id, "configId": config_id, "value": id}),
            ),
            None => (
                "session/set_model",
                json!({"sessionId": self.id, "modelId": id}),
            ),
        };
        self.configure(method, params, true).await
    }

    async fn set_effort(&mut self, target: &str) -> Result<(), String> {
        self.configure(
            "session/set_config_option",
            json!({
                "sessionId": self.id, "configId": self.effort_id, "value": target
            }),
            false,
        )
        .await
    }

    fn update_options(&mut self, options: &Value, selecting_model: bool) {
        if !options.is_array() {
            return;
        }
        let (id, mut effort) = effort_option(options);
        if !selecting_model
            && id == self.effort_id
            && let Some(default) = &self.effort.default
            && effort.supports(default)
        {
            effort.default = Some(default.clone());
        }
        self.effort = effort;
        self.effort_id = id;
    }

    async fn configure(
        &mut self,
        method: &str,
        params: Value,
        selecting_model: bool,
    ) -> Result<(), String> {
        let id = self.wire.start_call(method, params).await?;
        loop {
            let message = self.wire.read().await?;
            if message.get("method").is_none() && message["id"] == id {
                self.update_options(&rpc_result(message)?["configOptions"], selecting_model);
                return Ok(());
            }
            if let Some(options) = self.options_update(&message) {
                self.update_options(options, selecting_model);
            } else {
                self.wire.reject(&message).await?;
            }
        }
    }

    fn options_update<'a>(&self, message: &'a Value) -> Option<&'a Value> {
        let params = &message["params"];
        (message["method"] == "session/update"
            && params["sessionId"] == self.id
            && params["update"]["sessionUpdate"] == "config_option_update")
            .then_some(&params["update"]["configOptions"])
    }

    async fn turn(
        &mut self,
        prompt: String,
        events: &EventQueue<AgentEvent>,
        approvals: &Approvals,
        stop: &Receiver<()>,
    ) -> Result<(), String> {
        let id = with_timeout(
            CANCEL_TIMEOUT,
            self.wire.start_call(
                "session/prompt",
                json!({
                    "sessionId": self.id,
                    "prompt": [{"type": "text", "text": prompt}]
                }),
            ),
        )
        .await?;
        let cancelled = self.receive_turn(id, events, approvals, stop).await?;
        if cancelled {
            with_timeout(CANCEL_TIMEOUT, async {
                self.wire.write(json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": self.id}})).await?;
                loop {
                    let message = self.wire.read().await?;
                    if message.get("method").is_none() && message["id"] == id {
                        return Ok(());
                    }
                    self.handle_out_of_turn(&message, events).await?;
                }
            }).await?;
        }
        Ok(())
    }

    async fn handle_out_of_turn(
        &mut self,
        message: &Value,
        events: &EventQueue<AgentEvent>,
    ) -> Result<(), String> {
        let params = &message["params"];
        if let Some(options) = self.options_update(message) {
            self.update_options(options, false);
            emit(events, AgentEvent::AcpEffort(self.effort.clone())).await;
        } else if message["method"] == "session/update"
            && params["sessionId"] == self.id
            && params["update"]["sessionUpdate"] == "usage_update"
        {
            if let Some(event) = update_event(&params["update"]) {
                emit(events, event).await;
            }
        } else {
            self.wire.reject(message).await?;
        }
        Ok(())
    }

    async fn receive_turn(
        &mut self,
        id: u64,
        events: &EventQueue<AgentEvent>,
        approvals: &Approvals,
        stop: &Receiver<()>,
    ) -> Result<bool, String> {
        loop {
            let message = race(async { Some(self.wire.read().await) }, async {
                let _ = stop.recv().await;
                None
            })
            .await;
            let Some(message) = message else {
                return Ok(true);
            };
            let message = message?;
            match message["method"].as_str() {
                Some("session/update") if message["params"]["sessionId"] == self.id => {
                    if let Some(options) = self.options_update(&message) {
                        self.update_options(options, false);
                        emit(events, AgentEvent::AcpEffort(self.effort.clone())).await;
                    } else if let Some(event) = update_event(&message["params"]["update"]) {
                        emit(events, event).await;
                    }
                }
                Some("session/request_permission")
                    if message["params"]["sessionId"] == self.id && message.get("id").is_some() =>
                {
                    let result = race(
                        async { Some(approval(&message["params"], approvals).await) },
                        async {
                            let _ = stop.recv().await;
                            None
                        },
                    )
                    .await;
                    let cancelled = result.is_none();
                    let result = result.unwrap_or_else(|| json!({"outcome": "cancelled"}));
                    with_timeout(CANCEL_TIMEOUT, self.wire.write(json!({"jsonrpc": "2.0", "id": message["id"], "result": {"outcome": result}}))).await?;
                    if cancelled {
                        return Ok(true);
                    }
                }
                Some(_) => self.wire.reject(&message).await?,
                None if message["id"] == id => {
                    rpc_result(message)?;
                    return Ok(false);
                }
                _ => {}
            }
        }
    }
}

async fn approval(params: &Value, approvals: &Approvals) -> Value {
    let options = &params["options"];
    let option = |kind: &str| {
        options
            .as_array()
            .into_iter()
            .flatten()
            .find(|option| option["kind"] == kind)
            .and_then(|option| option["optionId"].as_str())
            .filter(|id| !id.trim().is_empty())
    };
    let cancelled = || json!({"outcome": "cancelled"});
    let Some(allow) = option("allow_once") else {
        return cancelled();
    };
    let selected = |id| json!({"outcome": "selected", "optionId": id});
    if approvals.permits(&params["toolCall"]) {
        return selected(allow);
    }
    let title = params["toolCall"]["title"]
        .as_str()
        .unwrap_or("ACP tool permission");
    let detail = match &params["toolCall"]["rawInput"] {
        Value::Null => None,
        Value::String(text) => Some(text.chars().take(2048).collect()),
        input => Some(input.to_string().chars().take(2048).collect()),
    };
    let (mut request, reply) =
        agent_interaction::request(title.chars().take(200).collect(), detail, Vec::new(), true);
    request.allow_session = false;
    if approvals.requests.try_send(request).is_err() {
        return cancelled();
    }
    signal_wake();
    loop {
        if approvals.permits(&params["toolCall"]) {
            reply.close();
            signal_wake();
            return if matches!(reply.try_recv(), Ok(Response::Deny)) {
                option("reject_once").map_or_else(cancelled, selected)
            } else {
                selected(allow)
            };
        }
        let response = race(async { Some(reply.recv().await.ok()) }, async {
            if approvals.changed.recv().await.is_ok() {
                None
            } else {
                Some(None)
            }
        })
        .await;
        if let Some(response) = response {
            return match response {
                Some(Response::AllowOnce) => selected(allow),
                Some(Response::Deny) => option("reject_once").map_or_else(cancelled, selected),
                _ => cancelled(),
            };
        }
    }
}

fn update_event(update: &Value) -> Option<AgentEvent> {
    let string = |key: &str| update[key].as_str().map(str::to_owned);
    let text = || update["content"]["text"].as_str().map(str::to_owned);
    let tool_id = || string("toolCallId");
    let name = || string("title").unwrap_or_else(|| "ACP tool".into());
    match update["sessionUpdate"].as_str()? {
        "agent_message_chunk" => text().map(AgentEvent::Text),
        "agent_thought_chunk" => text().map(AgentEvent::Thinking),
        "usage_update" => Some(AgentEvent::ContextUpdate(ContextUpdate {
            used: update["used"].as_u64()?,
            size: update["size"].as_u64()?,
            cost: context_cost(&update["cost"]),
        })),
        "tool_call" => Some(AgentEvent::ToolStart {
            id: tool_id(),
            name: name(),
            input: update
                .get("rawInput")
                .map(Value::to_string)
                .unwrap_or_default(),
        }),
        "tool_call_update" => {
            let id = Some(tool_id()?);
            let output = tool_update_output(update);
            match update["status"].as_str() {
                Some("completed" | "failed") => Some(AgentEvent::ToolEnd {
                    id,
                    name: name(),
                    output,
                    failed: update["status"] == "failed",
                }),
                _ if !output.is_empty() => Some(AgentEvent::ToolUpdate {
                    id,
                    name: name(),
                    output,
                }),
                _ => None,
            }
        }
        _ => None,
    }
}

fn tool_update_output(update: &Value) -> String {
    let text = update["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "content" && block["content"]["type"] == "text")
        .filter_map(|block| block["content"]["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if !text.is_empty() {
        return text;
    }
    match &update["rawOutput"] {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        output => output.to_string(),
    }
}

fn context_cost(cost: &Value) -> Option<ContextCost> {
    let amount = cost["amount"]
        .as_f64()
        .filter(|n| n.is_finite() && *n >= 0.0)?;
    let currency = cost["currency"].as_str().filter(|unit| {
        !unit.trim().is_empty() && unit.len() <= 32 && !unit.chars().any(char::is_control)
    })?;
    Some(ContextCost {
        amount,
        currency: currency.into(),
    })
}

struct Wire {
    _child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    frame: Vec<u8>,
    next_id: u64,
}

impl Wire {
    async fn spawn(
        path: &Path,
        args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>> + Send + 'static,
        cwd: &Path,
    ) -> Result<Self, String> {
        let path = path.to_owned();
        let cwd = cwd.to_owned();
        let mut child = smol::unblock(move || {
            Command::new(path)
                .args(args)
                .current_dir(cwd)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
        })
        .await
        .map_err(error_string)?;
        let input = child.stdin.take().ok_or("No ACP stdin.")?;
        let output = BufReader::new(child.stdout.take().ok_or("No ACP stdout.")?);
        Ok(Self {
            _child: child,
            input,
            output,
            frame: Vec::new(),
            next_id: 0,
        })
    }

    async fn write(&mut self, message: Value) -> Result<(), String> {
        let mut frame = serde_json::to_vec(&message).map_err(error_string)?;
        if frame.len() >= MAX_FRAME {
            return Err("ACP request is too large.".into());
        }
        frame.push(b'\n');
        self.input.write_all(&frame).await.map_err(error_string)
    }

    async fn read(&mut self) -> Result<Value, String> {
        loop {
            let buffer = self.output.fill_buf().await.map_err(error_string)?;
            if buffer.is_empty() {
                return Err("The ACP agent closed its connection.".into());
            }
            let line = buffer.iter().position(|byte| *byte == b'\n');
            let len = line.map_or(buffer.len(), |pos| pos + 1);
            if self.frame.len() + len > MAX_FRAME {
                return Err("ACP response is too large.".into());
            }
            self.frame.extend_from_slice(&buffer[..len]);
            self.output.consume(len);
            if line.is_some() {
                let result = serde_json::from_slice(&self.frame)
                    .map_err(|_| "Invalid JSON from the ACP agent.".into());
                self.frame.clear();
                return result;
            }
        }
    }

    async fn start_call(&mut self, method: &str, params: Value) -> Result<u64, String> {
        self.next_id += 1;
        let id = self.next_id;
        self.write(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await?;
        Ok(id)
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.start_call(method, params).await?;
        loop {
            let message = self.read().await?;
            if message.get("method").is_some() {
                self.reject(&message).await?;
            } else if message["id"] == id {
                return rpc_result(message);
            }
        }
    }

    async fn reject(&mut self, message: &Value) -> Result<(), String> {
        if let Some(id) = message.get("id") {
            let response = if message["method"] == "session/request_permission" {
                json!({"result": {"outcome": {"outcome": "cancelled"}}})
            } else {
                json!({"error": {"code": -32601, "message": "Unsupported by this ACP client"}})
            };
            let mut response = response;
            response["id"] = id.clone();
            response["jsonrpc"] = json!("2.0");
            self.write(response).await?;
        }
        Ok(())
    }
}

fn rpc_result(mut message: Value) -> Result<Value, String> {
    if message["error"]["code"] == AUTH_REQUIRED {
        return Err(AUTH_MESSAGE.into());
    }
    if let Some(error) = message["error"]["message"].as_str() {
        return Err(error.chars().take(500).collect());
    }
    message
        .as_object_mut()
        .and_then(|object| object.remove("result"))
        .ok_or_else(|| "Invalid ACP response.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opencode_prompt_auth_error_can_mean_model_access_was_denied() {
        let opencode = crate::acp_agents::by_id("acp-opencode").unwrap();
        let grok = crate::acp_agents::by_id("acp-grok").unwrap();
        let auth_error = || {
            rpc_result(json!({"error": {"code": -32000, "message": "Authentication required: provider authentication required"}}))
                .unwrap_err()
        };
        assert!(requires_sign_in(&auth_error()));
        let error = format_prompt_error(opencode, auth_error());
        assert!(!requires_sign_in(&error));
        assert!(error.contains("selected model"));
        assert!(requires_sign_in(&format_prompt_error(grok, auth_error())));
        assert_eq!(
            format_prompt_error(opencode, "Invalid ACP response.".into()),
            "OpenCode: Invalid ACP response."
        );
    }

    #[test]
    fn acp_tool_updates_forward_output_without_forwarding_input() {
        let mut update = json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tool-1",
            "status": "in_progress",
            "rawInput": {"command": "not output"},
            "content": [{"type": "content", "content": {"type": "text", "text": "working"}}]
        });
        assert!(
            matches!(update_event(&update), Some(AgentEvent::ToolUpdate { id: Some(id), output, .. }) if id == "tool-1" && output == "working")
        );
        update["content"] = Value::Null;
        assert!(update_event(&update).is_none());
        update["status"] = json!("completed");
        update["rawOutput"] = json!("done");
        assert!(
            matches!(update_event(&update), Some(AgentEvent::ToolEnd { output, failed: false, .. }) if output == "done")
        );
    }

    #[test]
    fn catalog_reads_legacy_model_ids_and_reports_required_authentication() {
        let catalog = Catalog::from_session(&json!({"models": {
            "currentModelId": "legacy-1",
            "availableModels": [{"modelId": "legacy-1", "name": "Legacy 1"}]
        }}));
        assert_eq!(catalog.current.as_deref(), Some("legacy-1"));
        assert_eq!(catalog.models[0].name, "Legacy 1");
        assert!(catalog.config_id.is_none());
        assert_eq!(
            rpc_result(json!({"error": {"code": -32000}})),
            Err(AUTH_MESSAGE.into())
        );
        let grok = crate::acp_agents::by_id("acp-grok").unwrap();
        let methods = json!([
            {"id": "browser_login", "type": "agent"},
            {"id": "xai.api_key", "type": "agent"},
            {"id": "cached_token"}
        ]);
        assert_eq!(
            existing_auth_method(grok, &methods, |key| key == "XAI_API_KEY"),
            Some("xai.api_key")
        );
        assert_eq!(
            existing_auth_method(grok, &methods, |_| false),
            Some("cached_token")
        );
        assert_eq!(
            existing_auth_method(
                grok,
                &json!([{"id": "cached_token", "type": "terminal"}]),
                |_| false
            ),
            None
        );
    }

    #[test]
    fn acp_approvals_follow_the_current_mode_without_installing_always_allow_rules() {
        smol::block_on(async {
            let params = json!({
                "toolCall": {"toolCallId": "execute-1", "kind": "execute", "title": "ls"},
                "options": [
                    {"kind": "allow_always", "optionId": "always"},
                    {"kind": "allow_once", "optionId": "once"},
                    {"kind": "reject_once", "optionId": "deny"}
                ]
            });
            let (sender, requests) = smol::channel::bounded(1);
            let (approvals, changes) = Approvals::new(sender, PermissionMode::Full);
            let allowed = json!({"outcome": "selected", "optionId": "once"});
            assert_eq!(
                smol::future::poll_once(approval(&params, &approvals)).await,
                Some(allowed.clone())
            );
            assert!(requests.is_empty());
            assert!(
                !approvals.permits(&json!({"toolCallId": "interaction_choose", "kind": "read"}))
            );

            approvals
                .mode
                .store(PermissionMode::Auto.value(), Ordering::Release);
            assert!(approvals.permits(&json!({"toolCallId": "read-1", "kind": "read"})));
            assert!(!approvals.permits(&params["toolCall"]));
            let pending = std::pin::pin!(approval(&params, &approvals));
            let mut pending = pending;
            assert!(smol::future::poll_once(pending.as_mut()).await.is_none());
            let request = requests.try_recv().unwrap();
            assert!(request.alive());
            approvals
                .mode
                .store(PermissionMode::Full.value(), Ordering::Release);
            changes.try_send(()).unwrap();
            assert_eq!(smol::future::poll_once(pending).await, Some(allowed));
            assert!(!request.alive());
        });
    }

    #[cfg(unix)]
    #[test]
    fn selects_a_discovered_model_streams_replies_and_supports_approvals_and_cancel() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("fixture-acp");
        std::fs::write(root.path().join("project-config"), b"").unwrap();
        std::fs::write(&executable, r#"#!/bin/sh
set -eu
test "$#" -eq 3
test "$1" = exec
test "$2" = --output-format
test "$3" = acp
test -f project-config
expect() {
    IFS= read -r line
    while [ "$#" -gt 0 ]; do
        case "$line" in *"$1"*) ;; *) exit 1 ;; esac
        shift
    done
}
expect '"method":"initialize"' '"protocolVersion":1'
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
expect '"method":"session/new"'
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s","configOptions":[{"id":"model","type":"select","category":"model","currentValue":"p/first","options":[{"group":"p","name":"P","options":[{"value":"p/first","name":"First"},{"value":"p/second","name":"Second"}]}]}]}}'
expect '"method":"session/set_config_option"' '"value":"p/second"' '"sessionId":"s"'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"config_option_update","configOptions":[{"id":"verbosity","type":"select","category":"thought_level","currentValue":"base","options":[{"group":"tiers","name":"Tiers","options":[{"value":"base","name":"Base"},{"value":"deep-v2","name":"Extended"}]}]}]}}}'
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{}}'
expect '"method":"session/set_config_option"' '"configId":"verbosity"' '"value":"deep-v2"'
printf '%s\n' '{"jsonrpc":"2.0","id":4,"result":{"configOptions":[{"id":"verbosity","type":"select","category":"thought_level","currentValue":"deep-v2","options":[{"value":"base","name":"Base"},{"value":"deep-v2","name":"Extended"}]}]}}'
expect '"method":"session/prompt"' '"text":"Hello"'
printf '%s\n' '{"jsonrpc":"2.0","id":"permit","method":"session/request_permission","params":{"sessionId":"s","toolCall":{"title":"Read file"},"options":[{"kind":"allow_once","optionId":"yes"}]}}'
expect '"id":"permit"' '"optionId":"yes"'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Hi!"}}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"usage_update","used":53,"size":200,"cost":{"amount":0.045,"currency":"credits"}}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"other","update":{"sessionUpdate":"usage_update","used":999,"size":200}}}'
printf '%s\n' '{"jsonrpc":"2.0","id":5,"result":{"stopReason":"end_turn"}}'
expect '"method":"session/set_config_option"' '"configId":"verbosity"' '"value":"base"'
printf '%s\n' '{"jsonrpc":"2.0","id":6,"result":{"configOptions":[{"id":"verbosity","type":"select","category":"thought_level","currentValue":"base","options":[{"value":"base","name":"Base"},{"value":"deep-v2","name":"Extended"}]}]}}'
expect '"method":"session/prompt"' '"text":"Stop"'
printf '%s\n' '{"jsonrpc":"2.0","id":"cancel","method":"session/request_permission","params":{"sessionId":"s","toolCall":{"title":"Read file"},"options":[{"kind":"allow_once","optionId":"yes"}]}}'
expect '"id":"cancel"' '"outcome":"cancelled"'
expect '"method":"session/cancel"' '"sessionId":"s"'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"usage_update","used":0,"size":200}}}'
printf '%s\n' '{"jsonrpc":"2.0","id":7,"result":{"stopReason":"cancelled"}}'
"#).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();

        smol::block_on(with_timeout(SETUP_TIMEOUT, async {
            let agent = crate::acp_agents::by_id("acp-droid").unwrap();
            let probe = probe(agent, executable.clone(), Some(root.path())).await?;
            assert_eq!(probe.models[1].id, "p/second");
            assert!(probe.effort.choices.is_empty());
            let (mut session, catalog) = Session::open(agent, &executable, root.path()).await?;
            assert_eq!(catalog.models[1].name, "Second");
            session.select(&catalog, "p/second").await?;
            assert_eq!(session.effort.selected(Some("deep-v2")).unwrap().name, "Extended");
            let events = EventQueue::default();
            let mut session = CliSession::Acp(session);
            assert!(session.prepare(Some("deep-v2"), false, &events).await?);
            assert!(matches!(&events.drain().0[..], [AgentEvent::AcpEffort(effort)]
                if effort.current.as_deref() == Some("deep-v2") && effort.default.as_deref() == Some("base")));
            let (request_sender, requests) = smol::channel::bounded(1);
            let (approvals, _changes) = Approvals::new(request_sender, PermissionMode::Ask);
            let (cancel, stop) = smol::channel::bounded(1);
            let (result, ()) = smol::future::zip(
                session.turn("Hello".into(), &events, &approvals, &stop),
                async {
                    let req = requests.recv().await.unwrap();
                    assert_eq!(req.title, "Read file");
                    assert!(!req.allow_session);
                    req.reply.try_send(Response::AllowOnce).unwrap();
                },
            )
            .await;
            result?;
            assert!(matches!(
                &events.drain().0[..],
                [AgentEvent::Text(text), AgentEvent::ContextUpdate(usage)]
                    if text == "Hi!" && usage.used == 53 && usage.size == 200
                        && usage.cost.as_ref().is_some_and(|cost| cost.amount == 0.045 && cost.currency == "credits")
            ));
            assert!(!session.prepare(None, true, &events).await?);
            assert!(matches!(&events.drain().0[..], [AgentEvent::AcpEffort(effort)]
                if effort.current.as_deref() == Some("base")));
            let (result, ()) = smol::future::zip(
                session.turn("Stop".into(), &events, &approvals, &stop),
                async {
                    let _request = requests.recv().await.unwrap();
                    cancel.try_send(()).unwrap();
                },
            )
            .await;
            result?;
            assert!(matches!(&events.drain().0[..], [AgentEvent::ContextUpdate(usage)]
                if usage.used == 0 && usage.size == 200 && usage.cost.is_none()));
            Ok(())
        }))
        .unwrap();
    }
}
