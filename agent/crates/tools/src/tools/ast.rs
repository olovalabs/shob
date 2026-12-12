//! Tree-sitter queries with one explicitly selected capture. Edits only replace
//! complete, non-overlapping captures from an untruncated query result.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent::agent_tool::AgentTool;
use agent::error::AgentError;
use agent::types::{AgentToolResult, TextContentOrImage, ToolResultPartial};
use ai::types::Tool;
use async_trait::async_trait;
use globset::GlobBuilder;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;
use tree_sitter::{
    Language, ParseOptions, Parser, Query, QueryCursor, QueryCursorOptions, Range,
    StreamingIterator, Tree,
};

use super::edit_many::{
    invalid, schema, source, tool_error, Change, Mutations, Source, MAX_EDITS, MAX_EDIT_BYTES,
};
use super::structure::language;
use super::tool_context::ExecutionToolContext;
use crate::env::FileKind;
use crate::{ExecutionEnv, FileError, FileErrorCode};

const TIME_LIMIT: Duration = Duration::from_secs(2);
const MAX_QUERY_BYTES: usize = 2048;
const MAX_OUTPUT_BYTES: usize = 32 * 1024;
const MAX_QUERY_MATCHES: usize = 4096;
const MAX_ROOTS: usize = 64;
const MAX_WALK_ENTRIES: usize = 16_384;
const MAX_FILES: usize = 256;
const MAX_TOTAL_BYTES: usize = 8 * 1024 * 1024;

#[derive(Deserialize, JsonSchema)]
struct Selection {
    /// Tree-sitter S-expression, e.g. ((function_item name: (identifier) @name) (#eq? @name "old")).
    query: String,
    /// Name of the capture to select, e.g. name for @name.
    capture: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Grammar {
    #[serde(alias = "rs")]
    Rust,
    #[serde(alias = "js")]
    Javascript,
    #[serde(alias = "py")]
    Python,
    #[serde(alias = "ts")]
    Typescript,
    Tsx,
}

impl Grammar {
    fn language(&self) -> Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Javascript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Typescript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
        }
    }
}

#[derive(Deserialize, JsonSchema)]
struct AstGrepInput {
    #[serde(flatten)]
    selection: Selection,
    /// Workspace file or directory. Use "." for the workspace.
    path: Option<String>,
    /// Additional workspace files or directories, up to 64 roots total.
    paths: Option<Vec<String>>,
    /// Filter basenames (*.rs) or workspace-relative paths (src/**/*.rs). Alone, searches ".".
    glob: Option<String>,
    /// Force one grammar on all selected files. By default infer from file extensions.
    #[serde(alias = "lang")]
    language: Option<Grammar>,
    /// Number of captures to skip (0–4096). Use next_offset to continue the same search.
    offset: Option<usize>,
    /// Maximum number of previews across all files (1–128, default 128).
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AstEditInput {
    /// Existing Rust, JavaScript, Python, TypeScript or TSX file inside the workspace.
    path: String,
    #[serde(flatten)]
    selection: Selection,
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
        schema: schema::<AstGrepInput>("ast_grep", "Search workspace files with a Tree-sitter query and named capture. Provide path, paths or glob. Returns up to 128 previews in path order with 1-based line and byte-column ranges. Skips symlinks, .git, node_modules and target while walking. Up to 256 files, 1 MiB each, 8 MiB total. Use #eq? or #match? to narrow results before single-file ast_edit."),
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
    has_more: bool,
    syntax_errors: bool,
}

struct Compiled {
    parser: Parser,
    query: Query,
    index: u32,
}

impl Selection {
    fn validate(&self) -> Result<(), FileError> {
        if self.query.len() > MAX_QUERY_BYTES || self.capture.len() > 128 {
            return Err(invalid(
                "Maximum query size is 2048 bytes; capture name is limited to 128 bytes",
            ));
        }
        if self.query.trim().is_empty() || self.capture.trim_start_matches('@').trim().is_empty() {
            return Err(invalid("Expected a Tree-sitter query and a named capture"));
        }
        Ok(())
    }

    fn compile(&self, lang: &Language) -> Result<Compiled, FileError> {
        let query = Query::new(lang, &self.query)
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
            .set_language(lang)
            .map_err(|e| invalid(e.to_string()))?;
        Ok(Compiled {
            parser,
            query,
            index,
        })
    }
}

impl Compiled {
    fn search(
        &mut self,
        text: &str,
        budget: &Budget<'_>,
        skip: &mut usize,
        limit: usize,
    ) -> Result<Matches, FileError> {
        budget.check()?;
        let tree = budget.parse(&mut self.parser, text)?;
        let root = tree.root_node();
        let mut result = Matches {
            ranges: Vec::new(),
            truncated: false,
            has_more: false,
            syntax_errors: root.has_error(),
        };
        let mut cursor = QueryCursor::new();
        cursor.set_match_limit(256);
        let mut stop = |_: &tree_sitter::QueryCursorState| budget.stopped();
        let mut matches = cursor.matches_with_options(
            &self.query,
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
            for node in m.nodes_for_capture_index(self.index) {
                if *skip > 0 {
                    *skip -= 1;
                    continue;
                }
                if result.ranges.len() == limit {
                    result.has_more = true;
                    break 'search;
                }
                result.ranges.push(node.range());
            }
        }
        drop(matches);
        budget.check()?;
        result.truncated |= cursor.did_exceed_match_limit();
        Ok(result)
    }
}

impl AstGrepInput {
    async fn roots(
        &self,
        env: &dyn ExecutionEnv,
        signal: &CancellationToken,
        workspace: &Path,
    ) -> Result<BTreeMap<PathBuf, (FileKind, bool)>, FileError> {
        let mut roots = self
            .path
            .iter()
            .chain(self.paths.iter().flatten())
            .map(String::as_str)
            .take(MAX_ROOTS + 1)
            .collect::<Vec<_>>();
        if roots.is_empty() && self.paths.is_none() && self.glob.is_some() {
            roots.push(".");
        }
        if !(1..=MAX_ROOTS).contains(&roots.len()) {
            return Err(invalid(
                "Provide 1–64 workspace files or directories, or a glob",
            ));
        }
        let cancel = Some(signal);
        let mut pending = BTreeMap::new();
        for root in roots {
            if root.is_empty()
                || root.len() > 4096
                || Path::new(root)
                    .components()
                    .any(|c| c == Component::ParentDir)
            {
                return Err(invalid(
                    "Expected a workspace path without '..' (4096 bytes maximum)",
                ));
            }
            let absolute = env.absolute_path(root, cancel).await?;
            let relative = absolute
                .strip_prefix(env.cwd())
                .map_err(|_| invalid("Path outside the workspace"))?;
            if env.canonical_path(root, cancel).await? != workspace.join(relative) {
                return Err(
                    invalid("Path outside the workspace or contains symlinks").with_path(root)
                );
            }
            let kind = env.file_info(root, cancel).await?.kind;
            if kind == FileKind::Symlink {
                return Err(invalid("Symlinks are not supported").with_path(root));
            }
            pending.insert(absolute, (kind, true));
        }

        Ok(pending)
    }

    async fn search(
        self,
        env: &dyn ExecutionEnv,
        signal: &CancellationToken,
    ) -> Result<AgentToolResult, FileError> {
        let cancel = Some(signal);
        let budget = Budget {
            signal,
            deadline: Instant::now() + TIME_LIMIT,
        };
        budget.check()?;
        self.selection.validate()?;
        let limit = self.limit.unwrap_or(MAX_EDITS);
        let offset = self.offset.unwrap_or_default();
        if !(1..=MAX_EDITS).contains(&limit) || offset > MAX_QUERY_MATCHES {
            return Err(invalid("Expected a limit of 1–128 and an offset of 0–4096"));
        }
        let glob = self
            .glob
            .as_deref()
            .map(|pattern| {
                if pattern.is_empty() || pattern.len() > MAX_QUERY_BYTES {
                    return Err(invalid("Expected a glob of 1–2048 bytes"));
                }
                let matcher = GlobBuilder::new(pattern)
                    .literal_separator(true)
                    .build()
                    .map_err(|e| invalid(format!("Invalid ast_grep glob: {e}")))?
                    .compile_matcher();
                Ok((matcher, pattern.contains('/')))
            })
            .transpose()?;
        let workspace = env.canonical_path(".", cancel).await?;
        let mut pending = self.roots(env, signal, &workspace).await?;
        let selection = Arc::new(self.selection);
        let mut page = Preview {
            limit,
            skip: offset,
            single: pending.len() == 1
                && pending
                    .values()
                    .next()
                    .is_some_and(|(k, _)| *k == FileKind::File),
            ..Default::default()
        };
        let mut total_bytes = 0;
        let mut entries = pending.len();
        // A parent sorts before its descendants. Overlapping roots therefore share one visit.
        while let Some((path, (kind, explicit))) = pending.pop_first() {
            budget.check()?;
            let relative = path
                .strip_prefix(env.cwd())
                .map_err(|_| invalid("Path outside the workspace"))?;
            let Some(name) = path.to_str() else {
                page.skipped += 1;
                continue;
            };
            if kind == FileKind::Directory {
                if env.canonical_path(name, cancel).await? != workspace.join(relative) {
                    return Err(invalid("Directory changed or contains symlinks").with_path(name));
                }
                let children = env.list_dir(name, cancel).await?;
                if children.len() > MAX_WALK_ENTRIES - entries {
                    page.capped = true;
                    break;
                }
                entries += children.len();
                for child in children {
                    if child.kind == FileKind::Symlink
                        || (child.kind == FileKind::Directory
                            && matches!(child.name.as_str(), ".git" | "node_modules" | "target"))
                    {
                        continue;
                    }
                    pending.entry(child.path).or_insert((child.kind, false));
                }
                continue;
            }
            if let Some((matcher, full_path)) = &glob {
                let candidate = if *full_path {
                    relative
                } else {
                    Path::new(relative.file_name().unwrap_or_default())
                };
                if !matcher.is_match(candidate) {
                    continue;
                }
            }
            let Some(lang) = self
                .language
                .as_ref()
                .map(Grammar::language)
                .or_else(|| language(relative))
            else {
                if explicit {
                    return Err(
                        invalid("Unsupported file type for Tree-sitter; specify language")
                            .with_path(name),
                    );
                }
                page.unsupported += 1;
                continue;
            };
            if page.searched + page.skipped >= MAX_FILES {
                page.capped = true;
                break;
            }
            let original = match source(env, name, signal).await {
                Ok(original) => original,
                Err(e) if explicit || e.code == FileErrorCode::Aborted => return Err(e),
                Err(_) => {
                    page.skipped += 1;
                    continue;
                }
            };
            total_bytes += original.text.len();
            if total_bytes > MAX_TOTAL_BYTES {
                page.capped = true;
                break;
            }
            let label = self
                .path
                .as_deref()
                .filter(|_| page.single)
                .unwrap_or_else(|| relative.to_str().unwrap_or(name))
                .to_owned();
            let selection = selection.clone();
            page = on_worker(&budget, move |budget| {
                page.scan(&selection, lang, &label, &original.text, budget)?;
                Ok(page)
            })
            .await?;
            if page.more || page.truncated {
                break;
            }
        }
        budget.check()?;
        page.finish(offset)
    }
}

#[derive(Default)]
struct Preview {
    compiled: HashMap<Language, Result<Compiled, FileError>>,
    incompatible: Option<String>,
    searched: usize,
    skipped: usize,
    unsupported: usize,
    single: bool,
    capped: bool,
    limit: usize,
    skip: usize,
    output: String,
    shown: usize,
    syntax_errors: bool,
    more: bool,
    truncated: bool,
}

impl Preview {
    fn scan(
        &mut self,
        selection: &Selection,
        lang: Language,
        path: &str,
        text: &str,
        budget: &Budget<'_>,
    ) -> Result<(), FileError> {
        budget.check()?;
        let query = self
            .compiled
            .entry(lang.clone())
            .or_insert_with(|| selection.compile(&lang));
        let query = match query {
            Ok(query) => query,
            Err(e) => {
                self.incompatible.get_or_insert_with(|| e.message.clone());
                self.skipped += 1;
                return Ok(());
            }
        };
        let matches = query.search(text, budget, &mut self.skip, self.limit - self.shown)?;
        self.searched += 1;
        self.more |= matches.has_more;
        self.truncated |= matches.truncated;
        self.syntax_errors |= matches.syntax_errors;
        let mut previous = self.output.len();
        if self.single || !matches.ranges.is_empty() {
            let _ = writeln!(
                self.output,
                "{} @{}",
                path,
                selection.capture.trim_start_matches('@')
            );
        }
        for range in matches.ranges {
            let node = &text[range.start_byte..range.end_byte];
            let end = node.char_indices().nth(240).map_or(node.len(), |(i, _)| i);
            let mark = if end < node.len() { "…" } else { "" };
            let start = range.start_point;
            let finish = range.end_point;
            let _ = writeln!(
                self.output,
                "{}:{}-{}:{}: {}{mark}",
                start.row + 1,
                start.column + 1,
                finish.row + 1,
                finish.column + 1,
                &node[..end]
            );
            if self.output.len() > MAX_OUTPUT_BYTES - 384 {
                self.output.truncate(previous);
                self.more = true;
                break;
            }
            self.shown += 1;
            previous = self.output.len();
        }
        Ok(())
    }

    fn finish(mut self, offset: usize) -> Result<AgentToolResult, FileError> {
        if self.searched == 0 {
            if let Some(error) = self.incompatible {
                return Err(invalid(error));
            }
        }
        let next_offset =
            (self.more && !self.truncated && offset + self.shown <= MAX_QUERY_MATCHES)
                .then_some(offset + self.shown);
        let truncated = self.truncated || self.more || self.capped;
        if let Some(next) = next_offset {
            let _ = writeln!(
                self.output,
                "Results truncated. Continue with offset={next}."
            );
        } else if truncated {
            self.output
                .push_str("Results truncated. Narrow the query or paths.\n");
        } else if self.shown == 0 {
            self.output.push_str("No matches.\n");
        }
        if self.skipped > 0 {
            let _ = writeln!(
                self.output,
                "Skipped {} unreadable or incompatible files.",
                self.skipped
            );
        }
        if self.unsupported > 0 {
            let _ = writeln!(
                self.output,
                "Ignored {} files without a supported extension. Use language to override.",
                self.unsupported
            );
        }
        if self.syntax_errors {
            self.output.push_str("Source contains syntax errors.\n");
        }
        Ok(AgentToolResult {
            content: vec![TextContentOrImage::text(self.output)],
            details: serde_json::json!({
                "matches": self.shown,
                "truncated": truncated,
                "syntax_errors": self.syntax_errors,
                "scanned_files": self.searched,
                "skipped_files": self.skipped,
                "unsupported_files": self.unsupported,
                "partial": truncated || self.skipped != 0,
                "scan_limit_reached": self.capped,
                "next_offset": next_offset
            }),
            ..Default::default()
        })
    }
}

impl AstEditInput {
    fn prepare(self, original: Source, budget: &Budget<'_>) -> Result<Change, FileError> {
        self.selection.validate()?;
        let expected = self.count.unwrap_or(1);
        if !(1..=MAX_EDITS).contains(&expected)
            || self.old_text.is_empty()
            || self.old_text.len() + self.new_text.len() > MAX_EDIT_BYTES
        {
            return Err(invalid(
                "Expected 1–128 replacements, nonempty oldText and at most 256 KiB of edit text",
            ));
        }
        let lang = language(Path::new(&self.path))
            .ok_or_else(|| invalid("Unsupported file type for Tree-sitter"))?;
        let mut compiled = self.selection.compile(&lang)?;
        let matches = compiled.search(&original.text, budget, &mut 0, MAX_EDITS)?;
        if matches.syntax_errors || matches.truncated || matches.has_more {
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
            .parse(&mut compiled.parser, &change.after)?
            .root_node()
            .has_error()
        {
            return Err(invalid("Replacement would introduce syntax errors"));
        }
        Ok(change)
    }
}

async fn on_worker<T: Send + 'static>(
    budget: &Budget<'_>,
    run: impl FnOnce(&Budget<'_>) -> Result<T, FileError> + Send + 'static,
) -> Result<T, FileError> {
    let cancel = budget.signal.child_token();
    let deadline = budget.deadline;
    let _cancel_on_drop = cancel.clone().drop_guard();
    tokio::task::spawn_blocking(move || {
        run(&Budget {
            signal: &cancel,
            deadline,
        })
    })
    .await
    .map_err(|e| invalid(format!("Tree-sitter worker failed: {e}")))?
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
        let input: AstGrepInput = serde_json::from_value(params)
            .map_err(|e| AgentError::Validation(format!("Invalid ast_grep input: {e}")))?;
        input
            .search(self.env.as_ref(), &signal)
            .await
            .map_err(tool_error)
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
        let original = source(env, &input.path, &signal)
            .await
            .map_err(tool_error)?;
        let budget = Budget {
            signal: &signal,
            deadline: Instant::now() + TIME_LIMIT,
        };
        let change = on_worker(&budget, move |budget| input.prepare(original, budget))
            .await
            .map_err(tool_error)?;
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

    fn preview(result: &AgentToolResult) -> &str {
        let TextContentOrImage::Text(text) = &result.content[0] else {
            panic!("expected preview")
        };
        &text.text
    }

    fn validated(tool: &Arc<dyn AgentTool>, args: &serde_json::Value) -> serde_json::Value {
        let call =
            serde_json::from_value(json!({"id":"id","name":tool.schema().name,"arguments":args}))
                .unwrap();
        ai::validate_tool_arguments(tool.schema(), &call).unwrap()
    }

    #[tokio::test]
    async fn directory_and_explicit_paths_deduplicate_and_page_across_files() {
        let env = Arc::new(InMemoryExecutionEnv::with_cwd("/project".into()));
        for (path, name) in [
            ("src/nested/b.rs", "second"),
            ("src/a.rs", "first"),
            ("src/.git/c.rs", "hidden"),
            ("src/other.py", "other"),
            ("z.rs", "third"),
        ] {
            env.write_file(path, format!("fn {name}() {{}}\n").into(), None)
                .await
                .unwrap();
        }
        let grep = create_ast_grep_tool(env.clone());
        let mut params = json!({
            "paths":["z.rs", "src/a.rs", "src", "./src/nested"],
            "glob":"**/*.rs",
            "query":"(function_item name: (identifier) @name)",
            "capture":"@name",
            "limit":2
        });
        let run = |p| grep.execute("id", p, CancellationToken::new(), Arc::new(|_| {}));
        let first = run(validated(&grep, &params)).await.unwrap();
        assert_eq!(first.details["matches"], 2);
        assert_eq!(first.details["next_offset"], 2);
        assert!(preview(&first).starts_with("src/a.rs @name\n1:4-1:9: first\n"));
        assert!(preview(&first)
            .replace('\\', "/")
            .contains("src/nested/b.rs @name\n1:4-1:10: second\n"));
        params["offset"] = first.details["next_offset"].clone();
        let last = run(params).await.unwrap();
        assert_eq!(last.details["matches"], 1);
        assert_eq!(last.details["truncated"], false);
        assert_eq!(preview(&last), "z.rs @name\n1:4-1:9: third\n");
    }

    #[tokio::test]
    async fn language_override_is_read_only_and_invalid_inputs_fail_closed() {
        let env = Arc::new(InMemoryExecutionEnv::with_cwd("/project".into()));
        env.seed_file("/project/script", b"foo()\n".to_vec()).await;
        let grep = create_ast_grep_tool(env.clone());
        let edit = create_ast_edit_tool(&ExecutionToolContext::new(env.clone(), Some(env.clone())));
        let mut params = json!({"path":"script","language":"python",
            "query":"(call function: (identifier) @name)","capture":"name"});
        let run = |p| grep.execute("id", p, CancellationToken::new(), Arc::new(|_| {}));
        let result = run(validated(&grep, &params)).await.unwrap();
        assert_eq!(preview(&result), "script @name\n1:1-1:4: foo\n");
        for (k, v) in [
            ("language", json!("unknown")),
            ("glob", json!("[")),
            ("path", json!("..")),
            ("path", json!("/")),
            ("limit", json!(0)),
            ("limit", json!(MAX_EDITS + 1)),
        ] {
            let mut invalid = params.clone();
            invalid[k] = v;
            assert!(run(invalid).await.is_err(), "{k}");
        }
        params["oldText"] = "foo".into();
        params["newText"] = "bar".into();
        assert!(edit
            .execute("id", params, CancellationToken::new(), Arc::new(|_| {}))
            .await
            .is_err());
        assert_eq!(env.read_text_file("script", None).await.unwrap(), "foo()\n");
    }

    #[tokio::test]
    async fn mixed_directory_reports_incompatible_and_unreadable_sources() {
        let env = Arc::new(InMemoryExecutionEnv::new());
        env.seed_file("/a.py", b"foo()\n".to_vec()).await;
        env.seed_file("/b.rs", b"fn keep() {}".to_vec()).await;
        env.seed_file("/c.rs", vec![0]).await;
        env.seed_file("/d.go", b"package main".to_vec()).await;
        let grep = create_ast_grep_tool(env);
        let params =
            json!({"path":".","query":"(function_item name: (identifier) @name)","capture":"name"});
        let result = grep
            .execute("id", params, CancellationToken::new(), Arc::new(|_| {}))
            .await
            .unwrap();
        assert_eq!(result.details["matches"], 1);
        assert_eq!(result.details["skipped_files"], 2);
        assert_eq!(result.details["unsupported_files"], 1);
        assert_eq!(result.details["partial"], true);
        assert!(preview(&result).contains("keep"));
        assert!(preview(&result).contains("Skipped"));
    }

    #[tokio::test]
    async fn scan_cap_does_not_claim_a_complete_empty_search_or_offer_a_false_cursor() {
        let env = Arc::new(InMemoryExecutionEnv::new());
        for i in 0..MAX_FILES {
            env.seed_file(&format!("/{i:03}.rs"), b"// empty".to_vec())
                .await;
        }
        env.seed_file("/last.rs", b"fn late() {}".to_vec()).await;
        let grep = create_ast_grep_tool(env);
        let params = json!({"glob":"*.rs","query":"(identifier) @name","capture":"name"});
        let signal = CancellationToken::new();
        let run = || grep.execute("id", params.clone(), signal.clone(), Arc::new(|_| {}));
        let result = run().await.unwrap();
        assert_eq!(result.details["scanned_files"], MAX_FILES);
        assert_eq!(result.details["scan_limit_reached"], true);
        assert_eq!(result.details["truncated"], true);
        assert!(result.details["next_offset"].is_null());
        assert!(preview(&result).contains("Narrow"));
        signal.cancel();
        assert!(run().await.unwrap_err().to_string().contains("aborted"));
    }

    #[tokio::test]
    async fn byte_limited_unicode_previews_resume_at_first_unshown_capture() {
        let env = Arc::new(InMemoryExecutionEnv::new());
        let text = format!("# {}\n", "💠".repeat(220)).repeat(96);
        env.seed_file("/app.py", text.into_bytes()).await;
        let grep = create_ast_grep_tool(env);
        let mut offset = 0;
        loop {
            let params = json!({"path":"app.py", "query":"(comment) @text","capture":"text","offset":offset});
            let result = grep
                .execute("id", params, CancellationToken::new(), Arc::new(|_| {}))
                .await
                .unwrap();
            assert!(preview(&result).len() <= MAX_OUTPUT_BYTES);
            assert!(preview(&result).starts_with(&format!("app.py @text\n{}:1-", offset + 1)));
            let shown = result.details["matches"].as_u64().unwrap();
            assert!(shown > 0 && shown < 96);
            offset += shown;
            if result.details["next_offset"].is_null() {
                break;
            }
            assert_eq!(result.details["next_offset"], offset);
        }
        assert_eq!(offset, 96);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn workspace_walk_does_not_follow_symlinked_files_or_directories() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let other = dir.path().join("other");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("other.rs"), "fn outside() {}").unwrap();
        std::os::unix::fs::symlink(&other, project.join("linked")).unwrap();
        std::os::unix::fs::symlink(other.join("other.rs"), project.join("link.rs")).unwrap();
        let grep = create_ast_grep_tool(Arc::new(crate::OsExecutionEnv::with_cwd(project)));
        let mut params = json!({"path":".","query":"(identifier) @name","capture":"name"});
        let run = |p| grep.execute("id", p, CancellationToken::new(), Arc::new(|_| {}));
        assert_eq!(run(params.clone()).await.unwrap().details["matches"], 0);
        for path in ["linked", "link.rs", "linked/other.rs"] {
            params["path"] = path.into();
            assert!(run(params.clone()).await.is_err());
        }
    }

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
        for (key, value) in [
            ("paths", json!(["lib.rs"])),
            ("glob", json!("*.rs")),
            ("language", json!("rust")),
            ("offset", json!(0)),
            ("limit", json!(1)),
        ] {
            let mut widened = input.clone();
            widened[key] = value;
            assert!(edit
                .execute("id", widened, CancellationToken::new(), Arc::new(|_| {}))
                .await
                .is_err());
            assert_eq!(env.read_text_file("lib.rs", None).await.unwrap(), original);
        }
        edit.execute(
            "id",
            validated(&edit, &input),
            CancellationToken::new(),
            Arc::new(|_| {}),
        )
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
