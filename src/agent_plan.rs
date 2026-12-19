use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    rc::Rc,
};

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

pub(crate) const REVIEW_PREFIX: &str = "Revise plan [";
pub(crate) const MAX_REVIEW_BYTES: usize = 64 * 1024;
pub(crate) const STALE_REVIEW: &str = "This feedback belongs to a different plan revision. Review the latest plan or remove the revision header to send general feedback.";

// The composer is the sole durable copy of unsent comments. The tab only projects it.
#[derive(Default)]
pub(crate) struct View {
    pub previous: Option<usize>,
    pub next: Option<usize>,
    pub number: usize,
    pub total: usize,
    pub show_lines: bool,
    pub review: Option<Review>,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Change {
    Same,
    Added,
    Removed,
}

pub(crate) struct Line {
    pub number: usize,
    pub change: Change,
    pub text: gpui::SharedString,
}

pub(crate) struct Review {
    pub rows: Rc<[Line]>,
    pub list: gpui::ListState,
    pub comments: Rc<BTreeMap<usize, gpui::SharedString>>,
}

fn review_body<'a>(draft: &'a str, revision: &str) -> Result<&'a str, &'static str> {
    if draft.len() > MAX_REVIEW_BYTES {
        return Err("Keep plan feedback below 64 KiB.");
    }
    let draft = draft.trim_start();
    let (header, body) = draft.split_once('\n').unwrap_or((draft, ""));
    if header
        .trim_end_matches('\r')
        .strip_prefix(REVIEW_PREFIX)
        .and_then(|header| header.strip_suffix(']'))
        != Some(revision)
    {
        return Err(STALE_REVIEW);
    }
    Ok(body)
}

fn comment(line: &str) -> Option<(usize, &str)> {
    let (index, body) = line.strip_prefix("[Line ")?.split_once(']')?;
    if index.is_empty() || !index.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((index.parse().ok()?, body.trim()))
}

pub(crate) fn validate_review(
    draft: &str,
    revision: &str,
    markdown: &str,
) -> Result<(), &'static str> {
    let body = review_body(draft, revision)?;
    if body.trim().is_empty() {
        return Err("Enter feedback before requesting a revision.");
    }
    let line_count = markdown.lines().count();
    let mut targets = BTreeSet::new();
    for line in body.lines().filter(|line| line.starts_with("[Line ")) {
        let Some((target, text)) = comment(line) else {
            return Err("Use a plan line number for inline feedback.");
        };
        if !(1..=line_count).contains(&target) {
            return Err("A comment points outside this plan. Choose another line.");
        }
        if !targets.insert(target) {
            return Err("Combine comments on the same plan line before submitting.");
        }
        if text.is_empty() {
            return Err("Complete or remove the empty line comment.");
        }
    }
    Ok(())
}

pub(crate) fn edit_comment(
    draft: &str,
    revision: &str,
    target: usize,
    remove: bool,
) -> Result<(String, usize), &'static str> {
    if draft.len() > MAX_REVIEW_BYTES {
        return Err("Keep plan feedback below 64 KiB.");
    }
    let mut text = if draft.trim_start().starts_with(REVIEW_PREFIX) {
        review_body(draft, revision)?;
        draft.to_owned()
    } else {
        format!("{REVIEW_PREFIX}{revision}]\n{draft}")
    };
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let end = start + line.len();
        if comment(line).is_some_and(|(n, _)| n == target) {
            if remove {
                text.replace_range(start..end, "");
                let body = review_body(&text, revision)?;
                let rest = if body.lines().any(|line| comment(line).is_some()) {
                    text
                } else {
                    body.to_owned()
                };
                let cursor = rest.len();
                return Ok((rest, cursor));
            }
            let cursor = start + line.trim_end_matches(['\r', '\n']).len();
            return Ok((text, cursor));
        }
        start = end;
    }
    if remove {
        return Err(STALE_REVIEW);
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
    use std::fmt::Write;
    write!(text, "[Line {target}] ").unwrap();
    if text.len() > MAX_REVIEW_BYTES {
        return Err("Keep plan feedback below 64 KiB.");
    }
    let cursor = text.len();
    Ok((text, cursor))
}

impl Review {
    pub fn new(markdown: &str, previous: Option<&str>) -> Self {
        let rows = review_lines(markdown, previous);
        let list = gpui::ListState::new(rows.len(), gpui::ListAlignment::Top, gpui::px(128.));
        Self {
            rows: rows.into(),
            list,
            comments: Default::default(),
        }
    }

    pub fn sync(&mut self, draft: &str, revision: &str) -> bool {
        let body = review_body(draft, revision).unwrap_or_default();
        if body.is_empty() && self.comments.is_empty() {
            return false;
        }
        let comments = body
            .lines()
            .filter_map(comment)
            .map(|(number, text)| (number, gpui::SharedString::from(text.to_owned())))
            .collect();
        if *self.comments == comments {
            return false;
        }
        self.comments = Rc::new(comments);
        true
    }
}

fn review_lines(markdown: &str, previous: Option<&str>) -> Vec<Line> {
    let old: Vec<_> = previous.unwrap_or_default().lines().collect();
    let mut positions = HashMap::<_, Vec<usize>>::new();
    for (i, line) in old.iter().enumerate() {
        positions.entry(*line).or_default().push(i);
    }
    let mut rows = Vec::new();
    let removed = |range: std::ops::Range<usize>, rows: &mut Vec<Line>| {
        rows.extend(range.map(|i| Line {
            number: i + 1,
            change: Change::Removed,
            text: old[i].to_owned().into(),
        }));
    };
    let mut cursor = 0;
    for (i, line) in markdown.lines().enumerate() {
        // Match forward only. Even a plan made of repeated lines stays O(n log n).
        let matched = positions
            .get(line)
            .and_then(|indices| indices.get(indices.partition_point(|index| *index < cursor)));
        let change = if let Some(&index) = matched {
            removed(cursor..index, &mut rows);
            cursor = index + 1;
            Change::Same
        } else if previous.is_some() {
            Change::Added
        } else {
            Change::Same
        };
        rows.push(Line {
            number: i + 1,
            change,
            text: line.to_owned().into(),
        });
    }
    removed(cursor..old.len(), &mut rows);
    rows
}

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
    fn line_feedback_preserves_general_text_and_is_bound_to_its_revision() {
        let (draft, _) = edit_comment("Keep café", "plan-1", 2, false).unwrap();
        assert!(validate_review(&draft, "plan-1", "# Test\ntext").is_err());
        let draft = draft + "Use UTF-8";
        assert_eq!(
            edit_comment(&draft, "plan-1", 2, false).unwrap().1,
            draft.len()
        );
        assert!(validate_review(&draft, "plan-2", "# Test\ntext").is_err());
        assert!(validate_review(&draft, "plan-1", "# Test").is_err());
        assert!(edit_comment(&draft, "plan-2", 2, false).is_err());
        let (draft, _) = edit_comment(&draft, "plan-1", 1, false).unwrap();
        let draft = draft + "Rename";
        validate_review(&draft, "plan-1", "# Test\ntext").unwrap();
        for invalid in ["[Line 2] Duplicate", "[Line abc] Malformed"] {
            assert!(
                validate_review(&format!("{draft}\n{invalid}"), "plan-1", "# Test\ntext").is_err()
            );
        }
        assert!(
            validate_review(
                "  Revise plan [plan-1]\r\n[Line 1] Update",
                "plan-1",
                "# Test"
            )
            .is_ok()
        );
        let (draft, _) = edit_comment(&draft, "plan-1", 2, true).unwrap();
        assert!(draft.ends_with("[Line 1] Rename"));
        let (draft, _) = edit_comment(&draft, "plan-1", 1, true).unwrap();
        assert_eq!(draft.trim_end(), "Keep café");
    }

    #[test]
    fn changed_lines_keep_their_own_revision_coordinates() {
        let rows = review_lines("a\nz\nb\nb", Some("a\nx\ny\nb\nb"));
        let current: Vec<_> = rows
            .iter()
            .filter(|row| row.change != Change::Removed)
            .map(|row| (row.number, row.text.as_str()))
            .collect();
        assert_eq!(current, [(1, "a"), (2, "z"), (3, "b"), (4, "b")]);
        assert!(
            rows.iter()
                .any(|row| row.change == Change::Added && row.number == 2)
        );
        assert!(
            rows.iter()
                .any(|row| row.change == Change::Removed && row.number == 3)
        );
    }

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
