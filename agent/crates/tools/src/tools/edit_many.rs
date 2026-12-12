//! Exact replacements against original snapshots. Renames are atomic per file;
//! multi-file failures roll back in reverse order under the same mutation locks.

use std::ops::Range;
use std::path::{Component, Path};
use std::sync::Arc;

use agent::agent_tool::AgentTool;
use agent::error::AgentError;
use agent::types::{AgentToolResult, TextContentOrImage, ToolResultPartial};
use ai::types::{ConstrainedSamplingConfig, ConstrainedStrictness, Tool};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::edit::EditInput;
use super::tool_context::ExecutionToolContext;
use crate::env::{check_cancel_file, ExecutionEnv, FileKind};
use crate::file_io::{FileIOOperation, FileIORouter};
use crate::{FileError, FileErrorCode, MutatingEnv};

const MAX_FILES: usize = 16;
const MAX_FILE_BYTES: usize = 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 4 * MAX_FILE_BYTES;
pub(super) const MAX_EDIT_BYTES: usize = 256 * 1024;
pub(super) const MAX_EDITS: usize = 128;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditManyInput {
    /// One entry per existing workspace file. Text and line endings are literal.
    files: Vec<EditInput>,
}

pub(super) fn schema<T: JsonSchema>(name: &str, description: &str) -> Tool {
    Tool {
        name: name.into(),
        description: description.into(),
        parameters: ai::types::Schema::new(
            serde_json::to_value(schemars::schema_for!(T)).unwrap_or_default(),
        ),
        constrained_sampling: Some(ConstrainedSamplingConfig::JsonSchema {
            strict: ConstrainedStrictness::Prefer,
        }),
    }
}

pub(super) fn invalid(message: impl Into<String>) -> FileError {
    FileError::new(FileErrorCode::Invalid, message)
}

pub(super) fn tool_error(error: FileError) -> AgentError {
    AgentError::Tool(crate::truncate_line(&error.to_string(), 8192).text)
}

pub(super) struct Source {
    path: String,
    key: String,
    pub text: String,
}

pub(super) async fn source(
    env: &dyn ExecutionEnv,
    path: &str,
    signal: &CancellationToken,
) -> Result<Source, FileError> {
    let cancel = Some(signal);
    check_cancel_file(cancel, None)?;
    if path.is_empty()
        || path.len() > 4096
        || Path::new(path)
            .components()
            .any(|c| c == Component::ParentDir)
    {
        return Err(invalid(
            "Expected a workspace file path without '..' (4096 bytes maximum)",
        ));
    }
    let absolute = env.absolute_path(path, cancel).await?;
    let relative = absolute
        .strip_prefix(env.cwd())
        .map_err(|_| invalid("Path outside the workspace"))?;
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(invalid("Expected a file inside the workspace"));
    }
    let path = absolute
        .to_str()
        .ok_or_else(|| invalid("Expected a UTF-8 path"))?;
    let root = env.canonical_path(".", cancel).await?;
    let canonical = env.canonical_path(path, cancel).await?;
    if canonical != root.join(relative) {
        return Err(invalid("Path outside the workspace or contains symlinks").with_path(path));
    }
    let info = env.file_info(path, cancel).await?;
    if info.kind != FileKind::File {
        return Err(invalid("Expected a regular workspace file without symlinks").with_path(path));
    }
    if info.size > MAX_FILE_BYTES as u64 {
        return Err(invalid("File exceeds 1 MiB").with_path(path));
    }
    let text = if let Some(reader) = env.open_read_file(path).await? {
        let bytes = reader.read_range(0, info.size as usize).await?;
        if reader.byte_len().await?.is_some_and(|len| len != info.size) {
            return Err(invalid("File changed during read").with_path(path));
        }
        String::from_utf8(bytes).map_err(|_| invalid("Expected UTF-8 text").with_path(path))?
    } else {
        env.read_text_file(path, cancel).await?
    };
    if text.len() as u64 != info.size || text.contains('\0') {
        return Err(invalid("Binary file or file changed during read").with_path(path));
    }
    Ok(Source {
        path: path.to_owned(),
        key: canonical.to_string_lossy().into_owned(),
        text,
    })
}

pub(super) struct Change {
    before: Source,
    pub(super) after: String,
    count: usize,
    staged: Option<String>,
    backup: Option<String>,
}

impl Source {
    pub(super) fn replace(self, mut edits: Vec<(Range<usize>, &str)>) -> Result<Change, FileError> {
        edits.sort_unstable_by_key(|(range, _)| range.start);
        let mut cursor = 0;
        let mut size = self.text.len();
        for (range, replacement) in &edits {
            if range.start < cursor
                || range.is_empty()
                || self.text.get(range.clone()).is_none()
                || replacement.contains('\0')
            {
                return Err(invalid("Overlapping or invalid replacement").with_path(self.path));
            }
            size = size - range.len() + replacement.len();
            cursor = range.end;
        }
        if size > MAX_FILE_BYTES {
            return Err(invalid("Result would exceed 1 MiB").with_path(self.path));
        }
        let mut after = String::with_capacity(size);
        cursor = 0;
        for (range, replacement) in &edits {
            after.push_str(&self.text[cursor..range.start]);
            after.push_str(replacement);
            cursor = range.end;
        }
        after.push_str(&self.text[cursor..]);
        if after == self.text {
            return Err(invalid("No change").with_path(self.path));
        }
        Ok(Change {
            before: self,
            after,
            count: edits.len(),
            staged: None,
            backup: None,
        })
    }
}

impl Change {
    async fn verify(
        &self,
        env: &dyn ExecutionEnv,
        expected: &str,
        signal: &CancellationToken,
    ) -> Result<(), FileError> {
        let current = source(env, &self.before.path, signal).await?;
        if current.key != self.before.key || current.text != expected {
            return Err(invalid("File changed since preflight").with_path(&self.before.path));
        }
        Ok(())
    }

    async fn stage(&self, env: &dyn MutatingEnv, content: &str) -> Result<String, FileError> {
        let sibling = Path::new(&self.before.path)
            .with_file_name(format!(".shob-{}.tmp", uuid::Uuid::new_v4()));
        let sibling = sibling.to_string_lossy().into_owned();
        env.stage_replacement(&self.before.path, &sibling, content)
            .await?;
        Ok(sibling)
    }
}

pub(super) struct Mutations {
    env: Arc<dyn MutatingEnv>,
    router: Option<Arc<FileIORouter>>,
}

impl Mutations {
    pub(super) fn new(context: &ExecutionToolContext) -> Self {
        Self {
            env: context
                .mutating_env()
                .expect("editing requires a mutation-capable context")
                .clone(),
            router: context.file_io().cloned(),
        }
    }

    pub(super) async fn env(&self) -> Result<&dyn ExecutionEnv, FileError> {
        if let Some(router) = &self.router {
            if router.select(FileIOOperation::Edit).await?.is_some() {
                return Err(FileError::new(
                    FileErrorCode::NotSupported,
                    "Client text I/O does not support staged edits",
                ));
            }
        }
        Ok(self.env.as_env())
    }

    pub(super) async fn commit(
        &self,
        mut changes: Vec<Change>,
        signal: CancellationToken,
    ) -> Result<AgentToolResult, FileError> {
        changes.sort_unstable_by(|a, b| a.before.key.cmp(&b.before.key));
        if changes
            .windows(2)
            .any(|pair| pair[0].before.key == pair[1].before.key)
        {
            return Err(invalid("Each file may appear only once"));
        }
        let files = changes.len();
        let edits: usize = changes.iter().map(|c| c.count).sum();
        let mut locks = Vec::with_capacity(files);
        for change in &changes {
            let mutex = self
                .env
                .mutation_registry()
                .mutex_for(&change.before.key)
                .await;
            locks.push(mutex.lock_owned().await);
        }
        check_cancel_file(Some(&signal), None)?;
        let env = self.env.clone();
        let cancel = signal.child_token();
        let _cancel_on_drop = cancel.clone().drop_guard();
        // The caller can drop the tool future. Finish rollback and cleanup before
        // releasing locks even when cancellation races an in-flight rename.
        tokio::spawn(async move {
            let _locks = locks;
            transact(env.as_ref(), &mut changes, &cancel).await
        })
        .await
        .map_err(|e| invalid(format!("Edit worker failed: {e}")))??;
        Ok(AgentToolResult {
            content: vec![TextContentOrImage::text(format!(
                "Applied {edits} replacement(s) in {files} file(s)."
            ))],
            details: serde_json::json!({"files": files, "edits": edits}),
            ..Default::default()
        })
    }
}

async fn transact(
    authority: &dyn MutatingEnv,
    changes: &mut [Change],
    signal: &CancellationToken,
) -> Result<(), FileError> {
    let env = authority.as_env();
    let mut published = 0;
    let multiple = changes.len() > 1;
    let result = async {
        for change in changes.iter_mut() {
            change.verify(env, &change.before.text, signal).await?;
            change.staged = Some(change.stage(authority, &change.after).await?);
            if multiple {
                check_cancel_file(Some(signal), None)?;
                change.backup = Some(change.stage(authority, &change.before.text).await?);
            }
        }
        for change in changes.iter_mut() {
            let staged = change.staged.as_deref().expect("all changes staged");
            if source(env, staged, signal).await?.text != change.after {
                return Err(invalid("Staged file changed").with_path(staged));
            }
            change.verify(env, &change.before.text, signal).await?;
            check_cancel_file(Some(signal), None)?;
            env.rename_file(staged, &change.before.path, None).await?;
            change.staged = None;
            published += 1;
        }
        Ok(())
    }
    .await;
    let cleanup = CancellationToken::new();
    let mut warnings = Vec::new();
    if result.is_err() {
        for change in changes[..published].iter_mut().rev() {
            let backup = change.backup.take().expect("multi-file rollback snapshot");
            let rolled_back = async {
                if source(env, &backup, &cleanup).await?.text != change.before.text {
                    return Err(invalid("Backup changed"));
                }
                change.verify(env, &change.after, &cleanup).await?;
                env.rename_file(&backup, &change.before.path, None).await
            }
            .await;
            if let Err(e) = rolled_back {
                warnings.push(format!(
                    "Rollback failed for {}: {e}; backup: {backup}",
                    change.before.path
                ));
            }
        }
    }
    for change in changes {
        for path in [change.staged.take(), change.backup.take()]
            .into_iter()
            .flatten()
        {
            if let Err(e) = env.remove(&path, false, true, None).await {
                warnings.push(format!("Could not remove {path}: {e}"));
            }
        }
    }
    if !warnings.is_empty() {
        let status = result
            .err()
            .map_or_else(|| "Edits committed".to_owned(), |e| e.to_string());
        return Err(invalid(format!("{status}; {}", warnings.join("; "))));
    }
    result
}

struct EditManyTool {
    schema: Tool,
    mutations: Mutations,
}

pub fn create_edit_many_tool(context: &ExecutionToolContext) -> Arc<dyn AgentTool> {
    Arc::new(EditManyTool {
        schema: schema::<EditManyInput>("edit_many", "Coordinate exact edits to 1–16 existing UTF-8 workspace files. Supply each path once. Every oldText must match exactly once in the original file, without overlaps. Preflights all files, stages replacements, and rolls back on failure. Max 128 edits, 256 KiB of edit text, 1 MiB per file and 4 MiB total. No symlinks."),
        mutations: Mutations::new(context),
    })
}

impl EditManyTool {
    async fn apply(
        &self,
        input: EditManyInput,
        signal: CancellationToken,
    ) -> Result<AgentToolResult, FileError> {
        if !(1..=MAX_FILES).contains(&input.files.len())
            || input.files.iter().any(|file| file.edits.is_empty())
        {
            return Err(invalid("Expected 1–16 files with at least one edit each"));
        }
        if input
            .files
            .iter()
            .map(|file| file.edits.len())
            .sum::<usize>()
            > MAX_EDITS
            || input
                .files
                .iter()
                .flat_map(|file| &file.edits)
                .map(|e| e.old_text.len() + e.new_text.len())
                .sum::<usize>()
                > MAX_EDIT_BYTES
        {
            return Err(invalid("Exceeded 128 edits or 256 KiB of edit text"));
        }
        let env = self.mutations.env().await?;
        let mut sources = Vec::with_capacity(input.files.len());
        let mut bytes = 0;
        for file in &input.files {
            let original = source(env, &file.path, &signal).await?;
            bytes += original.text.len();
            if bytes > MAX_TOTAL_BYTES {
                return Err(invalid("Combined inputs exceed 4 MiB"));
            }
            sources.push(original);
        }
        let cancel = signal.child_token();
        let _cancel_on_drop = cancel.clone().drop_guard();
        let changes = tokio::task::spawn_blocking(move || {
            let signal = cancel;
            let mut changes = Vec::with_capacity(input.files.len());
            for (file, original) in input.files.into_iter().zip(sources) {
                let mut edits = Vec::with_capacity(file.edits.len());
                for (index, edit) in file.edits.iter().enumerate() {
                    check_cancel_file(Some(&signal), None)?;
                    let needle = &edit.old_text;
                    // find/rfind also catch overlapping occurrences, e.g. aa in aaa.
                    let start = original
                        .text
                        .find(needle)
                        .filter(|&start| {
                            !needle.is_empty() && original.text.rfind(needle) == Some(start)
                        })
                        .ok_or_else(|| {
                            invalid(format!(
                                "Edit {}: oldText must match exactly once",
                                index + 1
                            ))
                            .with_path(&file.path)
                        })?;
                    edits.push((start..start + needle.len(), edit.new_text.as_str()));
                }
                changes.push(original.replace(edits)?);
            }
            Ok::<_, FileError>(changes)
        })
        .await
        .map_err(|e| invalid(format!("Edit preflight failed: {e}")))??;
        self.mutations.commit(changes, signal).await
    }
}

#[async_trait]
impl AgentTool for EditManyTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }
    fn label(&self) -> &str {
        "edit_many"
    }
    async fn execute(
        &self,
        _id: &str,
        params: serde_json::Value,
        signal: CancellationToken,
        _on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let input = serde_json::from_value(params)
            .map_err(|e| AgentError::Validation(format!("Invalid edit_many input: {e}")))?;
        self.apply(input, signal).await.map_err(tool_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileSystem, InMemoryExecutionEnv, MutationQueueRegistry};
    use serde_json::json;

    fn tool(env: Arc<InMemoryExecutionEnv>) -> Arc<dyn AgentTool> {
        create_edit_many_tool(&ExecutionToolContext::new(env.clone(), Some(env)))
    }

    #[tokio::test]
    async fn exact_original_ranges_and_ambiguous_second_file() {
        let env = Arc::new(InMemoryExecutionEnv::with_cwd("/project".into()));
        env.seed_file("/project/a", "hello β\r\n".as_bytes().to_vec())
            .await;
        env.seed_file("/project/b", b"aaa".to_vec()).await;
        let edits = tool(env.clone());
        let mut input = json!({"files":[
            {"path":"a","edits":[{"oldText":"β","newText":"hello"},{"oldText":"hello","newText":"x"}]},
            {"path":"b","edits":[{"oldText":"aa","newText":"z"}]}
        ]});
        let failed = edits
            .execute(
                "id",
                input.clone(),
                CancellationToken::new(),
                Arc::new(|_| {}),
            )
            .await;
        assert!(failed.is_err());
        assert_eq!(env.read_text_file("a", None).await.unwrap(), "hello β\r\n");
        input["files"][1]["edits"][0]["oldText"] = "aaa".into();
        edits
            .execute("id", input, CancellationToken::new(), Arc::new(|_| {}))
            .await
            .unwrap();
        assert_eq!(env.read_text_file("a", None).await.unwrap(), "x hello\r\n");
        assert_eq!(env.read_text_file("b", None).await.unwrap(), "z");
        assert_eq!(env.list_dir(".", None).await.unwrap().len(), 2);
    }

    struct ConcurrentWriter(InMemoryExecutionEnv);

    #[async_trait]
    impl MutatingEnv for ConcurrentWriter {
        fn as_env(&self) -> &dyn ExecutionEnv {
            &self.0
        }
        fn mutation_registry(&self) -> &MutationQueueRegistry {
            self.0.mutation_registry()
        }

        async fn stage_replacement(
            &self,
            target: &str,
            sibling: &str,
            content: &str,
        ) -> Result<(), FileError> {
            self.0.stage_replacement(target, sibling, content).await?;
            if Path::new(target).ends_with("b") && content == "old" {
                self.0.write_file("b", "external".into(), None).await?;
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn late_stale_guard_rolls_back_published_file_not_external_writer() {
        let env = Arc::new(InMemoryExecutionEnv::with_cwd("/project".into()));
        for path in ["a", "b"] {
            env.write_file(path, "old".into(), None).await.unwrap();
        }
        let writer = Arc::new(ConcurrentWriter((*env).clone()));
        let edits = create_edit_many_tool(&ExecutionToolContext::new(env.clone(), Some(writer)));
        let input = json!({"files":[
            {"path":"a","edits":[{"oldText":"old","newText":"new"}]},
            {"path":"b","edits":[{"oldText":"old","newText":"new"}]}
        ]});
        assert!(edits
            .execute("id", input, CancellationToken::new(), Arc::new(|_| {}))
            .await
            .is_err());
        assert_eq!(env.read_text_file("a", None).await.unwrap(), "old");
        assert_eq!(env.read_text_file("b", None).await.unwrap(), "external");
        assert_eq!(env.list_dir(".", None).await.unwrap().len(), 2);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_linked_ancestors_and_preserves_executable_mode() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let outside = root.path().join("outside");
        std::fs::write(&outside, "old").unwrap();
        symlink(root.path(), project.join("link")).unwrap();
        let script = project.join("script");
        std::fs::write(&script, "old").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o751)).unwrap();
        let env = Arc::new(crate::OsExecutionEnv::with_cwd(project));
        let edits = create_edit_many_tool(&ExecutionToolContext::new(env.clone(), Some(env)));
        for path in ["../outside", "link/outside", "script"] {
            let input =
                json!({"files":[{"path":path,"edits":[{"oldText":"old","newText":"new"}]}]});
            let result = edits
                .execute("id", input, CancellationToken::new(), Arc::new(|_| {}))
                .await;
            assert_eq!(result.is_ok(), path == "script");
        }
        assert_eq!(std::fs::read_to_string(outside).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(&script).unwrap(), "new");
        assert_eq!(
            script.metadata().unwrap().permissions().mode() & 0o777,
            0o751
        );
    }
}
