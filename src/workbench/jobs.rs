use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
pub(crate) struct Jobs {
    next: AtomicU64,
    changed: Arc<std::sync::atomic::AtomicBool>,
    rows: Mutex<VecDeque<Job>>,
}

struct Job {
    id: u64,
    command: String,
    done: Arc<Mutex<Option<String>>>,
    log: Arc<Mutex<VecDeque<u8>>>,
    stop: smol::channel::Sender<()>,
    completed: smol::channel::Receiver<()>,
    passed: Arc<std::sync::atomic::AtomicBool>,
}

async fn drain(mut stream: impl smol::io::AsyncRead + Unpin, log: Arc<Mutex<VecDeque<u8>>>) {
    let mut buf = [0u8; 4096];
    while let Ok(n) = stream.read(&mut buf).await {
        if n == 0 {
            break;
        }
        let mut tail = log.lock().unwrap();
        tail.extend(&buf[..n]);
        let remove = tail.len().saturating_sub(8192);
        tail.drain(..remove);
    }
}

async fn command(cwd: &Path, action: &str, path: Option<&str>) -> Result<Vec<String>> {
    let test = action == "test";
    if smol::fs::metadata(cwd.join("Cargo.toml")).await.is_ok() {
        if !test {
            return Ok(vec!["cargo".into(), "check".into()]);
        }
        let mut args = vec!["cargo".into(), "test".into()];
        if let Some(file) = path {
            let p = Path::new(file);
            if p.parent() == Some(Path::new("tests"))
                && file.ends_with(".rs")
                && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
                && !stem.starts_with('-')
            {
                args.extend(["--test".into(), stem.to_owned()]);
            }
        }
        return Ok(args);
    }
    if smol::fs::metadata(cwd.join("package.json")).await.is_ok() {
        let mut args = vec![if cfg!(windows) { "npm.cmd" } else { "npm" }.to_owned()];
        if test {
            args.push("test".into());
        } else {
            args.extend(["run".into(), "build".into()]);
        }
        return Ok(args);
    }
    if test
        && (smol::fs::metadata(cwd.join("pyproject.toml")).await.is_ok()
            || smol::fs::metadata(cwd.join("pytest.ini")).await.is_ok())
    {
        let mut args = vec![
            python().to_owned(),
            "-m".into(),
            "pytest".into(),
            "-q".into(),
        ];
        if let Some(file) = path {
            let p = Path::new(file);
            if let Some(name) = p.file_name().and_then(|s| s.to_str())
                && name.ends_with(".py")
                && p.components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                let candidate = if name.starts_with("test_") || name.ends_with("_test.py") {
                    p.to_owned()
                } else {
                    PathBuf::from("tests").join(format!("test_{name}"))
                };
                if smol::fs::metadata(cwd.join(&candidate)).await.is_ok() {
                    args.push(format!("./{}", candidate.display()));
                }
            }
        }
        return Ok(args);
    }
    Err("No supported project manifest for that operation".into())
}

impl Jobs {
    pub(crate) fn take_changed(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }

    pub(crate) fn labels(&self) -> Vec<(u64, String, bool)> {
        let Ok(rows) = self.rows.try_lock() else {
            return Vec::new();
        };
        rows.iter()
            .rev()
            .take(4)
            .map(|row| {
                let done = row.done.try_lock().ok().and_then(|s| s.clone());
                let running = done.is_none();
                (
                    row.id,
                    format!(
                        "#{}  {}  ·  {}",
                        row.id,
                        row.command,
                        done.unwrap_or_else(|| "running".into())
                    ),
                    running,
                )
            })
            .collect()
    }

    pub(crate) fn busy(&self) -> bool {
        self.rows.try_lock().map_or(true, |rows| {
            rows.iter()
                .any(|job| job.done.try_lock().map_or(true, |state| state.is_none()))
        })
    }

    pub(crate) fn cancel(&self, id: u64) -> Result<Value> {
        let rows = self.rows.try_lock().map_err(|_| "Jobs busy, retry")?;
        let job = rows.iter().find(|j| j.id == id).ok_or("Unknown job")?;
        job.stop
            .try_send(())
            .map_err(|_| "Already stopped or stopping")?;
        Ok(json!({"stopping":id}))
    }

    pub(super) fn status(&self) -> Value {
        let rows = self.rows.lock().unwrap();
        Value::Array(rows.iter().map(|j| {
            let bytes: Vec<u8> = j.log.lock().unwrap().iter().copied().collect();
            json!({"id":j.id,"command":j.command,"state":j.done.lock().unwrap().as_deref().unwrap_or("running"),
                "tail":String::from_utf8_lossy(&bytes)})
        }).collect())
    }

    pub(super) async fn verify(&self, cwd: &Path, path: Option<&str>) -> Result<Value> {
        let started = self.start(cwd, "test", path).await?;
        if let Some(id) = started["existing"].as_u64() {
            return Err(format!(
                "Test job {id} started earlier. Check status and verify again after it finishes; it may predate your changes."
            ));
        }
        let id = started["started"].as_u64().ok_or("Missing test job")?;
        let (completed, done, passed, log, failures) = {
            let rows = self.rows.lock().unwrap();
            let job = rows.iter().find(|j| j.id == id).ok_or("Test job expired")?;
            let failures = rows
                .iter()
                .rev()
                .filter(|j| j.id < id && j.command == job.command)
                .take_while(|j| !j.passed.load(Ordering::Acquire))
                .count();
            (
                job.completed.clone(),
                job.done.clone(),
                job.passed.clone(),
                job.log.clone(),
                failures,
            )
        };
        let _ = completed.recv().await;
        let state = done.lock().unwrap().clone().ok_or("Test job interrupted")?;
        let bytes: Vec<u8> = log.lock().unwrap().iter().copied().collect();
        let success = passed.load(Ordering::Acquire);
        let next = if success {
            "verified"
        } else if failures >= 2 || matches!(state.as_str(), "cancelled" | "timed out") {
            "stop and report the unresolved failure"
        } else {
            "inspect the failure, correct the implementation if authorized, then call verify again with the same path"
        };
        Ok(
            json!({"id":id,"command":started["command"],"state":state,"passed":success,"next":next,"untrusted_output":String::from_utf8_lossy(&bytes)}),
        )
    }

    pub(super) async fn start(
        &self,
        cwd: &Path,
        action: &str,
        path: Option<&str>,
    ) -> Result<Value> {
        let argv = command(cwd, action, path).await?;
        let label = argv.join(" ");
        let mut rows = self.rows.lock().unwrap();
        if let Some(job) = rows
            .iter()
            .find(|j| j.command == label && j.done.lock().unwrap().is_none())
        {
            return Ok(json!({"existing":job.id,"command":label}));
        }
        if rows
            .iter()
            .filter(|j| j.done.lock().unwrap().is_none())
            .count()
            >= 2
        {
            return Err("Two jobs active. Check status or cancel one.".into());
        }
        if rows.len() >= 4
            && let Some(pos) = rows.iter().position(|j| j.done.lock().unwrap().is_some())
        {
            rows.remove(pos);
        }
        let mut launch = std::process::Command::new(&argv[0]);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            launch.process_group(0);
        }
        let mut child = Command::from(launch)
            .args(&argv[1..])
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(err)?;
        let stdout = child.stdout.take().ok_or("missing stdout")?;
        let stderr = child.stderr.take().ok_or("missing stderr")?;
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (stop, cancel) = smol::channel::bounded(1);
        let done = Arc::new(Mutex::new(None));
        let log = Arc::new(Mutex::new(VecDeque::new()));
        let (finish, completed) = smol::channel::bounded::<()>(1);
        let passed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        rows.push_back(Job {
            completed,
            passed: passed.clone(),
            id,
            command: label.clone(),
            done: done.clone(),
            log: log.clone(),
            stop,
        });
        drop(rows);
        self.changed.store(true, Ordering::Release);
        let changed = self.changed.clone();
        smol::spawn(async move {
            let drain_both = smol::future::zip(drain(stdout, log.clone()), drain(stderr, log));
            let (result, success) = smol::future::race(
                async {
                    let (status, _) = smol::future::zip(child.status(), drain_both).await;
                    status
                        .map(|s| (s.to_string(), s.success()))
                        .unwrap_or_else(|e| (err(e), false))
                },
                async {
                    let reason = smol::future::race(
                        async {
                            let _ = cancel.recv().await;
                            "cancelled"
                        },
                        async {
                            smol::Timer::after(Duration::from_secs(900)).await;
                            "timed out"
                        },
                    )
                    .await;
                    (reason.to_owned(), false)
                },
            )
            .await;
            #[cfg(unix)]
            if matches!(result.as_str(), "cancelled" | "timed out")
                && matches!(child.try_status(), Ok(None))
                && let Ok(pid) = i32::try_from(child.id())
                && pid > 1
            {
                // SAFETY: this live child was spawned as its own process-group
                // leader. Signal only that group, never the desktop's group.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
            drop(child);
            passed.store(success, Ordering::Release);
            *done.lock().unwrap() = Some(result);
            drop(finish);
            changed.store(true, Ordering::Release);
            crate::agent_bridge::signal_wake();
        })
        .detach();
        crate::agent_bridge::signal_wake();
        Ok(json!({"started":id,"command":label}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_integration_target_and_related_python_test() {
        smol::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            std::fs::write(root.join("Cargo.toml"), "").unwrap();
            assert_eq!(
                command(root, "test", Some("tests/parse.rs")).await.unwrap(),
                ["cargo", "test", "--test", "parse"]
            );
            assert_eq!(
                command(root, "test", Some("tests/--help.rs"))
                    .await
                    .unwrap(),
                ["cargo", "test"]
            );
            let py = tempfile::tempdir().unwrap();
            let root = py.path();
            std::fs::write(root.join("pyproject.toml"), "").unwrap();
            std::fs::create_dir(root.join("tests")).unwrap();
            std::fs::write(root.join("tests/test_api.py"), "").unwrap();
            assert_eq!(
                command(root, "test", Some("src/api.py"))
                    .await
                    .unwrap()
                    .len(),
                5
            );
            assert_eq!(
                command(root, "test", Some("../api.py"))
                    .await
                    .unwrap()
                    .len(),
                4
            );
        });
    }
}
