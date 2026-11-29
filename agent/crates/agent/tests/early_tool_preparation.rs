mod common;

use std::sync::{Arc, Mutex};

use agent::{
    AgentContext, AgentEmitter, AgentError, AgentEvent, AgentMessage, AgentTool, AgentToolResult,
    BeforeToolCallResult, ToolExecutionMode, ToolResultPartial,
};
use ai::event_stream::create_assistant_message_event_stream;
use ai::types::{
    AssistantMessage, AssistantMessageEvent, Content, DoneReason, ErrorReason, StopReason,
};
use futures::future::BoxFuture;
use serde_json::{json, Value};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Observed {
    preparations: Vec<Value>,
    executed: Vec<Value>,
    before: Vec<Value>,
    settled: bool,
}

struct Probe {
    schema: ai::types::Tool,
    opted_in: bool,
    observed: Arc<Mutex<Observed>>,
}

#[async_trait::async_trait]
impl AgentTool for Probe {
    fn schema(&self) -> &ai::types::Tool {
        &self.schema
    }

    fn label(&self) -> &str {
        &self.schema.name
    }

    fn execution_mode(&self) -> ToolExecutionMode {
        ToolExecutionMode::Parallel
    }

    fn supports_early_argument_preparation(&self) -> bool {
        self.opted_in
    }

    fn prepare_arguments(&self, args: Value) -> Result<Value, AgentError> {
        self.observed
            .lock()
            .unwrap()
            .preparations
            .push(args.clone());
        Ok(args)
    }

    async fn execute(
        &self,
        _: &str,
        args: Value,
        _: CancellationToken,
        _: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let mut observed = self.observed.lock().unwrap();
        assert!(observed.settled);
        observed.executed.push(args);
        Ok(AgentToolResult {
            terminate: true,
            ..Default::default()
        })
    }
}

struct SettlementGate {
    observed: Arc<Mutex<Observed>>,
    release: Arc<Notify>,
    ends: usize,
    expected_early: usize,
    updates: Mutex<usize>,
}

impl AgentEmitter for SettlementGate {
    fn emit(&self, event: AgentEvent) -> BoxFuture<'static, ()> {
        let mut observed = self.observed.lock().unwrap();
        match event {
            AgentEvent::MessageUpdate {
                assistant_message_event: AssistantMessageEvent::ToolCallEnd { .. },
                ..
            } => {
                let mut updates = self.updates.lock().unwrap();
                *updates += 1;
                if *updates == self.ends {
                    assert_eq!(observed.preparations.len(), self.expected_early);
                    assert!(observed.before.is_empty() && observed.executed.is_empty());
                    self.release.notify_one();
                }
            }
            AgentEvent::MessageEnd {
                message: AgentMessage::Assistant(_),
                ..
            } => observed.settled = true,
            AgentEvent::ToolExecutionStart { .. } | AgentEvent::ToolExecutionEnd { .. } => {
                assert!(observed.settled)
            }
            _ => {}
        }
        Box::pin(async {})
    }
}

async fn run_case(
    streamed: AssistantMessage,
    terminal: AssistantMessage,
    opted_in: bool,
    expected_early: usize,
    mode: ToolExecutionMode,
) -> (Observed, Vec<AgentMessage>) {
    let observed = Arc::new(Mutex::new(Observed::default()));
    let context = AgentContext {
        tools: vec![Arc::new(Probe {
            schema: ai::types::Tool {
                name: "read".into(),
                description: String::new(),
                parameters: ai::types::Schema::new(json!({
                    "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"]
                })),
                constrained_sampling: None,
            },
            opted_in,
            observed: Arc::clone(&observed),
        })],
        ..Default::default()
    };
    let release = Arc::new(Notify::new());
    let ends = streamed.content.len();
    let stream_fn = agent::stream_fn({
        let release = Arc::clone(&release);
        let response = Mutex::new(Some((streamed, terminal)));
        move |_, _, _| {
            let (mut prod, stream) = create_assistant_message_event_stream();
            let response = response.lock().unwrap().take();
            let release = Arc::clone(&release);
            tokio::spawn(async move {
                if let Some((streamed, terminal)) = response {
                    let partial = Arc::new(streamed);
                    prod.push(AssistantMessageEvent::Start {
                        partial: Arc::clone(&partial),
                    })
                    .await;
                    for (content_index, block) in partial.content.iter().enumerate() {
                        let Content::ToolCall(tool_call) = block else {
                            unreachable!()
                        };
                        prod.push(AssistantMessageEvent::ToolCallEnd {
                            content_index,
                            partial: Arc::clone(&partial),
                            tool_call: tool_call.clone(),
                        })
                        .await;
                    }
                    release.notified().await;
                    let event = match terminal.stop_reason {
                        StopReason::ToolUse => AssistantMessageEvent::Done {
                            reason: DoneReason::ToolUse,
                            message: terminal,
                        },
                        StopReason::Length => AssistantMessageEvent::Done {
                            reason: DoneReason::Length,
                            message: terminal,
                        },
                        StopReason::Aborted => AssistantMessageEvent::Error {
                            reason: ErrorReason::Aborted,
                            error: terminal,
                        },
                        StopReason::Error => AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: terminal,
                        },
                        _ => unreachable!(),
                    };
                    prod.push(event).await;
                } else {
                    prod.push(AssistantMessageEvent::Done {
                        reason: DoneReason::Stop,
                        message: common::assistant_text("done", StopReason::Stop),
                    })
                    .await;
                }
            });
            stream
        }
    });
    let mut config = common::base_config();
    config.tool_execution = mode;
    config.before_tool_call = Some(Arc::new({
        let observed = Arc::clone(&observed);
        move |ctx, _| {
            assert_eq!(ctx.assistant_message.stop_reason, StopReason::ToolUse);
            let mut observed = observed.lock().unwrap();
            assert!(observed.settled);
            observed.before.push(ctx.args.clone());
            let block = ctx.args["path"] == "forbidden";
            Box::pin(async move {
                Some(BeforeToolCallResult {
                    block,
                    args: Some(json!({"path": "approved"})),
                    ..Default::default()
                })
            })
        }
    }));
    let messages = agent::run_agent_loop(
        vec![common::user_message("read")],
        context,
        config,
        Arc::new(SettlementGate {
            observed: Arc::clone(&observed),
            release,
            ends,
            expected_early,
            updates: Mutex::new(0),
        }),
        stream_fn,
    )
    .await
    .unwrap();
    (
        Arc::try_unwrap(observed)
            .ok()
            .unwrap()
            .into_inner()
            .unwrap(),
        messages,
    )
}

fn read(path: &str, stop: StopReason) -> AssistantMessage {
    common::assistant_tool_calls(vec![("a", "read", json!({"path": path}))], stop)
}

#[tokio::test]
async fn exact_match_reuses_preparation_but_approval_controls_execution() {
    for mode in [ToolExecutionMode::Sequential, ToolExecutionMode::Parallel] {
        let message = read("original", StopReason::ToolUse);
        let (observed, _) = run_case(message.clone(), message, true, 1, mode).await;
        assert_eq!(observed.preparations, vec![json!({"path": "original"})]);
        assert_eq!(observed.before, observed.preparations);
        assert_eq!(observed.executed, vec![json!({"path": "approved"})]);
    }
}

#[tokio::test]
async fn terminal_rewrite_does_not_reuse_stale_preparation() {
    let (observed, _) = run_case(
        read("original", StopReason::ToolUse),
        read("forbidden", StopReason::ToolUse),
        true,
        1,
        ToolExecutionMode::Parallel,
    )
    .await;
    assert_eq!(
        observed.preparations,
        vec![json!({"path": "original"}), json!({"path": "forbidden"})]
    );
    assert_eq!(observed.before, vec![json!({"path": "forbidden"})]);
    assert!(observed.executed.is_empty());
}

#[tokio::test]
async fn terminal_failures_discard_preparation_without_invoking_hooks_or_bodies() {
    for stop in [StopReason::Length, StopReason::Error, StopReason::Aborted] {
        let (observed, messages) = run_case(
            read("original", StopReason::ToolUse),
            read("original", stop),
            true,
            1,
            ToolExecutionMode::Parallel,
        )
        .await;
        assert_eq!(observed.preparations.len(), 1);
        assert!(observed.before.is_empty() && observed.executed.is_empty());
        let results: Vec<_> = messages
            .iter()
            .filter_map(|message| match message {
                AgentMessage::ToolResult(result) => Some(result),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), usize::from(stop == StopReason::Length));
        assert!(results.iter().all(|result| result.is_error));
    }
}

#[tokio::test]
async fn opt_in_and_speculation_budgets_are_enforced() {
    let message = read("alias", StopReason::ToolUse);
    let (observed, _) = run_case(
        message.clone(),
        message,
        false,
        0,
        ToolExecutionMode::Parallel,
    )
    .await;
    assert_eq!(observed.preparations.len(), 1);
    assert_eq!(observed.executed.len(), 1);

    let large_path = "a".repeat(8193);
    let message = common::assistant_tool_calls(
        ["large", "a", "b", "c", "d", "e"]
            .into_iter()
            .map(|id| {
                (
                    id,
                    "read",
                    json!({"path": if id == "large" { large_path.as_str() } else { id }}),
                )
            })
            .collect(),
        StopReason::ToolUse,
    );
    let (observed, messages) = run_case(
        message.clone(),
        message,
        true,
        4,
        ToolExecutionMode::Parallel,
    )
    .await;
    assert_eq!(
        observed.preparations,
        ["a", "b", "c", "d", large_path.as_str(), "e"].map(|path| json!({"path":path}))
    );
    let ids: Vec<_> = messages
        .iter()
        .filter_map(|message| match message {
            AgentMessage::ToolResult(result) => Some(result.tool_call_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(ids, ["large", "a", "b", "c", "d", "e"]);
}
