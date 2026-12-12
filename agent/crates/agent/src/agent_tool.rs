//! Mirrors the tool-definition portion of `packages/agent/src/types.ts`
//! (`AgentTool<TParameters, TDetails>`).
//!
//! TS `AgentTool` extends `Tool` with `label`, optional `prepareArguments`,
//! `execute`, and per-tool `executionMode`. The Rust port keeps the same shape:
//! a struct-less `#[async_trait]` `AgentTool` returning the public `Tool`
//! schema from `ai`. Tools are held behind `Arc<dyn AgentTool>` so the agent
//! can store + dispatch them without generics.
//!
//! The `execute` signature carries an `on_update` callback (`&dyn Fn`) for
//! streaming partial results. The loop wraps it with an
//! `accepting_updates: Arc<AtomicBool>` gate so calls made after `execute`
//! resolves are no-ops — the late-update suppression invariant (plan §5.3).

use ai::types::Tool;
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::error::AgentError;
use crate::types::{AgentToolResult, ToolExecutionMode, ToolResultPartial};
use std::sync::Arc;
pub mod background;
pub use background::SpeculativeTool;

/// A tool the agent can call. Mirrors TS `AgentTool<TParameters, TDetails>`.
///
/// Implementations are `Send + Sync` and conventionally held as
/// `Arc<dyn AgentTool>`. The loop looks up tools by `schema().name` matching a
/// `ToolCall::name`.
#[async_trait]
pub trait AgentTool: Send + Sync {
    /// The provider-facing tool definition (name, description, parameters schema).
    fn schema(&self) -> &Tool;

    /// Explicit opt-in, never inferred from a provider-facing tool name.
    fn speculative_tool(&self) -> Option<&dyn SpeculativeTool> {
        None
    }

    /// Runtime envelope validation. Composite tools may validate children independently
    /// while advertising a stricter schema to the provider.
    fn validation_schema(&self) -> &Tool {
        self.schema()
    }

    /// Contract for an explicit replacement returned by the authorization hook.
    /// A tool with a private host-supplied payload (e.g. a user's submitted
    /// answer) can declare it here without exposing it to the provider.
    fn hook_execution_schema(&self) -> &Tool {
        self.validation_schema()
    }

    /// Human-readable label for UI display.
    fn label(&self) -> &str;

    /// `Sequential` (default) is an exclusive barrier within a batch.
    /// Audited tools may opt into `Parallel` to overlap with adjacent parallel tools.
    fn execution_mode(&self) -> ToolExecutionMode {
        ToolExecutionMode::Sequential
    }

    /// Opt audited built-in readers into argument preparation on `ToolCallEnd`.
    /// The schema must be fixed and self-contained, and preparation must be
    /// deterministic, bounded, and free of I/O and other observable effects.
    /// This does not authorize execution or move any hooks before settlement.
    fn supports_early_argument_preparation(&self) -> bool {
        false
    }

    /// Optional compatibility shim for raw tool-call arguments before schema
    /// validation. Default is identity. Mirrors TS `prepareArguments`.
    fn prepare_arguments(&self, args: serde_json::Value) -> Result<serde_json::Value, AgentError> {
        Ok(args)
    }

    /// Report entry to execution, not intent. A host with a durable barrier
    /// defers this callback until its checkpoint and final cancel check pass.
    /// No await may intervene between the notification and execute.
    async fn execute_with_dispatch(
        &self,
        tool_call_id: &str,
        params: serde_json::Value,
        signal: CancellationToken,
        on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
        on_dispatch: &(dyn Fn() + Send + Sync),
    ) -> Result<AgentToolResult, AgentError> {
        if signal.is_cancelled() {
            return Err(AgentError::Abort);
        }
        on_dispatch();
        self.execute(tool_call_id, params, signal, on_update).await
    }

    /// Execute the tool call. Throw via `Err(AgentError)` on failure — the loop
    /// encodes the error message into an error `ToolResultMessage`.
    ///
    /// `on_update` streams partial results. It is passed as an `Arc<dyn Fn>`
    /// (not a borrow) so a tool may clone it into a background task that emits
    /// progress after `execute` has returned its main result — e.g. a bash tool
    /// whose throttled output flusher outlives the `await` point. Calls made
    /// after the loop has flipped its `accepting_updates` gate to false are
    /// silently dropped by the loop (late-update suppression, invariant §5.3);
    /// the tool never needs to track settlement itself.
    async fn execute(
        &self,
        tool_call_id: &str,
        params: serde_json::Value,
        signal: CancellationToken,
        on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct UnclassifiedTool(Tool);

    #[async_trait]
    impl AgentTool for UnclassifiedTool {
        fn schema(&self) -> &Tool {
            &self.0
        }

        fn label(&self) -> &str {
            "unclassified"
        }

        async fn execute(
            &self,
            _: &str,
            _: serde_json::Value,
            _: CancellationToken,
            _: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
        ) -> Result<AgentToolResult, AgentError> {
            unreachable!("execution policy does not execute the tool")
        }
    }

    #[test]
    fn unclassified_tools_are_exclusive_by_default() {
        let tool = UnclassifiedTool(Tool {
            name: "unclassified".into(),
            description: String::new(),
            parameters: ai::types::Schema::new(serde_json::json!({"type": "object"})),
            constrained_sampling: None,
        });
        assert_eq!(tool.execution_mode(), ToolExecutionMode::Sequential);
    }
}
