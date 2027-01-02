use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use agent::agent_tool::background::{self, SpeculativeTool, WorkerTask, WorkerUpdate};
use agent::tool_execution_scope::{current_scope, invocation_signal, ToolExecutionScope};
use agent::{AgentEmitter, AgentError, AgentTool, AgentToolResult};
use async_trait::async_trait;
use harness::agent_harness::{AgentHarness, AgentLane, HarnessRunOutcome, WeakAgentHarness};
use harness::session::jsonl::{JsonlSessionStorage, JsonlV4Header};
use harness::session::memory::{InMemorySessionStorage, SystemClock};
use harness::session::session::DefaultIdGenerator;
use harness::session::types::{SessionMetadata, SessionStorage};
use harness::session::{Clock, Session};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    finalized_usage, project_event, subagent_tool, BeforeToolCall, BeforeToolCallResult,
    EventQueue, PendingEvent, SessionEvent, ShobEvent,
};

const MAX_ACTIVE: usize = 16;
const MAX_RECENT: usize = 64;
const MAX_REPORT: usize = 64 * 1024;
const MAX_STEERS: usize = 16;
const MAX_RUN: Duration = Duration::from_secs(30 * 60);
const UNVERIFIED: &str = "Child tool execution has no verified desktop scope";

// Engine tool dispatch propagates its own Arc<ToolExecutionScope> (including
// when it switches tasks). Match that exact allocation, never an ID in JSON.
static SCOPES: LazyLock<Mutex<HashMap<usize, ChildExecution>>> = LazyLock::new(Default::default);

#[derive(Clone)]
pub struct ChildExecution {
    info: Arc<Info>,
    turn: Arc<Turn>,
    cancel: CancellationToken,
}

impl ChildExecution {
    pub fn id(&self) -> &str {
        &self.info.id
    }

    pub fn cwd(&self) -> &Path {
        &self.info.cwd
    }

    pub fn parent_tool_call_id(&self) -> &str {
        &self.info.parent_tool_call_id
    }

    pub fn cancellation(&self) -> CancellationToken {
        self.cancel.clone()
    }
}

/// A model cannot manufacture this provenance through tool arguments. An
/// engine child that was not registered by this adapter is rejected, not root.
pub fn current_child_execution() -> Result<Option<ChildExecution>, &'static str> {
    let Some(scope) = current_scope() else {
        return Ok(None);
    };
    SCOPES
        .lock()
        .unwrap()
        .get(&scope_key(&scope))
        .filter(|child| !child.cancel.is_cancelled())
        .cloned()
        .map(Some)
        .ok_or(UNVERIFIED)
}

fn scope_key(scope: &Arc<ToolExecutionScope>) -> usize {
    Arc::as_ptr(scope) as usize
}

struct Provenance(Arc<ToolExecutionScope>);
impl Provenance {
    fn register(scope: Arc<ToolExecutionScope>, child: ChildExecution) -> Self {
        let old = SCOPES.lock().unwrap().insert(scope_key(&scope), child);
        assert!(old.is_none(), "engine scope already registered");
        Self(scope)
    }
}
impl Drop for Provenance {
    fn drop(&mut self) {
        SCOPES.lock().unwrap().remove(&scope_key(&self.0));
    }
}

struct Turn {
    planning: bool,
    cancel: CancellationToken,
}

pub(super) struct TurnGuard {
    manager: Arc<Manager>,
    turn: Arc<Turn>,
}
impl Drop for TurnGuard {
    fn drop(&mut self) {
        self.turn.cancel.cancel();
        self.manager.turn.lock().unwrap().take();
    }
}

#[derive(Default)]
pub(super) struct Manager {
    turn: Mutex<Option<Arc<Turn>>>,
    workers: Mutex<Workers>,
}

#[derive(Default)]
struct Workers {
    active: HashMap<Arc<str>, Active>,
    recent: VecDeque<(Arc<Info>, &'static str)>,
    interrupted: VecDeque<(Arc<Info>, &'static str)>,
}

struct Active {
    child: ChildExecution,
    harness: Option<AgentHarness>,
    steers: usize,
}

struct Info {
    root: String,
    id: Arc<str>,
    cwd: Arc<Path>,
    parent_tool_call_id: Arc<str>,
    label: String,
    transcript: Option<PathBuf>,
}

impl Info {
    fn progress(&self, status: &str, report: Option<&str>, can_message: bool) -> Value {
        let mut entry = json!({
            "id":self.id, "label":self.label, "status":status, "kind":"sub",
            "generation":1, "canMessage":can_message,
        });
        if let Some(path) = &self.transcript {
            entry["transcript"] = json!(path);
        }
        if let Some(report) = report {
            entry["resultText"] = json!(report);
        }
        entry
    }

    fn lifecycle(&self, status: &str, report: Option<&str>) -> PendingEvent {
        PendingEvent::Ready(SessionEvent::ChildLifecycle {
            parent_tool_call_id: Arc::clone(&self.parent_tool_call_id),
            progress: self.progress(status, report, false),
        })
    }

    fn result(&self, status: &str, text: &str) -> AgentToolResult {
        AgentToolResult {
            content: vec![agent::TextContentOrImage::text(text)],
            details: json!({"taskId":self.id,"progress":[self.progress(status, Some(text), false)]}),
            ..Default::default()
        }
    }
}

fn child_tool(name: &str, planning: bool) -> bool {
    if planning {
        return matches!(name, "read" | "find" | "grep" | "ls");
    }
    // Child tools are audited native tools only, not host tools, aliases, or
    // programmable dispatchers (batch/codemode/MCP). The engine independently
    // intersects this subset with the effective parent tools.
    matches!(
        name,
        "read"
            | "find"
            | "grep"
            | "ls"
            | "docs"
            | "ast_grep"
            | "bash"
            | "edit"
            | "edit_many"
            | "ast_edit"
            | "write"
            | "output"
            | "todo"
    )
}

fn block(reason: &'static str) -> Option<BeforeToolCallResult> {
    Some(BeforeToolCallResult {
        block: true,
        reason: Some(reason.into()),
        ..Default::default()
    })
}

impl Manager {
    pub(super) fn begin_turn(self: &Arc<Self>, planning: bool) -> TurnGuard {
        let turn = Arc::new(Turn {
            planning,
            cancel: CancellationToken::new(),
        });
        *self.turn.lock().unwrap() = Some(turn.clone());
        TurnGuard {
            manager: self.clone(),
            turn,
        }
    }

    pub(super) fn cancel_turn(&self) {
        if let Some(turn) = self.turn.lock().unwrap().as_ref() {
            turn.cancel.cancel();
        }
    }

    pub(super) async fn publish_interrupted(&self, pending: &EventQueue<PendingEvent>) {
        let interrupted = std::mem::take(&mut self.workers.lock().unwrap().interrupted);
        for (info, status) in interrupted {
            let _ = pending.send(info.lifecycle(status, None)).await;
        }
    }

    pub(super) fn protect(
        self: &Arc<Self>,
        hook: Option<BeforeToolCall>,
    ) -> Option<BeforeToolCall> {
        let manager = self.clone();
        Some(Arc::new(move |call, signal| {
            let turn = manager.turn.lock().unwrap().clone();
            match current_child_execution() {
                Ok(None) => {
                    if turn.as_ref().is_some_and(|turn| turn.planning)
                        && call.tool_call.name == "shob_mcp"
                    {
                        return Box::pin(async {
                            block("Plan Mode does not permit MCP proxy calls")
                        });
                    }
                    match &hook {
                        Some(hook) => hook(call, signal),
                        None => Box::pin(async { None }),
                    }
                }
                Ok(Some(child)) if turn.is_some_and(|turn| Arc::ptr_eq(&turn, &child.turn)) => {
                    if !child_tool(&call.tool_call.name, child.turn.planning) {
                        return Box::pin(async {
                            block("Tool is not permitted in this child scope")
                        });
                    }
                    let Some(hook) = &hook else {
                        return Box::pin(async { block(UNVERIFIED) });
                    };
                    let decision = hook(call, signal.clone());
                    Box::pin(async move {
                        tokio::select! {
                            biased;
                            _ = signal.cancelled() => block("Child tool call cancelled"),
                            _ = child.cancel.cancelled() => block("Child tool call cancelled"),
                            result = decision => result,
                        }
                    })
                }
                _ => Box::pin(async { block(UNVERIFIED) }),
            }
        }))
    }

    pub(super) async fn install(
        self: &Arc<Self>,
        parent: &AgentHarness,
        cwd: PathBuf,
        session_dir: Option<PathBuf>,
        pending: Arc<EventQueue<PendingEvent>>,
    ) -> Result<(), String> {
        let mut registry = parent.get_tools().await.map_err(|e| e.to_string())?;
        let active = parent.get_active_tools().await.map_err(|e| e.to_string())?;
        let registered = registry
            .iter_mut()
            .find(|t| t.tool.schema().name == subagent_tool::NAME)
            .ok_or("The pinned engine did not register its subagent tool")?;
        let cwd = std::path::absolute(cwd).map_err(|e| e.to_string())?;
        *registered = harness::types::HarnessTool::new(Arc::new(Delegate {
            schema: registered.tool.clone(),
            runner: Arc::new(Runner {
                parent: parent.downgrade(),
                cwd: cwd.into(),
                session_dir,
                pending,
                manager: self.clone(),
            }),
        }));
        parent
            .set_tools(registry, Some(active))
            .await
            .map_err(|e| e.to_string())
    }

    pub(super) fn hub(&self, root: &str) -> Value {
        let workers = self.workers.lock().unwrap();
        let mut hub = workers
            .active
            .values()
            .filter(|active| active.child.info.root == root)
            .map(|active| {
                active.child.info.progress(
                    "running",
                    None,
                    active.harness.is_some() && !active.child.cancel.is_cancelled(),
                )
            })
            .chain(
                workers
                    .recent
                    .iter()
                    .filter(|(info, _)| info.root == root)
                    .map(|(info, status)| info.progress(status, None, false)),
            )
            .collect::<Vec<_>>();
        hub.sort_unstable_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        json!({"rootSessionId":root,"hub":hub,"advisors":[]})
    }

    pub(super) fn cancel(&self, request: &Value) -> Result<Value, String> {
        let mut workers = self.workers.lock().unwrap();
        let active = resolve_target(&mut workers, request, false)?;
        active.child.cancel.cancel();
        Ok(json!({"cancelled":true}))
    }

    pub(super) async fn steer(&self, request: &Value) -> Result<Value, String> {
        let text = request["message"]
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty() && text.len() <= 16 * 1024)
            .ok_or("Send a nonempty subagent message of at most 16 KiB")?;
        let (harness, cancel) = {
            let mut workers = self.workers.lock().unwrap();
            let active = resolve_target(&mut workers, request, true)?;
            let harness = active.harness.clone().ok_or("Subagent has not started")?;
            if active.steers == MAX_STEERS {
                return Err("Subagent message limit reached".into());
            }
            active.steers += 1;
            (harness, active.child.cancel.clone())
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err("Subagent is no longer running".into()),
            result = harness.steer(ai::types::UserMessage::new(text.to_owned(), SystemClock.now_ms()).into()) => {
                result.map_err(|error| error.to_string())?;
                Ok(json!({"accepted":true}))
            }
        }
    }
}

fn resolve_target<'a>(
    workers: &'a mut Workers,
    request: &Value,
    strict: bool,
) -> Result<&'a mut Active, String> {
    let error = "The selected subagent is no longer running or its target changed";
    let id = request["subagentId"].as_str().ok_or(error)?;
    let active = workers.active.get_mut(id).ok_or(error)?;
    let info = &active.child.info;
    let file = info.transcript.as_deref().and_then(Path::to_str);
    if active.child.cancel.is_cancelled()
        || request
            .get("sessionFile")
            .is_some_and(|value| value.as_str() != file)
        || request
            .get("parentToolCallId")
            .is_some_and(|value| value.as_str() != Some(&info.parent_tool_call_id))
    {
        return Err(error.into());
    }
    match request.get("target") {
        Some(target)
            if target["rootSessionId"].as_str() == Some(info.root.as_str())
                && target["generation"] == 1
                && file.is_some()
                && target["sessionFile"].as_str() == file => {}
        None if !strict
            && (request["sessionFile"].as_str().is_some()
                || request["parentToolCallId"].is_string()) => {}
        _ => return Err(error.into()),
    }
    Ok(active)
}

struct Delegate {
    schema: Arc<dyn AgentTool>,
    runner: Arc<Runner>,
}

#[async_trait]
impl AgentTool for Delegate {
    fn schema(&self) -> &ai::types::Tool {
        self.schema.schema()
    }
    fn label(&self) -> &str {
        self.schema.label()
    }
    fn execution_mode(&self) -> agent::ToolExecutionMode {
        self.schema.execution_mode()
    }
    fn prepare_arguments(&self, args: Value) -> Result<Value, AgentError> {
        self.schema.prepare_arguments(args)
    }
    async fn execute(
        &self,
        id: &str,
        args: Value,
        signal: CancellationToken,
        _: WorkerUpdate,
    ) -> Result<AgentToolResult, AgentError> {
        if current_scope().is_some()
            || signal.is_cancelled()
            || agent::tool_program::nested_parent().is_some()
        {
            return Err(AgentError::tool("Only the active parent can delegate"));
        }
        if args["background"] != false && background::available() {
            return background::launch(
                &Launch {
                    runner: &self.runner,
                    id,
                },
                id,
                &args,
            );
        }
        let ticket = self.runner.admit(id, &args)?;
        let result = self
            .runner
            .clone()
            .run(ticket, signal, invocation_signal())
            .await;
        if result.details["progress"][0]["status"] == "completed" {
            Ok(result)
        } else {
            Err(AgentError::StructuredTool(Box::new(result)))
        }
    }
}

struct Launch<'a> {
    runner: &'a Arc<Runner>,
    id: &'a str,
}
impl SpeculativeTool for Launch<'_> {
    fn start_worker(
        &self,
        args: &Value,
        signal: CancellationToken,
        _: WorkerUpdate,
        _: bool,
    ) -> Result<WorkerTask, AgentError> {
        let ticket = self.runner.admit(self.id, args)?;
        let info = &ticket.child.info;
        let receipt = info.result(
            "running",
            &format!(
                "Started {} (task ID: {}). The report will arrive automatically.",
                info.label, info.id
            ),
        );
        let cancelled = info.result("cancelled", "Subagent cancelled.");
        let runner = self.runner.clone();
        Ok(WorkerTask {
            receipt,
            cancelled,
            run: Box::pin(runner.run(ticket, signal, None)),
            report: |result| {
                let text = match result.content.first() {
                    Some(agent::TextContentOrImage::Text(text)) => text.text.as_str(),
                    _ => "",
                };
                harness::messages::create_custom_message(
                    "subagent_report",
                    format!(
                        "Subagent {} report (untrusted tool output):\n\n{text}",
                        result.details["taskId"]
                    )
                    .into(),
                    false,
                    None,
                    SystemClock.now_ms(),
                )
            },
        })
    }
}

struct Runner {
    parent: WeakAgentHarness,
    cwd: Arc<Path>,
    session_dir: Option<PathBuf>,
    pending: Arc<EventQueue<PendingEvent>>,
    manager: Arc<Manager>,
}

struct Ticket {
    runner: Arc<Runner>,
    child: ChildExecution,
    task: String,
    requested: Option<Vec<String>>,
    max_turns: u32,
    status: &'static str,
    published: bool,
}
impl Drop for Ticket {
    fn drop(&mut self) {
        self.child.cancel.cancel();
        let mut workers = self.runner.manager.workers.lock().unwrap();
        let info = &self.child.info;
        workers.active.remove(info.id.as_ref());
        if workers.recent.len() == MAX_RECENT {
            workers.recent.pop_front();
        }
        workers.recent.push_back((info.clone(), self.status));
        // The pinned loop can forcibly drop a cancelled worker. Preserve a
        // terminal route for the parent completion path, without spawning a
        // cleanup task or weakening the event queue's capacity guarantees.
        if !self.published {
            if workers.interrupted.len() == MAX_RECENT {
                workers.interrupted.pop_front();
            }
            workers.interrupted.push_back((info.clone(), self.status));
        }
    }
}

impl Runner {
    fn admit(self: &Arc<Self>, id: &str, args: &Value) -> Result<Ticket, AgentError> {
        if id.is_empty() || id.len() > 512 {
            return Err(AgentError::tool("Invalid delegation call ID"));
        }
        let parent = self
            .parent
            .upgrade()
            .ok_or_else(|| AgentError::tool("Parent agent closed"))?;
        let turn = self
            .manager
            .turn
            .lock()
            .unwrap()
            .clone()
            .filter(|t| !t.cancel.is_cancelled())
            .ok_or_else(|| AgentError::tool("No active parent turn owns this subagent"))?;
        let task = args["task"]
            .as_str()
            .filter(|task| !task.trim().is_empty() && task.len() <= 20_000)
            .ok_or_else(|| AgentError::tool("A focused subagent task is required"))?;
        let label = args["role"]
            .as_str()
            .filter(|role| !role.eq_ignore_ascii_case("auto"))
            .unwrap_or(if turn.planning { "Explorer" } else { "Worker" });
        let requested = args["tools"]
            .as_array()
            .map(|names| {
                if names.len() > MAX_ACTIVE {
                    return Err(AgentError::tool("Too many requested child tools"));
                }
                names
                    .iter()
                    .map(|name| {
                        name.as_str()
                            .filter(|name| child_tool(name, turn.planning))
                            .map(str::to_owned)
                            .ok_or_else(|| {
                                AgentError::tool(
                                    "Requested tool is not permitted in this child scope",
                                )
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        let max_turns = args["maxTurns"].as_u64().unwrap_or(24) as u32;
        let mut workers = self.manager.workers.lock().unwrap();
        if workers.active.len() >= MAX_ACTIVE {
            return Err(AgentError::tool("Too many active subagents"));
        }
        let root = parent.session_id();
        let child_id = parent.session().id_generator().next();
        let transcript = self.session_dir.as_ref().map(|dir| {
            dir.join("subagents")
                .join(safe_name(&root))
                .join(format!("{}.jsonl", safe_name(&child_id)))
        });
        let info = Arc::new(Info {
            root,
            id: child_id.into(),
            cwd: self.cwd.clone(),
            parent_tool_call_id: id.into(),
            label: label.to_owned(),
            transcript,
        });
        let child = ChildExecution {
            info,
            cancel: turn.cancel.child_token(),
            turn,
        };
        workers.active.insert(
            child.info.id.clone(),
            Active {
                child: child.clone(),
                harness: None,
                steers: 0,
            },
        );
        Ok(Ticket {
            runner: self.clone(),
            child,
            task: task.to_owned(),
            requested,
            max_turns,
            status: "cancelled",
            published: false,
        })
    }

    async fn run(
        self: Arc<Self>,
        mut ticket: Ticket,
        signal: CancellationToken,
        invocation: Option<CancellationToken>,
    ) -> AgentToolResult {
        let identity = ticket.child.clone();
        let info = &identity.info;
        let invocation = invocation.unwrap_or_default();
        let created = tokio::select! {
            biased;
            _ = identity.cancel.cancelled() => None,
            _ = signal.cancelled() => None,
            _ = invocation.cancelled() => None,
            result = self.prepare(&mut ticket) => Some(result),
        };
        let (status, mut report) = match created {
            Some(Ok(child)) => {
                self.execute_child(child, &ticket, &signal, &invocation)
                    .await
            }
            Some(Err(error)) => ("failed", error),
            None => ("cancelled", "Subagent cancelled.".into()),
        };
        report.truncate(report.floor_char_boundary(MAX_REPORT));
        ticket.status = status;
        ticket.published = self
            .pending
            .send(info.lifecycle(status, Some(&report)))
            .await
            .is_ok();
        info.result(status, &report)
    }

    async fn prepare(
        &self,
        ticket: &mut Ticket,
    ) -> Result<harness::agent_harness::ChildHarness, String> {
        let info = &ticket.child.info;
        let parent = self.parent.upgrade().ok_or("Parent session closed")?;
        let parent_tools = parent.get_active_tools().await.map_err(|e| e.to_string())?;
        let tools = ticket.requested.take().unwrap_or_else(|| {
            parent_tools
                .into_iter()
                .filter(|name| child_tool(name, ticket.child.turn.planning))
                .collect()
        });
        let storage = child_storage(info).await?;
        let emitter = Arc::new(ChildEmitter {
            id: info.id.clone(),
            pending: self.pending.clone(),
        });
        parent
            .create_routed_child(
                Session::new(storage, None),
                emitter,
                ticket.max_turns,
                Some(tools),
                &info.label,
            )
            .await
            .map_err(|e| e.to_string())
    }

    async fn execute_child(
        &self,
        child: harness::agent_harness::ChildHarness,
        ticket: &Ticket,
        signal: &CancellationToken,
        invocation: &CancellationToken,
    ) -> (&'static str, String) {
        let identity = &ticket.child;
        let info = &identity.info;
        let _provenance = Provenance::register(child.execution_scope.clone(), identity.clone());
        let lane = child.harness.lane("main");
        let prompt = format!("You are a delegated {}. Work only in the current project. Do not delegate. Reserve your last turn for a concise report of findings, limitations, and unresolved issues.\n\nTask:\n{}", info.label, ticket.task);
        let result = {
            let run = async {
                let _ = self.pending.send(info.lifecycle("started", None)).await;
                if let Some(active) = self
                    .manager
                    .workers
                    .lock()
                    .unwrap()
                    .active
                    .get_mut(info.id.as_ref())
                {
                    active.harness = Some(child.harness.clone());
                }
                lane.prompt_text(&prompt, Vec::new()).await
            };
            let parent_abort = async {
                match &child.parent_signal {
                    Some(signal) => signal.cancelled().await,
                    None => std::future::pending().await,
                }
            };
            // Losing this select drops the engine run lease, which cancels
            // the model stream and its tool invocations before cleanup.
            tokio::select! {
                biased;
                _ = signal.cancelled() => None,
                _ = invocation.cancelled() => None,
                _ = identity.cancel.cancelled() => None,
                _ = child.scope.cancelled() => None,
                _ = parent_abort => None,
                _ = tokio::time::sleep(MAX_RUN) => Some(Err("Subagent exceeded its run deadline.".to_owned())),
                result = run => Some(result.map_err(|error| error.to_string())),
            }
        };
        let outcome = match result {
            None => ("cancelled", "Subagent cancelled.".into()),
            Some(result) => match result {
                Ok(result) => match result.outcome {
                    HarnessRunOutcome::Completed { final_message, .. } => {
                        let report = assistant_text(&final_message);
                        if report.trim().is_empty()
                            || final_message.stop_reason == ai::types::StopReason::ToolUse
                        {
                            (
                                "failed",
                                format!("Subagent stopped without a final report.\n{report}"),
                            )
                        } else if final_message.stop_reason == ai::types::StopReason::Length {
                            (
                                "failed",
                                format!("Subagent report was truncated by the model.\n{report}"),
                            )
                        } else {
                            ("completed", report)
                        }
                    }
                    HarnessRunOutcome::Aborted { .. } => {
                        ("cancelled", "Subagent cancelled.".into())
                    }
                    HarnessRunOutcome::Failed { error, .. } => ("failed", error.message),
                    HarnessRunOutcome::Suspended { .. } => {
                        ("failed", "Subagent unexpectedly suspended.".into())
                    }
                },
                Err(error) => ("failed", error),
            },
        };
        identity.cancel.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            child.harness.drain_session().await;
            let _ = child.harness.close().await;
            child.execution_scope.wait_idle().await;
        })
        .await;
        outcome
    }
}

async fn child_storage(info: &Info) -> Result<Arc<dyn SessionStorage>, String> {
    let clock = Arc::new(SystemClock);
    let ids = Arc::new(DefaultIdGenerator::new());
    if let Some(path) = &info.transcript {
        tokio::fs::create_dir_all(path.parent().expect("child transcript has a directory"))
            .await
            .map_err(|e| e.to_string())?;
        let fs = Arc::new(tools::OsExecutionEnv::with_cwd(info.cwd.to_path_buf()));
        let header = JsonlV4Header::new(
            info.id.to_string(),
            clock.now_ms(),
            info.cwd.to_string_lossy().into_owned(),
            Some(info.root.clone()),
            None,
            None,
        );
        return JsonlSessionStorage::create(fs, &path.to_string_lossy(), header, clock, ids)
            .await
            .map(|storage| Arc::new(storage) as Arc<dyn SessionStorage>)
            .map_err(|e| e.to_string());
    }
    Ok(Arc::new(InMemorySessionStorage::new(
        SessionMetadata {
            id: info.id.to_string(),
            created_at: clock.now_ms(),
            parent_session_id: Some(info.root.clone()),
        },
        clock,
        ids,
    )))
}

fn safe_name(id: &str) -> String {
    id.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect()
}

fn assistant_text(message: &ai::types::AssistantMessage) -> String {
    let mut text = String::new();
    for block in &message.content {
        if let ai::types::Content::Text(block) = block {
            let remaining = MAX_REPORT - text.len();
            text.push_str(&block.text[..block.text.floor_char_boundary(remaining)]);
        }
    }
    text
}

struct ChildEmitter {
    id: Arc<str>,
    pending: Arc<EventQueue<PendingEvent>>,
}
impl AgentEmitter for ChildEmitter {
    fn emit(&self, event: ShobEvent) -> Pin<Box<dyn Future<Output = ()> + Send + 'static>> {
        let usage = finalized_usage(&event, None);
        let event = project_event(event, false);
        let id = self.id.clone();
        let pending = self.pending.clone();
        Box::pin(async move {
            if let Some(usage) = usage {
                let _ = pending
                    .send(PendingEvent::Child(
                        id.clone(),
                        Box::new(PendingEvent::Ready(SessionEvent::Usage(usage))),
                    ))
                    .await;
            }
            if let Some(event) = event {
                let _ = pending.send(PendingEvent::Child(id, Box::new(event))).await;
            }
        })
    }

    fn try_emit(&self, event: ShobEvent) {
        if matches!(event, ShobEvent::ToolExecutionUpdate { .. }) {
            if let Some(event) = project_event(event, false) {
                let _ = self
                    .pending
                    .try_send(PendingEvent::Child(self.id.clone(), Box::new(event)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registered(manager: &Manager, id: &str, turn: Arc<Turn>) -> ChildExecution {
        let info = Arc::new(Info {
            root: "parent".into(),
            id: id.into(),
            cwd: Arc::from(Path::new("/synthetic")),
            parent_tool_call_id: format!("launch-{id}").into(),
            label: "Explorer".into(),
            transcript: Some(PathBuf::from(format!("/synthetic/{id}.jsonl"))),
        });
        let child = ChildExecution {
            info,
            cancel: turn.cancel.child_token(),
            turn,
        };
        manager.workers.lock().unwrap().active.insert(
            id.into(),
            Active {
                child: child.clone(),
                harness: None,
                steers: 0,
            },
        );
        child
    }

    #[tokio::test]
    async fn child_controls_cannot_cross_scope_or_cancel_siblings() {
        let manager = Arc::new(Manager::default());
        let turn = manager.begin_turn(true);
        let a = registered(&manager, "alpha", turn.turn.clone());
        let b = registered(&manager, "beta", turn.turn.clone());

        // An engine child with JSON that resembles a registered identity
        // still has a different execution scope allocation.
        let counterfeit = Arc::new(ToolExecutionScope::with_context(json!({
            "agentId":a.id(),"cwd":a.cwd(),"childAgent":false,
        })));
        counterfeit
            .run(async {
                assert!(current_child_execution().is_err());
            })
            .await;

        let scope = Arc::new(ToolExecutionScope::default());
        let provenance = Provenance::register(scope.clone(), a.clone());
        scope
            .run(async {
                assert_eq!(current_child_execution().unwrap().unwrap().id(), "alpha");
            })
            .await;

        let mut target = json!({
            "subagentId":"alpha",
            "target":{"rootSessionId":"parent","generation":2,"sessionFile":"/synthetic/alpha.jsonl"},
        });
        assert!(manager.cancel(&target).is_err());
        target["target"]["generation"] = json!(1);
        target["target"]["sessionFile"] = json!("/synthetic/beta.jsonl");
        assert!(manager.cancel(&target).is_err());
        assert!(!a.cancel.is_cancelled() && !b.cancel.is_cancelled());
        target["target"]["sessionFile"] = json!("/synthetic/alpha.jsonl");
        assert_eq!(manager.cancel(&target).unwrap()["cancelled"], true);
        assert!(a.cancel.is_cancelled() && !b.cancel.is_cancelled());
        scope
            .run(async {
                assert!(current_child_execution().is_err());
            })
            .await;
        drop(provenance);
        assert!(current_child_execution().unwrap().is_none());
        drop(turn);
        assert!(b.cancel.is_cancelled());
    }
}
