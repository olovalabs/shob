//! Live, session-owned Bash jobs. The host must supply an isolation backend and
//! a launch authorizer; neither an ordinary `ExecutionEnv` nor an opt-in flag on
//! its own is sufficient. Handles and output snapshots are not crash-replayed.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use agent::agent_tool::AgentTool;
use agent::error::AgentError;
use agent::types::{AgentToolResult, TextContentOrImage, ToolResultPartial};
use ai::types::{Schema, Tool};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{watch, Semaphore};
use tokio::time::Instant;
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;

use crate::env::{ExecutionEnv, Shell};
use crate::shell_output::{execute_shell_with_capture, ShellCaptureOptions};

use super::bash::{
    emit_update, finish_shell_capture, update_throttle, validate_timeout, BashExecution, BashInput,
    BashToolOptions, ShellOutputMode, DEFAULT_BASH_TIMEOUT_SECONDS,
};

pub const NAME: &str = "shell_job";
const MAX_LIVE: usize = 4;
const MAX_RETAINED: usize = 16;
const MAX_WAIT: Duration = Duration::from_secs(1);

/// A trusted host capability, not a user-provided working directory or a flag.
/// Each call must provision an independently enforced isolation boundary, with
/// no shared writable workspace or other conflicting host effects. This includes
/// descendant processes and access to host services/credentials. The backend
/// must never fall back to running a command outside that boundary. It must
/// respect cancellation, bound output storage, and tear down in `Shell::cleanup`.
/// Any returned capture-log paths must remain safely readable after teardown.
/// Dropping a pending provisioning future or the last env reference must also
/// be safe (including when the runtime shuts down before async cleanup).
#[async_trait]
pub trait IsolatedBashFactory: Send + Sync {
    async fn provision(
        &self,
        signal: CancellationToken,
    ) -> Result<Arc<dyn ExecutionEnv>, AgentError>;
}

/// The host must enforce its ordinary Bash launch policy here, including any
/// configured approval hook, against the exact execution to be handed to the
/// backend. This runs before any job ID is published or process is provisioned.
#[async_trait]
pub trait BashJobAuthorizer: Send + Sync {
    async fn authorize(
        &self,
        tool_call_id: &str,
        input: &BashInput,
        execution: &BashExecution,
        timeout: f64,
        signal: CancellationToken,
    ) -> Result<(), AgentError>;
}

/// Keep one per live session, and drop it on session replacement or shutdown.
/// Tool clones (including ones retained by child runners) do not own this scope.
pub struct ShellJobSession {
    state: Arc<SessionState>,
    _cancel_on_drop: DropGuard,
}

impl ShellJobSession {
    pub fn new(
        cwd: PathBuf,
        options: BashToolOptions,
        factory: Arc<dyn IsolatedBashFactory>,
        authorizer: Arc<dyn BashJobAuthorizer>,
    ) -> Self {
        let stop = CancellationToken::new();
        Self {
            _cancel_on_drop: stop.clone().drop_guard(),
            state: Arc::new(SessionState {
                cwd,
                options,
                factory,
                authorizer,
                stop,
                live: Arc::new(Semaphore::new(MAX_LIVE)),
                jobs: Mutex::new(VecDeque::new()),
            }),
        }
    }

    pub fn tool(&self) -> Arc<dyn AgentTool> {
        Arc::new(ShellJobTool {
            schema: Tool {
                name: NAME.into(),
                description: "Start an isolated, independent Bash job with action=start. Use its job_id with poll (snapshot), wait (up to one second), cancel, or forget (finished jobs only). Jobs continue between tool calls, not across sessions or process restarts. There is no shared shell state. At most four jobs run at once; a full live set rejects starts instead of queuing.".into(),
                parameters: Schema::new(json!(schemars::schema_for!(Input))),
                constrained_sampling: None,
            },
            state: Arc::downgrade(&self.state),
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Input {
    Start {
        command: String,
        timeout: Option<f64>,
        #[serde(default)]
        output_mode: ShellOutputMode,
    },
    Poll {
        job_id: String,
    },
    Wait {
        job_id: String,
    },
    Cancel {
        job_id: String,
    },
    Forget {
        job_id: String,
    },
}

struct SessionState {
    cwd: PathBuf,
    options: BashToolOptions,
    factory: Arc<dyn IsolatedBashFactory>,
    authorizer: Arc<dyn BashJobAuthorizer>,
    stop: CancellationToken,
    live: Arc<Semaphore>,
    jobs: Mutex<VecDeque<(Uuid, Arc<Job>)>>,
}

struct Job {
    stop: CancellationToken,
    snapshot: watch::Sender<Snapshot>,
}

#[derive(Clone, Default)]
struct Snapshot {
    result: AgentToolResult,
    terminal: Option<&'static str>,
}

struct ShellJobTool {
    schema: Tool,
    state: Weak<SessionState>,
}

#[async_trait]
impl AgentTool for ShellJobTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }

    fn label(&self) -> &str {
        NAME
    }

    // Keep approvals and normal tool dispatch sequential. Only the supervised
    // isolated jobs outlive their dispatch barrier or run concurrently.
    async fn execute(
        &self,
        tool_call_id: &str,
        params: Value,
        signal: CancellationToken,
        _on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let state = self.state.upgrade().ok_or_else(closed)?;
        let input = serde_json::from_value(params)
            .map_err(|e| AgentError::Validation(format!("{NAME} input invalid: {e}")))?;
        if state.stop.is_cancelled() || signal.is_cancelled() {
            return Err(closed());
        }
        match input {
            Input::Start {
                command,
                timeout,
                output_mode,
            } => {
                state
                    .start(
                        tool_call_id,
                        BashInput {
                            command,
                            workdir: None,
                            timeout,
                            output_mode,
                        },
                        signal,
                    )
                    .await
            }
            Input::Poll { job_id } => state.snapshot(&job_id, false, false, signal).await,
            Input::Wait { job_id } => state.snapshot(&job_id, true, false, signal).await,
            Input::Cancel { job_id } => state.snapshot(&job_id, false, true, signal).await,
            Input::Forget { job_id } => state.forget(&job_id),
        }
    }
}

impl SessionState {
    async fn start(
        &self,
        tool_call_id: &str,
        input: BashInput,
        signal: CancellationToken,
    ) -> Result<AgentToolResult, AgentError> {
        let timeout = validate_timeout(
            input
                .timeout
                .or(self.options.default_timeout)
                .unwrap_or(DEFAULT_BASH_TIMEOUT_SECONDS),
        )?;
        let permit =
            self.live.clone().try_acquire_owned().map_err(|_| {
                AgentError::Tool(format!("{NAME} already has {MAX_LIVE} live jobs"))
            })?;
        let mut execution = BashExecution {
            command: match &self.options.command_prefix {
                Some(prefix) => format!("{prefix}\n{}", input.command),
                None => input.command.clone(),
            },
            cwd: self.cwd.clone(),
            env: HashMap::new(),
            inherit_env: false,
        };
        // Detach only an approved launch. If this request is abandoned while
        // awaiting approval, cancel the approval's own child token too.
        let approval = signal.child_token();
        let _approval_guard = approval.clone().drop_guard();
        tokio::select! {
            biased;
            _ = self.stop.cancelled() => return Err(closed()),
            _ = signal.cancelled() => return Err(closed()),
            result = async {
                if let Some(prepare) = &self.options.prepare {
                    prepare(&mut execution).await.map_err(AgentError::Tool)?;
                }
                self.authorizer.authorize(tool_call_id, &input, &execution, timeout, approval).await
            } => result?,
        }

        let id = Uuid::new_v4();
        let job = Arc::new(Job {
            stop: self.stop.child_token(),
            snapshot: watch::channel(Snapshot::default()).0,
        });
        let mut jobs = self.jobs.lock().unwrap();
        if job.stop.is_cancelled() || signal.is_cancelled() {
            return Err(closed());
        }
        if jobs.len() == MAX_RETAINED {
            let Some(index) = jobs
                .iter()
                .position(|(_, job)| job.snapshot.borrow().terminal.is_some())
            else {
                return Err(AgentError::Tool(format!("{NAME} retention limit reached")));
            };
            jobs.remove(index);
        }
        jobs.push_back((id, job.clone()));
        let factory = self.factory.clone();
        tokio::spawn(async move {
            let result = run_job(factory, job.clone(), execution, input.output_mode, timeout).await;
            // Publish termination and free capacity together: a caller observing
            // a finished job can immediately start another one.
            job.snapshot.send_modify(|current| {
                *current = terminal(result, job.stop.is_cancelled());
                drop(permit);
            });
        });
        Ok(reply(id, &Snapshot::default(), false))
    }

    async fn snapshot(
        &self,
        id: &str,
        wait: bool,
        cancel: bool,
        signal: CancellationToken,
    ) -> Result<AgentToolResult, AgentError> {
        let id = parse_id(id)?;
        let job = self
            .jobs
            .lock()
            .unwrap()
            .iter()
            .find(|(key, _)| *key == id)
            .map(|(_, job)| job.clone())
            .ok_or_else(unknown)?;
        let mut updates = job.snapshot.subscribe();
        if cancel && updates.borrow().terminal.is_none() {
            job.stop.cancel();
        }
        if wait {
            tokio::select! {
                biased;
                _ = self.stop.cancelled() => return Err(closed()),
                _ = signal.cancelled() => return Err(closed()),
                _ = updates.wait_for(|snapshot| snapshot.terminal.is_some()) => {},
                _ = tokio::time::sleep(MAX_WAIT) => {},
            }
        }
        let result = reply(id, &updates.borrow(), job.stop.is_cancelled());
        Ok(result)
    }

    fn forget(&self, id: &str) -> Result<AgentToolResult, AgentError> {
        let id = parse_id(id)?;
        let mut jobs = self.jobs.lock().unwrap();
        let index = jobs
            .iter()
            .position(|(key, _)| *key == id)
            .ok_or_else(unknown)?;
        if jobs[index].1.snapshot.borrow().terminal.is_none() {
            return Err(AgentError::Tool(
                "Cannot forget a live shell job; cancel it first".into(),
            ));
        }
        jobs.remove(index);
        Ok(reply(
            id,
            &Snapshot {
                terminal: Some("forgotten"),
                ..Default::default()
            },
            false,
        ))
    }
}

async fn run_job(
    factory: Arc<dyn IsolatedBashFactory>,
    job: Arc<Job>,
    execution: BashExecution,
    mode: ShellOutputMode,
    timeout: f64,
) -> Result<AgentToolResult, AgentError> {
    let deadline = Instant::now() + Duration::from_secs_f64(timeout);
    let timeout_error = || {
        AgentError::StructuredTool(Box::new(AgentToolResult {
            content: vec![TextContentOrImage::text(format!(
                "Job timed out after {timeout}s"
            ))],
            details: json!({"failure_kind": "timeout"}),
            ..Default::default()
        }))
    };
    let provision = job.stop.child_token();
    let _provision_guard = provision.clone().drop_guard();
    let env = tokio::select! {
        biased;
        _ = job.stop.cancelled() => return Err(closed()),
        _ = tokio::time::sleep_until(deadline) => return Err(timeout_error()),
        result = factory.provision(provision) => result?,
    };
    let left = deadline
        .saturating_duration_since(Instant::now())
        .as_secs_f64();
    let result = if job.stop.is_cancelled() {
        Err(closed())
    } else if left == 0.0 {
        Err(timeout_error())
    } else {
        let update: Arc<dyn Fn(ToolResultPartial) + Send + Sync> = {
            let job = job.clone();
            Arc::new(move |result| {
                job.snapshot
                    .send_modify(|snapshot| snapshot.result = result)
            })
        };
        match execute_shell_with_capture(
            &env,
            &execution.command,
            ShellCaptureOptions {
                cwd: Some(execution.cwd),
                env: Some(execution.env),
                inherit_env: execution.inherit_env,
                timeout: Some(left),
                cancel: Some(&job.stop),
                on_chunk: Some(Box::new(move |_, snapshot| {
                    if let Some(progress) = snapshot() {
                        emit_update(
                            &update,
                            progress.output,
                            progress.truncation.truncated.then_some(progress.truncation),
                            None,
                        );
                    }
                })),
                update_interval: Some(update_throttle()),
                return_execution_errors: true,
                persist_output: mode == ShellOutputMode::Compact,
                ..Default::default()
            },
        )
        .await
        {
            Ok(capture) => finish_shell_capture(capture, mode, Some(timeout), false),
            Err(err) => Err(AgentError::Tool(err.to_string())),
        }
    };
    Shell::cleanup(env.as_ref()).await;
    result
}

fn reply(id: Uuid, snapshot: &Snapshot, cancelling: bool) -> AgentToolResult {
    let status = snapshot
        .terminal
        .unwrap_or(if cancelling { "cancelling" } else { "running" });
    let mut result = snapshot.result.clone();
    result.content.insert(
        0,
        TextContentOrImage::text(format!("Shell job {id}: {status}")),
    );
    result.details = json!({"job_id": id.to_string(), "status": status, "bash": result.details});
    result
}

fn terminal(result: Result<AgentToolResult, AgentError>, cancelling: bool) -> Snapshot {
    let (result, status) = match result {
        Ok(result) => (result, "succeeded"),
        Err(AgentError::StructuredTool(result)) => {
            let status = match result.details["failure_kind"].as_str() {
                Some("cancelled") => "cancelled",
                Some("timeout") => "timed_out",
                _ => "failed",
            };
            (*result, status)
        }
        Err(err) => (
            AgentToolResult {
                content: vec![TextContentOrImage::text(err.to_string())],
                ..Default::default()
            },
            if cancelling { "cancelled" } else { "failed" },
        ),
    };
    Snapshot {
        result,
        terminal: Some(status),
    }
}

fn parse_id(value: &str) -> Result<Uuid, AgentError> {
    Uuid::parse_str(value).map_err(|_| unknown())
}

fn unknown() -> AgentError {
    AgentError::Tool("Unknown or expired shell job in this session".into())
}

fn closed() -> AgentError {
    AgentError::Tool("Shell job session closed or request cancelled".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InMemoryExecutionEnv, ShellScript};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Approval(bool);

    #[async_trait]
    impl BashJobAuthorizer for Approval {
        async fn authorize(
            &self,
            id: &str,
            input: &BashInput,
            execution: &BashExecution,
            timeout: f64,
            _: CancellationToken,
        ) -> Result<(), AgentError> {
            assert_eq!(id, "tool-call");
            assert_eq!(execution.command, format!("prefix\n{}", input.command));
            assert_eq!(timeout, DEFAULT_BASH_TIMEOUT_SECONDS);
            assert!(!execution.inherit_env);
            self.0
                .then_some(())
                .ok_or_else(|| AgentError::Tool("denied".into()))
        }
    }

    struct Factory {
        started: AtomicUsize,
        entered: Semaphore,
        ready: Semaphore,
    }

    impl Default for Factory {
        fn default() -> Self {
            Self {
                started: AtomicUsize::new(0),
                entered: Semaphore::new(0),
                ready: Semaphore::new(0),
            }
        }
    }

    #[async_trait]
    impl IsolatedBashFactory for Factory {
        async fn provision(
            &self,
            _: CancellationToken,
        ) -> Result<Arc<dyn ExecutionEnv>, AgentError> {
            let instance = self.started.fetch_add(1, Ordering::SeqCst);
            self.entered.add_permits(1);
            self.ready.acquire().await.unwrap().forget();
            let env = InMemoryExecutionEnv::new();
            env.register_shell(
                "prefix\nsuccess",
                ShellScript::success(format!("instance {instance}")),
            )
            .await;
            env.register_shell("prefix\nerror", ShellScript::failure(7, "diagnostic"))
                .await;
            Ok(Arc::new(env))
        }
    }

    fn session(factory: Arc<Factory>, approve: bool) -> ShellJobSession {
        ShellJobSession::new(
            PathBuf::from("/"),
            BashToolOptions {
                command_prefix: Some("prefix".into()),
                ..Default::default()
            },
            factory,
            Arc::new(Approval(approve)),
        )
    }

    async fn call(tool: &Arc<dyn AgentTool>, args: Value) -> Result<AgentToolResult, AgentError> {
        tool.execute(
            "tool-call",
            args,
            CancellationToken::new(),
            Arc::new(|_| {}),
        )
        .await
    }

    async fn start(tool: &Arc<dyn AgentTool>, command: &str) -> String {
        call(tool, json!({"action":"start", "command":command}))
            .await
            .unwrap()
            .details["job_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn wait(tool: &Arc<dyn AgentTool>, id: &str) -> AgentToolResult {
        call(tool, json!({"action":"wait", "job_id":id}))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn approval_and_strict_input_precede_provisioning() {
        let factory = Arc::new(Factory::default());
        let owner = session(factory.clone(), false);
        let tool = owner.tool();
        let request = json!({"action":"start", "command":"success"});
        let call_params =
            serde_json::from_value(json!({"id": "tool-call", "name": NAME, "arguments": request}))
                .unwrap();
        assert!(ai::validate_tool_arguments(tool.schema(), &call_params).is_ok());
        assert!(call(&tool, request)
            .await
            .unwrap_err()
            .to_string()
            .contains("denied"));
        assert!(call(
            &tool,
            json!({"action":"poll", "job_id":"", "command":"success"})
        )
        .await
        .is_err());
        assert!(call(
            &tool,
            json!({"action":"start", "command":"success", "timeout":0})
        )
        .await
        .is_err());
        assert!(owner.state.jobs.lock().unwrap().is_empty());
        assert_eq!(factory.started.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn independent_jobs_detach_respect_capacity_and_report_failures() {
        let factory = Arc::new(Factory::default());
        let owner = session(factory.clone(), true);
        let tool = owner.tool();
        let signal = CancellationToken::new();
        let result = tool
            .execute(
                "tool-call",
                json!({"action":"start", "command":"success"}),
                signal.clone(),
                Arc::new(|_| {}),
            )
            .await
            .unwrap();
        let first = result.details["job_id"].as_str().unwrap();
        signal.cancel();
        let second = start(&tool, "success").await;
        let failure = start(&tool, "error").await;
        let cancelled = start(&tool, "success").await;
        // All four workers reach independent provisioning while none can finish.
        factory
            .entered
            .acquire_many(MAX_LIVE as u32)
            .await
            .unwrap()
            .forget();
        assert!(call(&tool, json!({"action":"start", "command":"success"}))
            .await
            .is_err());
        assert!(call(&tool, json!({"action":"forget", "job_id":first}))
            .await
            .is_err());
        call(&tool, json!({"action":"cancel", "job_id":cancelled}))
            .await
            .unwrap();
        assert_eq!(wait(&tool, &cancelled).await.details["status"], "cancelled");
        factory.ready.add_permits(3);
        let a = wait(&tool, first).await;
        let b = wait(&tool, &second).await;
        assert_eq!(a.details["status"], "succeeded");
        assert_eq!(b.details["status"], "succeeded");
        assert_ne!(a.content.get(1), b.content.get(1));
        let failed = wait(&tool, &failure).await;
        assert_eq!(failed.details["status"], "failed");
        assert_eq!(failed.details["bash"]["exit_code"], 7);
        call(&tool, json!({"action":"forget", "job_id":first}))
            .await
            .unwrap();
        assert!(call(&tool, json!({"action":"poll", "job_id":first}))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn retention_is_bounded_and_handles_belong_to_the_owner() {
        let factory = Arc::new(Factory::default());
        let owner = session(factory.clone(), true);
        let tool = owner.tool();
        let other = session(factory.clone(), true);
        factory.ready.add_permits(MAX_RETAINED + 1);
        let first = start(&tool, "success").await;
        assert!(
            call(&other.tool(), json!({"action":"poll", "job_id":first}))
                .await
                .is_err()
        );
        assert_eq!(wait(&tool, &first).await.details["status"], "succeeded");
        for _ in 0..MAX_RETAINED {
            let id = start(&tool, "success").await;
            assert_eq!(wait(&tool, &id).await.details["status"], "succeeded");
        }
        assert_eq!(owner.state.jobs.lock().unwrap().len(), MAX_RETAINED);
        assert!(call(&tool, json!({"action":"poll", "job_id":first}))
            .await
            .is_err());
        let live = start(&tool, "success").await;
        let job = owner.state.jobs.lock().unwrap().back().unwrap().1.clone();
        let mut updates = job.snapshot.subscribe();
        drop(owner);
        assert!(job.stop.is_cancelled());
        assert_eq!(
            updates
                .wait_for(|s| s.terminal.is_some())
                .await
                .unwrap()
                .terminal,
            Some("cancelled")
        );
        assert!(call(&tool, json!({"action":"poll", "job_id":live}))
            .await
            .is_err());
    }
}
