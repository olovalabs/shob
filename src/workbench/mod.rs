//! Live resources belong to one embedded conversation. Never restore processes.
use async_process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use serde_json::{Value, json};
use smol::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod debugger;
mod intelligence;
pub(crate) mod jobs;
mod memory;
mod post_edit;
mod verification;
pub(crate) use memory::relevant_notes;

type Result<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

async fn deadline<T>(seconds: u64, task: impl Future<Output = Result<T>>) -> Result<T> {
    smol::future::race(task, async move {
        smol::Timer::after(Duration::from_secs(seconds)).await;
        Err("Time limit reached. The worker was stopped.".into())
    })
    .await
}

#[cfg(unix)]
fn kill_group(child: &mut Child) {
    if matches!(child.try_status(), Ok(None))
        && let Ok(pid) = i32::try_from(child.id())
        && pid > 1
    {
        // SAFETY: only signal a live child we spawned as a process-group leader.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
}

struct Process(Child);

#[cfg(unix)]
impl Drop for Process {
    fn drop(&mut self) {
        kill_group(&mut self.0);
    }
}

struct Worker {
    child: Process,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Worker {
    fn spawn(cwd: &Path, program: &str, args: &[&str]) -> Result<Self> {
        let mut launch = std::process::Command::new(program);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            launch.process_group(0);
        }
        let mut child = Command::from(launch)
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("{program}: {e}"))?;
        Ok(Self {
            input: child.stdin.take().ok_or("missing stdin")?,
            output: BufReader::new(child.stdout.take().ok_or("missing stdout")?),
            child: Process(child),
        })
    }

    async fn line(output: &mut BufReader<ChildStdout>, cap: u64) -> Result<String> {
        let mut bytes = Vec::new();
        output
            .take(cap)
            .read_until(b'\n', &mut bytes)
            .await
            .map_err(err)?;
        if bytes.last() != Some(&b'\n') {
            return Err("Worker exited or exceeded the response limit".into());
        }
        String::from_utf8(bytes).map_err(err)
    }

    async fn cell(&mut self, args: &(impl serde::Serialize + ?Sized)) -> Result<Value> {
        let mut line = serde_json::to_vec(args).map_err(err)?;
        line.push(b'\n');
        self.input.write_all(&line).await.map_err(err)?;
        self.input.flush().await.map_err(err)?;
        serde_json::from_str(&Self::line(&mut self.output, 262144).await?).map_err(err)
    }
}

#[derive(Default)]
struct Kernel {
    worker: smol::lock::Mutex<Option<Worker>>,
}

fn python() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}

impl Kernel {
    async fn run(&self, cwd: &Path, js: bool, args: &Value) -> Result<Value> {
        let reset = args["reset"] == true;
        let code = match args.get("code") {
            None if reset => "",
            Some(Value::String(code)) if code.len() <= 65536 => code.as_str(),
            _ => return Err("Provide code up to 64 KiB or reset the kernel".into()),
        };
        let mut slot = self.worker.lock().await;
        if reset {
            *slot = None;
            if code.is_empty() {
                return Ok(json!({"reset": true}));
            }
        }
        // Move the worker out while pending. Dropping a cancelled call must
        // discard its process and protocol buffer together.
        let mut worker = match slot.take() {
            Some(w) => w,
            None if js => Worker::spawn(cwd, "node", &["-e", include_str!("kernel.js")])?,
            None => Worker::spawn(
                cwd,
                python(),
                &["-I", "-X", "utf8", "-u", "-c", include_str!("kernel.py")],
            )?,
        };
        let reply = worker.cell(code).await?;
        *slot = Some(worker);
        Ok(reply)
    }
}

#[derive(Default)]
pub(crate) struct Workbench {
    index: intelligence::Index,
    diagnostics: post_edit::Diagnostics,
    remember_verified_tests: bool,
    semantic_project_notes: bool,
    debugger: debugger::Debugger,
    py: Kernel,
    js: Kernel,
    pub(crate) jobs: jobs::Jobs,
}

#[derive(Clone, Copy)]
enum Tool {
    Workbench,
    Lsp,
    Eval,
}

impl Workbench {
    pub(crate) fn new(remember_verified_tests: bool, semantic_project_notes: bool) -> Self {
        Self {
            remember_verified_tests,
            semantic_project_notes,
            ..Self::default()
        }
    }

    pub(crate) fn lsp_tool(self: &Arc<Self>, cwd: &Path) -> embedded::HostTool {
        self.host_tool(cwd, Tool::Lsp, embedded::ExternalToolDefinition {
            name: "lsp".into(),
            description: "Navigate a trusted project with a local language server selected by source path. Use symbols or diagnostics for a file; workspace_symbols needs query. For definition, hover, references, implementations and rename give 1-based line and UTF-16 column. Rename needs new_name and returns a WorkspaceEdit proposal only, never writes. Results use zero-based LSP positions. reset restarts this server. Cold indexes can be incomplete.".into(),
            input_schema: json!({
                "type":"object","additionalProperties":false,"required":["action","path"],
                "properties":{
                    "action":{"type":"string","enum":intelligence::ACTIONS},
                    "path":{"type":"string","minLength":1},
                    "line":{"type":"integer","minimum":1},
                    "column":{"type":"integer","minimum":1},
                    "query":{"type":"string","maxLength":256},
                    "new_name":{"type":"string","maxLength":256},
                    "reset":{"type":"boolean"}
                }
            }),
        })
    }

    pub(crate) fn eval_tool(self: &Arc<Self>, cwd: &Path) -> embedded::HostTool {
        self.host_tool(cwd, Tool::Eval, embedded::ExternalToolDefinition {
            name: "eval".into(),
            description: "Execute trusted code locally without sandboxing. Python and Node JavaScript have separate persistent state in this conversation. Returns captured output and the last expression (including JS promises). Use reset to discard variables before execution or omit code with reset to stop that kernel. Timeout in seconds (default 30) or cancellation discards an executing kernel. Output capped at 16000 characters.".into(),
            input_schema: json!({
                "type":"object","additionalProperties":false,"required":["language"],
                "properties":{
                    "language":{"type":"string","enum":["python","javascript"]},
                    "code":{"type":"string","maxLength":65536},
                    "reset":{"type":"boolean"},
                    "timeout":{"type":"integer","minimum":1,"maximum":30}
                }
            }),
        })
    }

    pub(crate) fn tool(self: &Arc<Self>, cwd: &Path) -> embedded::HostTool {
        let mut actions = vec![
            "map",
            "remember",
            "recall",
            "forget",
            "python",
            "javascript",
            "debug",
            "debug_start",
            "debug_stop",
            "debug_breakpoints",
            "debug_threads",
            "debug_stack",
            "debug_scopes",
            "debug_evaluate",
            "debug_variables",
            "debug_resume",
            "build",
            "test",
            "verify",
            "last_verification",
            "forget_verification",
            "status",
            "wait",
            "cancel",
        ];
        actions.extend_from_slice(intelligence::ACTIONS);
        self.host_tool(cwd, Tool::Workbench, embedded::ExternalToolDefinition {
            name: "workbench".into(),
            description: "Project tools. map lists tracked source files. LSP actions use a warm language server selected by path; reset reindexes. Use 1-based line and UTF-16 column. rename takes new_name, proposal only. recall searches untrusted project notes by query. Only on explicit user request remember (query key, note) or forget (exact query key); never store secrets. python and javascript execute trusted code in persistent local processes without sandboxing; reset clears state. debug takes a Python snapshot at line. debug_start launches adapter, program and optional argv to breakpoints (source path, lines). debug_breakpoints replaces lines per path. debug_threads, debug_stack (optional thread), debug_scopes and debug_evaluate (frame ID in ref, expression in query), debug_variables (variablesReference in ref), debug_resume (optional step and thread), debug_stop control that session. Execution and evaluation are unsandboxed. verify waits for project tests and returns the next repair step. With verification memory enabled, last_verification gives advisory history, not evidence that current code passes. Never execute a stored command; use verify to check the current project. Only call forget_verification at the user's explicit request. build and test launch background project tasks; path selects related tests. When the receipt says completion_report is true, keep doing independent work and the result will arrive automatically. Use wait with a job id if you need to block for that result; do not poll status. status lists jobs and logs; cancel takes a job id. Check exit status before claiming success.".into(),
            input_schema: json!({
                "type":"object", "additionalProperties":false, "required":["action"],
                "properties":{
                    "action":{"type":"string","enum":actions},
                    "new_name":{"type":"string","maxLength":256},
                    "timeout":{"type":"integer","minimum":1,"maximum":30},
                    "path":{"type":"string"}, "code":{"type":"string","maxLength":65536},
                    "reset":{"type":"boolean"}, "line":{"type":"integer","minimum":1},
                    "column":{"type":"integer","minimum":1}, "id":{"type":"integer","minimum":1},
                    "query":{"type":"string","maxLength":2048},"note":{"type":"string","maxLength":2048},
                    "adapter":{"type":"string","enum":["gdb","lldb","debugpy"]},"program":{"type":"string"},
                    "argv":{"type":"array","items":{"type":"string","maxLength":1024},"maxItems":32},
                    "lines":{"type":"array","items":{"type":"integer","minimum":1},"maxItems":32},
                    "ref":{"type":"integer","minimum":0},"thread":{"type":"integer","minimum":0},
                    "step":{"type":"string","enum":["continue","next","stepIn","stepOut"]},
                    "variables":{"type":"array","items":{"type":"string"},"maxItems":20}
                }
            }),
        })
    }

    fn host_tool(
        self: &Arc<Self>,
        cwd: &Path,
        tool: Tool,
        definition: embedded::ExternalToolDefinition,
    ) -> embedded::HostTool {
        let state = self.clone();
        let root: Arc<Path> = cwd.into();
        embedded::HostTool::new(definition, move |args| {
            let state = state.clone();
            let root = root.clone();
            Box::pin(async move {
                let result = match tool {
                    Tool::Workbench => state.run(&root, args).await,
                    Tool::Lsp => deadline(35, state.index.query(&root, &args)).await,
                    Tool::Eval => state.evaluate(&root, &args["language"], &args).await,
                }?;
                Ok(vec![embedded::TextContentOrImage::text(result.to_string())])
            })
        })
    }

    async fn evaluate(&self, cwd: &Path, language: &Value, args: &Value) -> Result<Value> {
        let (kernel, js) = match language.as_str() {
            Some("python") => (&self.py, false),
            Some("javascript") => (&self.js, true),
            _ => return Err("Choose python or javascript".into()),
        };
        let timeout = args["timeout"].as_u64().unwrap_or(30);
        if !(1..=30).contains(&timeout) {
            return Err("Timeout must be between 1 and 30 seconds".into());
        }
        deadline(timeout, kernel.run(cwd, js, args)).await
    }

    async fn run(&self, cwd: &Path, args: Value) -> Result<Value> {
        let action = args["action"].as_str().ok_or("missing action")?;
        match action {
            "python" | "javascript" => self.evaluate(cwd, &args["action"], &args).await,
            "debug" => {
                if args["line"].as_u64().unwrap_or(0) == 0 {
                    return Err("line required".into());
                }
                let mut worker =
                    Worker::spawn(cwd, python(), &["-I", "-u", "-c", include_str!("debug.py")])?;
                deadline(30, worker.cell(&args)).await
            }
            action if action.starts_with("debug_") => {
                deadline(30, self.debugger.run(cwd, &args)).await
            }
            "remember" | "recall" | "forget" => {
                memory::run(cwd, args, self.semantic_project_notes).await
            }
            "verify" => self.verify(cwd, args["path"].as_str()).await,
            "last_verification" if self.remember_verified_tests => {
                verification::history(cwd, false).await
            }
            "last_verification" => Err("Verification memory is disabled".into()),
            "forget_verification" => verification::history(cwd, true).await,
            "status" => Ok(self.jobs.status()),
            "wait" => {
                self.jobs
                    .wait(args["id"].as_u64().ok_or("missing id")?)
                    .await
            }
            "cancel" => self.jobs.cancel(args["id"].as_u64().ok_or("missing id")?),
            "build" | "test" => {
                self.jobs
                    .start_background(cwd, action, args["path"].as_str())
                    .await
            }
            "map" => deadline(10, intelligence::map(cwd)).await,
            action if intelligence::ACTIONS.contains(&action) => {
                deadline(35, self.index.query(cwd, &args)).await
            }
            _ => Err("unknown workbench operation".into()),
        }
    }

    async fn verify(&self, cwd: &Path, path: Option<&str>) -> Result<Value> {
        let learning_root = if self.remember_verified_tests && !embedded::is_child_execution() {
            smol::fs::canonicalize(cwd).await.ok()
        } else {
            None
        };
        let (mut result, argv) = self
            .jobs
            .verify(learning_root.as_deref().unwrap_or(cwd), path)
            .await?;
        if result["passed"] == true
            && let Some(root) = learning_root
        {
            result["remembered"] = verification::remember(root, argv).await.into();
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workbench_rejects_unrecognized_requests() {
        smol::block_on(async {
            let state = Workbench::default();
            let root = tempfile::tempdir().unwrap();
            for request in [
                json!({}),
                json!({"action":"shell"}),
                json!({"action":"last_verification"}),
                json!({"action":"cancel","id":1}),
                json!({"action":"wait","id":1}),
                json!({"action":"debug","path":"test.py","line":0}),
                json!({"action":"javascript","timeout":31,"code":"1"}),
                json!({"action":"python"}),
                json!({"action":"rename","path":"a.rs","line":1}),
            ] {
                assert!(state.run(root.path(), request).await.is_err());
            }
            assert_eq!(
                state
                    .run(root.path(), json!({"action":"status"}))
                    .await
                    .unwrap(),
                json!([])
            );
        });
    }

    #[test]
    #[ignore = "requires cargo on PATH"]
    fn verification_reports_failure_then_success() {
        smol::block_on(async {
            let state = Workbench::default();
            // Parallel test processes may share CARGO_TARGET_DIR.
            let dir = tempfile::Builder::new()
                .prefix("shob_verify_")
                .tempdir()
                .unwrap();
            let cwd = dir.path();
            let name = cwd.file_name().unwrap().to_str().unwrap();
            std::fs::write(
                cwd.join("Cargo.toml"),
                format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n[lib]\npath='lib.rs'\n"),
            )
            .unwrap();
            for (passed, remaining) in [
                (false, 2),
                (false, 1),
                (false, 0),
                (true, 0),
                (false, 2),
                (true, 0),
            ] {
                std::fs::write(
                    cwd.join("lib.rs"),
                    format!("#[test] fn check() {{ assert!({passed}); }}"),
                )
                .unwrap();
                let result = state.run(cwd, json!({"action":"verify"})).await.unwrap();
                assert_eq!(result["passed"], passed, "{result}");
                assert_eq!(result["repair_attempts_left"], remaining);
                assert_eq!(state.jobs.take_pre_edit_verification(), None);
                state.jobs.note_edit();
                assert_eq!(
                    state.jobs.take_pre_edit_verification(),
                    (passed || remaining > 0).then(|| (result["id"].as_u64().unwrap(), passed))
                );
                assert_eq!(state.jobs.take_pre_edit_verification(), None);
            }
        });
    }

    #[test]
    #[ignore = "requires Python 3 and Node on PATH"]
    fn persistent_cells_reset_and_debug() {
        smol::block_on(async {
            let state = Workbench::default();
            let root = tempfile::tempdir().unwrap();
            for action in ["python", "javascript"] {
                for code in ["x = 39", "x + 3"] {
                    let response = state
                        .run(root.path(), json!({"action":action,"code":code}))
                        .await
                        .unwrap();
                    assert_eq!(response["ok"], true);
                    if code == "x + 3" {
                        assert_eq!(response["output"], "42\n");
                    }
                }
                let args = json!({"language":action,"code":"x"});
                let read = state
                    .evaluate(root.path(), &args["language"], &args)
                    .await
                    .unwrap();
                assert_eq!(read["output"], "39\n");
                state
                    .run(root.path(), json!({"action":action,"reset":true}))
                    .await
                    .unwrap();
                let response = state
                    .run(root.path(), json!({"action":action,"code":"x"}))
                    .await
                    .unwrap();
                assert_eq!(response["ok"], false);
                let code = if action == "python" {
                    "'x' * 20000"
                } else {
                    "'x'.repeat(20000)"
                };
                let response = state
                    .run(root.path(), json!({"action":action,"code":code}))
                    .await
                    .unwrap();
                assert_eq!(response["truncated"], true);
                assert_eq!(response["output"].as_str().unwrap().len(), 16000);
            }
            std::fs::write(root.path().join("sample.py"), "x = 5\ny = x + 2\n").unwrap();
            let result = state
                .run(
                    root.path(),
                    json!({"action":"debug","path":"sample.py",
                "line":2,"variables":["x"]}),
                )
                .await
                .unwrap();
            assert_eq!(result["variables"]["x"], "5");
        });
    }
}
