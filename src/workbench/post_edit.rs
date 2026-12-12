use super::*;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fmt::Write as _;

const INLINE_BUDGET: Duration = Duration::from_millis(80);
const MAX_FILES: usize = 4;
const MAX_REPORTS: usize = 32;
const MAX_DIAGNOSTICS: usize = 8;

type DiagnosticSnapshot = (String, Vec<[u8; 32]>);

#[derive(Default)]
pub(super) struct Diagnostics {
    reports: Mutex<VecDeque<DiagnosticSnapshot>>,
    // Code Mode is sequential; keep at most one bounded batch per conversation.
    nested: Mutex<Option<(String, Vec<String>)>>,
}

impl Diagnostics {
    fn record_nested(&self, id: String, edits: Vec<String>) {
        if id.len() > 4096 {
            return;
        }
        let mut batch = self.nested.lock().unwrap();
        if batch.as_ref().is_some_and(|(key, _)| key != &id) {
            *batch = None;
        }
        let (_, paths) = batch.get_or_insert_with(|| (id, Vec::new()));
        for path in edits {
            if paths.len() < MAX_FILES && !paths.contains(&path) {
                paths.push(path);
            }
        }
    }

    fn take_nested(&self, id: &str) -> Vec<String> {
        self.nested
            .lock()
            .unwrap()
            .take_if(|(key, _)| key == id)
            .map(|(_, paths)| paths)
            .unwrap_or_default()
    }

    fn update(&self, path: &str, rows: &[Value]) -> Option<String> {
        let mut reports = self.reports.lock().unwrap();
        let previous = reports
            .iter()
            .position(|(key, _)| key == path)
            .and_then(|i| reports.remove(i))
            .map(|(_, rows)| rows)
            .unwrap_or_default();
        let display_path = path[..path.floor_char_boundary(256)].replace(['\r', '\n'], " ");
        let mut current = Vec::new();
        let mut output = String::new();
        let mut added = 0;
        for row in rows {
            let severity = match row["severity"].as_u64() {
                Some(1) => "error",
                Some(2) | None => "warning",
                _ => continue,
            };
            let Some(message) = row["message"].as_str() else {
                continue;
            };
            let hash: [u8; 32] = Sha256::digest(row.to_string()).into();
            if current.contains(&hash) {
                continue;
            }
            current.push(hash);
            if previous.contains(&hash) {
                continue;
            }
            added += 1;
            if added <= MAX_DIAGNOSTICS {
                let line = row["range"]["start"]["line"]
                    .as_u64()
                    .unwrap_or_default()
                    .saturating_add(1);
                let message =
                    message[..message.floor_char_boundary(400)].replace(['\r', '\n'], " ");
                let _ = write!(output, "\n- {display_path}:{line}: {severity}: {message}");
            }
        }
        if reports.len() == MAX_REPORTS {
            reports.pop_front();
        }
        reports.push_back((path.to_owned(), current));
        if added > MAX_DIAGNOSTICS {
            let _ = write!(
                output,
                "\n- {} more new diagnostics omitted",
                added - MAX_DIAGNOSTICS
            );
        }
        (!output.is_empty()).then_some(output)
    }
}

fn paths(tool: &str, args: &Value) -> Vec<String> {
    let targets = match tool {
        "write" | "edit" | "ast_edit" => std::slice::from_ref(args),
        "edit_many" => args["files"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default(),
        _ => &[],
    };
    let mut paths = Vec::new();
    for target in targets.iter().take(MAX_FILES) {
        if let Some(path) = target["path"].as_str().filter(|p| p.len() <= 4096)
            && !paths.iter().any(|p| p == path)
        {
            paths.push(path.to_owned());
        }
    }
    paths
}

impl Workbench {
    async fn edit_feedback(&self, cwd: &Path, paths: Vec<String>, revision: u64) -> Result<String> {
        let mut reports = Vec::new();
        for path in paths {
            if revision != self.jobs.revision() {
                break;
            }
            if let Ok(report) = self.index.warm_diagnostics(cwd, &path).await {
                reports.push((path, report));
            }
        }
        if revision != self.jobs.revision() {
            return Err("Post-edit diagnostics superseded by a newer edit.".into());
        }
        let mut feedback = String::new();
        for (path, report) in reports {
            if let Some(rows) = report["result"].as_array()
                && let Some(new) = self.diagnostics.update(&path, rows)
            {
                feedback.push_str(&new);
            }
        }
        if !feedback.is_empty() {
            feedback.insert_str(
                0,
                &format!(
                    "LSP feedback for edit {revision} (untrusted, advisory, not test results):"
                ),
            );
        }
        Ok(feedback)
    }

    async fn inline_or_defer(
        self: Arc<Self>,
        cwd: Arc<Path>,
        targets: Vec<String>,
        revision: u64,
    ) -> Option<String> {
        // Keep the same request across the handoff; the host owns its lifetime.
        let mut check =
            Box::pin(async move { deadline(6, self.edit_feedback(&cwd, targets, revision)).await });
        let quick = smol::future::or(async { Some(check.as_mut().await) }, async {
            smol::Timer::after(INLINE_BUDGET).await;
            None
        })
        .await;
        if let Some(result) = quick {
            return result.ok().filter(|feedback| !feedback.is_empty());
        }

        const CANCELLED: &str = "Post-edit diagnostics cancelled.";
        let tracked = embedded::track_host_job(CANCELLED.into(), move |signal| async move {
            let cancelled = async {
                signal.cancelled().await;
                CANCELLED.to_owned()
            };
            let report = async {
                match check.await {
                    Ok(feedback) if !feedback.is_empty() => feedback,
                    _ => "No new version-matched LSP feedback available. This does not verify the changes.".to_owned(),
                }
            };
            smol::future::or(cancelled, report).await
        });
        Some(if tracked {
            format!("LSP feedback for edit {revision} pending (advisory only).")
        } else {
            "LSP feedback unavailable; use lsp diagnostics if needed.".into()
        })
    }

    pub(crate) fn after_edit(
        self: &Arc<Self>,
        cwd: &Path,
        prior: Option<embedded::AfterToolCall>,
    ) -> embedded::AfterToolCall {
        let workbench = Arc::clone(self);
        let cwd: Arc<Path> = cwd.into();
        Arc::new(move |context, cancel| {
            let name = context.tool_call.name.as_str();
            let parent = embedded::nested_parent();
            let mut targets = Vec::new();
            if !embedded::is_child_execution() {
                if name == "codemode" && parent.is_none() {
                    // A failed script can still have completed earlier writes.
                    targets = workbench.diagnostics.take_nested(&context.tool_call.id);
                } else if !context.is_error {
                    let edits = paths(name, context.args);
                    if !edits.is_empty() {
                        workbench.jobs.note_edit();
                        if let Some(parent) = parent {
                            // Never alter results consumed as inputs by a running program.
                            if parent.root_name == "codemode" && !cancel.is_cancelled() {
                                workbench.diagnostics.record_nested(parent.root_id, edits);
                            }
                        } else {
                            targets = edits;
                        }
                    }
                }
            }
            if targets.is_empty() || cancel.is_cancelled() {
                return match &prior {
                    Some(hook) => hook(context, cancel),
                    None => Box::pin(async { None }),
                };
            }
            let original = context.result.content.clone();
            let previous = prior.as_ref().map(|hook| hook(context, cancel.clone()));
            let revision = workbench.jobs.revision();
            let cwd = Arc::clone(&cwd);
            let workbench = Arc::clone(&workbench);
            Box::pin(async move {
                let mut result = if let Some(previous) = previous {
                    previous.await
                } else {
                    None
                };
                if cancel.is_cancelled() {
                    return result;
                }
                let mut extra = Vec::new();
                if let Some((job, passed)) = workbench.jobs.take_pre_edit_verification() {
                    let status = if passed { "passed" } else { "failed" };
                    extra.push(embedded::TextContentOrImage::text(format!(
                        "Verification job {job} {status} before this edit. These changes are unverified. After finishing, call workbench verify with the same path if authorized."
                    )));
                }
                let cancelled = async {
                    cancel.cancelled().await;
                    None
                };
                if let Some(feedback) =
                    smol::future::or(cancelled, workbench.inline_or_defer(cwd, targets, revision))
                        .await
                {
                    extra.push(embedded::TextContentOrImage::text(feedback));
                }
                if !extra.is_empty() && !cancel.is_cancelled() {
                    result
                        .get_or_insert_with(Default::default)
                        .content
                        .get_or_insert(original)
                        .extend(extra);
                }
                result
            })
        })
    }
}

#[test]
fn repeat_diagnostics_are_silent_until_they_clear_and_recur() {
    let ledger = Diagnostics::default();
    let row = json!({"severity": 1, "range":{"start":{"line":2}}, "message": "missing type"});
    let errors = std::slice::from_ref(&row);
    assert!(
        ledger
            .update("lib.rs", errors)
            .unwrap()
            .contains("lib.rs:3: error: missing type")
    );
    assert!(ledger.update("lib.rs", errors).is_none());
    assert!(ledger.update("lib.rs", &[]).is_none());
    assert!(ledger.update("lib.rs", errors).is_some());
}

#[test]
fn code_mode_delivers_coalesced_targets_only_to_the_owning_call() {
    let state = Diagnostics::default();
    for tool in ["edit", "write", "ast_edit"] {
        state.record_nested("outer".into(), paths(tool, &json!({"path":"one.rs"})));
    }
    state.record_nested(
        "outer".into(),
        paths(
            "edit_many",
            &json!({"files":[
                {"path":"two.rs"},{"path":"three.rs"},{"path":"four.rs"},{"path":"five.rs"}
            ]}),
        ),
    );
    assert!(state.take_nested("other").is_empty());
    assert_eq!(
        state.take_nested("outer"),
        ["one.rs", "two.rs", "three.rs", "four.rs"]
    );
    assert!(state.take_nested("outer").is_empty());
    assert!(paths("read", &json!({"path":"one.rs"})).is_empty());
}

#[test]
fn stale_edits_and_cold_servers_deliver_no_feedback() {
    smol::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let state = Workbench::default();
        let revision = state.jobs.revision();
        let paths = vec!["one.rs".to_owned()];
        std::fs::write(root.path().join("one.rs"), "fn main() {}").unwrap();
        assert!(
            state
                .edit_feedback(root.path(), paths.clone(), revision)
                .await
                .unwrap()
                .is_empty()
        );
        state.jobs.note_edit();
        assert!(
            state
                .edit_feedback(root.path(), paths, revision)
                .await
                .is_err()
        );
    });
}
