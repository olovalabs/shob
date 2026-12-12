//! A launch receipt is a normal, authorized tool result. The associated work
//! belongs to this loop invocation, not to the short-lived native tool call.
use std::cell::RefCell;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ai::types::{AssistantMessage, Content, StopReason, ToolCall};
use futures::future::{select_all, BoxFuture};
use serde_json::Value;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::{
    AgentEmitter, AgentError, AgentEvent, AgentMessage, AgentToolResult, ToolResultPartial,
};

const MAX_WORKERS: usize = 16;
const CANCEL_GRACE: Duration = Duration::from_secs(3);

pub type WorkerUpdate = Arc<dyn Fn(ToolResultPartial) + Send + Sync>;

/// Only audited, host-authorized tools may offer speculative execution. The
/// effective arguments and capabilities must be independently checked here.
pub trait SpeculativeTool: Send + Sync {
    fn start_worker(
        &self,
        params: &Value,
        signal: CancellationToken,
        update: WorkerUpdate,
        speculative: bool,
    ) -> Result<WorkerTask, AgentError>;
}

pub struct WorkerTask {
    pub receipt: AgentToolResult,
    pub cancelled: AgentToolResult,
    pub run: BoxFuture<'static, AgentToolResult>,
    pub report: fn(&AgentToolResult) -> AgentMessage,
}

struct Offer {
    call: ToolCall,
    args: Value,
    receipt: AgentToolResult,
}

struct Worker {
    call_id: Option<String>,
    signal: CancellationToken,
    visible: Arc<AtomicBool>,
    offer: Option<Offer>,
    handle: JoinHandle<AgentToolResult>,
    cancelled: AgentToolResult,
    report: fn(&AgentToolResult) -> AgentMessage,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.signal.cancel();
        self.handle.abort();
    }
}

struct Run {
    signal: CancellationToken,
    emitter: Arc<dyn AgentEmitter>,
    workers: RefCell<Vec<Worker>>,
}

tokio::task_local! { static RUN: Run; }

pub(crate) async fn scope<F: Future>(
    signal: &CancellationToken,
    emitter: &Arc<dyn AgentEmitter>,
    future: F,
) -> F::Output {
    RUN.scope(
        Run {
            signal: signal.clone(),
            emitter: emitter.clone(),
            workers: RefCell::default(),
        },
        async {
            let outcome = future.await;
            shutdown(None).await;
            outcome
        },
    )
    .await
}

pub fn available() -> bool {
    RUN.try_with(|_| ()).is_ok()
        && crate::tool_program::nested_parent().is_none()
        && crate::tool_execution_scope::invocation_signal().is_none()
        && !crate::tool_execution_scope::is_child_execution()
}

pub fn launch(
    tool: &dyn SpeculativeTool,
    id: &str,
    params: &Value,
) -> Result<AgentToolResult, AgentError> {
    start(tool, id, params, None)?.ok_or(AgentError::Abort)
}

/// Attach a report for authorized work already owned by the host. Unlike a
/// subagent, it has no subagent card or progress events.
pub fn track_report<F>(
    cancelled: AgentToolResult,
    report: fn(&AgentToolResult) -> AgentMessage,
    run: impl FnOnce(CancellationToken) -> F,
) -> bool
where
    F: Future<Output = AgentToolResult> + Send + 'static,
{
    if !available() {
        return false;
    }
    RUN.with(|scope| {
        let mut workers = scope.workers.borrow_mut();
        if scope.signal.is_cancelled() || workers.len() >= MAX_WORKERS {
            return false;
        }
        let signal = scope.signal.child_token();
        let handle = tokio::spawn(run(signal.clone()));
        workers.push(Worker {
            call_id: None,
            signal,
            visible: Arc::default(),
            offer: None,
            handle,
            cancelled,
            report,
        });
        true
    })
}

pub(crate) fn speculate(tool: &dyn SpeculativeTool, call: &ToolCall, params: &Value) {
    // A miss (including capacity or policy) leaves normal dispatch intact.
    let _ = start(tool, &call.id, params, Some(call));
}

fn start(
    tool: &dyn SpeculativeTool,
    id: &str,
    params: &Value,
    early: Option<&ToolCall>,
) -> Result<Option<AgentToolResult>, AgentError> {
    if !available() {
        return Err(AgentError::Abort);
    }
    RUN.with(|run| {
        if run.signal.is_cancelled() {
            return Err(AgentError::Abort);
        }
        let mut workers = run.workers.borrow_mut();
        if let Some(index) = workers
            .iter()
            .position(|worker| worker.call_id.as_deref() == Some(id))
        {
            let worker = &mut workers[index];
            if early.is_some() || worker.offer.is_none() {
                return Err(AgentError::tool("worker call ID already active"));
            }
            let offer = worker.offer.take().unwrap();
            if offer.args == *params {
                worker.visible.store(true, Ordering::Release);
                return Ok(Some(offer.receipt));
            }
            // A hook replaced the arguments. Never adopt its predecessor.
            workers.swap_remove(index);
        }
        if workers.len() >= MAX_WORKERS {
            return Err(AgentError::tool(
                "too many subagents; wait for worker reports",
            ));
        }
        let signal = run.signal.child_token();
        let visible = Arc::new(AtomicBool::new(early.is_none()));
        let update: WorkerUpdate = {
            let visible = visible.clone();
            let signal = signal.clone();
            let emitter = run.emitter.clone();
            let call_id = id.to_owned();
            Arc::new(move |partial| {
                if visible.load(Ordering::Acquire) && !signal.is_cancelled() {
                    emitter.try_emit(worker_update(&call_id, partial));
                }
            })
        };
        let task = tool.start_worker(params, signal.clone(), update, early.is_some())?;
        let (offer, receipt) = match early {
            Some(call) => (
                Some(Offer {
                    call: call.clone(),
                    args: params.clone(),
                    receipt: task.receipt,
                }),
                None,
            ),
            None => (None, Some(task.receipt)),
        };
        workers.push(Worker {
            call_id: Some(id.to_owned()),
            signal,
            visible,
            offer,
            handle: tokio::spawn(task.run),
            cancelled: task.cancelled,
            report: task.report,
        });
        Ok(receipt)
    })
}

fn worker_update(id: &str, result: AgentToolResult) -> AgentEvent {
    AgentEvent::ToolExecutionUpdate {
        tool_call_id: id.into(),
        tool_name: "subagent".into(),
        args: Value::Null,
        partial_result: Arc::new(result),
    }
}

/// Discard guesses on terminal rewrites, truncation, recordings and ambiguous
/// IDs. After dispatch, discard even exact guesses that never passed the gate.
pub(crate) fn retain_offers(message: Option<&AssistantMessage>) {
    RUN.with(|run| {
        run.workers.borrow_mut().retain(|worker| {
            let Some(offer) = &worker.offer else {
                return true;
            };
            let Some(message) = message else { return false };
            if run.signal.is_cancelled()
                || !matches!(message.stop_reason, StopReason::ToolUse | StopReason::Stop)
            {
                return false;
            }
            let mut matches = message.content.iter().filter_map(|block| match block {
                Content::ToolCall(call) if call.id == offer.call.id => Some(call),
                _ => None,
            });
            matches.next() == Some(&offer.call) && matches.next().is_none()
        });
    });
}

pub(crate) fn dismiss(id: &str) {
    let _ = RUN.try_with(|run| {
        run.workers
            .borrow_mut()
            .retain(|worker| worker.offer.is_none() || worker.call_id.as_deref() != Some(id));
    });
}

pub(crate) fn has_workers() -> bool {
    RUN.with(|run| !run.workers.borrow().is_empty())
}

/// Deliver all ready reports at a turn boundary. Only an otherwise idle parent
/// waits, and only for the first completion. No task outlives the loop scope.
pub(crate) async fn collect(wait: bool, reports: &mut Vec<AgentMessage>) {
    if !has_workers() {
        return;
    }
    let (mut workers, emitter, signal) =
        RUN.with(|run| (run.workers.take(), run.emitter.clone(), run.signal.clone()));
    if wait && !workers.iter().any(|worker| worker.handle.is_finished()) {
        tokio::select! {
            biased;
            _ = signal.cancelled() => (),
            (result, index) = async {
                let (result, index, _) = select_all(workers.iter_mut().map(|worker| &mut worker.handle)).await;
                (result, index)
            } => {
                let worker = workers.swap_remove(index);
                deliver(&emitter, worker, result.ok(), Some(reports)).await;
            }
        }
    }
    let mut index = 0;
    while index < workers.len() && !signal.is_cancelled() {
        if workers[index].handle.is_finished() {
            let mut worker = workers.swap_remove(index);
            let result = (&mut worker.handle).await.ok();
            deliver(&emitter, worker, result, Some(reports)).await;
        } else {
            index += 1;
        }
    }
    RUN.with(|run| run.workers.replace(workers));
}

pub(crate) async fn cancel_into(reports: &mut Vec<AgentMessage>) {
    shutdown(Some(reports)).await;
}

async fn shutdown(mut reports: Option<&mut Vec<AgentMessage>>) {
    if !has_workers() {
        return;
    }
    let (workers, emitter) = RUN.with(|run| (run.workers.take(), run.emitter.clone()));
    for worker in &workers {
        worker.signal.cancel();
    }
    let deadline = tokio::time::Instant::now() + CANCEL_GRACE;
    for mut worker in workers {
        let result = tokio::time::timeout_at(deadline, &mut worker.handle)
            .await
            .ok()
            .and_then(Result::ok);
        if worker.offer.is_none() {
            deliver(&emitter, worker, result, reports.as_deref_mut()).await;
        }
    }
}

async fn deliver(
    emitter: &Arc<dyn AgentEmitter>,
    mut worker: Worker,
    result: Option<AgentToolResult>,
    reports: Option<&mut Vec<AgentMessage>>,
) {
    let result = result.unwrap_or_else(|| std::mem::take(&mut worker.cancelled));
    if let Some(reports) = reports {
        reports.push((worker.report)(&result));
    }
    if let Some(id) = &worker.call_id {
        emitter.emit(worker_update(id, result)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tracked_jobs_deliver_one_report_without_subagent_events() {
        let (emitter, events) = crate::CollectorEmitter::new();
        let emitter: Arc<dyn AgentEmitter> = Arc::new(emitter);
        let signal = CancellationToken::new();
        let (finish, completion) = tokio::sync::oneshot::channel();
        scope(&signal, &emitter, async {
            assert!(track_report(
                AgentToolResult::text("cancelled"),
                |result| {
                    let [crate::TextContentOrImage::Text(text)] = result.content.as_slice() else {
                        unreachable!()
                    };
                    ai::types::UserMessage::new(text.text.clone(), 0).into()
                },
                |_| async move {
                    completion.await.unwrap();
                    AgentToolResult::text("finished")
                },
            ));
            let mut reports = vec![];
            collect(false, &mut reports).await;
            assert!(reports.is_empty());
            finish.send(()).unwrap();
            collect(true, &mut reports).await;
            collect(false, &mut reports).await;
            assert_eq!(reports, [ai::types::UserMessage::new("finished", 0).into()]);
            assert!(!has_workers());
        })
        .await;
        assert!(events.lock().unwrap().is_empty());
    }
}
