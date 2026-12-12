//! Tree-sitter queries with one explicitly selected capture. Edits only replace
//! complete, non-overlapping captures from an untruncated query result.

use std::fmt::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent::agent_tool::AgentTool;
use agent::error::AgentError;
use agent::types::{AgentToolResult, TextContentOrImage, ToolResultPartial};
use ai::types::Tool;
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;
use tree_sitter::{
    ParseOptions, Parser, Query, QueryCursor, QueryCursorOptions, Range, StreamingIterator, Tree,
};

use super::edit_many::{
    invalid, schema, source, tool_error, Change, Mutations, Source, MAX_EDITS, MAX_EDIT_BYTES,
};
use super::structure::language;
use super::tool_context::ExecutionToolContext;
use crate::{ExecutionEnv, FileError};

const MAX_QUERY_BYTES: usize = 2048;
const MAX_OUTPUT_BYTES: usize = 32 * 1024;
const MAX_QUERY_MATCHES: usize = 4096;

#[derive(Deserialize, JsonSchema)]
struct Target {
    /// Existing Rust, JavaScript, Python, TypeScript or TSX file inside the workspace.
    path: String,
    /// Tree-sitter S-expression, e.g. ((function_item name: (identifier) @name) (#eq? @name "old")).
    query: String,
    /// Name of the capture to select, e.g. name for @name.
    capture: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct AstEditInput {
    #[serde(flatten)]
    target: Target,
    /// Exact current text of every selected node, copied from ast_grep.
    old_text: String,
    /// Literal replacement (no interpolation).
    new_text: String,
    /// Required number of selected nodes. Defaults to 1, maximum 128.
    count: Option<usize>,
}

struct AstGrepTool {
    schema: Tool,
    env: Arc<dyn ExecutionEnv>,
}

struct AstEditTool {
    schema: Tool,
    mutations: Mutations,
}

pub fn create_ast_grep_tool(env: Arc<dyn ExecutionEnv>) -> Arc<dyn AgentTool> {
    Arc::new(AstGrepTool {
        schema: schema::<Target>("ast_grep", "Search one workspace file (up to 1 MiB) using a Tree-sitter query and a named capture. Returns up to 128 node previews with 1-based line and byte-column ranges. Use #eq? or #match? to narrow results before ast_edit."),
        env,
    })
}

pub fn create_ast_edit_tool(context: &ExecutionToolContext) -> Arc<dyn AgentTool> {
    Arc::new(AstEditTool {
        schema: schema::<AstEditInput>("ast_edit", "Replace a named Tree-sitter capture in one workspace file. Preview with ast_grep first. All selected nodes must match oldText exactly and the expected count; overlapping nodes, syntax errors and incomplete results abort the edit."),
        mutations: Mutations::new(context),
    })
}

struct Budget<'a> {
    signal: &'a CancellationToken,
    deadline: Instant,
}

impl Budget<'_> {
    fn stopped(&self) -> bool {
        self.signal.is_cancelled() || Instant::now() >= self.deadline
    }

    fn check(&self) -> Result<(), FileError> {
        if self.signal.is_cancelled() {
            Err(FileError::aborted())
        } else if self.stopped() {
            Err(invalid("Tree-sitter query time limit exceeded"))
        } else {
            Ok(())
        }
    }

    fn parse(&self, parser: &mut Parser, text: &str) -> Result<Tree, FileError> {
        let mut stop = |_: &tree_sitter::ParseState| self.stopped();
        let tree = parser.parse_with_options(
            &mut |offset, _| &text.as_bytes()[offset..],
            None,
            Some(ParseOptions::new().progress_callback(&mut stop)),
        );
        self.check()?;
        tree.ok_or_else(|| invalid("Tree-sitter could not parse this file"))
    }
}

struct Matches {
    ranges: Vec<Range>,
    truncated: bool,
    syntax_errors: bool,
}

impl Target {
    fn search(&self, text: &str, budget: &Budget<'_>) -> Result<(Parser, Matches), FileError> {
        budget.check()?;
        if self.query.len() > MAX_QUERY_BYTES || self.capture.len() > 128 {
            return Err(invalid(
                "Maximum query size is 2048 bytes; capture name is limited to 128 bytes",
            ));
        }
        let lang = language(Path::new(&self.path))
            .ok_or_else(|| invalid("Unsupported file type for Tree-sitter"))?;
        let query = Query::new(&lang, &self.query)
            .map_err(|e| invalid(format!("Invalid Tree-sitter query: {e}")))?;
        if (0..query.pattern_count()).any(|i| {
            !query.general_predicates(i).is_empty()
                || !query.property_predicates(i).is_empty()
                || !query.property_settings(i).is_empty()
        }) {
            return Err(invalid("Only Tree-sitter text predicates are supported"));
        }
        let capture = self.capture.strip_prefix('@').unwrap_or(&self.capture);
        let index = query
            .capture_index_for_name(capture)
            .ok_or_else(|| invalid(format!("Query has no @{capture} capture")))?;
        let mut parser = Parser::new();
        parser
            .set_language(&lang)
            .map_err(|e| invalid(e.to_string()))?;
        let tree = budget.parse(&mut parser, text)?;
        let root = tree.root_node();
        let mut result = Matches {
            ranges: Vec::new(),
            truncated: false,
            syntax_errors: root.has_error(),
        };
        let mut cursor = QueryCursor::new();
        cursor.set_match_limit(256);
        let mut stop = |_: &tree_sitter::QueryCursorState| budget.stopped();
        let mut matches = cursor.matches_with_options(
            &query,
            root,
            text.as_bytes(),
            QueryCursorOptions::new().progress_callback(&mut stop),
        );
        let mut seen = 0;
        'search: while let Some(m) = matches.next() {
            budget.check()?;
            seen += 1;
            if seen > MAX_QUERY_MATCHES {
                result.truncated = true;
                break;
            }
            for node in m.nodes_for_capture_index(index) {
                if result.ranges.len() == MAX_EDITS {
                    result.truncated = true;
                    break 'search;
                }
                result.ranges.push(node.range());
            }
        }
        drop(matches);
        budget.check()?;
        result.truncated |= cursor.did_exceed_match_limit();
        Ok((parser, result))
    }
}

impl Matches {
    fn preview(self, target: &Target, text: &str) -> AgentToolResult {
        let mut output = format!(
            "{} @{}\n",
            target.path,
            target.capture.trim_start_matches('@')
        );
        let mut shown = 0;
        let mut truncated = self.truncated;
        for range in self.ranges {
            let node = &text[range.start_byte..range.end_byte];
            let end = node.char_indices().nth(240).map_or(node.len(), |(i, _)| i);
            let mark = if end < node.len() { "…" } else { "" };
            let start = range.start_point;
            let finish = range.end_point;
            let previous = output.len();
            let _ = writeln!(
                output,
                "{}:{}-{}:{}: {}{mark}",
                start.row + 1,
                start.column + 1,
                finish.row + 1,
                finish.column + 1,
                &node[..end]
            );
            if output.len() > MAX_OUTPUT_BYTES - 128 {
                output.truncate(previous);
                truncated = true;
                break;
            }
            shown += 1;
        }
        if truncated {
            output.push_str("Results truncated. Narrow the query.\n");
        } else if shown == 0 {
            output.push_str("No matches.\n");
        }
        if self.syntax_errors {
            output.push_str("Source contains syntax errors.\n");
        }
        AgentToolResult {
            content: vec![TextContentOrImage::text(output)],
            details: serde_json::json!({"matches": shown, "truncated": truncated, "syntax_errors": self.syntax_errors}),
            ..Default::default()
        }
    }
}

impl AstEditInput {
    fn prepare(self, original: Source, budget: &Budget<'_>) -> Result<Change, FileError> {
        let expected = self.count.unwrap_or(1);
        if !(1..=MAX_EDITS).contains(&expected)
            || self.old_text.is_empty()
            || self.old_text.len() + self.new_text.len() > MAX_EDIT_BYTES
        {
            return Err(invalid(
                "Expected 1–128 replacements, nonempty oldText and at most 256 KiB of edit text",
            ));
        }
        let (mut parser, matches) = self.target.search(&original.text, budget)?;
        if matches.syntax_errors || matches.truncated {
            return Err(invalid(
                "Cannot edit with syntax errors or incomplete query results",
            ));
        }
        if matches.ranges.len() != expected {
            return Err(invalid(format!(
                "Expected {expected} captures, found {}",
                matches.ranges.len()
            )));
        }
        let mut edits = Vec::with_capacity(expected);
        for range in matches.ranges {
            let span = range.start_byte..range.end_byte;
            if original.text.get(span.clone()) != Some(self.old_text.as_str()) {
                return Err(invalid(format!(
                    "Capture on line {} does not match oldText",
                    range.start_point.row + 1
                )));
            }
            edits.push((span, self.new_text.as_str()));
        }
        let change = original.replace(edits)?;
        if budget
            .parse(&mut parser, &change.after)?
            .root_node()
            .has_error()
        {
            return Err(invalid("Replacement would introduce syntax errors"));
        }
        Ok(change)
    }
}

async fn on_worker<T: Send + 'static>(
    signal: CancellationToken,
    run: impl FnOnce(&Budget<'_>) -> Result<T, FileError> + Send + 'static,
) -> Result<T, AgentError> {
    let cancel = signal.child_token();
    let _cancel_on_drop = cancel.clone().drop_guard();
    tokio::task::spawn_blocking(move || {
        run(&Budget {
            signal: &cancel,
            deadline: Instant::now() + Duration::from_secs(2),
        })
    })
    .await
    .map_err(|e| AgentError::Tool(format!("Tree-sitter worker failed: {e}")))?
    .map_err(tool_error)
}

#[async_trait]
impl AgentTool for AstGrepTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }
    fn label(&self) -> &str {
        "ast_grep"
    }
    async fn execute(
        &self,
        _id: &str,
        params: serde_json::Value,
        signal: CancellationToken,
        _on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let target: Target = serde_json::from_value(params)
            .map_err(|e| AgentError::Validation(format!("Invalid ast_grep input: {e}")))?;
        let original = source(self.env.as_ref(), &target.path, &signal)
            .await
            .map_err(tool_error)?;
        on_worker(signal, move |budget| {
            let (_, matches) = target.search(&original.text, budget)?;
            Ok(matches.preview(&target, &original.text))
        })
        .await
    }
}

#[async_trait]
impl AgentTool for AstEditTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }
    fn label(&self) -> &str {
        "ast_edit"
    }
    async fn execute(
        &self,
        _id: &str,
        params: serde_json::Value,
        signal: CancellationToken,
        _on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let input: AstEditInput = serde_json::from_value(params)
            .map_err(|e| AgentError::Validation(format!("Invalid ast_edit input: {e}")))?;
        let env = self.mutations.env().await.map_err(tool_error)?;
        let original = source(env, &input.target.path, &signal)
            .await
            .map_err(tool_error)?;
        let change = on_worker(signal.clone(), move |budget| {
            input.prepare(original, budget)
        })
        .await?;
        self.mutations
            .commit(vec![change], signal)
            .await
            .map_err(tool_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileSystem, InMemoryExecutionEnv};
    use serde_json::json;

    #[tokio::test]
    async fn edits_only_selected_declarations_and_rejects_stale_or_invalid_replacements() {
        let env = Arc::new(InMemoryExecutionEnv::with_cwd("/project".into()));
        let original = "// old\nfn old() {}\nfn keep() { old(); }\n";
        env.seed_file("/project/lib.rs", original.as_bytes().to_vec())
            .await;
        let grep = create_ast_grep_tool(env.clone());
        let edit = create_ast_edit_tool(&ExecutionToolContext::new(env.clone(), Some(env.clone())));
        let mut input = json!({
            "path":"lib.rs",
            "query":"((function_item name: (identifier) @name) (#eq? @name \"old\"))",
            "capture":"name"
        });
        let result = grep
            .execute(
                "id",
                input.clone(),
                CancellationToken::new(),
                Arc::new(|_| {}),
            )
            .await
            .unwrap();
        assert_eq!(result.details["matches"], 1);
        for (old, new, count) in [("stale", "new", 1), ("old", "new", 2), ("old", "}", 1)] {
            input["oldText"] = old.into();
            input["newText"] = new.into();
            input["count"] = count.into();
            assert!(edit
                .execute(
                    "id",
                    input.clone(),
                    CancellationToken::new(),
                    Arc::new(|_| {})
                )
                .await
                .is_err());
            assert_eq!(env.read_text_file("lib.rs", None).await.unwrap(), original);
        }
        input["newText"] = "new".into();
        edit.execute("id", input, CancellationToken::new(), Arc::new(|_| {}))
            .await
            .unwrap();
        assert_eq!(
            env.read_text_file("lib.rs", None).await.unwrap(),
            "// old\nfn new() {}\nfn keep() { old(); }\n"
        );
    }

    #[tokio::test]
    async fn truncated_queries_cannot_partially_edit_a_file() {
        let env = Arc::new(InMemoryExecutionEnv::new());
        let original = "foo()\n".repeat(MAX_EDITS + 1);
        env.seed_file("/app.py", original.as_bytes().to_vec()).await;
        let grep = create_ast_grep_tool(env.clone());
        let edit = create_ast_edit_tool(&ExecutionToolContext::new(env.clone(), Some(env.clone())));
        let mut input =
            json!({"path":"app.py","query":"(call function: (identifier) @name)","capture":"name"});
        let result = grep
            .execute(
                "id",
                input.clone(),
                CancellationToken::new(),
                Arc::new(|_| {}),
            )
            .await
            .unwrap();
        assert_eq!(result.details["truncated"], true);
        input["oldText"] = "foo".into();
        input["newText"] = "bar".into();
        input["count"] = MAX_EDITS.into();
        assert!(edit
            .execute("id", input, CancellationToken::new(), Arc::new(|_| {}))
            .await
            .is_err());
        assert_eq!(env.read_text_file("app.py", None).await.unwrap(), original);
    }
}
