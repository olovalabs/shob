//! Long-lived native Pi process. No model work is sent before the permission handshake.
use super::{PermissionMode, TurnMode};
use crate::agent_interaction::Request;
use crate::browser_automation::Turn;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[path = "agent_bridge/pi_host.rs"]
mod pi_host;
use pi_host::Host;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::thread;

use crate::agent_protocol::EventQueue;

use serde_json::{Value, json};

use super::{
    AgentEvent, PiContextUsage, PiSessionStats, coalesce_events, decode_message_update,
    decode_tool_event,
};
use crate::agent_protocol::AgentUsage;

const SESSION_STATS_ID: &str = "shob-stats";
const FOLLOW_UP_ID: &str = "shob-follow-up";
const FOLLOW_CLEAR_ID: &str = "shob-follow-clear";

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
        match record["type"].as_str() {
            Some("agent_start") => self.streaming = true,
            Some("agent_end") if record["willRetry"] != true => self.streaming = false,
            _ => {}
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
                if record["success"] != true || record["data"]["disposition"] != "queued" {
                    self.pending = None;
                    return Some(false);
                }
                pending.acknowledged = true;
            }
            Some("response") if record["id"] == FOLLOW_CLEAR_ID && record["success"] == true => {
                self.pending = None;
                return Some(false);
            }
            _ => {}
        }
        if pending.acknowledged && (!self.streaming || pending.cancelled) && !pending.clearing {
            pending.clearing = writer
                .send_json(json!({"type":"clear_queue","id":FOLLOW_CLEAR_ID}))
                .is_ok();
        }
        None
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

    fn reconcile(&mut self, data: &Value) -> Option<PiSessionStats> {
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
            .map(|limit| PiContextUsage {
                limit,
                tokens: data["contextUsage"]["tokens"].as_u64(),
            });
        let baseline = self.accounted.is_none();
        let mut accounted = self.accounted.take().unwrap_or_default();
        let observed = std::mem::take(&mut self.observed);
        // Pi's snapshot includes finalized messages already shown by the live stream.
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
        Some(PiSessionStats {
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
    skills: OnceLock<Arc<crate::skills::Catalog>>,
    next_id: AtomicU64,
    models: Mutex<Option<PendingModels>>,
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
        let catalog = if record["success"] == true {
            record["data"]["models"]
                .as_array()
                .and_then(|models| crate::agent_auth::Catalog::from_pi_availability(models))
        } else {
            None
        };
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
    next_id: u64,
    trace_id: u64,
    cwd: PathBuf,
    binary: Option<PathBuf>,
    session_id: Arc<Mutex<Option<String>>>,
    model: Arc<Mutex<Option<String>>>,
    model_control: Arc<Mutex<ModelControl>>,
    discovery: Arc<LiveDiscovery>,
    browser: Turn,
}

#[derive(Default)]
struct ModelControl {
    confirmed: Option<String>,
    pending: Option<(String, std::time::Instant)>,
    switched: bool,
    levels: Option<Arc<[String]>>,
    inherited: Option<String>,
    applied: Option<String>,
}

impl ModelControl {
    fn observe_state(&mut self, selector: Option<String>, level: Option<&str>) {
        self.confirmed = selector;
        self.inherited = level.map(str::to_owned);
        self.applied = self.inherited.clone();
        self.levels = None;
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

    fn resolve_level(&self, desired: Option<&str>) -> Option<&str> {
        let levels = self.levels.as_ref()?;
        match desired {
            Some(level) => levels
                .iter()
                .find(|supported| *supported == level)
                .map(String::as_str),
            None => self.inherited.as_deref(),
        }
    }
}

enum Lifecycle {
    Ready,
    Stop,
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
        Self::spawn_session_with(binary, cwd, session, model, trace_id, None, browser)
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
            Some(Arc::clone(&self.cleanup)),
            browser,
        )
    }

    pub(crate) fn set_permission_mode(&self, mode: PermissionMode) {
        self.host.permission.store(mode.value(), Ordering::Relaxed);
    }
    pub(crate) fn set_thinking_level(&self, level: &str) -> Result<(), String> {
        self.host.level(level)
    }

    pub(super) fn request_model_switch(&self, provider: &str, id: &str) {
        if self.binary.is_some() || !self.can_release_idle() {
            return;
        }
        let selector = format!("{provider}/{id}");
        let mut state = self.model_control.lock().unwrap_or_else(|e| e.into_inner());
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
        let state = self.model_control.lock().unwrap_or_else(|e| e.into_inner());
        state.pending.is_none()
            && ((!state.switched && already_bound) || state.confirmed.as_deref() == Some(selector))
    }

    pub(super) fn model_switch_in_progress(&self) -> bool {
        self.model_control
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .as_ref()
            .is_some_and(|(_, started)| started.elapsed() < std::time::Duration::from_secs(5))
    }

    pub(super) fn native_thinking_levels(&self, selector: &str) -> Option<Arc<[String]>> {
        let state = self.model_control.lock().unwrap_or_else(|e| e.into_inner());
        if state.pending.is_some() || state.confirmed.as_deref() != Some(selector) {
            return None;
        }
        state.levels.clone()
    }

    fn prepare_thinking(&self) {
        self.host.thinking_rpc(false);
        if self.binary.is_some() {
            return;
        }
        let desired = self.host.thinking_level();
        let mut state = self.model_control.lock().unwrap_or_else(|e| e.into_inner());
        let Some(level) = state.resolve_level(desired.as_deref()) else {
            return;
        };
        self.host.thinking_rpc(true);
        if state.applied.as_deref() != Some(level) {
            let level = level.to_owned();
            if self
                .writer
                .send_json(json!({
                    "type":"set_thinking_level","id":"shob-thinking","level":level
                }))
                .is_err()
            {
                self.host.thinking_rpc(false);
                return;
            }
            state.applied = Some(level);
        }
    }

    pub(crate) fn poll_requests(&self) -> Vec<Request> {
        std::iter::from_fn(|| self.requests.try_recv().ok())
            .filter(Request::alive)
            .collect()
    }

    pub(crate) fn session_id(&self) -> Option<String> {
        self.session_id.lock().ok().and_then(|id| id.clone())
    }

    pub(crate) fn can_release_idle(&self) -> bool {
        !self.closed
            && !self.host.active.load(Ordering::Acquire)
            && self.requests.is_empty()
            && self
                .follow_up
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending
                .is_none()
            && self
                .model_control
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending
                .is_none()
            && self.session_id().is_some()
    }

    fn can_discover(&self, cwd: &Path) -> bool {
        self.binary.is_none()
            && !self.closed
            && !self.writer.is_closed()
            && cwd.is_absolute()
            && self.cwd == cwd
            && self.discovery.skills.get().is_some()
    }

    pub(crate) fn live_skills(&self, cwd: &Path) -> Option<Arc<crate::skills::Catalog>> {
        self.can_discover(cwd)
            .then(|| self.discovery.skills.get().cloned())
            .flatten()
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
        after_cleanup: Option<Arc<Cleanup>>,
        browser: Turn,
    ) -> Result<Self, String> {
        let events = Arc::new(EventQueue::default());
        let (request_tx, requests) = smol::channel::bounded(16);
        let host = Arc::new(Host::new(cwd, trace_id, &browser, request_tx));
        let worker_host = host.clone();
        let error_events = Arc::clone(&events);
        let (stdin_tx, stdin_rx) = mpsc::sync_channel(1);
        let writer = AgentWriter::spawn(
            DeferredStdin {
                receiver: stdin_rx,
                sink: None,
            },
            move |error| {
                emit(&error_events, AgentEvent::Error(error));
            },
        );
        writer.send_json(json!({"type":"get_state","id":"shob-session"}))?;
        let session_id = Arc::new(Mutex::new(None));
        let model_id = Arc::new(Mutex::new(model.map(str::to_owned)));
        let model_control = Arc::new(Mutex::new(ModelControl::default()));
        let worker_control = Arc::clone(&model_control);
        let (stop, stopped) = mpsc::sync_channel(2);
        let cleanup = Arc::new(Cleanup::default());
        let cleaned = Arc::clone(&cleanup);
        let installed = binary.is_some();
        if installed {
            writer.send_json(json!({"type":"get_available_thinking_levels","id":"shob-levels"}))?;
        } else {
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
        let worker = move || {
            let _cleaned = CleanupSignal(cleaned);
            if let Some(predecessor) = after_cleanup {
                let mut done = predecessor.done.lock().unwrap_or_else(|e| e.into_inner());
                while !*done {
                    done = predecessor
                        .ready
                        .wait(done)
                        .unwrap_or_else(|e| e.into_inner());
                }
            }
            if stopped.try_recv().is_ok() {
                worker_writer.close();
                drop(stdin_tx);
                worker_writer.shutdown();
                return;
            }
            let start = std::time::Instant::now();
            let spawned = (|| -> io::Result<_> {
                let mut command = match worker_binary {
                    Some(binary) => Command::new(binary),
                    None => crate::pi_runtime::command().map_err(io::Error::other)?,
                };
                let dir = tempfile::tempdir()?;
                Host::configure(&mut command, dir.path())?;
                let (root, saved) =
                    crate::shob_storage::pi_session(&worker_cwd, session.as_deref())?;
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
                if let Some(saved) = saved {
                    command.arg("--session").arg(saved);
                }
                if let Some(model) = model {
                    command.args(["--model", &model]);
                }
                #[cfg(unix)]
                {
                    use std::os::unix::process::CommandExt;
                    command.process_group(0);
                }
                Ok((command.spawn()?, dir))
            })();
            let (mut child, _dir) = match spawned {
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
                    emit(&worker_events, AgentEvent::Done);
                    emit(&worker_events, AgentEvent::Closed);
                    worker_writer.shutdown();
                    return;
                }
            };
            crate::stream_timing::record_since("engine.rpc.spawn", start);
            let mut stdin = Some(child.stdin.take().expect("piped stdin"));
            let stdout = child.stdout.take().expect("piped stdout");
            let stderr_pipe = child.stderr.take().expect("piped stderr");
            let stderr = Arc::new(Mutex::new(Vec::<u8>::new()));
            let stderr_sink = Arc::clone(&stderr);
            let stderr_thread = thread::spawn(move || {
                let mut reader = BufReader::new(stderr_pipe);
                // Bound diagnostics even if the child never writes a newline.
                let mut bytes = [0u8; 4096];
                use std::io::Read;
                while let Ok(count) = reader.read(&mut bytes) {
                    if count == 0 {
                        break;
                    }
                    let mut sink = stderr_sink.lock().unwrap_or_else(|e| e.into_inner());
                    sink.extend_from_slice(&bytes[..count]);
                    if sink.len() > 16_384 {
                        let mut start = sink.len() - 16_384;
                        while start < sink.len() && sink[start] & 0xc0 == 0x80 {
                            start += 1;
                        }
                        sink.drain(..start);
                    }
                }
            });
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
                let mut effort_state = None;
                let mut accounting = SessionAccounting::default();
                let failure = loop {
                    if let Some(pipe) = stdin.as_mut()
                        && first_record
                        && let Err(err) =
                            pipe.write_all(b"{\"id\":\"shob-hook\",\"type\":\"get_commands\"}\n")
                    {
                        break Some(err.to_string());
                    }
                    line.clear();
                    const LIMIT: u64 = 32 * 1024 * 1024;
                    match std::io::Read::by_ref(&mut reader)
                        .take(LIMIT)
                        .read_line(&mut line)
                    {
                        Ok(0) => break None,
                        Ok(_) if !line.ends_with('\n') => {
                            break Some("Pi RPC record exceeds 32 MiB or is incomplete".into());
                        }
                        Err(error) => break Some(format!("Failed reading Pi RPC output: {error}")),
                        _ => {}
                    }
                    let parse_start = std::time::Instant::now();
                    let record: Value = match serde_json::from_str(&line) {
                        Ok(record) => record,
                        Err(error) => break Some(format!("Invalid Pi RPC output: {error}")),
                    };
                    crate::stream_timing::record_since("bridge.rpc.decode", parse_start);
                    if first_record {
                        first_record = false;
                        crate::stream_timing::record_for_trace(
                            trace_id,
                            "engine.rpc.first_record",
                            started.elapsed(),
                        );
                    }
                    if record["id"] == "shob-hook" && record["type"] == "response" {
                        if record["success"] != true
                            || !record["data"]["commands"]
                                .as_array()
                                .is_some_and(|commands| {
                                    commands.iter().any(|c| {
                                        c["name"] == "shob-native-v1" && c["source"] == "extension"
                                    })
                                })
                        {
                            break Some(
                                "Pi did not load Shob's approval extension. No prompt was sent."
                                    .into(),
                            );
                        }
                        if !installed && let Some(commands) = record["data"]["commands"].as_array()
                        {
                            let _ = worker_discovery
                                .skills
                                .set(Arc::new(crate::skills::Catalog::from_commands(commands)));
                        }
                        if let Some(pipe) = stdin.take() {
                            if stdin_tx.send(pipe).is_err() {
                                break None;
                            }
                            let _ = reader_stop.try_send(Lifecycle::Ready);
                        }
                        continue;
                    }
                    if record["type"] == "response" && record["id"] == "shob-switch" {
                        let next = (record["success"] == true)
                            .then(|| RpcResponseModel::from_pi_model(&record["data"]))
                            .flatten();
                        worker_host.clear_model_approvals();
                        worker_control
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .finish_switch(next.as_ref().map(RpcResponseModel::selector));
                        if let Some(next) = next {
                            *worker_model.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(next.selector());
                            response_model = Some(next);
                        }
                        let _ =
                            reply_writer.send_json(json!({"type":"get_state","id":"shob-session"}));
                        emit(&reader_events, AgentEvent::NativePiCapabilities);
                        continue;
                    }
                    if record["type"] == "response" && record["id"] == "shob-thinking" {
                        if record["success"] != true {
                            worker_control
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .applied = None;
                            worker_host.thinking_rpc(false);
                        }
                        continue;
                    }
                    let follow_response = record["type"] == "response"
                        && matches!(record["id"].as_str(), Some(FOLLOW_UP_ID | FOLLOW_CLEAR_ID));
                    if follow_response
                        || matches!(
                            record["type"].as_str(),
                            Some("agent_start" | "agent_end" | "queue_update" | "message_start")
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
                    if worker_discovery.model_response(&record) {
                        continue;
                    }
                    if record["type"] == "response" && record["command"] == "get_state" {
                        response_model = RpcResponseModel::from_pi_model(&record["data"]["model"]);
                        if let Some(id) = record["data"]["sessionId"].as_str() {
                            *worker_session.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(id.to_owned());
                        }
                        if let Some(model) = &response_model {
                            *worker_model.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(format!("{}/{}", model.provider, model.id));
                        }
                        if installed {
                            effort_state = Some(record["data"].clone());
                        } else if record["success"] == true && response_model.is_some() {
                            worker_control
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .observe_state(
                                    response_model.as_ref().map(RpcResponseModel::selector),
                                    record["data"]["thinkingLevel"].as_str(),
                                );
                            let _ = reply_writer.send_json(
                                json!({"type":"get_available_thinking_levels","id":"shob-levels"}),
                            );
                        }
                    } else if record["id"] == "shob-levels" && record["type"] == "response" {
                        if installed {
                            if let Some(state) = effort_state.take() {
                                let effort =
                                    crate::acp_session::Effort::from_pi(&state, &record["data"]);
                                emit(&reader_events, AgentEvent::AcpEffort(effort));
                            }
                        } else if record["success"] == true
                            && let Some(levels) = record["data"]["levels"].as_array()
                        {
                            let levels: Arc<[String]> = levels
                                .iter()
                                .take(16)
                                .filter_map(Value::as_str)
                                .filter(|level| level.len() <= 32)
                                .map(str::to_owned)
                                .collect();
                            worker_control
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .levels = Some(levels);
                            emit(&reader_events, AgentEvent::NativePiCapabilities);
                        }
                        continue;
                    }
                    if !installed && record["type"] == "response" {
                        if record["id"] == SESSION_STATS_ID
                            && record["command"] == "get_session_stats"
                        {
                            if record["success"] == true
                                && let Some(stats) = accounting.reconcile(&record["data"])
                            {
                                emit(&reader_events, AgentEvent::PiSessionStats(stats));
                            }
                            continue;
                        }
                        if record["id"] == COMPACT_ID && record["command"] == "compact" {
                            if worker_compacting.swap(false, Ordering::AcqRel) {
                                let _ = request_session_stats(&reply_writer);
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
                    if record["type"] == "extension_ui_request" {
                        if record["method"] == "setStatus" && record["statusKey"] == "shob-provider"
                        {
                            crate::stream_timing::turn_provider_request(trace_id);
                            continue;
                        }
                        if matches!(
                            record["method"].as_str(),
                            Some("input" | "confirm" | "editor" | "select")
                        ) {
                            // Startup extensions can request input before get_commands completes.
                            if let Some(pipe) = stdin.as_mut() {
                                let response = smol::block_on(worker_host.reply(&record));
                                if let Err(error) = writeln!(pipe, "{response}") {
                                    break Some(error.to_string());
                                }
                            } else if let Err(error) = worker_host.dispatch(record, &reply_writer) {
                                break Some(error);
                            }
                        } else if record["method"] == "notify"
                            && let Some(message) = record["message"].as_str()
                        {
                            emit(&reader_events, AgentEvent::Status(message.to_owned()));
                        }
                    } else {
                        if let Some(report) = previews.observe(&record) {
                            emit(&reader_events, report);
                        }
                        if record["parentToolCallId"].is_string() {
                            continue;
                        }
                        let project_start = std::time::Instant::now();
                        let decoded = decode_event_with_model(&record, response_model.as_ref());
                        crate::stream_timing::record_since("bridge.rpc.project", project_start);
                        for event in decoded {
                            if matches!(event, AgentEvent::Done) {
                                if worker_compacting.load(Ordering::Acquire) {
                                    continue;
                                }
                                if !installed {
                                    turns_since_stats = turns_since_stats.saturating_add(1);
                                    // Pi totals scan the full session; live deltas cover ordinary turns.
                                    if turns_since_stats >= 8 {
                                        let _ = request_session_stats(&reply_writer);
                                        turns_since_stats = 0;
                                    }
                                }
                                worker_host.active.store(false, Ordering::Release);
                            }
                            if !installed && let AgentEvent::Usage(usage) = &event {
                                accounting.observe(usage);
                            }
                            if matches!(&event, AgentEvent::ToolStart{name,..}|AgentEvent::ToolUpdate{name,..} if name==crate::agent_plan::TOOL)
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
                                AgentEvent::Text(text) if !text.is_empty() => {
                                    crate::stream_timing::turn_delta_arrived(
                                        trace_id,
                                        crate::stream_timing::DeltaKind::Answer,
                                    )
                                }
                                AgentEvent::Thinking(text) if !text.is_empty() => {
                                    crate::stream_timing::turn_delta_arrived(
                                        trace_id,
                                        crate::stream_timing::DeltaKind::Reasoning,
                                    )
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
            let startup = stopped.recv_timeout(std::time::Duration::from_secs(30));
            if matches!(startup, Ok(Lifecycle::Ready)) {
                let _ = stopped.recv();
            }
            worker_host.cancel();
            terminate(&mut child);
            worker_writer.shutdown();
            let failure = reader.join().ok().flatten();
            let _ = stderr_thread.join();
            let diagnostic =
                String::from_utf8_lossy(&stderr.lock().unwrap_or_else(|e| e.into_inner()))
                    .trim()
                    .to_owned();
            let mut error = failure.unwrap_or_else(|| {
                if startup.is_err() {
                    "Pi startup timed out".into()
                } else {
                    "Pi process exited".into()
                }
            });
            if !diagnostic.is_empty() {
                error.push_str(&format!(": {diagnostic}"));
            }
            emit(&worker_events, AgentEvent::Error(error));
            emit(&worker_events, AgentEvent::Done);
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
            next_id: 0,
            trace_id,
            cleanup,
            compacting,
            follow_up,
            cwd: cwd.to_path_buf(),
            binary: binary.map(Path::to_path_buf),
            session_id,
            model: model_id,
            model_control,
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
        let predecessor = Some(Arc::clone(&self.cleanup));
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

    pub(crate) fn send_turn(
        &mut self,
        prompt: &str,
        resume: Option<&str>,
        context: Option<String>,
        suffix: Option<Arc<str>>,
        mode: TurnMode,
        images: Vec<Value>,
    ) -> Result<(), String> {
        if self.closed {
            return Err("The Pi process has exited".into());
        }
        let (text, history) = if resume.is_some() || prompt.starts_with('/') {
            (prompt.to_owned(), context)
        } else {
            (context.unwrap_or_else(|| prompt.to_owned()), None)
        };
        {
            let mut follow_up = self.follow_up.lock().unwrap_or_else(|e| e.into_inner());
            if follow_up.pending.is_some() {
                return Err("Wait for the pending Pi follow-up to settle.".into());
            }
            follow_up.plain_chat = mode == TurnMode::Chat && !prompt.starts_with('/');
            follow_up.streaming = false;
        }
        self.host.prepare(suffix, history, mode)?;
        self.prepare_thinking();
        self.next_id = self.next_id.wrapping_add(1);
        let result =
            self.writer
                .send_prompt_with_images(format!("shob-{}", self.next_id), text, images);
        if result.is_err() {
            self.host.active.store(false, Ordering::Release);
        }
        result
    }

    pub(crate) fn compact_context(&self) -> Result<(), String> {
        if self.binary.is_some() {
            return Err("Context compaction is only available in native Pi chat.".into());
        }
        if self.closed || self.session_id().is_none() {
            return Err("Open an active native Pi conversation before compacting context.".into());
        }
        if self.host.active.swap(true, Ordering::AcqRel) {
            return Err("Wait for Pi to finish the current operation.".into());
        }
        self.compacting.store(true, Ordering::Release);
        let result = self
            .writer
            .send_json(json!({"type":"compact","id":COMPACT_ID}));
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
            || super::browser_authorized(&self.browser)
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
        state.pending = Some(PendingFollowUp::default());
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
            let _ = self.writer.send_json(json!({"type":"clear_queue"}));
        }
    }

    pub(crate) fn steer(&self, text: &str) -> Result<(), String> {
        {
            let mut state = self.follow_up.lock().unwrap_or_else(|e| e.into_inner());
            if state.pending.is_some() {
                return Err("Wait for the pending Pi follow-up before steering this turn.".into());
            }
            state.plain_chat = false;
        }
        self.writer
            .send_json(json!({"type":"steer","message":text}))
    }

    pub(crate) fn cancel(&mut self) -> Result<(), String> {
        if self.closed {
            return Err("The Pi process has exited".into());
        }
        self.host.cancel();
        if let Some(pending) = self
            .follow_up
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .as_mut()
        {
            pending.cancelled = true;
        }
        self.writer.send_json(json!({"type":"clear_queue"}))?;
        self.next_id = self.next_id.wrapping_add(1);
        self.writer
            .send_json(json!({"type":"abort","id":format!("shob-{}", self.next_id)}))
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
        self.writer.close();
        self.host.cancel();
        let _ = self.stop.try_send(Lifecycle::Stop);
    }
}

fn terminate(child: &mut Child) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn request_session_stats(writer: &AgentWriter) -> Result<(), String> {
    writer.send_json(json!({"type":"get_session_stats","id":SESSION_STATS_ID}))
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
    let count = |key: &str| usage.get(key).and_then(Value::as_i64);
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
        reasoning: count("reasoning"),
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
    decode_event_with_model(record, None)
}

fn decode_event_with_model(record: &Value, model: Option<&RpcResponseModel>) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    match record["type"].as_str().unwrap_or("") {
        "response" => {
            let command = record["command"].as_str().unwrap_or("command");
            if record["success"] == false {
                let error = record["error"].as_str().unwrap_or("unknown error");
                events.push(AgentEvent::Error(format!("Pi {command}: {error}")));
                if command == "prompt" {
                    events.push(AgentEvent::Done);
                }
            } else if command == "prompt" && record["data"]["disposition"] == "handled" {
                events.push(AgentEvent::Done);
            }
        }
        "message_update" => {
            if let Some(event) = decode_message_update(record) {
                events.push(event);
            }
        }
        "message_end" => {
            let message = &record["message"];
            if message["role"] == "assistant"
                && let Some(usage) = decode_usage_with_model(message, model)
            {
                events.push(AgentEvent::Usage(usage));
            }
            if message["role"] == "assistant" && message["stopReason"] == "error" {
                let error = message["errorMessage"]
                    .as_str()
                    .unwrap_or("The agent encountered an error");
                events.push(AgentEvent::Error(error.to_owned()));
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
                events.push(event);
            }
        }
        "agent_settled" => events.push(AgentEvent::Done),
        "extension_error" => {
            let error = record["error"]
                .as_str()
                .unwrap_or("Unknown extension error");
            events.push(AgentEvent::Error(format!("Pi extension: {error}")));
        }
        _ => {}
    }
    events
}

#[cfg(test)]
mod model_control_tests {
    use super::*;

    #[test]
    fn follow_up_is_not_delivered_until_pi_starts_its_user_message() {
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
                    "type":"response", "id":FOLLOW_UP_ID, "success":true,
                    "data":{"disposition":"queued"}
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
        assert_eq!(queue.observe(&json!({"type":"agent_end"}), &writer), None);
        assert_eq!(queue.observe(&json!({
            "type":"response","id":FOLLOW_UP_ID,"success":true,"data":{"disposition":"queued"}
        }), &writer), None);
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
        let events = decode_event(&json!({
            "type": "message_end",
            "message": {
                "role": "assistant", "stopReason": "error", "errorMessage": "interrupted",
                "usage": {
                    "input": 10, "output": 3, "cacheRead": 20, "cacheWrite": 5,
                    "cost": {"total": 0.001}
                }
            }
        }));
        assert!(matches!(&events[..], [
            AgentEvent::Usage(usage), AgentEvent::Error(error)
        ] if usage.input == 10 && usage.output == 3 && usage.cache_read == 20
            && usage.cache_write == 5 && usage.cost == Some(0.001) && error == "interrupted"));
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
            None,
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
            .send_turn(&prompt, None, None, None, TurnMode::Chat, Vec::new())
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
    fn asynchronous_start_failure_delivers_error_done_closed_in_order() {
        let mut bridge = RpcAgentBridge::spawn_session_with(
            Some(Path::new("/definitely-missing-shob-binary")),
            &std::env::temp_dir(),
            None,
            None,
            2,
            None,
            Turn::default(),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut events = Vec::new();
        while Instant::now() < deadline {
            events.extend(bridge.poll());
            if events
                .iter()
                .any(|event| matches!(event, AgentEvent::Closed))
            {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(
            &events[..],
            [AgentEvent::Error(_), AgentEvent::Done, AgentEvent::Closed]
        ));
    }
}

#[cfg(test)]
mod discovery_tests {
    use super::*;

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
            "data":{"models":[{"provider":"example","id":"model"}]}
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
        assert!(discovery.models.lock().unwrap().is_none());
    }
}
