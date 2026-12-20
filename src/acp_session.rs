use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::agent_protocol::EventQueue;
use serde_json::{Value, json};
use smol::channel::{Receiver, Sender};
use smol::future::race;
use smol::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use smol::process::{Child, ChildStdin, ChildStdout, Command};

use crate::acp_agents::Agent;
use crate::acp_instances::Target;
use crate::agent_bridge::{
    AgentEvent, ContextCost, ContextUpdate, PermissionMode, coalesce_events, signal_wake,
};
use crate::agent_interaction::{self, Request, Response};

mod codemode;
mod mcp;
mod pi;
pub(crate) use codemode::NestedPreviews;

use crate::browser_automation::{self, Turn};

pub(crate) async fn clean_up_dictation(
    provider: &str,
    model: &str,
    transcript: &str,
) -> Option<String> {
    if transcript.trim().is_empty() || transcript.len() > crate::agent_tasks::MAX_DICTATION_BYTES {
        return None;
    }
    use crate::acp_agents::DictationCleanup;

    let agent = crate::acp_agents::by_id(provider)?;
    if agent.dictation_cleanup == DictationCleanup::Unavailable {
        return None;
    }
    with_timeout(Duration::from_secs(10), async {
        let (path, scratch) = smol::unblock(move || {
            let path = agent.detect();
            let scratch = tempfile::tempdir();
            (path, scratch)
        })
        .await;
        let path = path.ok_or("This ACP executable does not support transcript cleanup.")?;
        let scratch = scratch.map_err(error_string)?;
        match agent.cleanup_mode(&path) {
            mode @ (DictationCleanup::PiRpc | DictationCleanup::WorkerRpc) => {
                pi::clean_up_dictation(&path, scratch.path(), mode, model, transcript).await
            }
            DictationCleanup::OpenCodeAcp => {
                let config = scratch.path().join("opencode.json");
                let document = json!({
                    "default_agent": "shob-dictation",
                    "share": "disabled",
                    "update": "disable",
                    "agents": {"shob-dictation": {
                        "mode": "primary",
                        "system": crate::agent_tasks::DICTATION_CLEANUP_INSTRUCTIONS,
                        "permissions": [{"action": "*", "resource": "*", "effect": "deny"}],
                    }}
                });
                smol::fs::write(&config, document.to_string())
                    .await
                    .map_err(error_string)?;
                let wire = Wire::spawn_with_env(
                    &path,
                    agent.args,
                    scratch.path(),
                    vec![
                        ("OPENCODE_CONFIG", config.into_os_string()),
                        ("OPENCODE_CONFIG_CONTENT", document.to_string().into()),
                        ("OPENCODE_CONFIG_DIR", scratch.path().as_os_str().to_owned()),
                        ("XDG_CONFIG_HOME", scratch.path().as_os_str().to_owned()),
                        ("OPENCODE_DISABLE_PROJECT_CONFIG", "1".into()),
                        ("OPENCODE_DISABLE_CLAUDE_CODE", "1".into()),
                    ],
                )
                .await?;
                Session::open_wire(agent, wire, scratch.path(), Some("shob-dictation"), false)
                    .await?
                    .clean_up_dictation(model, transcript)
                    .await
            }
            DictationCleanup::Unavailable => {
                Err("This ACP agent does not support transcript cleanup.".into())
            }
        }
    })
    .await
    .ok()
}

const MAX_FRAME: usize = 2 * 1024 * 1024;
const MAX_MODELS: usize = 512;
const MAX_EFFORTS: usize = 16;
const SETUP_TIMEOUT: Duration = Duration::from_secs(12);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(3);
const CACHED_SESSION_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_CACHED_SESSIONS: usize = 8;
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Model {
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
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

pub(crate) struct BrowserRequest {
    pub(crate) turn: Turn,
    pub(crate) required: bool,
}

struct Prompt {
    text: String,
    effort: Option<String>,
    planning: bool,
    browser: Option<BrowserRequest>,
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
    pub(crate) fn spawn(target: Target, cwd: PathBuf, model: String, mode: PermissionMode) -> Self {
        let (prompts, incoming) = smol::channel::bounded::<Prompt>(1);
        let (cancel, stop) = smol::channel::bounded(1);
        let (request_sender, requests) = smol::channel::bounded(1);
        let (approvals, mode_changed) = Approvals::new(request_sender, mode);
        let mode = approvals.mode.clone();
        let events = Arc::new(EventQueue::default());
        let output = events.clone();
        let task = smol::spawn(async move {
            let agent = &target.agent();
            // Open eagerly so process startup overlaps the host handing us the
            // first prompt. Prepared model-picker sessions are reused here.
            let opened = race(
                async { Some(open_or_cached(&target, &cwd, &model).await) },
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
            let Some(mut prompt) = race(async { incoming.recv().await.ok() }, async {
                let _ = stop.recv().await;
                emit(&output, AgentEvent::Done).await;
                emit(&output, AgentEvent::Closed).await;
                None
            })
            .await
            else {
                return;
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
                        session.run_turn(prompt, &output, &approvals, &stop).await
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
                    break;
                }
                let _ = stop.try_recv();
                emit(&output, AgentEvent::Done).await;
                let Some(text) = session.next_prompt(&incoming, &output).await else {
                    if !stop.is_closed() && stop.try_recv().is_err() {
                        emit(&output, AgentEvent::Closed).await;
                    }
                    return;
                };
                prompt = text;
            }
            emit(&output, AgentEvent::Closed).await;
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

    pub(crate) fn prompt(
        &self,
        text: String,
        planning: bool,
        browser: Option<BrowserRequest>,
    ) -> Result<(), String> {
        self.prompts
            .try_send(Prompt {
                text,
                effort: self.effort.lock().unwrap().clone(),
                planning,
                browser,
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
        let mut requests = Vec::new();
        while let Ok(request) = self.requests.try_recv() {
            if request.alive() {
                requests.push(request);
            }
        }
        requests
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

pub(crate) async fn probe_with_cache(
    agent: &Agent<'_>,
    path: PathBuf,
    cwd: Option<&Path>,
    retain: bool,
) -> Result<Probe, String> {
    if agent.uses_pi_rpc(&path) {
        return with_timeout(SETUP_TIMEOUT, pi::probe(&path))
            .await
            .map_err(|error| agent.format_error(error));
    }
    let retain = retain && cwd.is_some();
    let mut preparing = None;
    if retain {
        let cwd = cwd.unwrap();
        if let Some(cached) = cached_probe_at(agent, &path, cwd) {
            return Ok(cached);
        }
        let key = session_key(agent, cwd);
        if let Some(guard) = begin_preparing(&key) {
            preparing = Some(guard);
        } else {
            wait_for_preparation(agent, &path, cwd).await;
            if let Some(cached) = cached_probe_at(agent, &path, cwd) {
                return Ok(cached);
            }
            preparing = begin_preparing(&key);
        }
    }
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
    let _preparing = preparing;
    let result = with_timeout(SETUP_TIMEOUT, async {
        let session = Session::open(agent, &path, cwd, retain).await?;
        if retain {
            let probe = session.probe();
            cache_session(agent, &path, cwd, session);
            Ok(probe)
        } else {
            Ok(Probe {
                models: session.catalog.models,
                current: session.catalog.current,
                effort: session.effort,
            })
        }
    })
    .await;
    if let Some(scratch) = scratch {
        smol::unblock(move || drop(scratch)).await;
    }
    result.map_err(|error| agent.format_error(error))
}

fn with_live_cache<T>(
    key: &SessionKey,
    executable: Option<&Path>,
    read: impl FnOnce(&CachedSession) -> T,
) -> Option<T> {
    let mut expired = None;
    let result = {
        let mut cache = SESSION_CACHE
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let alive = cache.get_mut(key).is_some_and(|cached| {
            cached.idle_since.elapsed() <= CACHED_SESSION_TTL
                && executable.is_none_or(|path| cached.executable == path)
                && cached.session.wire.is_alive()
        });
        if alive {
            cache.get(key).map(read)
        } else {
            expired = cache.remove(key).map(|cached| cached.session);
            None
        }
    };
    if let Some(session) = expired {
        let _ = std::thread::spawn(move || drop(session));
    }
    result
}

fn has_cached_session(agent: &Agent, path: &Path, cwd: &Path) -> bool {
    with_live_cache(&session_key(agent, cwd), Some(path), |_| ()).is_some()
}

pub(crate) fn cached_session_model(agent: &Agent, cwd: &Path) -> Option<String> {
    with_live_cache(&session_key(agent, cwd), None, |cached| {
        cached.session.catalog.current.clone()
    })
    .flatten()
}

fn cached_probe_at(agent: &Agent, path: &Path, cwd: &Path) -> Option<Probe> {
    with_live_cache(&session_key(agent, cwd), Some(path), |cached| {
        cached.session.probe()
    })
}

pub(crate) fn clear_cached_sessions() {
    let previous = {
        let mut cache = SESSION_CACHE
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        std::mem::take(&mut *cache)
    };
    let _ = std::thread::spawn(move || drop(previous));
}

pub(crate) async fn prepare_selected(
    target: Target,
    cwd: &Path,
    model: &str,
) -> Result<Effort, String> {
    let owned = target.clone();
    let agent = &target.agent();
    let path = smol::unblock(move || owned.agent().detect())
        .await
        .ok_or("ACP agent no longer installed.")?;
    if agent.uses_pi_rpc(&path) {
        return with_timeout(SETUP_TIMEOUT, pi::effort(&path, model))
            .await
            .map_err(|error| agent.format_error(error));
    }
    prepare_selected_at(agent, &path, cwd, model).await
}

async fn prepare_selected_at(
    agent: &Agent<'_>,
    path: &Path,
    cwd: &Path,
    model: &str,
) -> Result<Effort, String> {
    let key = session_key(agent, cwd);
    let mut _preparing = None;
    for _ in 0..2 {
        if let Some(guard) = begin_preparing(&key) {
            _preparing = Some(guard);
            break;
        }
        wait_for_preparation(agent, path, cwd).await;
    }
    with_timeout(SETUP_TIMEOUT, async {
        let session = match take_cached_session(agent, path, cwd) {
            Some(mut session) => {
                if session.select(model).await.is_err() {
                    drop(session);
                    open_selected_at(agent, path, cwd, model).await?
                } else {
                    session
                }
            }
            None => open_selected_at(agent, path, cwd, model).await?,
        };
        let effort = session.effort.clone();
        cache_session(agent, path, cwd, session);
        Ok(effort)
    })
    .await
    .map_err(|error| agent.format_error(error))
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SessionKey {
    agent: String,
    cwd: PathBuf,
}

struct CachedSession {
    session: Session,
    executable: PathBuf,
    idle_since: Instant,
}

static SESSION_CACHE: OnceLock<Mutex<HashMap<SessionKey, CachedSession>>> = OnceLock::new();
static PREPARING: OnceLock<Mutex<HashSet<SessionKey>>> = OnceLock::new();

impl Session {
    fn probe(&self) -> Probe {
        Probe {
            models: self.catalog.models.clone(),
            current: self.catalog.current.clone(),
            effort: self.effort.clone(),
        }
    }

    async fn next_prompt(
        &mut self,
        incoming: &Receiver<Prompt>,
        events: &EventQueue<AgentEvent>,
    ) -> Option<Prompt> {
        loop {
            let message = race(async { Ok(incoming.recv().await.ok()) }, async {
                Err(self.wire.read().await)
            })
            .await;
            match message {
                Ok(prompt) => return prompt,
                Err(Ok(message)) => {
                    with_timeout(CANCEL_TIMEOUT, self.handle_out_of_turn(&message, events))
                        .await
                        .ok()?;
                }
                Err(Err(_)) => return None,
            }
        }
    }

    async fn prepare(
        &mut self,
        preferred: Option<&str>,
        had_override: bool,
        events: &EventQueue<AgentEvent>,
    ) -> Result<bool, String> {
        let effort = &self.effort;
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
            self.set_effort(&target).await?;
        }
        emit(events, AgentEvent::AcpEffort(self.effort.clone())).await;
        Ok(preferred.is_some())
    }
}

fn session_key(agent: &Agent, cwd: &Path) -> SessionKey {
    SessionKey {
        agent: agent.id.to_owned(),
        cwd: cwd.to_owned(),
    }
}

fn cache_session(agent: &Agent, path: &Path, cwd: &Path, mut session: Session) {
    if !session.wire.is_alive() {
        return;
    }
    let key = session_key(agent, cwd);
    let mut discarded = Vec::new();
    {
        let mut cache = SESSION_CACHE
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let keys: Vec<_> = cache.keys().cloned().collect();
        for key in keys {
            let expired = cache.get_mut(&key).is_some_and(|cached| {
                cached.idle_since.elapsed() > CACHED_SESSION_TTL || !cached.session.wire.is_alive()
            });
            if expired && let Some(cached) = cache.remove(&key) {
                discarded.push(cached.session);
            }
        }
        if cache.len() >= MAX_CACHED_SESSIONS && !cache.contains_key(&key) {
            let oldest = cache
                .iter()
                .min_by_key(|(_, cached)| cached.idle_since)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest
                && let Some(cached) = cache.remove(&oldest)
            {
                discarded.push(cached.session);
            }
        }
        if let Some(previous) = cache.insert(
            key,
            CachedSession {
                session,
                executable: path.to_owned(),
                idle_since: Instant::now(),
            },
        ) {
            discarded.push(previous.session);
        }
    }
    if !discarded.is_empty() {
        let _ = std::thread::spawn(move || drop(discarded));
    }
}

fn take_cached_session(agent: &Agent, path: &Path, cwd: &Path) -> Option<Session> {
    let mut expired = Vec::new();
    let session = {
        let key = session_key(agent, cwd);
        let mut cache = SESSION_CACHE
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let alive = cache.get_mut(&key).is_some_and(|cached| {
            cached.idle_since.elapsed() <= CACHED_SESSION_TTL
                && cached.executable == path
                && cached.session.wire.is_alive()
        });
        if alive {
            cache.remove(&key).map(|cached| cached.session)
        } else {
            expired.extend(cache.remove(&key).map(|cached| cached.session));
            None
        }
    };
    if !expired.is_empty() {
        let _ = std::thread::spawn(move || drop(expired));
    }
    session
}

struct PreparingGuard(SessionKey);

impl Drop for PreparingGuard {
    fn drop(&mut self) {
        if let Some(preparing) = PREPARING.get() {
            preparing
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(&self.0);
        }
    }
}

fn begin_preparing(key: &SessionKey) -> Option<PreparingGuard> {
    let mut preparing = PREPARING
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if preparing.insert(key.clone()) {
        Some(PreparingGuard(key.clone()))
    } else {
        None
    }
}

fn is_preparing(key: &SessionKey) -> bool {
    PREPARING.get().is_some_and(|preparing| {
        preparing
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains(key)
    })
}

async fn wait_for_preparation(agent: &Agent<'_>, path: &Path, cwd: &Path) {
    let key = session_key(agent, cwd);
    let deadline = Instant::now() + SETUP_TIMEOUT;
    while is_preparing(&key) && !has_cached_session(agent, path, cwd) {
        if Instant::now() >= deadline {
            break;
        }
        smol::Timer::after(Duration::from_millis(25)).await;
    }
}

async fn open_selected_at(
    agent: &Agent<'_>,
    path: &Path,
    cwd: &Path,
    id: &str,
) -> Result<Session, String> {
    with_timeout(SETUP_TIMEOUT, async {
        let mut session = Session::open(agent, path, cwd, true).await?;
        session.select(id).await?;
        Ok(session)
    })
    .await
    .map_err(|error| agent.format_error(error))
}

async fn open_or_cached(target: &Target, cwd: &Path, id: &str) -> Result<Session, String> {
    let agent = &target.agent();
    let owned = target.clone();
    let path = smol::unblock(move || owned.agent().detect())
        .await
        .ok_or_else(|| {
            format!(
                "{} is no longer installed. Check Settings → ACP Agents.",
                agent.name
            )
        })?;
    if agent.uses_pi_rpc(&path) {
        return Err("Pi installation changed. Retry to use the installed Pi CLI.".into());
    }
    open_or_cached_at(agent, &path, cwd, id).await
}

async fn open_or_cached_at(
    agent: &Agent<'_>,
    path: &Path,
    cwd: &Path,
    id: &str,
) -> Result<Session, String> {
    let key = session_key(agent, cwd);
    if is_preparing(&key) {
        wait_for_preparation(agent, path, cwd).await;
    }
    if let Some(mut session) = take_cached_session(agent, path, cwd) {
        if with_timeout(SETUP_TIMEOUT, session.select(id))
            .await
            .is_ok()
        {
            return Ok(session);
        }
        drop(session);
    }
    open_selected_at(agent, path, cwd, id).await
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
    catalog: Catalog,
    effort: Effort,
    effort_id: Option<String>,
    browser: Option<mcp::BrowserServer>,
    plan_modes: Option<PlanModes>,
}

enum TurnStop {
    CancelRequested,
    EndTurn,
    Incomplete(String),
}

impl TurnStop {
    fn from_response(response: &Value) -> Self {
        match response["stopReason"].as_str() {
            Some("end_turn") => Self::EndTurn,
            Some(reason)
                if !reason.is_empty()
                    && reason.len() <= 128
                    && !reason.chars().any(char::is_control) =>
            {
                Self::Incomplete(reason.into())
            }
            _ => Self::Incomplete("missing or invalid stopReason".into()),
        }
    }
}

struct PlanModes {
    config: Option<String>,
    initial: String,
}

impl PlanModes {
    fn from_response(response: &Value) -> Option<Self> {
        let select = response["configOptions"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|option| option["type"] == "select" && option["category"] == "mode");
        let (config, state, choices, value_key) = if let Some(option) = select {
            (
                Some(option["id"].as_str()?.to_owned()),
                &option["currentValue"],
                &option["options"],
                "value",
            )
        } else {
            let modes = &response["modes"];
            (
                None,
                &modes["currentModeId"],
                &modes["availableModes"],
                "id",
            )
        };
        let current = state.as_str()?;
        let choices = choices.as_array()?.iter().flat_map(|choice| {
            choice["options"]
                .as_array()
                .map_or(std::slice::from_ref(choice), Vec::as_slice)
        });
        let mut has_plan = false;
        let mut initial = None;
        for choice in choices.filter_map(|choice| choice[value_key].as_str()) {
            if choice == "plan" {
                has_plan = true;
            } else if !choice.is_empty()
                && (choice == current
                    || (current == "plan" && matches!(choice, "default" | "build")))
            {
                initial = Some(choice);
            }
        }
        Some(Self {
            config,
            initial: initial.filter(|_| has_plan)?.to_owned(),
        })
    }
}

fn effort_key(key: &str) -> bool {
    if key.is_empty() || key.len() > 32 {
        return false;
    }
    let normalized = key
        .bytes()
        .filter(|&b| !matches!(b, b'_' | b'-' | b' '))
        .map(|b| b.to_ascii_lowercase());
    [
        "thoughtlevel",
        "thinking",
        "thinkinglevel",
        "thinkingeffort",
        "reasoning",
        "reasoninglevel",
        "reasoningeffort",
        "modelreasoningeffort",
        "effort",
        "effortlevel",
    ]
    .iter()
    .any(|alias| normalized.clone().eq(alias.bytes()))
}

fn effort_option(options: &Value) -> (Option<String>, Effort) {
    let selects = options
        .as_array()
        .into_iter()
        .flatten()
        .filter(|option| option["type"] == "select");
    // ACP categories are optional. Prefer an explicit thought selector over a matching ID.
    let standard = selects
        .clone()
        .filter(|option| option["category"] == "thought_level");
    let aliases = selects.filter(|option| {
        let category = option["category"].as_str().unwrap_or_default();
        !matches!(category, "thought_level" | "model" | "mode" | "speed")
            && (option["id"].as_str().is_some_and(effort_key)
                || effort_key(category)
                || (option["id"] == "variant" && option["name"].as_str().is_some_and(effort_key)))
    });
    for option in standard.chain(aliases) {
        let Some(id) = option["id"].as_str().filter(|id| {
            id.len() <= 512 && !id.trim().is_empty() && !id.chars().any(char::is_control)
        }) else {
            continue;
        };
        let mut choices = Vec::new();
        let values = option["options"].as_array().into_iter().flatten();
        for value in values.flat_map(|choice| {
            choice["options"]
                .as_array()
                .map_or(std::slice::from_ref(choice), Vec::as_slice)
        }) {
            add_model(&mut choices, value, "value");
            if choices.len() == MAX_EFFORTS {
                break;
            }
        }
        if choices.is_empty() {
            continue;
        }
        let current = option["currentValue"]
            .as_str()
            .filter(|current| choices.iter().any(|choice| choice.id == *current))
            .map(str::to_owned);
        return (
            Some(id.to_owned()),
            Effort {
                choices,
                default: current.clone(),
                current,
            },
        );
    }
    (None, Effort::default())
}

impl Session {
    async fn open(agent: &Agent<'_>, path: &Path, cwd: &Path, chat: bool) -> Result<Self, String> {
        let wire = if let Some(launch) = agent.launch {
            Wire::spawn_with_env(path, launch.args.clone(), cwd, launch.env.clone()).await?
        } else if agent.id == "acp-muse" {
            Wire::spawn_with_env(path, agent.args, cwd, [("MUSE_EXPERIMENTAL_ACP", "on")]).await?
        } else {
            Wire::spawn(path, agent.args, cwd).await?
        };
        Self::open_wire(agent, wire, cwd, None, chat).await
    }

    async fn open_wire(
        agent: &Agent<'_>,
        mut wire: Wire,
        cwd: &Path,
        required_mode: Option<&str>,
        chat: bool,
    ) -> Result<Self, String> {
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
        let capabilities = &init["agentCapabilities"];
        let browser = if chat
            && browser_automation::SUPPORTED
            && capabilities["mcpCapabilities"]["http"] == true
        {
            Some(mcp::BrowserServer::start().await?)
        } else {
            None
        };
        let servers: Vec<_> = browser.iter().map(mcp::BrowserServer::definition).collect();
        let params = json!({"cwd": cwd, "mcpServers": servers});
        let mut response = wire.call("session/new", params.clone()).await;
        if response.as_ref().is_err_and(|error| error == AUTH_MESSAGE)
            && let Some(method) = existing_auth_method(agent, &init["authMethods"], |key| {
                agent
                    .launch
                    .and_then(|launch| launch.env.get(key))
                    .map_or_else(
                        || std::env::var(key).is_ok_and(|value| !value.trim().is_empty()),
                        |value| !value.trim().is_empty(),
                    )
            })
        {
            wire.call("authenticate", json!({"methodId": method}))
                .await?;
            response = wire.call("session/new", params).await;
        }
        let response = response?;
        if let Some(mode) = required_mode
            && !response["configOptions"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|option| option["category"] == "mode" && option["currentValue"] == mode)
        {
            return Err("The ACP agent did not activate the isolated cleanup mode.".into());
        }
        let id = response["sessionId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("The ACP agent did not return a session ID.")?
            .to_owned();
        let (effort_id, effort) = effort_option(&response["configOptions"]);
        Ok(Self {
            wire,
            id,
            catalog: Catalog::from_session(&response),
            effort,
            effort_id,
            browser,
            plan_modes: PlanModes::from_response(&response),
        })
    }

    async fn select(&mut self, id: &str) -> Result<(), String> {
        if id.is_empty() || self.catalog.current.as_deref() == Some(id) {
            return Ok(());
        }
        if !self.catalog.models.iter().any(|model| model.id == id) {
            return Err("The selected model is no longer available in the ACP agent.".into());
        }
        let (method, params) = match &self.catalog.config_id {
            Some(config_id) => (
                "session/set_config_option",
                json!({"sessionId": self.id, "configId": config_id, "value": id}),
            ),
            None => (
                "session/set_model",
                json!({"sessionId": self.id, "modelId": id}),
            ),
        };
        // A legacy set_model may return no config at all. Never reuse another model's levels.
        self.effort = Effort::default();
        self.effort_id = None;
        let response = self.configure(method, params, true).await?;
        let selected = Catalog::from_session(&response);
        self.catalog.current = Some(selected.current.unwrap_or_else(|| id.to_owned()));
        Ok(())
    }

    async fn set_plan_mode(&mut self, planning: bool) -> Result<(), String> {
        let modes = self
            .plan_modes
            .as_ref()
            .ok_or("This ACP agent does not advertise a reversible Plan Mode.")?;
        let target = if planning { "plan" } else { &modes.initial }.to_owned();
        if let Some(config) = &modes.config {
            let config = config.clone();
            let result = self
                .configure(
                    "session/set_config_option",
                    json!({"sessionId": self.id, "configId": config, "value": target}),
                    false,
                )
                .await?;
            if !result["configOptions"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|option| option["id"] == config && option["currentValue"] == target)
            {
                return Err("The ACP agent did not confirm the mode change.".into());
            }
        } else {
            self.configure(
                "session/set_mode",
                json!({"sessionId": self.id, "modeId": target}),
                false,
            )
            .await?;
        }
        Ok(())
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
        .map(|_| ())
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
    ) -> Result<Value, String> {
        let id = self.wire.start_call(method, params).await?;
        loop {
            let message = self.wire.read().await?;
            if message.get("method").is_none() && message["id"] == id {
                let response = rpc_result(message)?;
                self.update_options(&response["configOptions"], selecting_model);
                return Ok(response);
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

    async fn clean_up_dictation(
        &mut self,
        model: &str,
        transcript: &str,
    ) -> Result<String, String> {
        self.select(model).await?;
        if self.effort_id.is_some() {
            let off = ["off", "none", "disabled"]
                .into_iter()
                .find(|level| self.effort.supports(level))
                .ok_or("This model does not expose a reasoning-off setting.")?;
            self.set_effort(off).await?;
            if self.effort.current.as_deref() != Some(off) {
                return Err("The ACP agent did not turn reasoning off.".into());
            }
        }
        let id = self
            .wire
            .start_call(
                "session/prompt",
                json!({
                    "sessionId": self.id,
                    "prompt": [{"type": "text", "text": format!("Raw transcript:\n{transcript}")}],
                }),
            )
            .await?;
        let mut text = String::new();
        loop {
            let message = self.wire.read().await?;
            match message["method"].as_str() {
                Some("session/update") if message["params"]["sessionId"] == self.id => {
                    let update = &message["params"]["update"];
                    match update["sessionUpdate"].as_str() {
                        Some("agent_message_chunk") if update["content"]["type"] == "text" => {
                            if let Some(part) = update["content"]["text"].as_str() {
                                if text.len().saturating_add(part.len())
                                    > crate::agent_tasks::MAX_DICTATION_BYTES
                                {
                                    return Err("ACP cleanup response was too long.".into());
                                }
                                text.push_str(part);
                            }
                        }
                        Some("tool_call" | "tool_call_update") => {
                            return Err(
                                "The ACP agent attempted to use a tool during cleanup.".into()
                            );
                        }
                        _ => {}
                    }
                }
                Some(_) => {
                    self.wire.reject(&message).await?;
                    if message.get("id").is_some() {
                        return Err(
                            "The ACP agent requested an unexpected action during cleanup.".into(),
                        );
                    }
                }
                None if message["id"] == id => {
                    let response = rpc_result(message)?;
                    let text = text.trim();
                    return if response["stopReason"] == "end_turn" && !text.is_empty() {
                        Ok(text.to_owned())
                    } else {
                        Err("The ACP agent did not finish the cleanup response.".into())
                    };
                }
                _ => {}
            }
        }
    }

    async fn run_turn(
        &mut self,
        prompt: Prompt,
        events: &EventQueue<AgentEvent>,
        approvals: &Approvals,
        stop: &Receiver<()>,
    ) -> Result<(), String> {
        let _browser = match (&self.browser, prompt.browser) {
            (Some(server), Some(request)) if !prompt.planning => Some(server.grant(request.turn)),
            (None, Some(request)) if request.required => {
                return Err(
                    "This ACP agent does not advertise HTTP MCP support for Shob's Browser pane."
                        .into(),
                );
            }
            _ => None,
        };
        if prompt.planning {
            with_timeout(SETUP_TIMEOUT, self.set_plan_mode(true)).await?;
            if stop.try_recv().is_ok() {
                return with_timeout(SETUP_TIMEOUT, self.set_plan_mode(false)).await;
            }
        }
        let mut plan = prompt.planning.then(|| String::with_capacity(1024));
        let id = with_timeout(
            CANCEL_TIMEOUT,
            self.wire.start_call(
                "session/prompt",
                json!({
                    "sessionId": self.id,
                    "prompt": [{"type": "text", "text": prompt.text}]
                }),
            ),
        )
        .await?;
        let outcome = self
            .receive_turn(id, events, approvals, stop, &mut plan)
            .await?;
        if matches!(outcome, TurnStop::CancelRequested) {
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
        if let Some(plan) = plan {
            with_timeout(SETUP_TIMEOUT, self.set_plan_mode(false)).await?;
            if matches!(outcome, TurnStop::EndTurn) && stop.try_recv().is_err() {
                if let Ok(proposal) = crate::agent_plan::Proposal::new(&plan) {
                    emit(events, AgentEvent::Plan(proposal)).await;
                } else if !plan.trim().is_empty() {
                    emit(events, AgentEvent::Text(plan)).await;
                } else {
                    emit(
                        events,
                        AgentEvent::Error(
                            "No plan received. Ask the ACP agent for a shorter Markdown plan."
                                .into(),
                        ),
                    )
                    .await;
                }
            }
        }
        if let TurnStop::Incomplete(reason) = outcome {
            return Err(format!("ACP turn stopped before completion: {reason}."));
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
            && matches!(
                params["update"]["sessionUpdate"].as_str(),
                Some("usage_update" | "session_info_update")
            )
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
        plan: &mut Option<String>,
    ) -> Result<TurnStop, String> {
        let mut overflowed = false;
        loop {
            let message = race(async { Some(self.wire.read().await) }, async {
                let _ = stop.recv().await;
                None
            })
            .await;
            let Some(message) = message else {
                return Ok(TurnStop::CancelRequested);
            };
            let message = message?;
            match message["method"].as_str() {
                Some("session/update") if message["params"]["sessionId"] == self.id => {
                    if let Some(options) = self.options_update(&message) {
                        self.update_options(options, false);
                        emit(events, AgentEvent::AcpEffort(self.effort.clone())).await;
                    } else {
                        let update = &message["params"]["update"];
                        let event = update_event(update);
                        if let Some(image) = tool_image_event(update) {
                            emit(events, image).await;
                        }
                        let Some(event) = event else { continue };
                        match (plan.as_mut(), event) {
                            (Some(plan), AgentEvent::Text(text)) => {
                                if plan.len() + text.len() > crate::agent_plan::MAX_MARKDOWN_BYTES {
                                    overflowed = true;
                                    plan.clear();
                                } else if !overflowed {
                                    plan.push_str(&text);
                                }
                            }
                            (_, event) => emit(events, event).await,
                        }
                    }
                }
                Some("session/request_permission")
                    if message["params"]["sessionId"] == self.id && message.get("id").is_some() =>
                {
                    let result = race(
                        async {
                            Some(approve_tool(&message["params"], approvals, plan.is_some()).await)
                        },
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
                        return Ok(TurnStop::CancelRequested);
                    }
                }
                Some(_) => self.wire.reject(&message).await?,
                None if message["id"] == id => {
                    let response = rpc_result(message)?;
                    return Ok(TurnStop::from_response(&response));
                }
                _ => {}
            }
        }
    }
}

async fn approve_tool(params: &Value, approvals: &Approvals, planning: bool) -> Value {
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
    let selected = |id| json!({"outcome": "selected", "optionId": id});
    if planning && !matches!(params["toolCall"]["kind"].as_str(), Some("read" | "search")) {
        return option("reject_once").map_or_else(cancelled, selected);
    }
    let Some(allow) = option("allow_once") else {
        return cancelled();
    };
    if approvals.permits(&params["toolCall"]) {
        return selected(allow);
    }
    let title = params["toolCall"]["title"]
        .as_str()
        .unwrap_or("ACP tool permission");
    let call = &params["toolCall"];
    let diff = crate::chat_diff::Preview::acp_proposal(call).map(Arc::new);
    let detail = match &call["rawInput"] {
        Value::Null if call["content"].is_array() => Some(call["content"].to_string()),
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        input => Some(input.to_string()),
    };
    let detail = detail.map(|mut text| {
        let cap = if diff.is_some() {
            crate::chat_diff::MAX_BYTES
        } else {
            2048
        };
        if text.len() > cap {
            text.truncate(text.floor_char_boundary(cap));
            text.push_str("\n… (truncated)");
        }
        text
    });
    let (mut request, reply) =
        agent_interaction::request(title.chars().take(200).collect(), detail, Vec::new(), true);
    if request.identify_tool(call).is_err() {
        return cancelled();
    }
    request.allow_session = false;
    request.diff = diff;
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

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum ToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    SwitchMode,
}

impl ToolKind {
    fn from_wire(kind: &Value) -> Option<Self> {
        Some(match kind.as_str()? {
            "read" => Self::Read,
            "edit" => Self::Edit,
            "delete" => Self::Delete,
            "move" => Self::Move,
            "search" => Self::Search,
            "execute" => Self::Execute,
            "think" => Self::Think,
            "fetch" => Self::Fetch,
            "switch_mode" => Self::SwitchMode,
            _ => return None,
        })
    }
}

pub(crate) fn update_event(update: &Value) -> Option<AgentEvent> {
    let string = |key: &str| update[key].as_str().map(str::to_owned);
    let text = || update["content"]["text"].as_str().map(str::to_owned);
    let tool_id = || string("toolCallId");
    let name = || string("title").unwrap_or_else(|| "ACP tool".into());
    match update["sessionUpdate"].as_str()? {
        "agent_message_chunk" => text().map(AgentEvent::Text),
        "agent_thought_chunk" => text().map(AgentEvent::Thinking),
        "session_info_update" => {
            crate::agent_tasks::title_line(update["title"].as_str()?).map(AgentEvent::Title)
        }
        "usage_update" => Some(AgentEvent::ContextUpdate(ContextUpdate {
            used: update["used"].as_u64()?,
            size: update["size"].as_u64()?,
            cost: context_cost(&update["cost"]),
        })),
        "tool_call" => {
            let id = tool_id();
            let name = name();
            let input = update
                .get("rawInput")
                .map(Value::to_string)
                .unwrap_or_default();
            Some(match ToolKind::from_wire(&update["kind"]) {
                Some(kind) => AgentEvent::AcpToolStart {
                    id,
                    name,
                    input,
                    kind,
                },
                None => AgentEvent::ToolStart { id, name, input },
            })
        }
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

fn tool_image_event(update: &Value) -> Option<AgentEvent> {
    if update["sessionUpdate"] != "tool_call_update" {
        return None;
    }
    let id = update["toolCallId"].as_str().filter(|id| id.len() <= 512)?;
    let mut images = crate::tool_rich::image_data(&update["content"]);
    if images.is_empty() {
        images = crate::tool_rich::image_data(&update["rawOutput"]["content"]);
    }
    (!images.is_empty()).then(|| AgentEvent::ToolDetails {
        tool_id: id.into(),
        diagnostics: Vec::new(),
        structured: None,
        images,
    })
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
    if let Some(blocks) = update["rawOutput"]["content"].as_array()
        && blocks.iter().any(|block| block["type"] == "image")
    {
        return blocks
            .iter()
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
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
        Self::spawn_with_env(path, args, cwd, std::iter::empty::<(&str, &str)>()).await
    }

    async fn spawn_with_env(
        path: &Path,
        args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>> + Send + 'static,
        cwd: &Path,
        env: impl IntoIterator<Item = (impl AsRef<std::ffi::OsStr>, impl AsRef<std::ffi::OsStr>)>
        + Send
        + 'static,
    ) -> Result<Self, String> {
        let path = path.to_owned();
        let cwd = cwd.to_owned();
        let mut child = smol::unblock(move || {
            Command::new(path)
                .args(args)
                .envs(env)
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

    fn is_alive(&mut self) -> bool {
        matches!(self._child.try_status(), Ok(None))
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
    fn acp_session_title_ignores_timestamp_only_updates() {
        let mut update =
            json!({"sessionUpdate": "session_info_update", "updatedAt": "2026-01-01T00:00:00Z"});
        assert!(update_event(&update).is_none());
        update["title"] = json!(" Fix sidebar titles ");
        assert!(
            matches!(update_event(&update), Some(AgentEvent::Title(title)) if title == "Fix sidebar titles")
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
        let image = json!({"type":"image", "mimeType":"image/png", "data":"encoded"});
        update["content"] = json!([{"type":"content", "content":image}]);
        assert!(matches!(
            tool_image_event(&update),
            Some(AgentEvent::ToolDetails { images, .. }) if images.len() == 1
        ));
        update["content"] = Value::Null;
        update["rawOutput"] = json!({"content":[image]});
        assert!(tool_image_event(&update).is_some());
        assert!(update_event(&update).is_none());
        update["status"] = json!("completed");
        update["rawOutput"] = json!("done");
        assert!(
            matches!(update_event(&update), Some(AgentEvent::ToolEnd { output, failed: false, .. }) if output == "done")
        );
    }

    #[test]
    fn effort_select_uses_provider_ids_but_prefers_the_standard_category() {
        let mut options = json!([
            {"id":"thinking", "category":"speed", "type":"select", "options":[{"value":"fast"}]},
            {"id":"show_thinking", "type":"select", "options":[{"value":"on"}]},
            {"id":"effort", "type":"boolean", "currentValue":true},
            {"id":"bad\nid", "category":"thought_level", "type":"select", "options":[{"value":"on"}]},
            {"id":"opaque", "category":"thought_level", "type":"select", "options":[]}
        ]);
        assert_eq!(effort_option(&options), (None, Effort::default()));
        options.as_array_mut().unwrap().push(json!({
            "id":"reasoning_effort", "type":"select", "currentValue":"deep-v2",
            "options":[{"value":"base"}, {"value":"deep-v2", "name":"Extended"}, {"value":"base"}]
        }));
        let (id, effort) = effort_option(&options);
        assert_eq!(id.as_deref(), Some("reasoning_effort"));
        assert_eq!(effort.default.as_deref(), Some("deep-v2"));
        assert_eq!(effort.selected(None).unwrap().name, "Extended");
        assert_eq!(effort.choices.len(), 2);
        options.as_array_mut().unwrap().push(json!({
            "id":"custom", "category":"thought_level", "type":"select",
            "currentValue":"invalid", "options":[{"value":"auto"}, {"value":"persistent"}]
        }));
        let (id, effort) = effort_option(&options);
        assert_eq!(id.as_deref(), Some("custom"));
        assert!(effort.current.is_none() && effort.default.is_none());
        assert!(effort.supports("persistent") && !effort.supports("deep-v2"));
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
    fn bridge_polls_all_pending_requests() {
        let (prompts, _incoming) = smol::channel::bounded(1);
        let (cancel, _stop) = smol::channel::bounded(1);
        let (request_sender, requests) = smol::channel::bounded(2);
        let (approvals, mode_changed) = Approvals::new(request_sender, PermissionMode::Ask);
        let (first, _first_reply) =
            agent_interaction::request("First".into(), None, Vec::new(), true);
        let (second, _second_reply) =
            agent_interaction::request("Second".into(), None, Vec::new(), true);
        approvals.requests.try_send(first).unwrap();
        approvals.requests.try_send(second).unwrap();
        let bridge = Bridge {
            prompts,
            effort: Mutex::default(),
            cancel,
            events: Arc::new(EventQueue::default()),
            requests,
            mode: approvals.mode,
            mode_changed,
            _task: smol::spawn(async {}),
        };
        let titles: Vec<_> = bridge
            .poll_requests()
            .into_iter()
            .map(|request| request.title)
            .collect();
        assert_eq!(titles, ["First".to_owned(), "Second".to_owned()]);
        assert!(bridge.poll_requests().is_empty());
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
                smol::future::poll_once(approve_tool(&params, &approvals, false)).await,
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
            let pending = std::pin::pin!(approve_tool(&params, &approvals, false));
            let mut pending = pending;
            assert!(smol::future::poll_once(pending.as_mut()).await.is_none());
            let request = requests.try_recv().unwrap();
            assert!(request.alive());
            assert_eq!(request.tool_call_id.as_deref(), Some("execute-1"));
            assert!(request.parent_tool_call_id.is_none());
            approvals
                .mode
                .store(PermissionMode::Full.value(), Ordering::Release);
            changes.try_send(()).unwrap();
            assert_eq!(smol::future::poll_once(pending).await, Some(allowed));
            assert!(!request.alive());

            approvals
                .mode
                .store(PermissionMode::Ask.value(), Ordering::Release);
            let mut edit = params.clone();
            edit["toolCall"] = json!({"kind": "edit", "content": [
                {"type": "diff", "path": "a", "oldText": "before", "newText": "after"},
                {"type": "diff", "path": "b", "newText": "added"}
            ]});
            let (outcome, ()) = smol::future::zip(approve_tool(&edit, &approvals, false), async {
                let request = requests.recv().await.unwrap();
                let diff = request.diff.unwrap();
                assert_eq!(diff.files[0].counts, Some((1, 1)));
                assert_eq!(diff.files[1].path, "b");
                assert_eq!(diff.files[1].counts, Some((1, 0)));
                request.reply.try_send(Response::Deny).unwrap();
            })
            .await;
            assert_eq!(outcome["optionId"], "deny");
        });
    }

    #[cfg(unix)]
    #[test]
    fn acp_dictation_requires_cleanup_mode_and_buffers_only_the_reply() {
        let scratch = tempfile::tempdir().unwrap();
        let script = r#"
set -eu
expect() {
    IFS= read -r line
    for pattern in "$@"; do
        case "$line" in *"$pattern"*) ;; *) exit 1 ;; esac
    done
}
expect '"method":"initialize"'
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
expect '"method":"session/new"'
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s","configOptions":[{"category":"mode","currentValue":"shob-dictation"},{"id":"effort","type":"select","category":"thought_level","currentValue":"high","options":[{"value":"high"},{"value":"none"}]}]}}'
expect '"method":"session/set_config_option"' '"value":"none"'
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"configOptions":[{"id":"effort","type":"select","category":"thought_level","currentValue":"none","options":[{"value":"high"},{"value":"none"}]}]}}'
expect '"method":"session/prompt"' 'Raw transcript:\nhello world'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Not the reply"}}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Hello, "}}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"world!"}}}}'
printf '%s\n' '{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}'
"#;
        smol::block_on(with_timeout(SETUP_TIMEOUT, async {
            let agent = crate::acp_agents::by_id(crate::acp_agents::OPENCODE_ID).unwrap();
            let wire = Wire::spawn(Path::new("/bin/sh"), ["-c", script], scratch.path()).await?;
            assert!(
                Session::open_wire(agent, wire, scratch.path(), Some("wrong-mode"), false)
                    .await
                    .is_err()
            );
            let wire = Wire::spawn(Path::new("/bin/sh"), ["-c", script], scratch.path()).await?;
            let mut session =
                Session::open_wire(agent, wire, scratch.path(), Some("shob-dictation"), false)
                    .await?;
            assert_eq!(
                session.clean_up_dictation("", "hello world").await?,
                "Hello, world!"
            );
            Ok(())
        }))
        .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn configured_agents_keep_literal_arguments_and_separate_environments() {
        use crate::acp_instances::{Instance, Launch};
        let cwd = tempfile::tempdir().unwrap();
        let script = r#"
            test "$1" = 'literal $HOME with spaces' || exit 1
            read -r init
            printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
            read -r new
            printf '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s","models":{"currentModelId":"%s","availableModels":[{"modelId":"%s"}]}}}\n' "$PROFILE" "$PROFILE"
        "#;
        for profile in ["first", "second"] {
            let instance = Instance {
                id: format!("acp-instance-{profile}"),
                name: "Example".into(),
                launch: Launch {
                    command: "/bin/sh".into(),
                    args: vec![
                        "-c".into(),
                        script.into(),
                        "agent".into(),
                        "literal $HOME with spaces".into(),
                    ],
                    env: [("PROFILE".into(), profile.into())].into(),
                },
                ..Default::default()
            };
            let agent = instance.agent();
            let result = smol::block_on(probe_with_cache(
                &agent,
                agent.detect().unwrap(),
                Some(cwd.path()),
                false,
            ))
            .unwrap();
            assert_eq!(result.current.as_deref(), Some(profile));
        }
    }

    #[cfg(unix)]
    #[test]
    fn prepared_acp_sessions_are_reused_without_reinitializing() {
        use std::os::unix::fs::PermissionsExt;

        clear_cached_sessions();
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("fixture-acp-reuse");
        let starts = root.path().join("starts");
        let starts_literal = starts.to_string_lossy().replace('\'', "'\\''");
        std::fs::write(
            &executable,
            format!(
                r#"#!/bin/sh
set -eu
printf 'start\n' >> '{starts_literal}'
expect() {{
    IFS= read -r line
    for pattern in "$@"; do
        case "$line" in *"$pattern"*) ;; *) exit 1 ;; esac
    done
}}
expect '"method":"initialize"' '"protocolVersion":1'
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1}}}}'
expect '"method":"session/new"'
printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"reuse","configOptions":[{{"id":"model","type":"select","category":"model","currentValue":"p/first","options":[{{"value":"p/first","name":"First"}},{{"value":"p/second","name":"Second"}}]}},{{"id":"verbosity","type":"select","category":"thought_level","currentValue":"base","options":[{{"value":"base","name":"Base"}},{{"value":"deep-v2","name":"Extended"}}]}}]}}}}'
expect '"method":"session/set_config_option"' '"value":"p/second"'
printf '%s\n' '{{"jsonrpc":"2.0","id":3,"result":{{"configOptions":[{{"id":"thinkingLevel","type":"select","currentValue":"base","options":[{{"value":"base","name":"Base"}},{{"value":"deep-v2","name":"Extended"}}]}}]}}}}'
expect '"method":"session/set_config_option"' '"value":"p/first"'
printf '%s\n' '{{"jsonrpc":"2.0","id":4,"result":{{}}}}'
while IFS= read -r line; do
    case "$line" in
        *'"method":"session/prompt"'*)
            id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
            printf '%s\n' "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"stopReason\":\"end_turn\"}}}}"
            ;;
    esac
done
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();

        let agent = crate::acp_agents::by_id("acp-droid").unwrap();
        smol::block_on(with_timeout(SETUP_TIMEOUT, async {
            let discovered =
                probe_with_cache(agent, executable.clone(), Some(root.path()), true).await?;
            assert_eq!(discovered.current.as_deref(), Some("p/first"));
            let first = prepare_selected_at(agent, &executable, root.path(), "p/second").await?;
            assert_eq!(first.current.as_deref(), Some("base"));
            let second = prepare_selected_at(agent, &executable, root.path(), "p/second").await?;
            assert_eq!(second, first);
            let cached = cached_probe_at(agent, &executable, root.path()).unwrap();
            assert_eq!(cached.current.as_deref(), Some("p/second"));
            assert_eq!(cached.models.len(), 2);
            let other = tempfile::tempdir().unwrap();
            assert!(!has_cached_session(agent, &executable, other.path()));
            assert!(cached_probe_at(agent, &executable, other.path()).is_none());
            let mut session =
                open_or_cached_at(agent, &executable, root.path(), "p/second").await?;
            assert_eq!(session.effort_id.as_deref(), Some("thinkingLevel"));
            session.select("p/first").await?;
            assert!(session.effort.choices.is_empty());
            drop(session);
            assert!(!has_cached_session(agent, &executable, root.path()));
            Ok::<(), String>(())
        }))
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(starts).unwrap().lines().count(),
            1,
            "model preparation and first-prompt setup should share one ACP process"
        );
        clear_cached_sessions();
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
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s","configOptions":[{"id":"model","type":"select","category":"model","currentValue":"p/first","options":[{"group":"p","name":"P","options":[{"value":"p/first","name":"First"},{"value":"p/second","name":"Second"}]}]},{"id":"mode","type":"select","category":"mode","currentValue":"default","options":[{"value":"default"},{"value":"plan"}]}]}}'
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
expect '"method":"session/set_config_option"' '"configId":"mode"' '"value":"plan"'
printf '%s\n' '{"jsonrpc":"2.0","id":8,"result":{"configOptions":[{"id":"mode","currentValue":"plan"}]}}'
expect '"method":"session/prompt"' '"text":"Plan this"'
printf '%s\n' '{"jsonrpc":"2.0","id":"edit","method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"edit-1","title":"Edit file","kind":"edit"},"options":[{"kind":"allow_once","optionId":"yes"},{"kind":"reject_once","optionId":"no"}]}}'
expect '"id":"edit"' '"optionId":"no"'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"\u0023 Plan\n\n"}}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"1. Review and test."}}}}'
printf '%s\n' '{"jsonrpc":"2.0","id":9,"result":{"stopReason":"end_turn"}}'
expect '"method":"session/set_config_option"' '"configId":"mode"' '"value":"default"'
printf '%s\n' '{"jsonrpc":"2.0","id":10,"result":{"configOptions":[{"id":"mode","currentValue":"default"}]}}'
expect '"method":"session/prompt"' '"text":"Partial"'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"unfinished"}}}}'
printf '%s\n' '{"jsonrpc":"2.0","id":11,"result":{"stopReason":"max_tokens"}}'
expect '"method":"session/set_config_option"' '"configId":"mode"' '"value":"plan"'
printf '%s\n' '{"jsonrpc":"2.0","id":12,"result":{"configOptions":[{"id":"mode","currentValue":"plan"}]}}'
expect '"method":"session/prompt"' '"text":"Partial plan"'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"\u0023 Plan\n1. First step"}}}}'
printf '%s\n' '{"jsonrpc":"2.0","id":13,"result":{"stopReason":"max_turn_requests"}}'
expect '"method":"session/set_config_option"' '"configId":"mode"' '"value":"default"'
printf '%s\n' '{"jsonrpc":"2.0","id":14,"result":{"configOptions":[{"id":"mode","currentValue":"default"}]}}'
"#).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();

        smol::block_on(with_timeout(SETUP_TIMEOUT, async {
            let agent = crate::acp_agents::by_id("acp-droid").unwrap();
            let probe = probe_with_cache(agent, executable.clone(), Some(root.path()), false).await?;
            assert_eq!(probe.models[1].id, "p/second");
            assert!(probe.effort.choices.is_empty());
            let mut session = Session::open(agent, &executable, root.path(), true).await?;
            assert_eq!(session.catalog.models[1].name, "Second");
            session.select("p/second").await?;
            assert_eq!(session.effort.selected(Some("deep-v2")).unwrap().name, "Extended");
            let events = EventQueue::default();
            assert!(session.prepare(Some("deep-v2"), false, &events).await?);
            assert!(matches!(&events.drain().0[..], [AgentEvent::AcpEffort(effort)]
                if effort.current.as_deref() == Some("deep-v2") && effort.default.as_deref() == Some("base")));
            let (request_sender, requests) = smol::channel::bounded(1);
            let (approvals, _changes) = Approvals::new(request_sender, PermissionMode::Ask);
            let (cancel, stop) = smol::channel::bounded(1);
            let prompt = |text: &str, planning| Prompt {
                text: text.into(), planning, effort: None,
                browser: (!planning).then(|| BrowserRequest { turn: Turn::default(), required: false }),
            };
            let mut explicit = prompt("@browser open example.com", false);
            explicit.browser.as_mut().unwrap().required = true;
            assert!(session.run_turn(explicit, &events, &approvals, &stop).await.unwrap_err().contains("HTTP MCP"));
            let (result, ()) = smol::future::zip(
                session.run_turn(prompt("Hello", false), &events, &approvals, &stop),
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
                session.run_turn(prompt("Stop", false), &events, &approvals, &stop),
                async {
                    let _request = requests.recv().await.unwrap();
                    cancel.try_send(()).unwrap();
                },
            )
            .await;
            result?;
            assert!(matches!(&events.drain().0[..], [AgentEvent::ContextUpdate(usage)]
                if usage.used == 0 && usage.size == 200 && usage.cost.is_none()));
            approvals.mode.store(PermissionMode::Full.value(), Ordering::Release);
            session.run_turn(prompt("Plan this", true), &events, &approvals, &stop).await?;
            assert!(matches!(&events.drain().0[..], [AgentEvent::Plan(proposal)]
                if proposal.markdown == "# Plan\n\n1. Review and test."));
            let error = session.run_turn(prompt("Partial", false), &events, &approvals, &stop).await.unwrap_err();
            assert!(error.contains("max_tokens"));
            assert!(matches!(&events.drain().0[..], [AgentEvent::Text(text)] if text == "unfinished"));
            let error = session.run_turn(prompt("Partial plan", true), &events, &approvals, &stop).await.unwrap_err();
            assert!(error.contains("max_turn_requests"));
            assert!(events.drain().0.is_empty());
            assert!(requests.is_empty());
            Ok(())
        }))
        .unwrap();
    }
}

#[derive(Clone, Debug)]
pub(crate) struct AccountUsageWindow {
    pub label: String,
    pub used_percent: f64,
    pub resets_at: Option<i64>,
    pub duration_mins: Option<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct AccountUsage {
    pub plan: Option<String>,
    pub windows: Vec<AccountUsageWindow>,
}

fn parse_codex_account_usage(result: &Value) -> AccountUsage {
    let limits = result["rateLimitsByLimitId"]
        .get("codex")
        .unwrap_or(&result["rateLimits"]);
    let plan = limits["planType"]
        .as_str()
        .filter(|plan| !plan.is_empty() && *plan != "unknown")
        .map(|plan| {
            plan.split(['_', '-'])
                .filter_map(|word| {
                    let mut chars = word.chars();
                    Some(format!(
                        "{}{}",
                        chars.next()?.to_uppercase(),
                        chars.as_str()
                    ))
                })
                .collect::<Vec<_>>()
                .join(" ")
        });
    let windows = ["primary", "secondary"]
        .into_iter()
        .filter_map(|key| {
            let window = &limits[key];
            let percent = window["usedPercent"].as_f64()?;
            let duration = window["windowDurationMins"].as_u64();
            let label = match duration {
                Some(300) => "5h".into(),
                Some(1440) => "Daily".into(),
                Some(10080) => "Weekly".into(),
                Some(minutes) => format!("{minutes}-minute limit"),
                None => format!("{key} limit"),
            };
            Some(AccountUsageWindow {
                label,
                used_percent: percent.clamp(0.0, 100.0),
                resets_at: window["resetsAt"].as_i64(),
                duration_mins: duration,
            })
        })
        .collect();
    AccountUsage { plan, windows }
}

pub(crate) async fn codex_account_usage(adapter: &Path) -> Result<AccountUsage, String> {
    let bin = adapter.parent().map(Path::to_owned);
    let (path, cwd) = smol::unblock(move || {
        let path = bin
            .and_then(|bin| crate::acp_agents::executable_in(&bin, "codex"))
            .or_else(|| crate::acp_agents::find_command("codex"));
        (path, tempfile::tempdir())
    })
    .await;
    let path = path.ok_or("Codex CLI not installed")?;
    let cwd = cwd.map_err(error_string)?;
    with_timeout(Duration::from_secs(15), async {
        let mut wire = Wire::spawn(&path, ["app-server"], cwd.path()).await?;
        wire.call(
            "initialize",
            json!({"clientInfo": {"name":"shob","version":env!("CARGO_PKG_VERSION")}}),
        )
        .await?;
        wire.write(json!({"jsonrpc":"2.0","method":"initialized"}))
            .await?;
        let result = wire.call("account/rateLimits/read", Value::Null).await?;
        Ok(parse_codex_account_usage(&result))
    })
    .await
}

#[cfg(test)]
#[test]
fn codex_account_windows_are_not_confused_with_model_limits() {
    let result = json!({"rateLimitsByLimitId": {
        "codex": {
            "planType": "pro",
            "primary":{"usedPercent":42,"windowDurationMins":300,"resetsAt":1234},
            "secondary":{"usedPercent":105,"windowDurationMins":10080}
        },
        "other": {"primary":{"usedPercent":99}}
    }});
    let AccountUsage { plan, windows } = parse_codex_account_usage(&result);
    assert_eq!(plan.as_deref(), Some("Pro"));
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].label, "5h");
    assert_eq!(windows[0].used_percent, 42.0);
    assert_eq!(windows[0].resets_at, Some(1234));
    assert_eq!(windows[0].duration_mins, Some(300));
    assert_eq!(windows[1].label, "Weekly");
    assert_eq!(windows[1].used_percent, 100.0);
    assert_eq!(windows[1].resets_at, None);
}
