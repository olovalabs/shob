//! Mirrors `packages/coding-agent/src/core/tools/grep.ts` — the built-in `grep`
//! `AgentTool`. Searches file contents for a regex/literal pattern and returns
//! matching lines with `file:line: text` (and optional `-line-` context lines).
//! Read-only — goes through the `FileSystem` trait so it runs against both
//! `OsExecutionEnv` and `InMemoryExecutionEnv`.
//!
//! Uses ripgrep's matcher and streaming searcher through the filesystem backend.
//! Native searches honor ignore rules without first snapshotting the whole tree.

use std::path::PathBuf;
use std::sync::Arc;

use agent::agent_tool::AgentTool;
use agent::error::AgentError;
use agent::types::{AgentToolResult, TextContentOrImage, ToolResultPartial};
use ai::types::Tool;
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::env::{ExecutionEnv, FileKind};
use crate::path_utils::resolve_read_tool_path;
use crate::search::{
    ContentSearch, ContentSearchMode, SearchGroup, MAX_SEARCH_CONTEXT, MAX_SEARCH_LIMIT,
};
use crate::tools::tool_context::ExecutionToolContext;
use crate::truncate::{
    format_size, TruncationLimit, TruncationResult, DEFAULT_MAX_BYTES, GREP_MAX_LINE_LENGTH,
};

const DEFAULT_FILES: u32 = 20;
const DEFAULT_PER_FILE: u32 = 10;
const SINGLE_FILE_LIMIT: u32 = 50;
const MAX_SELECTORS: usize = 64;

/// Input for the grep tool. Mirrors TS `GrepToolInput`. `camelCase` field names
/// match the TS wire schema (so `ignoreCase`/`ignore_case` deserialization lines
/// up with what the model emits).
#[derive(Debug, Clone, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrepInput {
    /// Regex or literal. Supply this or patterns.
    pub pattern: Option<String>,
    /// Match any of these patterns in one pass (up to 64, including pattern).
    pub patterns: Option<Vec<String>>,
    /// Directory or file to search (default: current directory).
    pub path: Option<String>,
    /// Additional files or directories in priority order (up to 64 total).
    pub paths: Option<Vec<String>>,
    /// Skip caches and resend the current results.
    pub fresh: Option<bool>,
    /// Filter files by glob pattern, e.g. `*.ts` or `**/*.spec.ts`.
    #[serde(default)]
    pub glob: Option<String>,
    /// Case-insensitive search (default false).
    #[serde(default)]
    pub ignore_case: Option<bool>,
    /// Treat pattern as a literal string instead of regex (default false).
    #[serde(default)]
    pub literal: Option<bool>,
    /// Default number of lines before and after each match (default 0).
    #[serde(default)]
    pub context: Option<u32>,
    /// Override context on the leading side of each match.
    #[serde(default)]
    pub before_context: Option<u32>,
    /// Override context on the trailing side of each match.
    #[serde(default)]
    pub after_context: Option<u32>,
    /// Maximum matching lines (files in compact modes), 1–10000. Overrides default budgets.
    pub limit: Option<u32>,
    /// Matching files per page (default 20 unless limit supplied).
    pub file_limit: Option<u32>,
    /// Content matches per file per round (default 10 in broad searches unless limit supplied).
    pub per_file_limit: Option<u32>,
    /// Output matching lines (content, default), filenames (files), or exact
    /// matching-line counts per file (count). Context applies only to content.
    #[serde(default)]
    pub mode: ContentSearchMode,
    /// Logical result offset (default 0). Reuse next_offset with unchanged
    /// inputs to continue. File contents are always rescanned.
    #[serde(default)]
    pub offset: u64,
}

/// Structured details for the grep tool. Mirrors TS `GrepToolDetails`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct GrepToolDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncation: Option<TruncationResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_limit_reached: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines_truncated: Option<bool>,
    pub mode: ContentSearchMode,
    pub offset: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
    pub returned_results: usize,
    pub returned_matches: u64,
    /// Observed matches, not a total; files mode stops at the first per file.
    pub scanned_matches: u64,
    pub scanned_files: usize,
    pub skipped_errors: usize,
    pub binary_files: usize,
    pub groups: Vec<SearchGroup>,
    pub per_file_limit_reached: bool,
    pub file_limit_reached: bool,
    pub display_bytes: usize,
    pub search_complete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counts_complete: Option<bool>,
    /// Truncation totals describe retained output, not unscanned content.
    pub totals_exact: bool,
}

/// Options for `create_grep_tool`. The TS tool carries an optional `operations`
/// bag for remote backends; the Rust port always uses the `FileSystem` trait, so
/// this is an empty forward-compat seam (parity with `ReadToolOptions`).
#[derive(Debug, Clone, Default)]
pub struct GrepToolOptions {}

/// The built-in `grep` tool. Holds an `Arc<dyn ExecutionEnv>` (read-only view).
pub struct GrepTool {
    schema: Tool,
    env: Arc<dyn ExecutionEnv>,
}

impl GrepTool {
    fn schema() -> Tool {
        let params = schemars::schema_for!(GrepInput);
        Tool {
            name: "grep".to_string(),
            description: format!(
                "Search file contents with ripgrep. mode=content returns matching lines with paths \
                 and line numbers (default), files returns each matching path once, and count returns \
                 matching-line counts per file. Native directory searches respect ignore rules. \
                 Use patterns for OR, paths for multiple roots. Grouped in breadth-first filename order: \
                 by default {DEFAULT_FILES} files per page and {DEFAULT_PER_FILE} lines per file before \
                 revisiting dense files ({SINGLE_FILE_LIMIT} for a single file). Explicit limit overrides defaults. \
                 Continue with offset=next_offset and unchanged inputs. Context may overlap; matches \
                 displayed as trailing context are consumed. Output capped at {kb}KB, {GREP_MAX_LINE_LENGTH} chars per line.",
                kb = DEFAULT_MAX_BYTES / 1024,
            ),
            parameters: ai::types::Schema::new(serde_json::to_value(params).unwrap_or_default()),
            constrained_sampling: None,
        }
    }
}

/// Build the `grep` tool from a context. Mirrors TS `createGrepTool`.
pub fn create_grep_tool(
    context: &ExecutionToolContext,
    options: Option<GrepToolOptions>,
) -> Arc<dyn AgentTool> {
    let _ = options; // forward-compat seam, no surface in v1
    Arc::new(GrepTool {
        schema: GrepTool::schema(),
        env: context.env().clone(),
    })
}

#[async_trait]
impl AgentTool for GrepTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }
    fn label(&self) -> &str {
        "grep"
    }
    fn execution_mode(&self) -> agent::ToolExecutionMode {
        agent::ToolExecutionMode::Parallel
    }

    fn supports_early_argument_preparation(&self) -> bool {
        true
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        params: serde_json::Value,
        signal: CancellationToken,
        _on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let input: GrepInput = serde_json::from_value(params)
            .map_err(|e| AgentError::Validation(format!("grep input invalid: {e}")))?;

        check_cancel(&signal)?;
        let cancel = Some(&signal);
        let patterns = selectors(input.pattern, input.patterns, "pattern")?;
        let paths = if input.path.is_none() && input.paths.is_none() {
            vec![".".into()]
        } else {
            selectors(input.path, input.paths, "path")?
        };
        let context = input.context.unwrap_or(0) as usize;
        let before_context = input.before_context.map_or(context, |lines| lines as usize);
        let after_context = input.after_context.map_or(context, |lines| lines as usize);
        for (name, value) in [
            ("limit", input.limit),
            ("fileLimit", input.file_limit),
            ("perFileLimit", input.per_file_limit),
        ] {
            if value.is_some_and(|n| n == 0 || n as usize > MAX_SEARCH_LIMIT) {
                return Err(AgentError::Validation(format!(
                    "grep {name} must be between 1 and {MAX_SEARCH_LIMIT}"
                )));
            }
        }
        if context.max(before_context).max(after_context) > MAX_SEARCH_CONTEXT {
            return Err(AgentError::Validation(format!(
                "grep context must not exceed {MAX_SEARCH_CONTEXT}"
            )));
        }

        let re = grep_regex::RegexMatcherBuilder::new()
            .case_insensitive(input.ignore_case.unwrap_or(false))
            .fixed_strings(input.literal.unwrap_or(false))
            .multi_line(true)
            .crlf(true)
            .build_many(&patterns)
            .map_err(|e| AgentError::Validation(format!("grep pattern invalid: {e}")))?;

        // Compile the optional glob filter. `has_separator` decides whether to
        // match the full relative path (`**/*.ts`) or just the basename (`*.ts`),
        // mirroring rg's basename-glob leniency.
        let glob: Option<(globset::GlobMatcher, bool)> = match input.glob.as_deref() {
            Some(g) if !g.is_empty() => {
                let compiled = globset::Glob::new(g)
                    .map_err(|e| AgentError::Validation(format!("grep glob invalid: {e}")))?
                    .compile_matcher();
                Some((compiled, g.contains('/')))
            }
            _ => None,
        };

        let mut roots = Vec::with_capacity(paths.len());
        for path in paths {
            let root = PathBuf::from(
                resolve_read_tool_path(&*self.env, &path, cancel)
                    .await
                    .map_err(file_err_to_agent)?,
            );
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        let search_path = roots.remove(0);
        let search_path = search_path.to_string_lossy();
        let content = input.mode == ContentSearchMode::Content;
        let single = input.limit.is_none()
            && content
            && roots.is_empty()
            && self
                .env
                .file_info(&search_path, cancel)
                .await
                .map_err(file_err_to_agent)?
                .kind
                != FileKind::Directory;
        let file_limit = input.file_limit.or(input.limit).unwrap_or(DEFAULT_FILES) as usize;
        let per_file_limit = if content {
            input
                .per_file_limit
                .or((input.limit.is_none() && !single).then_some(DEFAULT_PER_FILE))
        } else {
            None
        };
        let effective_limit = input.limit.map_or_else(
            || {
                if single {
                    SINGLE_FILE_LIMIT as usize
                } else if content {
                    (file_limit * per_file_limit.unwrap_or(DEFAULT_PER_FILE) as usize)
                        .min(MAX_SEARCH_LIMIT)
                } else {
                    file_limit
                }
            },
            |limit| limit as usize,
        );
        if input.offset.checked_add(effective_limit as u64).is_none() {
            return Err(AgentError::Validation(
                "grep offset plus limit overflows".into(),
            ));
        }
        let display_base = if roots.is_empty() {
            None
        } else {
            Some(
                self.env
                    .absolute_path(".", cancel)
                    .await
                    .map_err(file_err_to_agent)?,
            )
        };

        let result = self
            .env
            .search_contents(
                &search_path,
                ContentSearch {
                    matcher: re,
                    glob,
                    before_context,
                    after_context,
                    limit: effective_limit,
                    mode: input.mode,
                    offset: input.offset,
                    other_roots: roots,
                    display_base,
                    per_file_limit: per_file_limit.map(u64::from),
                    file_limit,
                    fresh: input.fresh.unwrap_or(false),
                },
                cancel,
            )
            .await
            .map_err(file_err_to_agent)?;
        check_cancel(&signal)?;
        let has_more = result.next_offset.is_some();
        let match_limit_reached = result.returned_results >= effective_limit
            && (has_more || input.mode == ContentSearchMode::Content);
        let mut output = if result.lines.is_empty() {
            if input.offset == 0 {
                "No matches found"
            } else {
                "No more matches found"
            }
            .to_owned()
        } else {
            result.lines.join("\n")
        };
        let complete = !has_more
            && !result.partial_counts
            && result.skipped_errors == 0
            && result.binary_files == 0;
        let mut details = GrepToolDetails {
            truncation: None,
            match_limit_reached: None,
            lines_truncated: result.lines_truncated.then_some(true),
            mode: input.mode,
            offset: input.offset,
            next_offset: result.next_offset,
            returned_results: result.returned_results,
            returned_matches: result.matches,
            scanned_matches: result.scanned_matches,
            scanned_files: result.scanned_files,
            skipped_errors: result.skipped_errors,
            binary_files: result.binary_files,
            groups: result.groups,
            per_file_limit_reached: result.per_file_limit_reached,
            file_limit_reached: result.file_limit_reached,
            display_bytes: 0,
            search_complete: complete,
            counts_complete: (input.mode == ContentSearchMode::Count).then_some(
                !result.partial_counts && result.skipped_errors == 0 && result.binary_files == 0,
            ),
            totals_exact: input.offset == 0
                && complete
                && !result.lines_truncated
                && input.mode != ContentSearchMode::Files,
        };
        let mut notices: Vec<String> = Vec::new();
        if match_limit_reached {
            let unit = if input.mode == ContentSearchMode::Content {
                "matches"
            } else {
                "files"
            };
            notices.push(format!("{effective_limit} {unit} limit reached"));
            details.match_limit_reached = Some(effective_limit as u32);
        }
        if result.byte_limit_reached {
            notices.push(format!(
                "{} limit reached; retained-output totals only",
                format_size(DEFAULT_MAX_BYTES)
            ));
            details.truncation = Some(TruncationResult {
                content: output.clone(),
                truncated: true,
                truncated_by: Some(TruncationLimit::Bytes),
                total_lines: result.lines.len(),
                total_bytes: result.bytes,
                output_lines: result.lines.len(),
                output_bytes: result.bytes,
                last_line_partial: false,
                first_line_exceeds_limit: false,
                max_lines: usize::MAX,
                max_bytes: DEFAULT_MAX_BYTES,
            });
            details.totals_exact = false;
        }
        if result.lines_truncated {
            notices.push(format!(
                "Some lines truncated to {GREP_MAX_LINE_LENGTH} chars. Use read tool to see full lines"
            ));
        }
        if result.per_file_limit_reached {
            notices.push("More matches deferred by the per-file limit".into());
        }
        if result.file_limit_reached {
            notices.push(format!("{file_limit} file limit reached"));
        }
        if result.skipped_errors > 0 {
            notices.push(format!(
                "Incomplete coverage: {} traversal or read errors",
                result.skipped_errors
            ));
        }
        if let Some(offset) = result.next_offset {
            notices.push(format!("Continue with offset={offset} (unchanged inputs)"));
        }
        if !notices.is_empty() {
            output.push_str(&format!("\n\n[{}]", notices.join(". ")));
        }
        details.display_bytes = output.len();
        Ok(AgentToolResult {
            content: vec![TextContentOrImage::text(output)],
            details: serde_json::to_value(&details).unwrap_or(serde_json::Value::Null),
            ..Default::default()
        })
    }
}

fn selectors(
    first: Option<String>,
    many: Option<Vec<String>>,
    name: &str,
) -> Result<Vec<String>, AgentError> {
    let mut values = many.unwrap_or_default();
    if !(1..=MAX_SELECTORS).contains(&(values.len() + usize::from(first.is_some()))) {
        return Err(AgentError::Validation(format!(
            "grep requires 1–{MAX_SELECTORS} {name}s"
        )));
    }
    if let Some(first) = first {
        values.insert(0, first);
    }
    Ok(values)
}

fn check_cancel(signal: &CancellationToken) -> Result<(), AgentError> {
    if signal.is_cancelled() {
        return Err(file_err_to_agent(crate::error::FileError::aborted()));
    }
    Ok(())
}

/// Map a `FileError` into an `AgentError::Tool` (same shape as `read.rs`).
fn file_err_to_agent(e: crate::error::FileError) -> AgentError {
    AgentError::Tool(e.to_string())
}
