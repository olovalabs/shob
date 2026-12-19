use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

pub(crate) const TOOL: &str = "propose_plan";

pub(crate) fn native_revision(id: &str) -> bool {
    id.strip_prefix("shob-plan-")
        .or_else(|| id.strip_prefix("omp-plan-"))
        .is_some_and(|suffix| {
            suffix.len() == 64 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}
pub(crate) const PLACEHOLDER: &str = "Describe your task to generate a plan…";
pub(crate) const REVISION_PLACEHOLDER: &str = "No, and tell Shob what to do differently";
pub(crate) const MAX_MARKDOWN_BYTES: usize = 16 * 1024;

pub(crate) const ACP_INSTRUCTIONS: &str = "Shob Plan Mode is active. Inspect files using read-only tools. Do not edit, run shell commands, use browser tools, or request a mode switch. When ready, return the complete plan as your final answer, starting with a single Markdown H1 title. Include concrete ordered steps, tradeoffs, and how to verify the outcome. Shob will ask the user to approve it before implementation. If the user gives feedback, revise the plan; do not implement it.";

pub(crate) const INSTRUCTIONS: &str = "Plan Mode is active. Do not implement, edit, or run shell commands. Inspect relevant code with available read-only tools. Ask the user only when a decision cannot reasonably be inferred and would materially change the plan. Once decisions are resolved, call propose_plan by itself with Markdown starting with a single H1 title. Include the goal, concrete ordered steps, significant assumptions or tradeoffs, and how to verify the outcome. Make the plan actionable for another agent without another round of discovery. Do not emit the plan a second time as chat text. If the user gives feedback, revise the proposal rather than implementing it.";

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

    pub(crate) fn from_native(id: &str, markdown: &str) -> Option<Self> {
        if !native_revision(id) || markdown.len() > MAX_MARKDOWN_BYTES || markdown.trim().is_empty()
        {
            return None;
        }
        Some(Self {
            id: id.into(),
            markdown: markdown.into(),
        })
    }

    pub(crate) fn implementation_prompt(&self) -> String {
        format!(
            "Implement this approved plan. Follow its scope and run its verification steps. Report anything you could not verify.\n\n{}",
            self.markdown
        )
    }
}

pub(crate) fn read_only(name: &str) -> bool {
    matches!(name, "read" | "find" | "grep" | "ls" | "glob")
}

// Native plan authors can write sandbox artifacts; their explorers cannot.
pub(crate) fn child_allowed(name: &str) -> bool {
    read_only(name) || matches!(name, "ast_grep" | "web_search" | "wait" | "yield")
}

pub(crate) fn allowed(planning: bool, name: &str) -> bool {
    if planning {
        read_only(name) || name == TOOL
    } else {
        name != TOOL
    }
}

pub(crate) fn tool_definition() -> Value {
    json!({
        "name": TOOL,
        "description": "Submit a finished Markdown proposal for approval in Shob Plan Mode. Does not implement it.",
        "inputSchema": {
            "type": "object",
            "required": ["markdown"],
            "additionalProperties": false,
            "properties": {"markdown": {"type": "string", "maxLength": MAX_MARKDOWN_BYTES}}
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_tool_policy_fails_closed() {
        for name in ["read", "grep", "find", "ls", "glob", TOOL] {
            assert!(allowed(true, name), "{name}");
        }
        for name in [
            "bash",
            "edit",
            "write",
            "batch",
            "codemode",
            "eval",
            "task",
            "lsp",
            "preview_browser",
            "custom",
            "mcp__example__write",
        ] {
            assert!(!allowed(true, name), "{name}");
        }
        assert!(!allowed(false, TOOL));
        assert!(allowed(false, "edit"));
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
