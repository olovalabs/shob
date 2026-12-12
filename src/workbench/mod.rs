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

struct Worker {
    _child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Worker {
    fn spawn(cwd: &Path, program: &str, args: &[&str]) -> Result<Self> {
        let mut child = Command::new(program)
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
            _child: child,
        })
    }

    async fn line(&mut self, cap: u64) -> Result<String> {
        let mut bytes = Vec::new();
        (&mut self.output)
            .take(cap)
            .read_until(b'\n', &mut bytes)
            .await
            .map_err(err)?;
        if bytes.last() != Some(&b'\n') {
            return Err("Worker exited or exceeded the response limit".into());
        }
        String::from_utf8(bytes).map_err(err)
    }

    async fn cell(&mut self, args: &Value) -> Result<Value> {
        self.input
            .write_all(format!("{args}\n").as_bytes())
            .await
            .map_err(err)?;
        self.input.flush().await.map_err(err)?;
        serde_json::from_str(&self.line(262144).await?).map_err(err)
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
        let mut slot = self.worker.lock().await;
        if args["reset"] == true {
            *slot = None;
        }
        let code = args["code"].as_str().ok_or("code required")?;
        if code.len() > 65536 {
            return Err("cell too large".into());
        }
        if code.is_empty() && args["reset"] == true {
            return Ok(json!({"reset": true}));
        }
        // Move the worker out while pending. Dropping a cancelled call must
        // discard its process and protocol buffer together.
        let mut worker = match slot.take() {
            Some(w) => w,
            None if js => Worker::spawn(cwd, "node", &["-e", include_str!("kernel.js")])?,
            None => Worker::spawn(
                cwd,
                python(),
                &["-I", "-u", "-c", include_str!("kernel.py")],
            )?,
        };
        let reply = deadline(30, worker.cell(args)).await?;
        *slot = Some(worker);
        Ok(reply)
    }
}

#[derive(Default)]
pub(crate) struct Workbench {
    index: intelligence::Index,
    debugger: debugger::Debugger,
    py: Kernel,
    js: Kernel,
    pub(crate) jobs: jobs::Jobs,
}

impl Workbench {
    pub(crate) fn tool(self: &Arc<Self>, cwd: &Path) -> embedded::HostTool {
        let state = self.clone();
        let root = cwd.to_owned();
        embedded::HostTool::new(embedded::ExternalToolDefinition {
            name: "workbench".into(),
            description: "Project tools. map lists tracked source files. symbols, definition, hover, references and workspace_symbols (query) use a warm language server selected by path; reset reindexes. Use 1-based line and UTF-16 column. recall searches untrusted project notes by query. Only on explicit user request remember (query key, note) or forget (exact query key); never store secrets. python and javascript execute trusted code in persistent local processes without sandboxing; reset clears state. debug takes a Python snapshot at line. debug_start launches adapter, program and optional argv to breakpoints (source path, lines). debug_breakpoints replaces lines per path. debug_threads, debug_stack (optional thread), debug_scopes and debug_evaluate (frame ID in ref, expression in query), debug_variables (variablesReference in ref), debug_resume (optional step and thread), debug_stop control that session. Execution and evaluation are unsandboxed. verify waits for project tests and returns the next repair step. build and test launch background project tasks; path selects related tests. status lists jobs and logs; cancel requires job id. Check exit status before claiming success.".into(),
            input_schema: json!({
                "type":"object", "additionalProperties":false, "required":["action"],
                "properties":{
                    "action":{"type":"string","enum":["map","symbols","definition","references","hover","workspace_symbols","remember","recall","forget","python","javascript","debug","debug_start","debug_stop","debug_breakpoints","debug_threads","debug_stack","debug_scopes","debug_evaluate","debug_variables","debug_resume","build","test","verify","status","cancel"]},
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
        }, move |args| {
            let state = state.clone();
            let root = root.clone();
            Box::pin(async move {
                let result = state.run(&root, args).await?;
                Ok(vec![embedded::TextContentOrImage::text(result.to_string())])
            })
        })
    }

    async fn run(&self, cwd: &Path, args: Value) -> Result<Value> {
        let action = args["action"].as_str().ok_or("missing action")?;
        match action {
            "python" | "javascript" => {
                let js = action == "javascript";
                let kernel = if js { &self.js } else { &self.py };
                kernel.run(cwd, js, &args).await
            }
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
            "remember" | "recall" | "forget" => memory::run(cwd, args).await,
            "verify" => self.jobs.verify(cwd, args["path"].as_str()).await,
            "status" => Ok(self.jobs.status()),
            "cancel" => self.jobs.cancel(args["id"].as_u64().ok_or("missing id")?),
            "build" | "test" => self.jobs.start(cwd, action, args["path"].as_str()).await,
            "map" => deadline(10, intelligence::map(cwd)).await,
            "symbols" | "definition" | "references" | "hover" | "workspace_symbols" => {
                deadline(35, self.index.query(cwd, &args)).await
            }
            _ => Err("unknown workbench operation".into()),
        }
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
                json!({"action":"cancel","id":1}),
                json!({"action":"debug","path":"test.py","line":0}),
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
            let dir = tempfile::tempdir().unwrap();
            let cwd = dir.path();
            std::fs::write(
                cwd.join("Cargo.toml"),
                "[package]\nname='demo'\nversion='0.1.0'\nedition='2021'\n[lib]\npath='lib.rs'\n",
            )
            .unwrap();
            for passed in [false, true] {
                std::fs::write(
                    cwd.join("lib.rs"),
                    format!("#[test] fn check() {{ assert!({passed}); }}"),
                )
                .unwrap();
                let result = state.run(cwd, json!({"action":"verify"})).await.unwrap();
                assert_eq!(result["passed"], passed, "{result}");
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
                let response = state
                    .run(
                        root.path(),
                        json!({"action":action,"code":"x","reset":true}),
                    )
                    .await
                    .unwrap();
                assert_eq!(response["ok"], false);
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
