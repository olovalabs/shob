//! Bundled Shob or explicitly selected external Pi. No prompt before the approval handshake.
#[path = "agent_bridge/worker_rpc.rs"]
mod worker_rpc;
use super::{PermissionMode, TurnMode};
use crate::agent_interaction::Request;
use crate::browser_automation::Turn;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[path = "agent_bridge/worker_host.rs"]
mod worker_host;
use worker_host::Host;
#[path = "agent_bridge/rpc_turn.rs"]
mod rpc_turn;
use rpc_turn::RpcTurn;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::agent_protocol::EventQueue;

use serde_json::{Value, json};

use super::{
    AgentEvent, SessionContextUsage, SessionStats, coalesce_events, decode_message_update,
    decode_tool_event,
};
use crate::agent_protocol::AgentUsage;

const SESSION_STATS_ID: &str = "shob-stats";
const FOLLOW_UP_ID: &str = "shob-follow-up";
const FOLLOW_CLEAR_ID: &str = "shob-follow-clear";
const HEALTH_ID: &str = "shob-health-";
const HEALTH_COMMAND: &str = "get_available_thinking_levels";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(10);
const HEALTH_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Default)]
struct LiveFollowUp {
    plain_chat: bool,
    streaming: bool,
    pending: Option<PendingFollowUp>,
}

#[derive(Default)]
struct PendingFollowUp {
    wire_text: Option<String>,
    acknowledged: bool,
    cancelled: bool,
    clearing: bool,
}

impl LiveFollowUp {
    fn observe(&mut self, record: &Value, writer: &AgentWriter) -> Option<bool> {
        if record["type"] == "agent_start" {
            self.streaming = true;
        }
        let pending = self.pending.as_mut()?;
        match record["type"].as_str() {
            Some("queue_update") => {
                if let Some([one]) = record["followUp"].as_array().map(Vec::as_slice) {
                    pending.wire_text = one.as_str().map(str::to_owned);
                }
            }
            Some("message_start") if record["message"]["role"] == "user" => {
                let content = &record["message"]["content"];
                let text = content.as_str().or_else(|| {
                    let [only] = content.as_array()?.as_slice() else {
                        return None;
                    };
                    (only["type"] == "text")
                        .then(|| only["text"].as_str())
                        .flatten()
                });
                if pending
                    .wire_text
                    .as_deref()
                    .is_some_and(|queued| Some(queued) == text)
                {
                    self.pending = None;
                    return Some(true);
                }
            }
            Some("response") if record["id"] == FOLLOW_UP_ID => {
                if record["success"] != true {
                    self.pending = None;
                    return Some(false);
                }
                pending.acknowledged = true;
            }
            Some("response") if record["id"] == FOLLOW_CLEAR_ID => {
                self.pending = None;
                return Some(false);
            }
            _ => {}
        }
        self.withdraw_if_idle(writer)
    }

    fn finish_turn(&mut self, writer: &AgentWriter) -> Option<bool> {
        self.streaming = false;
        self.withdraw_if_idle(writer)
    }

    fn withdraw_if_idle(&mut self, writer: &AgentWriter) -> Option<bool> {
        if let Some(pending) = &mut self.pending
            && pending.acknowledged
            && (!self.streaming || pending.cancelled)
            && !pending.clearing
            && !pending.withdraw(writer)
        {
            self.pending = None;
            return Some(false);
        }
        None
    }
}

impl PendingFollowUp {
    fn withdraw(&mut self, writer: &AgentWriter) -> bool {
        self.clearing = self.wire_text.as_ref().is_some_and(|text| {
            writer.send_json(json!({
                "type":"remove_queued_message", "queue":"followUp", "message":text, "id":FOLLOW_CLEAR_ID
            })).is_ok()
        });
        self.clearing
    }
}

const COMPACT_ID: &str = "shob-compact";

#[derive(Default)]
struct SessionAccounting {
    accounted: Option<AgentUsage>,
    observed: AgentUsage,
}

impl SessionAccounting {
    fn observe(&mut self, usage: &AgentUsage) {
        let observed = &mut self.observed;
        observed.input = observed.input.saturating_add(usage.input);
        observed.output = observed.output.saturating_add(usage.output);
        observed.cache_read = observed.cache_read.saturating_add(usage.cache_read);
        observed.cache_write = observed.cache_write.saturating_add(usage.cache_write);
        observed.cost = Some(observed.cost.unwrap_or(0.0) + usage.cost.unwrap_or(0.0));
    }

    fn reconcile(&mut self, data: &Value) -> Option<SessionStats> {
        let tokens = &data["tokens"];
        let read = |key: &str| tokens[key].as_i64().filter(|n| *n >= 0);
        let mut usage = AgentUsage {
            input: read("input")?,
            output: read("output")?,
            cache_read: read("cacheRead")?,
            cache_write: read("cacheWrite")?,
            cost: data["cost"].as_f64().filter(|n| n.is_finite() && *n > 0.0),
            ..AgentUsage::default()
        };
        let context = data["contextUsage"]["contextWindow"]
            .as_u64()
            .filter(|limit| *limit > 0)
            .map(|limit| SessionContextUsage {
                limit,
                tokens: data["contextUsage"]["tokens"].as_u64(),
            });
        let baseline = self.accounted.is_none();
        let mut accounted = self.accounted.take().unwrap_or_default();
        let observed = std::mem::take(&mut self.observed);
        // The snapshot includes finalized messages already shown by the live stream.
        macro_rules! update {
            ($field:ident) => {{
                let expected = accounted.$field.saturating_add(observed.$field);
                accounted.$field = usage.$field.max(expected);
                if !baseline {
                    usage.$field = usage.$field.saturating_sub(expected).max(0);
                }
            }};
        }
        update!(input);
        update!(output);
        update!(cache_read);
        update!(cache_write);
        let total_cost = usage.cost.unwrap_or(0.0);
        let expected_cost = accounted.cost.unwrap_or(0.0) + observed.cost.unwrap_or(0.0);
        accounted.cost = Some(total_cost.max(expected_cost));
        if !baseline {
            let correction = total_cost - expected_cost;
            usage.cost = (correction.is_finite() && correction > 1e-12).then_some(correction);
        }
        self.accounted = Some(accounted);
        Some(SessionStats {
            baseline,
            usage,
            context,
        })
    }
}
use crate::agent_writer::AgentWriter;

/// Pipe writes wait for startup on the stdin worker, never on the UI thread.
struct DeferredStdin {
    receiver: mpsc::Receiver<ChildStdin>,
    sink: Option<ChildStdin>,
}

#[derive(Default)]
struct Cleanup {
    done: Mutex<bool>,
    ready: std::sync::Condvar,
}
struct CleanupSignal(Arc<Cleanup>);
impl Drop for CleanupSignal {
    fn drop(&mut self) {
        *self.0.done.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.0.ready.notify_all();
    }
}

impl Write for DeferredStdin {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.sink.is_none() {
            self.sink =
                Some(self.receiver.recv().map_err(|_| {
                    io::Error::new(io::ErrorKind::BrokenPipe, "shob startup failed")
                })?);
        }
        self.sink.as_mut().expect("attached stdin").write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        match &mut self.sink {
            Some(sink) => sink.flush(),
            None => Ok(()),
        }
    }
}

#[derive(Default)]
struct LiveDiscovery {
    skills: parking_lot::RwLock<Option<Arc<crate::skills::Catalog>>>,
    next_id: AtomicU64,
    models: Mutex<Option<PendingModels>>,
    levels: parking_lot::RwLock<std::collections::HashMap<String, Arc<[String]>>>,
    queries: parking_lot::Mutex<Vec<PendingQuery>>,
}

struct PendingQuery {
    id: String,
    command: String,
    reply: smol::channel::Sender<Result<Value, String>>,
}

struct PendingModels {
    id: String,
    reply: smol::channel::Sender<Option<crate::agent_auth::Catalog>>,
}

pub(crate) struct LiveModels {
    owner: Weak<LiveDiscovery>,
    pub(crate) catalog: crate::agent_auth::Catalog,
}

pub(crate) struct LiveModelQuery {
    owner: Weak<LiveDiscovery>,
    reply: smol::channel::Receiver<Option<crate::agent_auth::Catalog>>,
}

impl LiveModelQuery {
    pub(crate) async fn wait(self) -> Option<LiveModels> {
        let catalog = smol::future::race(async { self.reply.recv().await.ok().flatten() }, async {
            smol::Timer::after(std::time::Duration::from_secs(2)).await;
            None
        })
        .await?;
        Some(LiveModels {
            owner: self.owner,
            catalog,
        })
    }
}

impl LiveDiscovery {
    fn query_response(&self, record: &mut Value) -> bool {
        let Some(id) = record["id"]
            .as_str()
            .filter(|id| id.starts_with("shob-panel-"))
        else {
            return false;
        };
        if record["type"] != "response" {
            return false;
        }
        let query = {
            let mut pending = self.queries.lock();
            let Some(index) = pending.iter().position(|query| query.id == id) else {
                return true;
            };
            pending.swap_remove(index)
        };
        let result = if record["command"] != query.command {
            Err("Unexpected agent response".into())
        } else if record["success"] == true {
            Ok(record["data"].take())
        } else {
            Err(record["error"]
                .as_str()
                .unwrap_or("Agent request failed")
                .to_owned())
        };
        let _ = query.reply.try_send(result);
        true
    }

    fn model_response(&self, record: &Value) -> bool {
        let Some(id) = record["id"]
            .as_str()
            .filter(|id| id.starts_with("shob-available-models-"))
        else {
            return false;
        };
        if record["type"] != "response" || record["command"] != "get_available_models" {
            return false;
        }
        let request = {
            let mut pending = self.models.lock().unwrap_or_else(|e| e.into_inner());
            if pending.as_ref().is_none_or(|request| request.id != id) {
                return true;
            }
            pending.take().unwrap()
        };
        let mut catalog = if record["success"] == true {
            record["data"]["models"]
                .as_array()
                .and_then(|models| crate::agent_auth::Catalog::from_omp_availability(models))
        } else {
            None
        };
        if let Some(catalog) = &mut catalog
            && !request.reply.is_closed()
        {
            *self.levels.write() = std::mem::take(&mut catalog.live_levels);
        }
        let _ = request.reply.try_send(catalog);
        true
    }
}

/// UI handle only. The lifecycle worker exclusively owns spawn, kill, wait and
/// joins. Dropping this handle closes the output queue and requests teardown.
pub(crate) struct RpcAgentBridge {
    writer: AgentWriter,
    events: Arc<EventQueue<AgentEvent>>,
    requests: smol::channel::Receiver<Request>,
    stop: mpsc::SyncSender<Lifecycle>,
    host: Arc<Host>,
    cleanup: Arc<Cleanup>,
    compacting: Arc<AtomicBool>,
    follow_up: Arc<Mutex<LiveFollowUp>>,
    closed: bool,
    parked: bool,
    next_id: u64,
    trace_id: u64,
    cwd: PathBuf,
    binary: Option<PathBuf>,
    session_id: Arc<Mutex<Option<String>>>,
    model: Arc<Mutex<Option<String>>>,
    discovery: Arc<LiveDiscovery>,
    browser: Turn,
}

#[derive(Default)]
struct ModelControl {
    confirmed: Option<String>,
    pending: Option<(String, std::time::Instant)>,
    switched: bool,
    levels: Option<Arc<[String]>>,
    fast: Option<super::FastMode>,
    inherited: Option<String>,
    applied: Option<String>,
    thinking_request: Option<String>,
    desired: Option<String>,
    thinking_rpc: bool,
}

impl ModelControl {
    fn observe_state(&mut self, selector: Option<String>, level: Option<&str>) {
        self.confirmed = selector;
        self.inherited = level.map(str::to_owned);
        self.applied = self.inherited.clone();
        self.thinking_request = None;
        self.levels = None;
        self.fast = None;
    }

    fn finish_switch(&mut self, selected: Option<String>) -> bool {
        let Some((expected, _)) = self.pending.take() else {
            return false;
        };
        let confirmed = selected.as_ref() == Some(&expected);
        self.observe_state(selected, None);
        self.switched = true;
        confirmed
    }

    fn observe_fast(&mut self, data: &Value) {
        self.fast = data["fastModeEnabled"]
            .as_bool()
            .map(|enabled| super::FastMode {
                enabled,
                active: data["fastModeActive"] == true,
                supported: data["fastModeSupported"] == true,
            });
    }

    fn resolve_level(&self, desired: Option<&str>) -> Option<&str> {
        let level = desired.or(self.inherited.as_deref())?;
        self.levels
            .as_ref()?
            .iter()
            .find(|supported| *supported == level)
            .map(String::as_str)
    }

    // A cold prompt can precede discovery. Validate again at before_agent_start.
    fn extension_level(&mut self) -> Option<&str> {
        if self.thinking_rpc {
            return None;
        }
        let level = self.resolve_level(Some(self.desired.as_deref()?))?;
        self.applied = Some(level.to_owned());
        self.applied.as_deref()
    }
}

enum Startup {
    Normal,
    Parked,
    After(Arc<Cleanup>),
}

enum Lifecycle {
    Activate,
    Ready,
    Cancel,
    Stop,
    WriteFailed(String),
}

#[derive(Default)]
struct HealthProbe {
    id: u64,
    state: ProbeState,
}

#[derive(Default)]
enum ProbeState {
    #[default]
    Idle,
    Waiting,
    Warned,
}

#[derive(Debug, PartialEq, Eq)]
enum HealthAction {
    Probe(u64),
    Warn,
}

impl HealthProbe {
    fn tick(&mut self, active: bool, reply: u64) -> Option<HealthAction> {
        if reply == self.id {
            self.state = ProbeState::Idle;
        }
        if !active {
            return None;
        }
        match self.state {
            ProbeState::Idle => {
                self.id = self.id.wrapping_add(1).max(1);
                self.state = ProbeState::Waiting;
                Some(HealthAction::Probe(self.id))
            }
            ProbeState::Waiting => {
                self.state = ProbeState::Warned;
                Some(HealthAction::Warn)
            }
            ProbeState::Warned => None,
        }
    }
}

impl RpcAgentBridge {
    pub(crate) fn spawn_resumed(
        binary: Option<&Path>,
        cwd: &Path,
        session: Option<&str>,
        model: Option<&str>,
        trace_id: u64,
        browser: Turn,
    ) -> Result<Self, String> {
        Self::spawn_session_with(
            binary,
            cwd,
            session,
            model,
            trace_id,
            Startup::Normal,
            browser,
        )
    }

    pub(super) fn park(
        cwd: &Path,
        session: Option<&str>,
        model: &str,
        trace_id: u64,
        browser: Turn,
    ) -> Result<Self, String> {
        Self::spawn_session_with(
            None,
            cwd,
            session,
            Some(model),
            trace_id,
            Startup::Parked,
            browser,
        )
    }

    pub(super) fn native_replacement(
        &self,
        cwd: &Path,
        session: Option<&str>,
        model: Option<&str>,
        trace_id: u64,
        browser: Turn,
    ) -> Result<Self, String> {
        Self::spawn_session_with(
            None,
            cwd,
            session,
            model,
            trace_id,
            Startup::After(Arc::clone(&self.cleanup)),
            browser,
        )
    }

    pub(crate) fn set_permission_mode(&self, mode: PermissionMode) {
        self.host.permission.store(mode.value(), Ordering::Relaxed);
    }
    pub(crate) fn set_thinking_level(&self, level: &str) -> Result<(), String> {
        self.host.model.lock().desired = match level {
            "" | "inherit" => None,
            level if crate::agent_auth::native_effort(level) => Some(level.to_owned()),
            _ => return Err(format!("Unknown thinking level: {level}")),
        };
        Ok(())
    }

    pub(super) fn request_model_switch(&self, provider: &str, id: &str) {
        if self.binary.is_some() || !self.can_release_idle() {
            return;
        }
        let selector = format!("{provider}/{id}");
        let mut state = self.host.model.lock();
        if state.pending.is_some()
            || state.confirmed.as_deref() == Some(selector.as_str())
            || !state.confirmed.as_ref().is_some_and(|model| {
                model
                    .split_once('/')
                    .is_some_and(|(current, _)| current == provider)
            })
        {
            return;
        }
        if self
            .writer
            .send_json(json!({
                "type":"set_model", "id":"shob-switch", "provider":provider, "modelId":id
            }))
            .is_ok()
        {
            state.pending = Some((selector, std::time::Instant::now()));
        }
    }

    pub(super) fn can_use_model(&self, selector: &str, already_bound: bool) -> bool {
        if self.binary.is_some() {
            return already_bound;
        }
        let state = self.host.model.lock();
        state.pending.is_none()
            && ((!state.switched && already_bound) || state.confirmed.as_deref() == Some(selector))
    }

    pub(super) fn model_switch_in_progress(&self) -> bool {
        self.host
            .model
            .lock()
            .pending
            .as_ref()
            .is_some_and(|(_, started)| started.elapsed() < std::time::Duration::from_secs(5))
    }

    pub(super) fn native_fast_mode(&self, selector: &str) -> Option<super::FastMode> {
        let state = self.host.model.lock();
        (state.pending.is_none() && state.confirmed.as_deref() == Some(selector))
            .then_some(state.fast)
            .flatten()
    }

    pub(super) fn native_thinking_levels(&self, selector: &str) -> Option<Arc<[String]>> {
        let state = self.host.model.lock();
        if state.pending.is_none()
            && state.confirmed.as_deref() == Some(selector)
            && let Some(levels) = &state.levels
        {
            return Some(levels.clone());
        }
        drop(state);
        self.discovery.levels.read().get(selector).cloned()
    }

    fn prepare_thinking(&self) {
        let mut state = self.host.model.lock();
        state.thinking_rpc = false;
        let level = match state.resolve_level(state.desired.as_deref()) {
            Some(level) => level,
            None if self.binary.is_none()
                && state.desired.is_none()
                && state.applied.is_some()
                && state.inherited.is_none() =>
            {
                "inherit"
            }
            None => return,
        };
        if state.applied.as_deref() != Some(level) {
            let level = level.to_owned();
            let id = format!("shob-thinking-{}", self.next_id);
            if self
                .writer
                .send_json(json!({
                    "type":"set_thinking_level","id":id,"level":level
                }))
                .is_err()
            {
                return;
            }
            state.applied = Some(level);
            state.thinking_request = Some(id);
        }
        state.thinking_rpc = true;
    }

    pub(crate) fn poll_requests(&self) -> Vec<Request> {
        std::iter::from_fn(|| self.requests.try_recv().ok())
            .filter(Request::alive)
            .collect()
    }

    pub(crate) fn session_id(&self) -> Option<String> {
        self.session_id.lock().ok().and_then(|id| id.clone())
    }

    pub(super) fn sharing(&self) -> bool {
        self.host.sharing.load(Ordering::Acquire)
    }

    pub(crate) fn can_release_idle(&self) -> bool {
        !self.closed
            && !self.host.active.load(Ordering::Acquire)
            && self.requests.is_empty()
            && self
                .discovery
                .queries
                .lock()
                .iter()
                .all(|query| query.reply.is_closed())
            && self
                .follow_up
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending
                .is_none()
            && self.host.model.lock().pending.is_none()
            && self.session_id().is_some()
    }

    pub(super) fn worker_available(&self) -> bool {
        !self.closed && !self.writer.is_closed()
    }

    fn can_discover(&self, cwd: &Path) -> bool {
        self.binary.is_none()
            && self.worker_available()
            && cwd.is_absolute()
            && self.cwd == cwd
            && self.discovery.skills.read().is_some()
    }

    pub(crate) fn live_skills(&self, cwd: &Path) -> Option<Arc<crate::skills::Catalog>> {
        self.can_discover(cwd)
            .then(|| self.discovery.skills.read().clone())
            .flatten()
    }

    pub(super) fn agent_query(&self, mut request: Value) -> Result<super::QueryReply, String> {
        if self.binary.is_some()
            || !self.worker_available()
            || (self.discovery.skills.read().is_none()
                && (self.parked || request["type"] != "shob_manage"))
        {
            return Err("Start a chat with the bundled agent first.".into());
        }
        let Some(
            command @ ("get_jobs"
            | "stop_job"
            | "shob_manage"
            | "get_context_breakdown"
            | "cancel_subagent"
            | "get_subagents"
            | "steer_subagent"
            | "set_fast_mode"),
        ) = request["type"].as_str()
        else {
            return Err("Unsupported panel command".into());
        };
        let mut queries = self.discovery.queries.lock();
        queries.retain(|query| !query.reply.is_closed());
        if queries.len() >= 8 {
            return Err("Too many outstanding agent requests".into());
        }
        let command = command.to_owned();
        if command == "shob_manage"
            && request["action"]
                .as_str()
                .is_some_and(|a| a.starts_with("desktop"))
        {
            let permission = self.host.permission.load(Ordering::Relaxed);
            request["params"]["permission"] =
                json!(if permission == PermissionMode::Full.value() {
                    "full"
                } else if permission == PermissionMode::Auto.value() {
                    "auto"
                } else {
                    "ask"
                });
            request["params"]["planning"] =
                json!(self.host.planning.load(Ordering::Acquire).to_string());
        }
        let id = format!(
            "shob-panel-{}",
            self.discovery.next_id.fetch_add(1, Ordering::Relaxed)
        );
        request["id"] = Value::String(id.clone());
        let (reply, receiver) = smol::channel::bounded(1);
        self.writer.send_json(request)?;
        queries.push(PendingQuery { id, command, reply });
        Ok(receiver)
    }

    pub(crate) fn query_models(&self, cwd: &Path) -> Option<LiveModelQuery> {
        if !self.can_discover(cwd) {
            return None;
        }
        let mut pending = self
            .discovery
            .models
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if pending
            .as_ref()
            .is_some_and(|request| !request.reply.is_closed())
        {
            return None;
        }
        let id = format!(
            "shob-available-models-{}",
            self.discovery.next_id.fetch_add(1, Ordering::Relaxed)
        );
        let (reply, receiver) = smol::channel::bounded(1);
        self.writer
            .send_json(json!({"type":"get_available_models","id":id}))
            .ok()?;
        *pending = Some(PendingModels { id, reply });
        Some(LiveModelQuery {
            owner: Arc::downgrade(&self.discovery),
            reply: receiver,
        })
    }

    pub(crate) fn owns_model_availability(&self, cwd: &Path, result: &LiveModels) -> bool {
        self.can_discover(cwd) && result.owner.ptr_eq(&Arc::downgrade(&self.discovery))
    }

    fn spawn_session_with(
        binary: Option<&Path>,
        cwd: &Path,
        session: Option<&str>,
        model: Option<&str>,
        trace_id: u64,
        startup: Startup,
        browser: Turn,
    ) -> Result<Self, String> {
        let events = Arc::new(EventQueue::default());
        let (request_tx, requests) = smol::channel::bounded(16);
        let rust = binary.is_none();
        let host = Arc::new(Host::new(cwd, trace_id, &browser, request_tx));
        let worker_host = host.clone();
        let (stop, stopped) = mpsc::sync_channel(4);
        let writer_stop = stop.clone();
        let (stdin_tx, stdin_rx) = mpsc::sync_channel(1);
        let writer = AgentWriter::spawn(
            DeferredStdin {
                receiver: stdin_rx,
                sink: None,
            },
            move |error| {
                let _ = writer_stop.try_send(Lifecycle::WriteFailed(error));
            },
        );
        writer.send_json(json!({"type":"get_state","id":"shob-session"}))?;
        let session_id = Arc::new(Mutex::new(None));
        let model_id = Arc::new(Mutex::new(model.map(str::to_owned)));
        let cleanup = Arc::new(Cleanup::default());
        let cleaned = Arc::clone(&cleanup);
        let installed = binary.is_some();
        let stats_supported = !installed && !rust;
        if installed {
            writer.send_json(json!({"type":"get_available_thinking_levels","id":"shob-levels"}))?;
        } else if stats_supported {
            request_session_stats(&writer)?;
        }
        let compacting = Arc::new(AtomicBool::new(false));
        let follow_up = Arc::new(Mutex::new(LiveFollowUp::default()));
        let worker_follow_up = Arc::clone(&follow_up);
        let worker_compacting = Arc::clone(&compacting);
        let worker_binary = binary.map(Path::to_path_buf);
        let session = session.map(str::to_owned);
        let model = model.map(str::to_owned);
        let worker_events = Arc::clone(&events);
        let worker_writer = writer.clone();
        let worker_session = Arc::clone(&session_id);
        let worker_model = Arc::clone(&model_id);
        let discovery = Arc::new(LiveDiscovery::default());
        let worker_discovery = Arc::clone(&discovery);
        let reader_stop = stop.clone();
        let worker_cwd = cwd.to_path_buf();
        let parked = matches!(startup, Startup::Parked);
        let worker = move || {
            let _cleaned = CleanupSignal(cleaned);
            if let Startup::After(predecessor) = startup {
                let mut done = predecessor.done.lock().unwrap_or_else(|e| e.into_inner());
                while !*done {
                    done = predecessor
                        .ready
                        .wait(done)
                        .unwrap_or_else(|e| e.into_inner());
                }
            }
            // Never consume a prompt's activation while the process is still starting.
            if worker_writer.is_closed() {
                worker_writer.close();
                drop(stdin_tx);
                worker_writer.shutdown();
                return;
            }
            let spawn = |prewarm: bool| -> io::Result<_> {
                let start = std::time::Instant::now();
                let mut command = match &worker_binary {
                    Some(binary) => Command::new(binary),
                    None => crate::shob_runtime::command().map_err(io::Error::other)?,
                };
                let dir = tempfile::tempdir()?;
                Host::configure(&mut command, dir.path(), installed, rust)?;
                if prewarm {
                    command.arg("--prewarm");
                }
                let (root, saved, import) = if rust {
                    let storage =
                        crate::shob_storage::rust_rpc_session(&worker_cwd, session.as_deref())?;
                    (storage.root, storage.saved, storage.import)
                } else {
                    let (root, saved) = if prewarm {
                        crate::shob_storage::parked_rpc_session(&worker_cwd, session.as_deref())?
                    } else {
                        crate::shob_storage::rpc_session(
                            &worker_cwd,
                            session.as_deref(),
                            installed,
                        )?
                    };
                    (root, saved, false)
                };
                worker_host
                    .resumed
                    .store(saved.is_some(), Ordering::Release);
                command
                    .arg("--session-dir")
                    .arg(root)
                    .current_dir(&worker_cwd)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                if let Some(saved) = &saved {
                    if rust {
                        command
                            .arg("--session")
                            .arg(session.as_deref().expect("saved session ID"));
                        if import {
                            command.arg("--import-pi-session").arg(saved);
                        }
                    } else {
                        command.arg("--session").arg(saved);
                    }
                }
                if let Some(model) = &model {
                    command.args(["--model", model]);
                }
                #[cfg(unix)]
                {
                    use std::os::unix::process::CommandExt;
                    command.process_group(0);
                }
                if worker_writer.is_closed() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let child = WorkerProcess::spawn(&mut command)?;
                crate::stream_timing::record_since("engine.rpc.spawn", start);
                Ok((child, dir, saved))
            };
            let mut spawned = spawn(parked);
            let mut activated = false;
            if parked {
                // The private worker loads its modules, then waits before opening
                // settings, extensions, MCP, credentials or a session. No startup
                // timeout, handshake or writes to stdin until prompt admission.
                if !matches!(stopped.recv(), Ok(Lifecycle::Activate)) {
                    if let Ok((child, _, _)) = spawned {
                        child.terminate(false);
                    }
                    worker_writer.close();
                    drop(stdin_tx);
                    worker_writer.shutdown();
                    return;
                }
                // A speculative failure is not a chat error. If the worker died
                // or its transcript disappeared, use the ordinary startup path
                // before handing any commands (let alone prompts) to the child.
                if let Ok((child, _, saved)) = &mut spawned {
                    activated = saved.as_ref().is_none_or(|path| path.is_file())
                        && child
                            .child
                            .stdin
                            .as_mut()
                            .is_some_and(|pipe| pipe.write_all(b"\n").is_ok());
                }
                if !activated {
                    if let Ok((child, _, _)) = spawned {
                        child.terminate(false);
                    }
                    spawned = spawn(false);
                }
            }
            let (mut child, _dir, _) = match spawned {
                Ok(child) => child,
                Err(error) => {
                    // Disconnect deferred stdin before joining its writer.
                    worker_writer.close();
                    drop(stdin_tx);
                    emit(
                        &worker_events,
                        AgentEvent::Error(format!(
                            "Could not start the Shob agent in {}: {error}",
                            worker_cwd.display()
                        )),
                    );
                    emit(&worker_events, AgentEvent::Closed);
                    worker_writer.shutdown();
                    return;
                }
            };
            // Startup dialogs may outlive discovery. Only the handshake and extension
            // replies may write directly until the approval hook releases the pipe.
            let mut stdin = Some(Arc::new(parking_lot::Mutex::new(child.child.stdin.take())));
            let stdout = child.child.stdout.take().expect("piped stdout");
            let mut stderr = child.child.stderr.take().expect("piped stderr");
            // Extensions may write credentials or project data to stderr.
            let stderr_thread = thread::spawn(move || io::copy(&mut stderr, &mut io::sink()));
            let health_reply = Arc::new(AtomicU64::new(0));
            let reader_health = Arc::clone(&health_reply);
            let reader_events = Arc::clone(&worker_events);
            let reply_writer = worker_writer.clone();
            let reader_host = worker_host.clone();
            let reader = thread::spawn(move || {
                let worker_host = reader_host;
                let mut previews = crate::acp_session::NestedPreviews::default();
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                let started = std::time::Instant::now();
                let mut turns_since_stats = 0u8;
                let mut first_record = true;
                let mut response_model = None;
                let mut session_file = None;
                let mut effort_state = None;
                let mut pi_levels = None;
                let mut generation = 0u64;
                let mut state_id = String::from("shob-session");
                let mut levels_id = String::from("shob-levels");
                let mut accounting = SessionAccounting::default();
                let mut run = RpcTurn::default();
                let mut completion = worker_rpc::Completion::default();
                let mut workers = worker_rpc::WorkerStreams::default();
                let mut chunks = worker_rpc::Chunks::default();
                let mut stats_pending = stats_supported;
                let mut refresh_stats = false;
                let mut protocol_confirmed = false;
                let mut streaming_confirmed = false;
                let mut handshake_pending = true;
                let failure = loop {
                    if std::mem::take(&mut handshake_pending)
                        && let Some(startup) = &stdin
                    {
                        let mut startup = startup.lock();
                        let pipe = startup.as_mut().expect("piped stdin");
                        let result = if installed {
                            pipe.write_all(b"{\"id\":\"shob-hook\",\"type\":\"get_commands\"}\n")
                        } else {
                            worker_rpc::handshake(pipe, true)
                        };
                        if let Err(err) = result {
                            break Some(err.to_string());
                        }
                    }
                    line.clear();
                    const LIMIT: u64 = worker_rpc::RECORD_LIMIT;
                    match std::io::Read::by_ref(&mut reader)
                        .take(LIMIT)
                        .read_line(&mut line)
                    {
                        Ok(0) if chunks.in_progress() => {
                            break Some("Shob RPC stream ended in the middle of a record".into());
                        }
                        Ok(0) => break None,
                        Ok(_) if !line.ends_with('\n') => {
                            break Some("Agent RPC record exceeds 32 MiB or is incomplete".into());
                        }
                        Err(error) => {
                            break Some(format!("Failed reading agent RPC output: {error}"));
                        }
                        _ => {}
                    }
                    let parse_start = crate::stream_timing::enabled().then(std::time::Instant::now);
                    if !first_record
                        && !chunks.in_progress()
                        && let Some(event) =
                            stream_delta(&line, (!installed).then_some(&mut workers))
                    {
                        if let Some(start) = parse_start {
                            crate::stream_timing::record_since("bridge.rpc.decode", start);
                        }
                        if !matches!(event, AgentEvent::WorkerEvent { .. }) {
                            run.observe_delta(&event);
                        }
                        if !emit_delta(&reader_events, trace_id, event) {
                            break None;
                        }
                        continue;
                    }
                    let record: Value = match serde_json::from_str(&line) {
                        Ok(record) => record,
                        Err(error) => break Some(format!("Invalid agent RPC output: {error}")),
                    };
                    let mut record = match chunks.accept(record) {
                        Ok(Some(record)) => record,
                        Ok(None) => continue,
                        Err(error) => break Some(error.into()),
                    };
                    if let Some(start) = parse_start {
                        crate::stream_timing::record_since("bridge.rpc.decode", start);
                    }
                    if !record["type"].is_string() {
                        break Some("Invalid agent RPC record: missing message type".into());
                    }
                    if first_record {
                        first_record = false;
                        crate::stream_timing::record_for_trace(
                            trace_id,
                            "engine.rpc.first_record",
                            started.elapsed(),
                        );
                    }
                    if !installed && record["type"] == "response" {
                        match record["id"].as_str() {
                            Some("shob-protocol") => {
                                if record["command"] != "negotiate_protocol"
                                    || record["success"] != true
                                    || record["data"]["protocolVersion"] != 2
                                {
                                    break Some("The agent does not support Shob RPC v2. No prompt was sent.".into());
                                }
                                protocol_confirmed = true;
                                continue;
                            }
                            Some("shob-stream") => {
                                if record["command"] != "set_event_filter"
                                    || record["success"] != true
                                    || record["data"]["messageUpdates"] != "delta"
                                {
                                    break Some("The agent rejected Shob delta streaming. No prompt was sent.".into());
                                }
                                streaming_confirmed = true;
                                continue;
                            }
                            Some(id) if record["command"] == HEALTH_COMMAND => {
                                if let Some(probe) = id
                                    .strip_prefix(HEALTH_ID)
                                    .and_then(|id| id.parse::<u64>().ok())
                                {
                                    reader_health.fetch_max(probe, Ordering::Release);
                                    continue;
                                }
                            }
                            _ => {}
                        }
                    }
                    if !installed && record["type"] == "available_commands_update" {
                        // Initial discovery is authoritative only after the approval handshake.
                        if stdin.is_none()
                            && let Some(commands) = record["commands"].as_array()
                        {
                            let catalog = crate::skills::Catalog::from_commands(commands);
                            *worker_discovery.skills.write() = Some(Arc::new(catalog));
                        }
                        continue;
                    }
                    if record["id"] == "shob-hook" && record["type"] == "response" {
                        if !installed && !(protocol_confirmed && streaming_confirmed) {
                            break Some("The agent did not confirm Shob RPC v2 and delta streaming. No prompt was sent.".into());
                        }
                        let approval_ready = if rust {
                            record["command"] == "get_available_commands"
                                && record["data"]["toolApproval"] == "host"
                                && record["data"]["sessionFormat"] == 4
                        } else {
                            record["data"]["commands"]
                                .as_array()
                                .is_some_and(|commands| {
                                    commands.iter().any(|c| {
                                        c["name"] == "shob-native-v1" && c["source"] == "extension"
                                    })
                                })
                        };
                        if record["success"] != true || !approval_ready {
                            break Some(
                                "Agent did not confirm Shob's tool approval integration. No prompt was sent."
                                    .into(),
                            );
                        }
                        if !installed && let Some(commands) = record["data"]["commands"].as_array()
                        {
                            let catalog = crate::skills::Catalog::from_commands(commands);
                            *worker_discovery.skills.write() = Some(Arc::new(catalog));
                        }
                        if activated {
                            crate::stream_timing::record_since(
                                "engine.rpc.parked_to_hook",
                                started,
                            );
                        }
                        if let Some(startup) = stdin.take() {
                            let pipe = startup.lock().take().expect("piped stdin");
                            if stdin_tx.send(pipe).is_err() {
                                break None;
                            }
                            let _ = reader_stop.try_send(Lifecycle::Ready);
                        }
                        continue;
                    }
                    if record["type"] == "response"
                        && record["id"] == "shob-switch"
                        && record["command"] == "set_model"
                    {
                        let next = (record["success"] == true)
                            .then(|| RpcResponseModel::from_pi_model(&record["data"]))
                            .flatten();
                        worker_host.clear_model_approvals();
                        worker_host
                            .model
                            .lock()
                            .finish_switch(next.as_ref().map(RpcResponseModel::selector));
                        if let Some(next) = next {
                            *worker_model.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(next.selector());
                            response_model = Some(next);
                        }
                        generation = generation.wrapping_add(1);
                        state_id = format!("shob-session-{generation}");
                        levels_id = format!("shob-levels-{generation}");
                        let _ = reply_writer.send_json(json!({"type":"get_state","id":state_id}));
                        emit(&reader_events, AgentEvent::NativeWorkerCapabilities);
                        continue;
                    }
                    if record["type"] == "response" && record["command"] == "set_thinking_level" {
                        let mut control = worker_host.model.lock();
                        if control
                            .thinking_request
                            .as_deref()
                            .is_some_and(|id| record["id"] == id)
                        {
                            control.thinking_request = None;
                            if record["success"] != true {
                                control.applied = None;
                                control.thinking_rpc = false;
                            }
                        }
                        continue;
                    }
                    let follow_response = record["type"] == "response"
                        && matches!(record["id"].as_str(), Some(FOLLOW_UP_ID | FOLLOW_CLEAR_ID));
                    if follow_response
                        || matches!(
                            record["type"].as_str(),
                            Some("agent_start" | "queue_update" | "message_start")
                        )
                    {
                        let follow_up = worker_follow_up
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .observe(&record, &reply_writer);
                        if let Some(delivered) = follow_up {
                            emit(&reader_events, AgentEvent::NativeFollowUp(delivered));
                        }
                        if follow_response {
                            continue;
                        }
                    }
                    if record["type"] == "shob_fast_mode" {
                        let mut control = worker_host.model.lock();
                        if let Some(model) = control.confirmed.as_deref()
                            && control.pending.is_none()
                            && record["selector"] == model
                        {
                            control.observe_fast(&record);
                            drop(control);
                            emit(&reader_events, AgentEvent::NativeWorkerCapabilities);
                        }
                        continue;
                    }
                    if worker_discovery.query_response(&mut record)
                        || worker_discovery.model_response(&record)
                    {
                        continue;
                    }
                    if record["type"] == "response" && record["command"] == "get_state" {
                        if record["id"] != state_id {
                            continue;
                        }
                        response_model = RpcResponseModel::from_pi_model(&record["data"]["model"]);
                        session_file = record["data"]["sessionFile"].as_str().map(PathBuf::from);
                        if let Some(id) = record["data"]["sessionId"].as_str() {
                            *worker_session.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(id.to_owned());
                        }
                        if let Some(model) = &response_model {
                            *worker_model.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(format!("{}/{}", model.provider, model.id));
                        }
                        if record["success"] == true && (installed || response_model.is_some()) {
                            if installed {
                                effort_state = Some(record["data"].take());
                            } else {
                                let data = &record["data"];
                                let levels = crate::agent_auth::rpc_levels(
                                    &data["model"],
                                    data["thinkingLevels"].as_array().map(Vec::as_slice),
                                );
                                let known = levels.is_some();
                                let mut control = worker_host.model.lock();
                                control.observe_state(
                                    response_model.as_ref().map(RpcResponseModel::selector),
                                    data["configuredThinkingLevel"]
                                        .as_str()
                                        .or_else(|| data["thinkingLevel"].as_str()),
                                );
                                control.levels = levels;
                                control.observe_fast(data);
                                drop(control);
                                if known {
                                    emit(&reader_events, AgentEvent::NativeWorkerCapabilities);
                                } else {
                                    let _ = reply_writer.send_json(
                                        json!({"type":"get_available_thinking_levels","id":levels_id}),
                                    );
                                }
                            }
                        }
                    } else if record["type"] == "response"
                        && record["command"] == "get_available_thinking_levels"
                    {
                        if record["id"] != levels_id {
                            continue;
                        }
                        if installed {
                            pi_levels = Some(if record["success"] == true {
                                record["data"].take()
                            } else {
                                Value::Null
                            });
                        } else if record["success"] == true
                            && let Some(levels) = record["data"]["levels"].as_array()
                        {
                            worker_host.model.lock().levels =
                                crate::agent_auth::rpc_levels(&Value::Null, Some(levels));
                            emit(&reader_events, AgentEvent::NativeWorkerCapabilities);
                        }
                    }
                    if installed
                        && let Some(state) = &effort_state
                        && (state["thinkingLevels"].is_array() || pi_levels.is_some())
                    {
                        let effort = crate::acp_session::Effort::from_pi(
                            state,
                            pi_levels.as_ref().unwrap_or(&Value::Null),
                        );
                        let mut control = worker_host.model.lock();
                        control.observe_state(
                            response_model.as_ref().map(RpcResponseModel::selector),
                            effort.current.as_deref(),
                        );
                        control.levels = Some(
                            effort
                                .choices
                                .iter()
                                .map(|choice| choice.id.clone())
                                .collect(),
                        );
                        drop(control);
                        effort_state = None;
                        pi_levels = None;
                        emit(&reader_events, AgentEvent::AcpEffort(effort));
                    }
                    if record["type"] == "response" && record["command"] == HEALTH_COMMAND {
                        continue;
                    }
                    if !installed && record["type"] == "response" {
                        if record["command"] == "shob_plan" && record["id"] == "shob-plan-control" {
                            if record["success"] != true {
                                let error = record["error"]
                                    .as_str()
                                    .unwrap_or("Shob Plan control is unavailable.");
                                emit(
                                    &reader_events,
                                    AgentEvent::NativePlanError(error.chars().take(300).collect()),
                                );
                            }
                            continue;
                        }
                        if record["id"] == SESSION_STATS_ID
                            && record["command"] == "get_session_stats"
                        {
                            if record["success"] == true
                                && let Some(stats) = accounting.reconcile(&record["data"])
                            {
                                emit(&reader_events, AgentEvent::SessionStats(stats));
                            }
                            stats_pending = std::mem::take(&mut refresh_stats)
                                && request_session_stats(&reply_writer).is_ok();
                            continue;
                        }
                        if record["id"] == COMPACT_ID && record["command"] == "compact" {
                            if worker_compacting.swap(false, Ordering::AcqRel) {
                                if stats_pending {
                                    refresh_stats = true;
                                } else {
                                    stats_pending = request_session_stats(&reply_writer).is_ok();
                                }
                                worker_host.active.store(false, Ordering::Release);
                                let message = if record["success"] == true {
                                    "Context compacted. The Shob transcript is unchanged."
                                        .to_owned()
                                } else {
                                    let error = record["error"].as_str().unwrap_or("unknown error");
                                    format!(
                                        "Could not compact context: {}",
                                        error.chars().take(300).collect::<String>()
                                    )
                                };
                                emit(&reader_events, AgentEvent::Status(message));
                            }
                            continue;
                        }
                    }
                    if !installed && record["type"] == "shob_sharing" {
                        if let Some(active) = record["active"].as_bool() {
                            worker_host.sharing.store(active, Ordering::Release);
                        }
                        continue;
                    }
                    if record["type"] == "extension_ui_request" {
                        if record["method"] == "setStatus" && record["statusKey"] == "shob-provider"
                        {
                            crate::stream_timing::turn_provider_request(trace_id);
                            continue;
                        }
                        if matches!(
                            record["method"].as_str(),
                            Some("input" | "confirm" | "editor" | "select" | "form")
                        ) {
                            if let Err(error) =
                                worker_host.dispatch(record, &reply_writer, stdin.clone())
                            {
                                break Some(error);
                            }
                        } else if record["method"] == "cancel" {
                            if let Some(target) = record["targetId"].as_str() {
                                worker_host.cancel_dialog(target);
                            }
                        } else if record["method"] == "notify"
                            && let Some(message) = record["message"].as_str()
                        {
                            emit(&reader_events, AgentEvent::Status(message.to_owned()));
                        } else if let Some(update) = crate::runtime_ui::Update::decode(&record) {
                            emit(&reader_events, AgentEvent::Extension(update));
                        }
                    } else {
                        if let Some(report) = previews.observe(&record) {
                            emit(&reader_events, report);
                        }
                        if record["parentToolCallId"].is_string() {
                            continue;
                        }
                        let project_start = std::time::Instant::now();
                        if stats_supported
                            && record["type"] == "compaction_end"
                            && record["reason"] != "manual"
                            && record["result"].is_object()
                        {
                            if stats_pending {
                                refresh_stats = true;
                            } else {
                                stats_pending = request_session_stats(&reply_writer).is_ok();
                            }
                            turns_since_stats = 0;
                        }
                        let was_retrying = run.retrying;
                        let cancelled = worker_host.cancelling.load(Ordering::Acquire) != 0;
                        let decoded = if !installed {
                            match completion.observe(
                                &record,
                                worker_host.prompt_id.load(Ordering::Acquire),
                                &mut run,
                                cancelled,
                            ) {
                                Ok(Some(events)) => events,
                                Ok(None) => workers
                                    .decode(&record, session_file.as_deref())
                                    .unwrap_or_else(|| {
                                        run.decode(&record, response_model.as_ref())
                                    }),
                                Err(error) => break Some(error.into()),
                            }
                        } else if record["type"] == "agent_settled" && cancelled {
                            run.settle(true)
                        } else {
                            run.decode(&record, response_model.as_ref())
                        };
                        if run.retrying != was_retrying {
                            worker_host.retrying.store(run.retrying, Ordering::Release);
                        }
                        crate::stream_timing::record_since("bridge.rpc.project", project_start);
                        for event in decoded {
                            if matches!(event, AgentEvent::Done) {
                                if worker_compacting.load(Ordering::Acquire) {
                                    continue;
                                }
                                if !installed {
                                    workers.clear();
                                }
                                if stats_supported {
                                    turns_since_stats = turns_since_stats.saturating_add(1);
                                    // Totals scan the full session; live deltas cover ordinary turns.
                                    if turns_since_stats >= 8 && !stats_pending {
                                        stats_pending =
                                            request_session_stats(&reply_writer).is_ok();
                                        turns_since_stats = 0;
                                    }
                                }
                                if !installed {
                                    let delivered = worker_follow_up
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .finish_turn(&reply_writer);
                                    if let Some(delivered) = delivered {
                                        emit(&reader_events, AgentEvent::NativeFollowUp(delivered));
                                    }
                                }
                                worker_host.cancelling.store(0, Ordering::Release);
                                worker_host.active.store(false, Ordering::Release);
                            }
                            if !installed && let AgentEvent::Usage(usage) = &event {
                                accounting.observe(usage);
                            }
                            if matches!(&event, AgentEvent::ToolStart{name,..}|AgentEvent::ToolUpdate{name,..} if name==crate::agent_plan::TOOL || (worker_host.native_plan && name == "propose"))
                            {
                                continue;
                            }
                            if let AgentEvent::ToolEnd {
                                name,
                                output,
                                failed: false,
                                ..
                            } = &event
                                && name == crate::agent_plan::TOOL
                                && worker_host.planning.load(Ordering::Acquire)
                                && let Some(proposal) =
                                    crate::agent_plan::Proposal::from_tool_output(output)
                            {
                                emit(&reader_events, AgentEvent::Plan(proposal));
                                continue;
                            }
                            match &event {
                                AgentEvent::Text(_)
                                | AgentEvent::Thinking(_)
                                | AgentEvent::WorkerEvent { .. } => {
                                    if !emit_delta(&reader_events, trace_id, event) {
                                        break;
                                    }
                                    continue;
                                }
                                AgentEvent::ToolStart { name, .. } => {
                                    crate::stream_timing::turn_tool_started(trace_id, name)
                                }
                                AgentEvent::ToolEnd { id: Some(id), .. } => {
                                    crate::stream_timing::turn_tool_finished(trace_id, id)
                                }
                                _ => {}
                            }
                            if !emit(&reader_events, event) {
                                break;
                            }
                        }
                    }
                };
                reply_writer.close();
                worker_discovery.queries.lock().clear();
                worker_discovery
                    .models
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                drop(stdin_tx);
                let _ = reader_stop.try_send(Lifecycle::Stop);
                worker_host.cancel();
                failure
            });
            let startup_deadline = Instant::now() + STARTUP_TIMEOUT;
            let mut ready = false;
            let mut cancel_deadline = None;
            let mut next_health = startup_deadline;
            let mut health = HealthProbe::default();
            let failure = loop {
                let now = Instant::now();
                let cancelling = worker_host.cancelling.load(Ordering::Acquire);
                if cancelling == 0 {
                    cancel_deadline = None;
                } else if cancel_deadline.is_none_or(|(id, _)| id != cancelling) {
                    cancel_deadline = Some((cancelling, now + CANCEL_TIMEOUT));
                }
                if let Some((_, deadline)) = cancel_deadline
                    && now >= deadline
                {
                    break Some("The agent did not respond to Stop and was terminated. Check the results of any running tools before continuing.".into());
                }
                if !ready && now >= startup_deadline {
                    break Some("The agent did not complete the startup handshake.".into());
                }
                if ready && now >= next_health {
                    if worker_writer.is_closed() {
                        break None;
                    }
                    let active =
                        !installed && cancelling == 0 && worker_host.active.load(Ordering::Acquire);
                    match health.tick(active, health_reply.load(Ordering::Acquire)) {
                        Some(HealthAction::Probe(id)) => {
                            if worker_writer.send_json(json!({
                                "type": HEALTH_COMMAND, "id": format!("{HEALTH_ID}{id}")
                            })).is_err() {
                                health.state = ProbeState::Idle;
                            }
                        }
                        Some(HealthAction::Warn)
                            if worker_events.try_send(AgentEvent::Status(
                                "The agent has not answered a health check. It may still be working; use Stop to interrupt it.".into(),
                            )) =>
                        {
                            super::signal_wake();
                        }
                        _ => {}
                    }
                    next_health = now + HEALTH_INTERVAL;
                }
                let mut deadline = if ready { next_health } else { startup_deadline };
                if let Some((_, cancel_at)) = cancel_deadline {
                    deadline = deadline.min(cancel_at);
                }
                match stopped.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(Lifecycle::Ready) => {
                        ready = true;
                        next_health = Instant::now() + HEALTH_INTERVAL;
                    }
                    Ok(Lifecycle::Cancel | Lifecycle::Activate)
                    | Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Ok(Lifecycle::WriteFailed(error)) => break Some(error),
                    Ok(Lifecycle::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break None,
                }
            };
            let interrupted = worker_host.active.swap(false, Ordering::AcqRel);
            worker_host.cancel();
            worker_writer.request_eof();
            let status = child.terminate(ready && worker_events.is_closed());
            worker_writer.shutdown();
            let reader_failure = reader.join().ok().flatten();
            let _ = stderr_thread.join();
            let error = failure.or(reader_failure).unwrap_or_else(|| {
                let message = if interrupted {
                    "The agent process exited before the turn settled. Check the results of any running tools before continuing."
                } else {
                    "The agent process exited."
                };
                status.map_or_else(|| message.to_owned(), |status| format!("{message} ({status})"))
            });
            emit(&worker_events, AgentEvent::Error(error));
            emit(&worker_events, AgentEvent::Closed);
        };
        if let Err(error) = thread::Builder::new()
            .name("shob-rpc-lifecycle".into())
            .spawn(worker)
        {
            events.close();
            writer.close();
            return Err(format!(
                "Could not start Shob RPC lifecycle worker: {error}"
            ));
        }
        Ok(Self {
            writer,
            host,
            events,
            requests,
            stop,
            closed: false,
            parked,
            next_id: 0,
            trace_id,
            cleanup,
            compacting,
            follow_up,
            cwd: cwd.to_path_buf(),
            binary: binary.map(Path::to_path_buf),
            session_id,
            model: model_id,
            discovery,
            browser,
        })
    }

    pub(crate) fn restart_after_auth(&mut self) -> Result<(), String> {
        let session = self
            .session_id()
            .ok_or("The agent session is still starting; try again shortly")?;
        let model = self
            .model
            .lock()
            .map_err(|_| "shob model lock was poisoned")?
            .clone()
            .ok_or("The agent model is still starting; try again shortly")?;
        let predecessor = Startup::After(Arc::clone(&self.cleanup));
        let replacement = Self::spawn_session_with(
            self.binary.as_deref(),
            &self.cwd,
            Some(&session),
            Some(&model),
            self.trace_id,
            predecessor,
            self.browser.clone(),
        )?;
        replacement.host.permission.store(
            self.host.permission.load(Ordering::Relaxed),
            Ordering::Relaxed,
        );
        *self = replacement;
        Ok(())
    }

    pub(crate) fn uses_native_plan(&self) -> bool {
        self.host.native_plan
    }

    pub(crate) fn set_native_plan(&self, enabled: bool) -> Option<Result<(), String>> {
        if !self.uses_native_plan() || self.closed || self.session_id().is_none() {
            return None;
        }
        Some(
            self.writer
                .send_json(json!({"type":"shob_plan","id":"shob-plan-control","enabled":enabled})),
        )
    }

    pub(crate) fn send_turn(
        &mut self,
        prompt: &str,
        resume: Option<&str>,
        context: Option<String>,
        suffix: Option<Arc<str>>,
        mode: TurnMode,
        plan_revision: Option<&str>,
        images: Arc<[Value]>,
    ) -> Result<(), String> {
        if self.closed {
            return Err("The agent process has exited".into());
        }
        let (text, history) = if resume.is_some() || prompt.starts_with('/') {
            (prompt.to_owned(), context)
        } else {
            (context.unwrap_or_else(|| prompt.to_owned()), None)
        };
        {
            let mut follow_up = self.follow_up.lock().unwrap_or_else(|e| e.into_inner());
            if follow_up.pending.is_some() {
                return Err("Wait for the pending Shob follow-up to settle.".into());
            }
            follow_up.plain_chat = mode == TurnMode::Chat && !prompt.starts_with('/');
            follow_up.streaming = false;
        }
        self.host.prepare(suffix, history, mode)?;
        if prompt.trim() == "/forget-approvals" && self.binary.is_none() {
            self.host.clear_model_approvals();
        }
        self.prepare_thinking();
        self.next_id = self.next_id.wrapping_add(1);
        self.host.prompt_id.store(self.next_id, Ordering::Release);
        let id = format!("shob-{}", self.next_id);
        let result =
            if self.uses_native_plan() && (mode == TurnMode::Plan || plan_revision.is_some()) {
                self.writer
                    .send_native_plan(id, text, images, plan_revision.map(str::to_owned))
            } else {
                self.writer.send_prompt_with_images(id, text, images)
            };
        if result.is_err() {
            self.host.active.store(false, Ordering::Release);
        } else if std::mem::take(&mut self.parked) {
            // Activation goes through the lifecycle owner, not the stdin writer:
            // normal commands remain behind the verified approval extension.
            let _ = self.stop.try_send(Lifecycle::Activate);
        }
        result
    }

    pub(crate) fn compact_context(&self, instructions: &str) -> Result<(), String> {
        if self.binary.is_some() {
            return Err("Context compaction is only available in native chat.".into());
        }
        if self.closed || self.session_id().is_none() {
            return Err("Open an active native chat before compacting context.".into());
        }
        if self.host.active.swap(true, Ordering::AcqRel) {
            return Err("Wait for Shob to finish the current operation.".into());
        }
        self.compacting.store(true, Ordering::Release);
        let mut request = json!({"type":"compact","id":COMPACT_ID});
        if !instructions.is_empty() {
            request["customInstructions"] = Value::String(instructions.to_owned());
        }
        let result = self.writer.send_json(request);
        if result.is_err() {
            self.compacting.store(false, Ordering::Release);
            self.host.active.store(false, Ordering::Release);
        }
        result
    }

    pub(crate) fn is_compacting(&self) -> bool {
        self.compacting.load(Ordering::Acquire)
    }

    pub(super) fn send_follow_up(&self, text: &str) -> bool {
        if self.binary.is_some()
            || !self.host.active.load(Ordering::Acquire)
            || self.is_compacting()
        {
            return false;
        }
        let mut state = self.follow_up.lock().unwrap_or_else(|e| e.into_inner());
        if !state.plain_chat || !state.streaming || state.pending.is_some() {
            return false;
        }
        if self
            .writer
            .send_json(json!({"type":"follow_up","id":FOLLOW_UP_ID,"message":text}))
            .is_err()
        {
            return false;
        }
        state.pending = Some(PendingFollowUp {
            wire_text: Some(text.to_owned()),
            ..Default::default()
        });
        true
    }

    pub(super) fn cancel_native_follow_up(&self) {
        if let Some(pending) = self
            .follow_up
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .as_mut()
        {
            pending.cancelled = true;
            pending.withdraw(&self.writer);
        }
    }

    pub(crate) fn steer(&self, text: &str) -> Result<(), String> {
        {
            let mut state = self.follow_up.lock().unwrap_or_else(|e| e.into_inner());
            if state.pending.is_some() {
                return Err(
                    "Wait for the pending Shob follow-up before steering this turn.".into(),
                );
            }
            state.plain_chat = false;
        }
        self.writer
            .send_json(json!({"type":"steer","message":text}))
    }

    pub(crate) fn cancel(&mut self) -> Result<(), String> {
        if self.closed {
            return Err("The agent process has exited".into());
        }
        if !self.host.active.load(Ordering::Acquire) {
            return Ok(());
        }
        self.host.cancel_turn();
        if let Some(pending) = self
            .follow_up
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .as_mut()
        {
            pending.cancelled = true;
        }
        self.next_id = self.next_id.wrapping_add(1).max(1);
        if self
            .host
            .cancelling
            .compare_exchange(0, self.next_id, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(());
        }
        if let Err(error) = self.writer.cancel_run(
            self.next_id,
            self.host.retrying.load(Ordering::Acquire),
            self.binary.is_some(),
        ) {
            self.host.cancelling.store(0, Ordering::Release);
            return Err(error);
        }
        if !self.host.active.load(Ordering::Acquire) {
            self.host.cancelling.store(0, Ordering::Release);
        } else {
            let _ = self.stop.try_send(Lifecycle::Cancel);
        }
        Ok(())
    }

    pub(super) fn poll_stream(&self) -> Vec<AgentEvent> {
        drain_stream(&self.events)
    }

    pub(crate) fn poll(&mut self) -> Vec<AgentEvent> {
        let (events, more) = self.events.drain();
        if events
            .iter()
            .any(|event| matches!(event, AgentEvent::Closed))
        {
            self.closed = true;
        }
        if more {
            super::signal_wake();
        }
        coalesce_events(events)
    }
}

impl Drop for RpcAgentBridge {
    fn drop(&mut self) {
        self.events.close();
        let _ = self.cancel();
        self.writer.close();
        self.host.cancel();
        let _ = self.stop.try_send(Lifecycle::Stop);
    }
}

struct WorkerProcess {
    child: Child,
    #[cfg(windows)]
    job: std::os::windows::io::OwnedHandle,
}

impl WorkerProcess {
    fn spawn(command: &mut Command) -> io::Result<Self> {
        #[cfg(windows)]
        let job = kill_on_close_job()?;
        let child = command.spawn()?;
        #[cfg(windows)]
        let child = {
            use std::os::windows::io::AsRawHandle as _;
            use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;

            let mut child = child;
            // The worker has not received startup or user commands yet.
            if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0
            {
                let error = io::Error::last_os_error();
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            child
        };
        Ok(Self {
            child,
            #[cfg(windows)]
            job,
        })
    }

    fn terminate(mut self, graceful: bool) -> Option<std::process::ExitStatus> {
        if graceful {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if let Ok(Some(status)) = self.child.try_wait() {
                    return Some(status);
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
        #[cfg(windows)]
        drop(self.job);
        #[cfg(unix)]
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
        let _ = self.child.kill();
        self.child.wait().ok()
    }
}

#[cfg(windows)]
fn kill_on_close_job() -> io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle as _, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    if unsafe {
        SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

fn request_session_stats(writer: &AgentWriter) -> Result<(), String> {
    writer.send_json(json!({"type":"get_session_stats","id":SESSION_STATS_ID}))
}

// Pi's full projection repeats the accumulated answer twice. Skip both
// snapshots without constructing a JSON tree or copying the delta again.
fn stream_delta(line: &str, workers: Option<&mut worker_rpc::WorkerStreams>) -> Option<AgentEvent> {
    #[derive(serde::Deserialize)]
    struct Frame {
        payload: Payload,
    }
    #[derive(serde::Deserialize)]
    struct Payload {
        id: String,
        event: Update,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Message {
        MessageUpdate,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Update {
        #[serde(rename = "type")]
        _kind: Message,
        assistant_message_event: Delta,
        parent_tool_call_id: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct Delta {
        r#type: Kind,
        delta: String,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Kind {
        TextDelta,
        ThinkingDelta,
    }
    let project = |update: Update| {
        if update.parent_tool_call_id.is_some() {
            return None;
        }
        let delta = update.assistant_message_event;
        Some(match delta.r#type {
            Kind::TextDelta => AgentEvent::Text(delta.delta),
            Kind::ThinkingDelta => AgentEvent::Thinking(delta.delta),
        })
    };
    if line.starts_with(r#"{"type":"message_update","#) {
        return project(serde_json::from_str(line).ok()?);
    }
    let workers = workers?;
    if !line.starts_with(r#"{"type":"subagent_event","#) {
        return None;
    }
    let Frame { payload } = serde_json::from_str(line).ok()?;
    workers.delta(payload.id, project(payload.event)?)
}

fn emit_delta(events: &EventQueue<AgentEvent>, trace: u64, event: AgentEvent) -> bool {
    use crate::stream_timing::DeltaKind;
    match &event {
        AgentEvent::Text(text) if !text.is_empty() => {
            crate::stream_timing::turn_delta_arrived(trace, DeltaKind::Answer);
        }
        AgentEvent::Thinking(text) if !text.is_empty() => {
            crate::stream_timing::turn_delta_arrived(trace, DeltaKind::Reasoning);
        }
        _ => {}
    }
    if events.send_blocking(event).is_err() {
        return false;
    }
    super::wake(Some(trace));
    true
}

fn drain_stream(events: &EventQueue<AgentEvent>) -> Vec<AgentEvent> {
    let (batch, more) = events.drain_while(|event| {
        matches!(
            event,
            AgentEvent::Text(_) | AgentEvent::Thinking(_) | AgentEvent::WorkerEvent { .. }
        )
    });
    if more {
        super::signal_wake();
    }
    coalesce_events(batch)
}

fn emit(events: &EventQueue<AgentEvent>, event: AgentEvent) -> bool {
    let sent = events.send_blocking(event).is_ok();
    if sent {
        super::signal_wake();
    }
    sent
}

pub(crate) struct RpcResponseModel {
    provider: String,
    id: String,
    name: Option<String>,
    context_limit: Option<u64>,
    has_pricing: bool,
}

impl RpcResponseModel {
    fn selector(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }

    pub(crate) fn from_pi_model(model: &Value) -> Option<Self> {
        Some(Self {
            provider: model["provider"].as_str()?.to_owned(),
            id: model["id"].as_str()?.to_owned(),
            name: model["name"].as_str().map(str::to_owned),
            context_limit: model["contextWindow"].as_u64().filter(|n| *n > 0),
            has_pricing: ["input", "output", "cacheRead", "cacheWrite"]
                .iter()
                .any(|key| model["cost"][key].as_f64().is_some_and(|n| n > 0.0)),
        })
    }
}

pub(crate) fn decode_usage_with_model(
    message: &Value,
    model: Option<&RpcResponseModel>,
) -> Option<crate::agent_protocol::AgentUsage> {
    let usage = message["usage"].as_object()?;
    let count = |key: &str| usage.get(key).and_then(Value::as_i64).filter(|n| *n >= 0);
    let identity = message["provider"].as_str().zip(message["model"].as_str());
    let model =
        model.filter(|active| identity == Some((active.provider.as_str(), active.id.as_str())));
    let response = identity.map(|(provider, id)| {
        Box::new(crate::agent_protocol::ResponseContext {
            provider: provider.to_owned(),
            model: id.to_owned(),
            model_name: model.and_then(|model| model.name.clone()),
            context_limit: model.and_then(|model| model.context_limit),
            created_at: message["timestamp"].as_u64().filter(|time| *time > 0),
        })
    });
    let reported_tokens = ["input", "output", "cacheRead", "cacheWrite"]
        .iter()
        .any(|key| count(key).is_some_and(|count| count > 0));
    Some(crate::agent_protocol::AgentUsage {
        input: count("input").unwrap_or_default(),
        output: count("output").unwrap_or_default(),
        cache_read: count("cacheRead").unwrap_or_default(),
        cache_write: count("cacheWrite").unwrap_or_default(),
        reasoning: count("reasoningTokens").or_else(|| count("reasoning")),
        response,
        cost: usage
            .get("cost")
            .and_then(|cost| cost["total"].as_f64())
            .filter(|cost| {
                cost.is_finite()
                    && (*cost > 0.0
                        || *cost == 0.0
                            && reported_tokens
                            && model.is_some_and(|model| model.has_pricing))
            }),
    })
}

#[cfg(test)]
pub(super) fn decode_event(record: &Value) -> Vec<AgentEvent> {
    RpcTurn::default().decode(record, None)
}

fn shell_result(record: &Value, event: &AgentEvent) -> Option<AgentEvent> {
    let AgentEvent::ToolEnd {
        id: Some(id),
        name,
        output,
        failed,
    } = event
    else {
        return None;
    };
    if !matches!(name.as_str(), "bash" | "powershell") {
        return None;
    }
    let data = &record["result"]["structuredContent"];
    // Pi 1.10 returns only a diagnostic suffix on timeout and abort.
    let last = if *failed {
        output.trim_end().lines().next_back().unwrap_or_default()
    } else {
        ""
    };
    let details = &record["result"]["details"];
    let duration_ms = record["durationMs"]
        .as_u64()
        .or_else(|| details["wallTimeMs"].as_u64())
        .or_else(|| details["durationMs"].as_u64());
    let outcome = super::ShellOutcome {
        duration_ms,
        exit_code: data["exit_code"]
            .as_i64()
            .or_else(|| details["exitCode"].as_i64()),
        cancelled: data["cancelled"] == true
            || details["cancelled"] == true
            || last == "Command aborted",
        timed_out: data["timed_out"] == true
            || details["timedOut"] == true
            || last.starts_with("Command timed out after "),
        truncated: data["truncated"] == true
            || record["result"]["details"]["truncation"]["truncated"] == true,
    };
    (outcome != super::ShellOutcome::default()).then(|| AgentEvent::ShellResult {
        tool_id: id.clone(),
        outcome,
    })
}

fn decode_event_with_model(record: &Value, model: Option<&RpcResponseModel>) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    match record["type"].as_str().unwrap_or("") {
        "shob_plan_state" => {
            if let Some(enabled) = record["enabled"].as_bool() {
                events.push(AgentEvent::NativePlanState { enabled });
            }
        }
        "shob_plan_review" => {
            if let Some(plan) = record["revision"]
                .as_str()
                .zip(record["markdown"].as_str())
                .and_then(|(id, markdown)| crate::agent_plan::Proposal::from_native(id, markdown))
            {
                events.push(AgentEvent::Plan(plan));
            }
        }
        "command_output" => {
            if let Some(text) = record["text"].as_str().filter(|text| !text.is_empty()) {
                let end = text.floor_char_boundary(64 * 1024);
                let mut output = text[..end].to_owned();
                if end < text.len() {
                    output.push_str("\n[Command output truncated at 64 KiB]");
                }
                events.push(AgentEvent::Status(output));
            }
        }
        "response" => {
            let command = record["command"].as_str().unwrap_or("command");
            if record["success"] == false {
                let error = record["error"].as_str().unwrap_or("unknown error");
                let message = format!("Agent {command}: {error}");
                if command == "prompt" {
                    events.push(AgentEvent::Error(message));
                    events.push(AgentEvent::Done);
                } else {
                    events.push(AgentEvent::Status(message));
                }
            } else if command == "prompt" && record["data"]["disposition"] == "handled" {
                events.push(AgentEvent::Done);
            }
        }
        "usage_update" => {
            if let Some(usage) = decode_usage_with_model(record, model) {
                events.push(AgentEvent::LiveUsage(usage));
            }
        }
        "message_update" => {
            if let Some(event) = decode_message_update(record) {
                events.push(event);
            }
        }
        "ttsr_triggered" => crate::runtime_ui::rules(record, &mut events),
        "advisor_catchup_start" | "advisor_catchup_end" => {
            let text = if record["type"] == "advisor_catchup_start" {
                "Waiting for advisor review"
            } else {
                ""
            };
            events.push(AgentEvent::Extension(crate::runtime_ui::Update::Widget(
                crate::runtime_ui::Placement::Status,
                "shob-advisor".into(),
                text.into(),
            )));
        }
        "message_end" => {
            let message = &record["message"];
            crate::runtime_ui::advisor(message, &mut events);
            if message["role"] == "assistant"
                && let Some(usage) = decode_usage_with_model(message, model)
            {
                events.push(AgentEvent::Usage(usage));
            }
        }
        "tool_execution_start" | "tool_execution_update" | "tool_execution_end" => {
            if let (Some(id), Some(name)) =
                (record["toolCallId"].as_str(), record["toolName"].as_str())
                && name == crate::agent_protocol::subagent_tool::NAME
            {
                let key = if record["type"] == "tool_execution_end" {
                    "result"
                } else {
                    "partialResult"
                };
                let workers = crate::subagent_chat::rpc_workers(id, &record[key]["details"]);
                if !workers.is_empty() {
                    events.push(AgentEvent::Subagents {
                        tool_id: id.into(),
                        workers,
                    });
                }
            }
            if let Some(event) = decode_tool_event(record) {
                let shell = shell_result(record, &event);
                events.extend(super::tool_diff(record, &event));
                let details = crate::tool_rich::supplements(record, &event);
                let file_matches = crate::tool_file_activity::supplement(record, &event);
                let lsp = crate::tool_lsp::supplement(record, &event);
                events.push(event);
                events.extend(details);
                events.extend(file_matches);
                events.extend(lsp);
                events.extend(shell);
            }
        }
        "extension_error" => {
            let error = record["error"]
                .as_str()
                .unwrap_or("Unknown extension error");
            events.push(AgentEvent::Error(format!("Agent extension: {error}")));
        }
        _ => {}
    }
    events
}

#[cfg(test)]
mod model_control_tests {
    use super::*;

    #[test]
    fn direct_stream_preserves_nested_and_structural_boundaries() {
        let queue = EventQueue::default();
        let full = r#"{"type":"message_update","message":{"content":"prefix hello"},"assistantMessageEvent":{"type":"text_delta","partial":{"text":"prefix hello"},"delta":"hello\n\u2728"}}"#;
        let thinking = r#"{"type":"message_update","assistantMessageEvent":{"delta":"why","type":"thinking_delta"}}"#;
        let nested = r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"child"},"parentToolCallId":"nested"}"#;
        assert!(stream_delta(nested, None).is_none());
        queue
            .send_blocking(stream_delta(thinking, None).unwrap())
            .unwrap();
        queue
            .send_blocking(stream_delta(full, None).unwrap())
            .unwrap();
        let child = r#"{"type":"subagent_event","payload":{"id":"A","event":{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"hi"}}}}"#;
        let mut workers = worker_rpc::WorkerStreams::default();
        assert!(stream_delta(child, None).is_none());
        queue
            .send_blocking(stream_delta(child, Some(&mut workers)).unwrap())
            .unwrap();
        let end = json!({"type":"subagent_event","payload":{"id":"A","event":{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"hi"}]}}}});
        for event in workers.decode(&end, None).unwrap() {
            queue.send_blocking(event).unwrap();
        }
        queue.send_blocking(AgentEvent::Done).unwrap();
        queue
            .send_blocking(stream_delta(full, None).unwrap())
            .unwrap();
        assert!(matches!(
            &drain_stream(&queue)[..],
            [AgentEvent::Thinking(a), AgentEvent::Text(b), AgentEvent::WorkerEvent { id, event: delta }, AgentEvent::WorkerEvent { event: done, .. }]
                if a == "why" && b == "hello\n\u{2728}" && id == "A"
                    && matches!(&**delta, AgentEvent::Text(text) if text == "hi")
                    && matches!(&**done, AgentEvent::Done)
        ));
        assert!(drain_stream(&queue).is_empty());
        assert!(matches!(
            &queue.drain().0[..],
            [AgentEvent::Done, AgentEvent::Text(_)]
        ));
    }

    #[test]
    fn follow_up_is_not_delivered_until_omp_starts_its_user_message() {
        let writer = AgentWriter::spawn(io::sink(), |_| {});
        let mut queue = LiveFollowUp {
            streaming: true,
            pending: Some(PendingFollowUp::default()),
            ..LiveFollowUp::default()
        };
        assert_eq!(
            queue.observe(
                &json!({
                    "type":"queue_update", "followUp":["expanded prompt"]
                }),
                &writer
            ),
            None
        );
        assert_eq!(
            queue.observe(
                &json!({
                    "type":"response", "id":FOLLOW_UP_ID, "success":true
                }),
                &writer
            ),
            None
        );
        assert_eq!(
            queue.observe(
                &json!({
                    "type":"message_start", "message":{"role":"user","content":"unrelated"}
                }),
                &writer
            ),
            None
        );
        assert_eq!(queue.observe(&json!({
            "type":"message_start", "message":{"role":"user","content":[{"type":"text","text":"expanded prompt"}]}
        }), &writer), Some(true));
        assert!(queue.pending.is_none());
        writer.shutdown();
    }

    #[test]
    fn late_native_follow_up_is_cleared_instead_of_leaking_into_the_next_turn() {
        let writer = AgentWriter::spawn(io::sink(), |_| {});
        let mut queue = LiveFollowUp {
            streaming: true,
            pending: Some(PendingFollowUp::default()),
            ..LiveFollowUp::default()
        };
        assert_eq!(
            queue.observe(&json!({"type":"queue_update","followUp":["late"]}), &writer),
            None
        );
        assert_eq!(
            queue.observe(
                &json!({
                    "type":"response","id":FOLLOW_UP_ID,"success":true
                }),
                &writer
            ),
            None
        );
        assert!(!queue.pending.as_ref().unwrap().clearing);
        assert_eq!(queue.finish_turn(&writer), None);
        assert!(queue.pending.as_ref().unwrap().clearing);
        assert_eq!(
            queue.observe(
                &json!({
                    "type":"response","id":FOLLOW_CLEAR_ID,"success":true
                }),
                &writer
            ),
            Some(false)
        );
        assert!(queue.pending.is_none());
        writer.shutdown();
    }

    #[test]
    fn cold_prompt_and_reset_use_only_the_confirmed_models_selectors() {
        let mut state = ModelControl {
            desired: Some("persistent".into()),
            ..ModelControl::default()
        };
        assert_eq!(state.extension_level(), None);
        state.observe_state(Some("provider/model".into()), Some("auto"));
        state.levels = Some(vec!["auto".into(), "low".into(), "persistent".into()].into());
        assert_eq!(state.extension_level(), Some("persistent"));
        assert_eq!(state.applied.as_deref(), Some("persistent"));
        assert_eq!(state.resolve_level(None), Some("auto"));
        state.desired = Some("max".into());
        assert_eq!(state.extension_level(), None);
        state.levels = Some(vec!["low".into()].into());
        assert_eq!(state.resolve_level(None), None);
    }

    #[test]
    fn confirms_only_the_expected_live_model_and_resets_reasoning_choices() {
        let mut state = ModelControl::default();
        state.observe_state(Some("provider/first".into()), Some("medium"));
        state.levels = Some(vec!["low".into(), "medium".into()].into());
        assert_eq!(state.resolve_level(Some("low")), Some("low"));
        assert_eq!(state.resolve_level(None), Some("medium"));
        assert_eq!(state.resolve_level(Some("max")), None);

        state.pending = Some(("provider/team/next".into(), std::time::Instant::now()));
        assert!(!state.finish_switch(None));
        assert_eq!(state.confirmed, None);
        assert_eq!(state.resolve_level(None), None);

        state.pending = Some(("provider/team/next".into(), std::time::Instant::now()));
        assert!(state.finish_switch(Some("provider/team/next".into())));
        assert_eq!(state.confirmed.as_deref(), Some("provider/team/next"));
        assert_eq!(state.resolve_level(Some("low")), None);
        assert!(state.switched);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn pi_session_stats_only_fill_usage_missing_from_the_stream() {
        let snapshot = |input, output, cache_read, cache_write, cost, context_tokens| {
            json!({
                "tokens": {
                    "input": input, "output": output,
                    "cacheRead": cache_read, "cacheWrite": cache_write,
                },
                "cost": cost,
                "contextUsage": { "contextWindow": 200_000, "tokens": context_tokens },
            })
        };
        let mut accounting = SessionAccounting::default();
        let initial = accounting
            .reconcile(&snapshot(80, 8, 60, 6, 0.1, Some(120)))
            .unwrap();
        assert!(initial.baseline);
        assert_eq!(initial.usage.input, 80);
        assert_eq!(initial.context.unwrap().tokens, Some(120));

        accounting.observe(&AgentUsage {
            input: 100,
            output: 10,
            cache_read: 42,
            cache_write: 8,
            cost: Some(0.25),
            ..AgentUsage::default()
        });
        let settled = accounting
            .reconcile(&snapshot(180, 18, 102, 14, 0.35, Some(300)))
            .unwrap();
        assert!(!settled.baseline);
        assert_eq!(
            settled.usage,
            AgentUsage::default(),
            "the live usage was already counted"
        );

        let after_compact = snapshot(200, 21, 108, 15, 0.5, None);
        let compacted = accounting.reconcile(&after_compact).unwrap();
        let usage = compacted.usage;
        assert_eq!(
            (
                usage.input,
                usage.output,
                usage.cache_read,
                usage.cache_write
            ),
            (20, 3, 6, 1)
        );
        assert!((usage.cost.unwrap() - 0.15).abs() < 1e-12);
        let context = compacted.context.unwrap();
        assert_eq!(context.limit, 200_000);
        assert_eq!(context.tokens, None);

        assert_eq!(
            accounting.reconcile(&after_compact).unwrap().usage,
            AgentUsage::default()
        );
        let stale = snapshot(190, 20, 100, 7, 0.45, None);
        assert_eq!(
            accounting.reconcile(&stale).unwrap().usage,
            AgentUsage::default()
        );
        assert_eq!(
            accounting.reconcile(&after_compact).unwrap().usage,
            AgentUsage::default()
        );
        assert!(
            accounting
                .reconcile(&json!({"tokens":{"input":-1}}))
                .is_none()
        );
    }

    #[test]
    fn usage_finalized_rpc_message_includes_failed_request_tokens() {
        let mut run = RpcTurn::default();
        let live = run.decode(
            &json!({"type":"usage_update", "usage":{"input":10, "output":2, "reasoningTokens":1}}),
            None,
        );
        assert!(matches!(&live[..], [AgentEvent::LiveUsage(usage)]
            if usage.output == 2 && usage.reasoning == Some(1)));
        let events = run.decode(
            &json!({
                "type": "message_end",
                "message": {
                    "role": "assistant", "stopReason": "error", "errorMessage": "interrupted",
                    "usage": {
                        "input": 10, "output": 3, "cacheRead": 20, "cacheWrite": 5,
                        "cost": {"total": 0.001}
                    }
                }
            }),
            None,
        );
        assert!(matches!(&events[..], [
            AgentEvent::Usage(usage)
        ] if usage.input == 10 && usage.output == 3 && usage.cache_read == 20
            && usage.cache_write == 5 && usage.cost == Some(0.001)));
        assert!(
            matches!(&run.decode(&json!({"type":"agent_settled"}), None)[..], [AgentEvent::Error(error), AgentEvent::Done] if error == "interrupted")
        );
        let events = decode_event(&json!({
            "type": "message_end",
            "message": {"role": "assistant", "usage": {"input": 2, "cost": {"total": 0.0}}}
        }));
        assert!(matches!(&events[..], [AgentEvent::Usage(usage)] if usage.cost.is_none()));

        let model=RpcResponseModel::from_pi_model(&json!({"provider":"test","id":"free","name":"Free","cost":{"input":1.0},"contextWindow":200_000})).unwrap();
        let mut message = json!({
            "provider": "test", "model": "free", "timestamp": 123,
            "usage": {"input": 2, "output": 4, "reasoning": 1, "cost": {"total": 0.0}}
        });
        let usage = decode_usage_with_model(&message, Some(&model)).unwrap();
        assert_eq!(usage.reasoning, Some(1));
        assert_eq!(usage.cost, Some(0.0));
        let response = usage.response.unwrap();
        assert_eq!(response.context_limit, Some(200_000));
        assert_eq!(response.created_at, Some(123));
        message["model"] = json!("other");
        let usage = decode_usage_with_model(&message, Some(&model)).unwrap();
        assert_eq!(usage.cost, None);
        assert_eq!(usage.response.unwrap().context_limit, None);
    }
    #[test]
    fn pi_final_text_reconciles_fast_and_normal_deltas_without_duplicates() {
        let mut run = RpcTurn::default();
        let end = json!({"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"café"}]}});
        run.observe_delta(&AgentEvent::Text("ca".into()));
        assert!(matches!(&run.decode(&end, None)[..], [AgentEvent::Text(s)] if s == "fé"));
        run.decode(&json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"cafe"}}),None);
        assert!(
            matches!(&run.decode(&end, None)[..], [AgentEvent::CorrectText { previous_bytes:4, text }] if text == "café")
        );
        run.observe_delta(&AgentEvent::Text("café".into()));
        assert!(run.decode(&end, None).is_empty());
    }

    #[test]
    fn pi_recovery_and_cancellation_are_finalized_only_at_settlement() {
        let mut run = RpcTurn::default();
        let mut feed = |event: Value| run.decode(&event, None);
        let failure = json!({"type":"message_end","message":{"role":"assistant","stopReason":"error","errorMessage":"busy"}});
        let settled = json!({"type":"agent_settled","aborted":false});
        assert!(feed(failure.clone()).is_empty());
        assert!(matches!(
            &feed(json!({"type":"auto_retry_start","attempt":1,"maxAttempts":3,"delayMs":2000}))[..],
            [AgentEvent::Status(_)]
        ));
        feed(json!({"type":"auto_retry_end","success":true}));
        assert!(matches!(
            &feed(json!({"type":"retry_fallback_succeeded","model":"provider/model"}))[..],
            [AgentEvent::Status(text)] if text.contains("provider/model")
        ));
        assert!(matches!(&feed(settled.clone())[..], [AgentEvent::Done]));
        feed(failure.clone());
        feed(json!({"type":"compaction_end","reason":"overflow","willRetry":true,"result":{}}));
        feed(json!({"type":"message_end","message":{"role":"assistant","stopReason":"stop"}}));
        assert!(matches!(&feed(settled.clone())[..], [AgentEvent::Done]));
        feed(failure);
        feed(json!({"type":"auto_retry_end","success":false,"finalError":"exhausted"}));
        assert!(
            matches!(&feed(settled.clone())[..], [AgentEvent::Error(e), AgentEvent::Done] if e == "exhausted")
        );
        feed(json!({"type":"message_end","message":{"role":"assistant","stopReason":"length"}}));
        feed(json!({"type":"auto_retry_end","success":true}));
        assert!(matches!(
            &feed(settled)[..],
            [AgentEvent::Error(_), AgentEvent::Done]
        ));
        assert!(matches!(
            &feed(json!({"type":"agent_settled","aborted":true}))[..],
            [AgentEvent::Cancelled, AgentEvent::Done]
        ));
        feed(json!({"type":"auto_retry_end","success":false,"finalError":"Retry cancelled"}));
        assert!(matches!(
            &run.settle(true)[..],
            [AgentEvent::Cancelled, AgentEvent::Done]
        ));
    }

    #[test]
    fn rpc_tool_results_keep_call_details_and_error_output() {
        let output = "Invalid arguments for read. Correct the path and call the tool again.";
        let events = decode_event(&json!({
            "type": "tool_execution_end",
            "toolCallId": "call-1",
            "toolName": "read",
            "isError": true,
            "result": {"content": [{"type": "text", "text": output}]}
        }));
        assert!(matches!(&events[..], [
            AgentEvent::ToolEnd { id: Some(id), name, output: text, failed: true }
        ] if id == "call-1" && name == "read" && text == output));

        let shell = json!({"type":"tool_execution_end","toolCallId":"shell","toolName":"bash","durationMs":255,"isError":true,"result":{"content":[{"type":"text","text":"one\ntwo"}],"structuredContent":{"exit_code":7,"truncated":true}}});
        assert!(
            matches!(&decode_event(&shell)[..], [AgentEvent::ToolEnd { failed:true, .. }, AgentEvent::ShellResult { outcome, .. }] if outcome.exit_code == Some(7) && outcome.truncated && outcome.duration_ms == Some(255))
        );
        for (suffix, cancelled) in [
            ("Command aborted", true),
            ("Command timed out after 1 seconds", false),
        ] {
            let result = json!({"type":"tool_execution_end","toolName":"bash","toolCallId":"shell","isError":true,"result":{"content":[{"type":"text","text":format!("begin\n\n\n{suffix}")}]}});
            assert!(
                matches!(&decode_event(&result)[..], [_, AgentEvent::ShellResult { outcome, .. }] if outcome.cancelled == cancelled && outcome.timed_out != cancelled)
            );
        }
        let record = json!({"type":"tool_execution_end","toolCallId":"script","toolName":"codemode","durationMs":9,"result":{"content":[{"type":"text","text":"contents"}],"details":{"calls":[{"name":"read","status":"ok","durationMs":5}]}}});
        let mut previews = crate::acp_session::NestedPreviews::default();
        assert!(
            matches!(previews.observe(&record),Some(AgentEvent::Codemode{tool_id,report}) if tool_id=="script" && report.calls[0].name=="read" && report.elapsed_ms==Some(9))
        );
        assert!(
            matches!(&decode_event(&record)[..],[AgentEvent::ToolEnd{output,..}] if output=="contents")
        );
    }
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    #[test]
    fn a_slow_rpc_reader_does_not_block_prompt_abort_or_drop() {
        let dir = std::env::temp_dir().join(crate::paths::uid("shob-slow-rpc"));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("slow-shob.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\necho $$ > pid\nsleep 30 &\necho $! > descendant\nwait\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut bridge = RpcAgentBridge::spawn_session_with(
            Some(&script),
            &dir,
            None,
            None,
            1,
            Startup::Normal,
            Turn::default(),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while std::fs::read_to_string(dir.join("descendant"))
            .ok()
            .and_then(|pid| pid.trim().parse::<i32>().ok())
            .is_none()
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(5));
        }
        let pid: i32 = std::fs::read_to_string(dir.join("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let descendant: i32 = std::fs::read_to_string(dir.join("descendant"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let prompt = "x".repeat(4 * 1024 * 1024);
        let start = Instant::now();
        bridge
            .send_turn(
                &prompt,
                None,
                None,
                None,
                TurnMode::Chat,
                None,
                Arc::default(),
            )
            .unwrap();
        let prompt_time = start.elapsed();
        let start = Instant::now();
        bridge.cancel().unwrap();
        let abort_time = start.elapsed();
        assert!(
            prompt_time < Duration::from_millis(100),
            "prompt enqueue took {prompt_time:?}"
        );
        assert!(
            abort_time < Duration::from_millis(50),
            "abort enqueue took {abort_time:?}"
        );
        let start = Instant::now();
        drop(bridge);
        assert!(
            start.elapsed() < Duration::from_millis(50),
            "RPC drop blocked"
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "lifecycle worker must reap its child"
        );
        let descendant_dead = || {
            #[cfg(target_os = "linux")]
            {
                std::fs::read_to_string(format!("/proc/{descendant}/stat"))
                    .map(|stat| {
                        stat.rsplit_once(')')
                            .is_some_and(|(_, fields)| fields.trim_start().starts_with('Z'))
                    })
                    .unwrap_or(true)
            }
            #[cfg(not(target_os = "linux"))]
            {
                (unsafe { libc::kill(descendant, 0) }) == -1
            }
        };
        while !descendant_dead() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            descendant_dead(),
            "RPC descendants must be terminated with their process group"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn health_probe_bounds_outstanding_work_and_ignores_old_replies() {
        let mut health = HealthProbe::default();
        assert_eq!(health.tick(false, 0), None);
        assert_eq!(health.tick(true, 0), Some(HealthAction::Probe(1)));
        assert_eq!(health.tick(false, 0), None);
        assert_eq!(health.tick(true, 0), Some(HealthAction::Warn));
        assert_eq!(health.tick(true, 0), None);
        assert_eq!(health.tick(true, 1), Some(HealthAction::Probe(2)));
        assert_eq!(health.tick(true, 1), Some(HealthAction::Warn));
        assert_eq!(health.tick(false, 2), None);
        assert_eq!(health.tick(true, 2), Some(HealthAction::Probe(3)));
    }

    fn wait_for_worker_cleanup(bridge: &RpcAgentBridge) {
        let (done, _) = bridge
            .cleanup
            .ready
            .wait_timeout_while(
                bridge.cleanup.done.lock().unwrap(),
                Duration::from_secs(3),
                |done| !*done,
            )
            .unwrap();
        assert!(*done, "RPC worker did not exit");
    }

    #[cfg(unix)]
    #[test]
    fn worker_eof_preserves_partial_output_without_reporting_completion() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("pi");
        std::fs::write(&script, r#"#!/bin/sh
IFS= read -r hook || exit 1
printf '%s\n' '{"type":"response","id":"shob-hook","success":true,"data":{"commands":[{"name":"shob-native-v1","source":"extension"}]}}'
while IFS= read -r line; do
    case "$line" in
        *'"type":"prompt"'*)
            printf '%s\n' '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"partial reply"}}'
            printf '%s\n' 'secret diagnostic' >&2
            exit 17 ;;
    esac
done
"#).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut bridge = RpcAgentBridge::spawn_session_with(
            Some(&script),
            dir.path(),
            None,
            None,
            2,
            Startup::Normal,
            Turn::default(),
        )
        .unwrap();
        bridge
            .send_turn(
                "one prompt",
                None,
                None,
                None,
                TurnMode::Chat,
                None,
                Arc::default(),
            )
            .unwrap();
        wait_for_worker_cleanup(&bridge);
        assert!(matches!(
            &bridge.poll()[..],
            [AgentEvent::Text(text), AgentEvent::Error(error), AgentEvent::Closed]
                if text == "partial reply" && error.contains("before the turn settled")
                    && !error.contains("secret diagnostic")
        ));
    }

    #[test]
    fn asynchronous_start_failure_closes_without_reporting_completion() {
        let mut bridge = RpcAgentBridge::spawn_session_with(
            Some(Path::new("/definitely-missing-shob-binary")),
            &std::env::temp_dir(),
            None,
            None,
            2,
            Startup::Normal,
            Turn::default(),
        )
        .unwrap();
        wait_for_worker_cleanup(&bridge);
        assert!(matches!(
            &bridge.poll()[..],
            [AgentEvent::Error(_), AgentEvent::Closed]
        ));
    }
}

#[cfg(test)]
mod discovery_tests {
    use super::*;

    #[test]
    fn panel_responses_are_call_scoped_and_never_enter_the_transcript() {
        let discovery = LiveDiscovery::default();
        let request = |id: &str| {
            let (reply, receiver) = smol::channel::bounded(1);
            discovery.queries.lock().push(PendingQuery {
                id: id.into(),
                command: "get_jobs".into(),
                reply,
            });
            receiver
        };
        let first = request("shob-panel-1");
        let second = request("shob-panel-2");
        let mut response = json!({"type":"response","id":"shob-panel-2","success":true,
            "command":"get_jobs","data":{"running":3}});
        assert!(discovery.query_response(&mut response));
        assert_eq!(second.try_recv().unwrap().unwrap()["running"], 3);
        assert!(first.is_empty());
        assert!(discovery.query_response(&mut response));
        response["id"] = json!("shob-panel-1");
        response["command"] = json!("stop_job");
        assert!(discovery.query_response(&mut response));
        assert!(first.try_recv().unwrap().is_err());
        response["id"] = json!("shob-session");
        assert!(!discovery.query_response(&mut response));
    }

    #[test]
    fn availability_ignores_mismatched_and_unsolicited_replies() {
        let discovery = LiveDiscovery::default();
        let (reply, receiver) = smol::channel::bounded(1);
        let id = "shob-available-models-1";
        *discovery.models.lock().unwrap() = Some(PendingModels {
            id: id.into(),
            reply,
        });
        let mut response = json!({
            "type":"response",
            "id":"shob-available-models-0",
            "command":"get_available_models",
            "success":true,
            "data":{"models":[{"provider":"example","id":"model","reasoning":true,
                "thinking":{"efforts":["medium","xhigh"],"requiresEffort":true}}]}
        });
        assert!(discovery.model_response(&response));
        assert_eq!(
            receiver.try_recv().err(),
            Some(smol::channel::TryRecvError::Empty)
        );
        response["id"] = json!(id);
        response["command"] = json!("get_state");
        assert!(!discovery.model_response(&response));
        assert_eq!(
            receiver.try_recv().err(),
            Some(smol::channel::TryRecvError::Empty)
        );
        response["command"] = json!("get_available_models");
        assert!(discovery.model_response(&response));
        let catalog = receiver.try_recv().unwrap().unwrap();
        assert_eq!(catalog.models[0].id, "model");
        assert_eq!(
            &*discovery.levels.read()["example/model"],
            ["auto", "medium", "xhigh"]
        );
        assert!(discovery.models.lock().unwrap().is_none());
    }
}
