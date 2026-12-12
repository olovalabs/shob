//! Local shell latency benchmark (from agent/):
//! cargo run -p tools --example bench_shell -- 15
//! Samples include shell startup; no inference, network, approvals or UI rendering.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent::types::TextContentOrImage;
use tokio_util::sync::CancellationToken;
use tools::shell_output::{execute_shell_with_capture, ShellCaptureOptions};
use tools::{create_bash_tool, ExecutionToolContext, OsExecutionEnv, Shell, ShellExecOptions};

type Times = Arc<Mutex<Vec<(String, f64)>>>;
fn millis(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}
fn record(times: &Times, name: &str, time: Duration) {
    times.lock().unwrap().push((name.to_owned(), millis(time)));
}
fn text(result: &agent::types::AgentToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|part| match part {
            TextContentOrImage::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let samples = std::env::args()
        .nth(1)
        .map(|n| n.parse::<usize>().unwrap())
        .unwrap_or(15)
        .clamp(1, 100);
    let times: Times = Arc::new(Mutex::new(Vec::new()));
    let dir = tempfile::tempdir().unwrap();
    let env = Arc::new(OsExecutionEnv::with_cwd(dir.path().into()));
    let tool = create_bash_tool(&ExecutionToolContext::new(env.clone(), None), None);
    let explicit =
        Arc::new(OsExecutionEnv::with_cwd(dir.path().into()).with_shell_path("/bin/bash".into()));
    let explicit_tool = create_bash_tool(&ExecutionToolContext::new(explicit.clone(), None), None);
    let capture_env: Arc<dyn tools::ExecutionEnv> = env.clone();
    for shell in [&env, &explicit] {
        assert_eq!(
            shell
                .exec("printf ready", Default::default())
                .await
                .unwrap()
                .stdout,
            "ready"
        );
    }
    let params = serde_json::json!({"command": "printf ready"});
    for _ in 0..samples {
        for (name, shell, tool) in [
            ("default", &env, &tool),
            ("bash", &explicit, &explicit_tool),
        ] {
            let start = Instant::now();
            let out = shell
                .exec("printf ready", Default::default())
                .await
                .unwrap();
            record(&times, &format!("builtin_exec_{name}"), start.elapsed());
            assert_eq!(out.stdout, "ready");

            let args = params.clone();
            let start = Instant::now();
            let result = tool
                .execute("short", args, CancellationToken::new(), Arc::new(|_| {}))
                .await
                .unwrap();
            record(&times, &format!("builtin_tool_{name}"), start.elapsed());
            assert_eq!(text(&result), "ready");
        }
        // Control measurement: only Command::spawn(), not scheduling or execution.
        let mut command = tokio::process::Command::new("/bin/bash");
        command
            .args(["-c", ":"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let start = Instant::now();
        let mut child = command.spawn().unwrap();
        record(&times, "command_spawn", start.elapsed());
        assert!(child.wait().await.unwrap().success());

        let first = Arc::new(Mutex::new(None));
        let callback_first = first.clone();
        let first_error = Arc::new(Mutex::new(None));
        let callback_error = first_error.clone();
        let start = Instant::now();
        let out = env
            .exec(
                "printf ready; printf error >&2",
                ShellExecOptions {
                    on_stdout: Some(Box::new(move |chunk| {
                        if !chunk.is_empty() {
                            callback_first
                                .lock()
                                .unwrap()
                                .get_or_insert_with(|| start.elapsed());
                        }
                    })),
                    on_stderr: Some(Box::new(move |chunk| {
                        if !chunk.is_empty() {
                            callback_error
                                .lock()
                                .unwrap()
                                .get_or_insert_with(|| start.elapsed());
                        }
                    })),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(out.stdout, "ready");
        assert_eq!(out.stderr, "error");
        record(&times, "exec_first_stdout", first.lock().unwrap().unwrap());
        record(
            &times,
            "exec_first_stderr",
            first_error.lock().unwrap().unwrap(),
        );
        record(&times, "exec_total", start.elapsed());

        let updates = Arc::new(Mutex::new(Vec::<(Duration, String)>::new()));
        let callback_updates = updates.clone();
        let start = Instant::now();
        let result = tool.execute("paced", serde_json::json!({"command": "printf first; sleep 0.02; printf second; sleep 0.2"}), CancellationToken::new(), Arc::new(move |result| {
            let output = text(&result);
            if !output.is_empty() { callback_updates.lock().unwrap().push((start.elapsed(), output)); }
        })).await.unwrap();
        assert_eq!(text(&result), "firstsecond");
        let updates = updates.lock().unwrap();
        record(&times, "tool_first_output", updates.first().unwrap().0);
        record(
            &times,
            "tool_second_output",
            updates
                .iter()
                .find(|(_, output)| output.contains("second"))
                .unwrap()
                .0,
        );
        record(&times, "tool_paced_total", start.elapsed());
        drop(updates);

        let ready = Arc::new(tokio::sync::Notify::new());
        let callback_ready = ready.clone();
        let cancel = CancellationToken::new();
        let mut execution = Box::pin(env.exec(
            "printf ready; sleep 30",
            ShellExecOptions {
                cancel: Some(&cancel),
                on_stdout: Some(Box::new(move |_| callback_ready.notify_one())),
                ..Default::default()
            },
        ));
        tokio::select! {
            _ = ready.notified() => {},
            result = &mut execution => panic!("exited before cancellation: {result:?}"),
            _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("no ready output"),
        }
        let start = Instant::now();
        cancel.cancel();
        assert_eq!(
            execution.await.unwrap_err().code,
            tools::ExecutionErrorCode::Aborted
        );
        record(&times, "cancel_after_ready", start.elapsed());

        let start = Instant::now();
        assert_eq!(
            env.exec(
                "sleep 30",
                ShellExecOptions {
                    timeout: Some(0.02),
                    ..Default::default()
                }
            )
            .await
            .unwrap_err()
            .code,
            tools::ExecutionErrorCode::Timeout
        );
        record(&times, "timeout_20ms_total", start.elapsed());

        let start = Instant::now();
        let out = env
            .exec("head -c 1048576 /dev/zero | tr '\\0' x", Default::default())
            .await
            .unwrap();
        assert_eq!(out.stdout.len(), 1048576);
        record(&times, "exec_1mib", start.elapsed());

        let start = Instant::now();
        let capture = execute_shell_with_capture(
            &capture_env,
            "head -c 1048576 /dev/zero | tr '\\0' x",
            ShellCaptureOptions {
                update_interval: Some(Duration::from_millis(100)),
                on_chunk: Some(Box::new(|_, snapshot| {
                    std::hint::black_box(snapshot());
                })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        record(&times, "capture_1mib", start.elapsed());
        assert_eq!(capture.metrics.captured_bytes, 1048576);
        let path = capture.full_output_path.expect("complete capture log");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 1048576);
        std::fs::remove_file(path).unwrap();

        let start = Instant::now();
        let capture = execute_shell_with_capture(
            &capture_env,
            "printf small",
            ShellCaptureOptions {
                persist_output: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        record(&times, "capture_persist_small", start.elapsed());
        let path = capture.full_output_path.expect("requested small log");
        assert_eq!(std::fs::read(&path).unwrap(), b"small");
        std::fs::remove_file(path).unwrap();

        let start = Instant::now();
        let result = tool
            .execute(
                "volume",
                serde_json::json!({"command": "head -c 1048576 /dev/zero | tr '\\0' x"}),
                CancellationToken::new(),
                Arc::new(|_| {}),
            )
            .await
            .unwrap();
        let path = result.details["full_output_path"]
            .as_str()
            .expect("truncated log path");
        let log_bytes = std::fs::metadata(path).unwrap().len();
        assert_eq!(log_bytes, 1048576, "capture log must include every byte");
        std::fs::remove_file(path).unwrap();
        record(&times, "tool_1mib", start.elapsed());
    }
    let times = times.lock().unwrap();
    let mut names: Vec<_> = times.iter().map(|(name, _)| name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    println!("metric,samples,p50_ms,p95_ms");
    for name in names {
        let mut values: Vec<_> = times
            .iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| *value)
            .collect();
        values.sort_by(f64::total_cmp);
        println!(
            "{name},{},{:.3},{:.3}",
            values.len(),
            values[values.len() / 2],
            values[((values.len() * 95).div_ceil(100)).saturating_sub(1)]
        );
    }
}
