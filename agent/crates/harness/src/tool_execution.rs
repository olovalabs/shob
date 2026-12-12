//! Run-local persistence barrier at the actual tool execution boundary.
//! UI ToolExecutionStart precedes preparation/authorization and cannot provide
//! either durable execution intent or the effective arguments used by recovery.
use std::sync::{Arc, Mutex};

use agent::{AgentError, AgentTool, AgentToolResult, ToolExecutionMode, ToolResultPartial};
use ai::types::Tool;
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::{agent_harness::AgentHarness, settle::SettleState};

pub(crate) struct ToolExecutionBarrier {
    pub(crate) tool: Arc<dyn AgentTool>,
    pub(crate) harness: AgentHarness,
    pub(crate) settle: Arc<SettleState>,
    pub(crate) write_error: Arc<Mutex<Option<String>>>,
    pub(crate) signal: CancellationToken,
}

#[async_trait]
impl AgentTool for ToolExecutionBarrier {
    fn schema(&self) -> &Tool {
        self.tool.schema()
    }

    fn speculative_tool(&self) -> Option<&dyn agent::agent_tool::SpeculativeTool> {
        if self.signal.is_cancelled() || !self.harness.speculative_exploration_allowed() {
            return None;
        }
        self.tool.speculative_tool()
    }

    fn validation_schema(&self) -> &Tool {
        self.tool.validation_schema()
    }
    fn hook_execution_schema(&self) -> &Tool {
        self.tool.hook_execution_schema()
    }
    fn label(&self) -> &str {
        self.tool.label()
    }
    fn execution_mode(&self) -> ToolExecutionMode {
        self.tool.execution_mode()
    }
    fn supports_early_argument_preparation(&self) -> bool {
        self.tool.supports_early_argument_preparation()
    }
    fn prepare_arguments(&self, args: serde_json::Value) -> Result<serde_json::Value, AgentError> {
        self.tool.prepare_arguments(args)
    }
    async fn execute(
        &self,
        tool_call_id: &str,
        params: serde_json::Value,
        signal: CancellationToken,
        on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        self.execute_with_dispatch(tool_call_id, params, signal, on_update, &|| {})
            .await
    }

    async fn execute_with_dispatch(
        &self,
        tool_call_id: &str,
        params: serde_json::Value,
        signal: CancellationToken,
        on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
        on_dispatch: &(dyn Fn() + Send + Sync),
    ) -> Result<AgentToolResult, AgentError> {
        if signal.is_cancelled() || self.signal.is_cancelled() {
            return Err(AgentError::Abort);
        }
        let parent = agent::tool_program::nested_parent();
        if parent.is_some()
            && serde_json::to_vec(&params).map_or(true, |bytes| bytes.len() > 1024 * 1024)
        {
            return Err(AgentError::tool("nested prepared arguments exceed 1 MiB"));
        }
        let checkpoint = if let Some(parent) = &parent {
            self.settle
                .start_nested_tool(
                    &self.harness,
                    parent,
                    tool_call_id,
                    &self.tool.schema().name,
                    &params,
                )
                .await
        } else {
            self.settle
                .start_tool(
                    &self.harness,
                    tool_call_id,
                    &self.tool.schema().name,
                    &params,
                )
                .await
        };
        if let Err(error) = checkpoint {
            let message = error.to_string();
            self.write_error
                .lock()
                .unwrap()
                .get_or_insert(message.clone());
            // Cancel the RUN, not only this call's child token. The existing
            // batch machinery still joins already executing parallel peers.
            self.signal.cancel();
            tracing::warn!(%error, tool_call_id, "refusing execution without a durable tool checkpoint");
            return Err(AgentError::tool(message));
        }
        // The native observation receives effective arguments only after the
        // existing Never-replay checkpoint has ACKed, still before effects. It
        // is not a substitute for that checkpoint or an execution authority.
        if parent.is_some() {
            if let Some(observation) = agent::tool_program_observation::current_observation() {
                if let Err(message) = observation.prepared(&params).await {
                    self.write_error
                        .lock()
                        .unwrap()
                        .get_or_insert(message.clone());
                    self.signal.cancel();
                    return Err(AgentError::tool(message));
                }
            }
        }
        // Cancellation may arrive during either storage await. Acknowledged
        // intent/prepared arguments are not proof execute was entered.
        if signal.is_cancelled() || self.signal.is_cancelled() {
            return Err(AgentError::Abort);
        }
        on_dispatch();
        let result = self
            .tool
            .execute(tool_call_id, params, signal, on_update)
            .await;
        if let Some(parent) = parent {
            if let Err(error) = self.harness.append_custom_entry("shob.tool_program.finished.v1", Some(serde_json::json!({"rootToolCallId":parent.root_id,"parentToolCallId":parent.parent_id,"requestId":tool_call_id,"isError":result.is_err()}))).await {
                self.signal.cancel();
                self.write_error.lock().unwrap().get_or_insert(error.to_string());
                // Preserve the actual effect result (including terminate/usage)
                // while the run reports the persistence failure separately.
            }
        }
        result
    }
}
