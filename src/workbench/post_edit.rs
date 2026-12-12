use super::*;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fmt::Write as _;

const MAX_FILES: usize = 4;
const MAX_REPORTS: usize = 32;
const MAX_DIAGNOSTICS: usize = 8;

type DiagnosticSnapshot = (String, Vec<[u8; 32]>);

#[derive(Default)]
pub(super) struct Diagnostics(Mutex<VecDeque<DiagnosticSnapshot>>);

impl Diagnostics {
    fn update(&self, path: &str, rows: &[Value]) -> Option<String> {
        let mut reports = self.0.lock().unwrap();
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
    pub(crate) fn after_edit(
        self: &Arc<Self>,
        cwd: &Path,
        prior: Option<embedded::AfterToolCall>,
    ) -> embedded::AfterToolCall {
        let workbench = Arc::clone(self);
        let cwd: Arc<Path> = cwd.into();
        Arc::new(move |context, cancel| {
            let eligible = !context.is_error
                && !cancel.is_cancelled()
                && !embedded::is_child_execution()
                && embedded::nested_parent().is_none();
            let paths = if eligible {
                paths(&context.tool_call.name, context.args)
            } else {
                Vec::new()
            };
            if paths.is_empty() {
                return match &prior {
                    Some(hook) => hook(context, cancel),
                    None => Box::pin(async { None }),
                };
            }
            let original = context.result.content.clone();
            let previous = prior.as_ref().map(|hook| hook(context, cancel.clone()));
            let cwd = Arc::clone(&cwd);
            let workbench = Arc::clone(&workbench);
            Box::pin(async move {
                let mut result = if let Some(previous) = previous {
                    previous.await
                } else {
                    None
                };
                let mut feedback = String::new();
                for path in paths {
                    let report =
                        smol::future::race(workbench.index.warm_diagnostics(&cwd, &path), async {
                            smol::future::race(cancel.cancelled(), async {
                                smol::Timer::after(Duration::from_millis(500)).await;
                            })
                            .await;
                            Err("Post-edit diagnostics unavailable".into())
                        })
                        .await;
                    if cancel.is_cancelled() {
                        return result;
                    }
                    if let Ok(report) = report
                        && let Some(rows) = report["result"].as_array()
                        && let Some(new) = workbench.diagnostics.update(&path, rows)
                    {
                        feedback.push_str(&new);
                    }
                }
                if let Some(job) = workbench.jobs.take_repair_job() {
                    result.get_or_insert_with(Default::default).content.get_or_insert_with(|| original.clone())
                        .push(embedded::TextContentOrImage::text(format!("Verification job {job} failed before this edit. After finishing the repair, call workbench verify with the same path if authorized. Do not claim success without a passing result.")));
                }
                if !feedback.is_empty() {
                    let content = result
                        .get_or_insert_with(Default::default)
                        .content
                        .get_or_insert(original);
                    content.push(embedded::TextContentOrImage::text(format!(
                        "New LSP feedback (advisory, not test results):{feedback}"
                    )));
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
