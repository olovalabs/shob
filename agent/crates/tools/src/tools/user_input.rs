use std::sync::Arc;

use agent::types::{AgentToolResult, TextContentOrImage, ToolExecutionMode, ToolResultPartial};
use agent::{AgentError, AgentTool};
use ai::types::{Schema, Tool};
use async_trait::async_trait;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

pub const QUESTION: &str = "ask_user";
pub const FORM: &str = "request_user_form";

pub struct UserInput {
    request: Tool,
    submission: Tool,
}

impl UserInput {
    pub fn create(name: &str) -> Arc<dyn AgentTool> {
        let options = json!({
            "type": "array", "maxItems": 8,
            "items": {"type": "string", "minLength": 1, "maxLength": 160}
        });
        let label = json!({"type": "string", "minLength": 1, "maxLength": 240});
        let (description, key, properties, required) = if name == QUESTION {
            (
                "Pause and ask the user one or more consequential questions. Offer choices when helpful. Set multiple to allow several choices. The user can also type an answer. Do not ask for credentials.",
                "questions",
                json!({"label": label, "options": options, "multiple": {"type": "boolean"}}),
                json!(["label"]),
            )
        } else {
            (
                "Pause and request structured input. Use this when several named fields are needed. Supports text, number, toggle, select, and multiselect. Supply options for select and multiselect. Do not ask for credentials.",
                "fields",
                json!({
                    "label": label, "options": options,
                    "type": {"type": "string", "enum": ["text", "number", "toggle", "select", "multiselect"]},
                    "required": {"type": "boolean"}
                }),
                json!(["label", "type"]),
            )
        };
        let mut schema = json!({
            "type": "object",
            "properties": {"title": {"type": "string", "minLength": 1, "maxLength": 120}},
            "required": ["title", key],
            "additionalProperties": false
        });
        schema["properties"][key] = json!({
            "type": "array", "minItems": 1, "maxItems": 6,
            "items": {
                "type": "object", "properties": properties, "required": required,
                "additionalProperties": false
            }
        });
        let request = Tool {
            name: name.into(),
            description: description.into(),
            parameters: Schema::new(schema),
            constrained_sampling: None,
        };
        // Only a host hook may turn a validated request into this payload.
        // The desktop composer submits [{field, value}, ...], including null
        // for unanswered optional fields and string arrays for multiselect.
        let submission = Tool {
            name: name.into(),
            description: String::new(),
            parameters: Schema::new(json!({
                "type": "object", "required": ["answer"], "additionalProperties": false,
                "properties": {"answer": {
                    "type": "array", "minItems": 1, "maxItems": 6,
                    "items": {
                        "type": "object", "required": ["field", "value"],
                        "additionalProperties": false,
                        "properties": {
                            "field": label,
                            "value": {
                                "type": ["string", "number", "boolean", "null", "array"],
                                "items": {"type": "string"}
                            }
                        }
                    }
                }}
            })),
            constrained_sampling: None,
        };
        Arc::new(Self {
            request,
            submission,
        })
    }
}

#[async_trait]
impl AgentTool for UserInput {
    fn schema(&self) -> &Tool {
        &self.request
    }

    fn hook_execution_schema(&self) -> &Tool {
        &self.submission
    }

    fn label(&self) -> &str {
        "User input"
    }

    fn execution_mode(&self) -> ToolExecutionMode {
        ToolExecutionMode::Sequential
    }

    async fn execute(
        &self,
        _: &str,
        params: Value,
        _: CancellationToken,
        _: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let answer = params
            .get("answer")
            .ok_or_else(|| AgentError::Tool("This session has no interactive composer.".into()))?;
        Ok(AgentToolResult {
            content: vec![TextContentOrImage::text(answer.to_string())],
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ai::schema::validate_tool_arguments_exact;

    #[tokio::test]
    async fn only_the_host_can_supply_composer_answers() {
        let submission = json!({"answer":[
            {"field":"name","value":"sample"},
            {"field":"count","value":0},
            {"field":"choice","value":["one","two"]},
            {"field":"allow","value":false},
            {"field":"optional","value":null}
        ]});
        for name in [QUESTION, FORM] {
            let tool = UserInput::create(name);
            assert!(validate_tool_arguments_exact(tool.validation_schema(), &submission).is_err());
            assert!(
                validate_tool_arguments_exact(tool.hook_execution_schema(), &submission).is_ok()
            );
            for bad in [
                json!({"answer":"bad"}),
                json!({"answer":[]}),
                json!({"answer":[{"field":"label"}]}),
                json!({"answer":[{"field":"x", "value":{}}]}),
            ] {
                assert!(validate_tool_arguments_exact(tool.hook_execution_schema(), &bad).is_err());
            }
            let result = tool
                .execute(
                    "id",
                    submission.clone(),
                    CancellationToken::new(),
                    Arc::new(|_| {}),
                )
                .await
                .unwrap();
            assert!(
                matches!(&result.content[0], TextContentOrImage::Text(t) if t.text == submission["answer"].to_string())
            );
        }
    }
}
