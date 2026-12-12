use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

pub(crate) const TOOL: &str = "propose_plan";
pub(crate) const PLACEHOLDER: &str = "Describe your task to generate a plan…";
pub(crate) const REVISION_PLACEHOLDER: &str = "No, and tell Shob what to do differently";
pub(crate) const MAX_MARKDOWN_BYTES: usize = 16 * 1024;

pub(crate) const ACP_INSTRUCTIONS: &str = "Shob Plan Mode is active. Inspect files using read-only tools. Do not edit, run shell commands, use browser tools, or request a mode switch. When ready, return the complete plan as your final answer, starting with a single Markdown H1 title. Include concrete ordered steps, tradeoffs, and how to verify the outcome. Shob will ask the user to approve it before implementation. If the user gives feedback, revise the plan; do not implement it.";

pub(crate) const INSTRUCTIONS: &str = "Plan Mode is active. Do not implement, edit, or run shell commands. Inspect relevant code with read, grep, ast_grep, find and ls. Run independent lookups together. Use approved lsp navigation only when needed. Ask the user with ask_user only when a decision cannot reasonably be inferred and would materially change the plan. Once decisions are resolved, call propose_plan by itself with Markdown starting with a single H1 title. Include the goal, concrete ordered steps, significant assumptions or tradeoffs, and how to verify the outcome. Make the plan actionable for another agent without another round of discovery. Do not emit the plan a second time as chat text. If the user gives feedback, revise the proposal rather than implementing it.";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    pub markdown: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub id: String,
    pub cwd: PathBuf,
}

impl Proposal {
    pub(crate) fn new(markdown: &str) -> Result<Self, String> {
        let markdown = Self::validate(markdown)?;
        Ok(Self {
            id: crate::paths::uid("plan"),
            markdown: markdown.to_owned(),
        })
    }

    fn validate(markdown: &str) -> Result<&str, String> {
        let markdown = markdown.trim();
        if markdown.len() > MAX_MARKDOWN_BYTES {
            return Err("The plan must fit in 16 KiB.".into());
        }
        let Some((title, body)) = markdown.split_once('\n') else {
            return Err("The plan needs a Markdown H1 title and a body.".into());
        };
        if !title
            .strip_prefix("# ")
            .is_some_and(|title| !title.trim().is_empty())
            || body.trim().is_empty()
        {
            return Err("The plan needs a Markdown H1 title and a body.".into());
        }
        Ok(markdown)
    }

    pub(crate) fn from_tool_output(output: &str) -> Option<Self> {
        let (id, markdown) = output.split_once('\n')?;
        let suffix = id.strip_prefix("plan-")?;
        if suffix.is_empty()
            || suffix.len() > 48
            || !suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return None;
        }
        Some(Self {
            id: id.into(),
            markdown: Self::validate(markdown).ok()?.into(),
        })
    }

    pub(crate) fn implementation_prompt(&self) -> String {
        format!(
            "Implement this approved plan. Follow its scope and run its verification steps. Report anything you could not verify.\n\n{}",
            self.markdown
        )
    }
}

fn exploration_tool(name: &str) -> bool {
    matches!(name, "read" | "find" | "grep" | "ls")
}

pub(crate) fn allowed(planning: bool, name: &str, args: &Value) -> bool {
    if !planning {
        return name != TOOL;
    }
    if name == "batch" {
        return args["calls"].as_array().is_some_and(|calls| {
            !calls.is_empty()
                && calls
                    .iter()
                    .all(|call| call["tool"].as_str().is_some_and(exploration_tool))
        });
    }
    exploration_tool(name)
        || name == "ast_grep"
        || (name == "workbench" && args["action"] == "last_verification")
        || (name == "lsp"
            && matches!(
                args["action"].as_str(),
                Some(
                    "symbols"
                        | "workspace_symbols"
                        | "definition"
                        | "references"
                        | "hover"
                        | "implementations"
                        | "diagnostics"
                )
            ))
        || matches!(
            name,
            "codemode" | embedded::user_input::QUESTION | embedded::user_input::FORM | TOOL
        )
}

pub(crate) fn tool() -> embedded::HostTool {
    embedded::HostTool::new(
        embedded::ExternalToolDefinition {
            name: TOOL.into(),
            description: "Submit a finished Markdown proposal for approval in Shob Plan Mode. Does not implement it.".into(),
            input_schema: json!({
                "type": "object",
                "required": ["markdown"],
                "additionalProperties": false,
                "properties": {"markdown": {"type": "string", "maxLength": MAX_MARKDOWN_BYTES}}
            }),
        },
        |args: Value| Box::pin(async move {
            let proposal = Proposal::new(args["markdown"].as_str().unwrap_or_default())?;
            Ok(vec![embedded::TextContentOrImage::text(format!("{}\n{}", proposal.id, proposal.markdown))])
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_tool_policy_fails_closed() {
        assert!(allowed(true, "lsp", &json!({"action":"references"})));
        assert!(!allowed(true, "lsp", &json!({"action":"rename"})));
        assert!(allowed(
            true,
            "workbench",
            &json!({"action":"last_verification"})
        ));
        assert!(!allowed(
            true,
            "workbench",
            &json!({"action":"forget_verification"})
        ));
        for name in [
            "read", "grep", "ast_grep", "find", "ls", "codemode", "ask_user", TOOL,
        ] {
            assert!(allowed(true, name, &Value::Null), "{name}");
        }
        for name in [
            "bash",
            "edit",
            "edit_many",
            "ast_edit",
            "eval",
            "write",
            "batch",
            "task",
            "preview_browser",
            "custom",
        ] {
            assert!(!allowed(true, name, &Value::Null), "{name}");
        }
        assert!(allowed(
            true,
            "batch",
            &json!({"calls":[{"tool":"grep"},{"tool":"read"}]})
        ));
        for child in ["bash", "write", "output", "batch", TOOL, "custom"] {
            assert!(!allowed(
                true,
                "batch",
                &json!({"calls":[{"tool":"read"},{"tool":child}]})
            ));
        }
        assert!(!allowed(false, TOOL, &Value::Null));
        assert!(allowed(false, "edit", &Value::Null));
    }

    #[test]
    fn proposals_are_bounded_artifacts_with_distinct_revision_ids() {
        assert!(Proposal::new("# Missing body").is_err());
        assert!(Proposal::new("Not a title\nBody").is_err());
        assert!(Proposal::new(&format!("# Title\n{}", "é".repeat(MAX_MARKDOWN_BYTES))).is_err());
        let text = "# Title\n1. Make the change.\n2. Run the checks.";
        let proposal = Proposal::new(text).unwrap();
        assert_ne!(proposal.id, Proposal::new(text).unwrap().id);
        assert!(proposal.implementation_prompt().ends_with(text));
    }
}
