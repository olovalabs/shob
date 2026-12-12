use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

const MAX_OUTPUT: u64 = 32 * 1024;
const USAGE: &str = "Usage: shob worktree review WORKER_DIR\n       shob worktree integrate WORKER_DIR TARGET_REF BASE TIP\nRun from the target checkout. Use the full target ref and commit IDs from review.";

fn git(dir: &Path) -> Command {
    let mut command = crate::git_workspace::git_cmd(dir);
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_NAMESPACE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        command.env_remove(key);
    }
    command.args([
        "-c",
        "submodule.recurse=false",
        "-c",
        "core.fsmonitor=false",
        "--no-pager",
    ]);
    command
}

fn output(dir: &Path, args: &[&str]) -> Result<String> {
    let mut child = git(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .context("Could not start Git")?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(MAX_OUTPUT + 1)
        .read_to_end(&mut bytes);
    if read.is_err() || bytes.len() as u64 > MAX_OUTPUT {
        let _ = child.kill();
    }
    let status = child.wait().context("Could not wait for Git")?;
    read.context("Could not read Git output")?;
    ensure!(
        bytes.len() as u64 <= MAX_OUTPUT,
        "Git output exceeds the review limit"
    );
    ensure!(status.success(), "git {} failed ({status})", args[0]);
    Ok(String::from_utf8(bytes)?
        .trim_end_matches(['\n', '\r'])
        .to_owned())
}

fn clean(dir: &Path) -> Result<bool> {
    let mut child = git(dir)
        .args([
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let read = child.stdout.take().unwrap().read(&mut [0_u8; 1]);
    if !matches!(read, Ok(0)) {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let count = read?;
    if count != 0 {
        return Ok(false);
    }
    ensure!(
        status.success(),
        "Could not inspect checkout status ({status})"
    );
    Ok(true)
}

fn operation_in_progress(dir: &Path) -> Result<bool> {
    let states = output(
        dir,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "MERGE_HEAD",
            "--git-path",
            "CHERRY_PICK_HEAD",
            "--git-path",
            "REVERT_HEAD",
            "--git-path",
            "rebase-apply",
            "--git-path",
            "rebase-merge",
            "--git-path",
            "sequencer",
            "--git-path",
            "BISECT_START",
        ],
    )?;
    for path in states.lines() {
        if Path::new(path).try_exists()? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn ancestor(dir: &Path, first: &str, second: &str) -> Result<bool> {
    let status = git(dir)
        .args(["merge-base", "--is-ancestor", first, second])
        .stdin(Stdio::null())
        .status()?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!("Could not compare commit ancestry ({status})"),
    }
}

fn full_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Eligibility {
    Ready,
    AlreadyIntegrated,
    Diverged,
    TargetDirty,
    WorkerDirty,
    OperationInProgress,
}

#[derive(Debug, Serialize)]
struct Review {
    target: PathBuf,
    worker: PathBuf,
    target_ref: String,
    base: String,
    tip: String,
    eligibility: Eligibility,
}

fn inspect(target: &Path, worker: &Path) -> Result<Review> {
    let root = |path: &Path| -> Result<PathBuf> {
        Ok(PathBuf::from(output(path, &["rev-parse", "--show-toplevel"])?).canonicalize()?)
    };
    let target = root(target)?;
    let worker = root(worker)?;
    ensure!(
        target != worker,
        "The worker and target must be distinct checkouts"
    );
    let common = |dir: &Path| -> Result<PathBuf> {
        Ok(PathBuf::from(output(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?)
        .canonicalize()?)
    };
    ensure!(
        common(&target)? == common(&worker)?,
        "The worker must be a linked worktree of the same repository"
    );
    let target_ref = output(&target, &["symbolic-ref", "--quiet", "HEAD"])
        .context("The target must be on a named local branch")?;
    ensure!(
        target_ref.starts_with("refs/heads/"),
        "The target must be on a named local branch"
    );
    let base = output(&target, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    let tip = output(&worker, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    ensure!(
        full_oid(&base) && full_oid(&tip),
        "Git did not return full commit IDs"
    );
    let eligibility = if operation_in_progress(&target)? || operation_in_progress(&worker)? {
        Eligibility::OperationInProgress
    } else if !clean(&target)? {
        Eligibility::TargetDirty
    } else if !clean(&worker)? {
        Eligibility::WorkerDirty
    } else if ancestor(&target, &tip, &base)? {
        Eligibility::AlreadyIntegrated
    } else if ancestor(&target, &base, &tip)? {
        Eligibility::Ready
    } else {
        Eligibility::Diverged
    };
    Ok(Review {
        target,
        worker,
        target_ref,
        base,
        tip,
        eligibility,
    })
}

fn integrate(
    target: &Path,
    worker: &Path,
    target_ref: &str,
    base: &str,
    tip: &str,
) -> Result<Review> {
    ensure!(
        full_oid(base) && full_oid(tip),
        "Use the full commit IDs from worktree review"
    );
    let review = inspect(target, worker)?;
    ensure!(
        review.target_ref == target_ref && review.base == base && review.tip == tip,
        "Target branch or commits changed; run worktree review again"
    );
    ensure!(
        review.eligibility == Eligibility::Ready,
        "Cannot integrate: {:?}",
        review.eligibility
    );
    let hooks = tempfile::tempdir()?;
    let mut hooks_config = std::ffi::OsString::from("core.hooksPath=");
    hooks_config.push(hooks.path());
    ensure!(
        output(&review.target, &["symbolic-ref", "--quiet", "HEAD"])? == target_ref
            && output(&review.target, &["rev-parse", "--verify", "HEAD^{commit}"])? == base,
        "Target changed during integration; run worktree review again"
    );
    let status = git(&review.target)
        .env("GIT_REFLOG_ACTION", "shob worktree integrate")
        .arg("-c")
        .arg(hooks_config)
        .args([
            "merge",
            "--ff-only",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--",
            tip,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()?;
    ensure!(status.success(), "Git refused the fast-forward ({status})");
    ensure!(
        output(&review.target, &["symbolic-ref", "--quiet", "HEAD"])? == target_ref
            && output(&review.target, &["rev-parse", "--verify", "HEAD^{commit}"])? == tip,
        "Target moved during the fast-forward; inspect Git status and reflog before continuing"
    );
    Ok(review)
}

pub(crate) fn run(args: &[String]) -> Result<()> {
    if args.is_empty() || matches!(args, [help] if matches!(help.as_str(), "--help" | "-h")) {
        println!("{USAGE}");
        return Ok(());
    }
    let cwd = std::env::current_dir()?;
    let response = match args {
        [command, worker] if command == "review" => {
            let review = inspect(&cwd, Path::new(worker))?;
            let diffstat = if review.eligibility == Eligibility::Ready {
                Some(output(
                    &review.target,
                    &[
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--stat=90,48,30",
                        &review.base,
                        &review.tip,
                        "--",
                    ],
                )?)
            } else {
                None
            };
            let range = format!("{}..{}", review.base, review.tip);
            let commits = output(&review.target, &["rev-list", "--max-count=33", &range])?;
            let worker_commits: Vec<_> = commits.lines().take(32).collect();
            let truncated = commits.lines().count() > worker_commits.len();
            serde_json::json!({"review": review, "diffstat": diffstat, "worker_commits": worker_commits,
                "worker_commits_truncated": truncated})
        }
        [command, worker, target_ref, base, tip] if command == "integrate" => {
            let review = integrate(&cwd, Path::new(worker), target_ref, base, tip)?;
            serde_json::json!({"target": review.target, "target_ref": review.target_ref, "integrated_tip": review.tip})
        }
        _ => bail!("{USAGE}"),
    };
    println!("{}", serde_json::to_string_pretty(&response)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture(root: &Path) -> (PathBuf, PathBuf) {
        let target = root.join("main checkout");
        let worker = root.join("worker checkout");
        fs::create_dir(&target).unwrap();
        output(&target, &["init", "--template=", "-b", "main"]).unwrap();
        output(
            &target,
            &["config", "user.email", "shob-test@example.invalid"],
        )
        .unwrap();
        output(&target, &["config", "user.name", "Shob Worktree Test"]).unwrap();
        output(&target, &["config", "commit.gpgsign", "false"]).unwrap();
        output(
            &target,
            &["config", "core.hooksPath", ".git/shob-test-no-hooks"],
        )
        .unwrap();
        fs::write(target.join(".gitignore"), "ignored.txt\n").unwrap();
        output(&target, &["add", ".gitignore"]).unwrap();
        output(&target, &["commit", "-m", "base"]).unwrap();
        output(
            &target,
            &["worktree", "add", "-b", "worker", worker.to_str().unwrap()],
        )
        .unwrap();
        fs::write(worker.join("result.txt"), "worker result\n").unwrap();
        output(&worker, &["add", "result.txt"]).unwrap();
        output(&worker, &["commit", "-m", "worker result"]).unwrap();
        (target, worker)
    }

    #[test]
    fn integrates_only_the_reviewed_branch_and_commits_in_clean_checkouts() {
        let dir = tempfile::tempdir().unwrap();
        let (target, worker) = fixture(dir.path());
        let reviewed = inspect(&target, &worker).unwrap();
        assert_eq!(reviewed.eligibility, Eligibility::Ready);
        assert!(inspect(&target, &target).is_err());
        assert!(
            integrate(
                &target,
                &worker,
                &reviewed.target_ref,
                "HEAD",
                &reviewed.tip
            )
            .is_err()
        );
        let apply = || {
            integrate(
                &target,
                &worker,
                &reviewed.target_ref,
                &reviewed.base,
                &reviewed.tip,
            )
        };

        let merge_state = target.join(".git/MERGE_HEAD");
        fs::write(&merge_state, format!("{}\n", reviewed.tip)).unwrap();
        assert_eq!(
            inspect(&target, &worker).unwrap().eligibility,
            Eligibility::OperationInProgress
        );
        assert!(apply().is_err());
        assert!(merge_state.exists());
        fs::remove_file(merge_state).unwrap();

        fs::write(target.join("result.txt"), "local, untracked\n").unwrap();
        assert_eq!(
            inspect(&target, &worker).unwrap().eligibility,
            Eligibility::TargetDirty
        );
        assert!(apply().is_err());
        assert_eq!(
            fs::read_to_string(target.join("result.txt")).unwrap(),
            "local, untracked\n"
        );
        fs::remove_file(target.join("result.txt")).unwrap();
        fs::write(worker.join("result.txt"), "uncommitted\n").unwrap();
        assert_eq!(
            inspect(&target, &worker).unwrap().eligibility,
            Eligibility::WorkerDirty
        );
        assert!(apply().is_err());
        output(&worker, &["restore", "--", "result.txt"]).unwrap();

        output(&target, &["switch", "-c", "different-target"]).unwrap();
        assert!(apply().unwrap_err().to_string().contains("changed"));
        output(&target, &["switch", "main"]).unwrap();
        output(
            &worker,
            &["commit", "--allow-empty", "-m", "new worker revision"],
        )
        .unwrap();
        assert!(apply().unwrap_err().to_string().contains("changed"));
        let reviewed = inspect(&target, &worker).unwrap();
        integrate(
            &target,
            &worker,
            &reviewed.target_ref,
            &reviewed.base,
            &reviewed.tip,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(target.join("result.txt")).unwrap(),
            "worker result\n"
        );
        assert_eq!(
            inspect(&target, &worker).unwrap().eligibility,
            Eligibility::AlreadyIntegrated
        );
    }

    #[test]
    fn divergent_or_ignored_file_collisions_leave_the_target_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let (target, worker) = fixture(dir.path());
        fs::write(target.join("ignored.txt"), "local only\n").unwrap();
        fs::write(worker.join("ignored.txt"), "worker committed\n").unwrap();
        output(&worker, &["add", "-f", "ignored.txt"]).unwrap();
        output(&worker, &["commit", "-m", "worker includes ignored file"]).unwrap();
        let review = inspect(&target, &worker).unwrap();
        assert_eq!(review.eligibility, Eligibility::Ready);
        assert!(
            integrate(
                &target,
                &worker,
                &review.target_ref,
                &review.base,
                &review.tip
            )
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(target.join("ignored.txt")).unwrap(),
            "local only\n"
        );
        assert_eq!(
            output(&target, &["rev-parse", "HEAD"]).unwrap(),
            review.base
        );
        assert!(!target.join("result.txt").exists());
        assert!(!operation_in_progress(&target).unwrap());

        output(
            &target,
            &["commit", "--allow-empty", "-m", "target diverged"],
        )
        .unwrap();
        let diverged = inspect(&target, &worker).unwrap();
        assert_eq!(diverged.eligibility, Eligibility::Diverged);
        assert!(
            integrate(
                &target,
                &worker,
                &diverged.target_ref,
                &diverged.base,
                &diverged.tip
            )
            .is_err()
        );
        assert_eq!(
            output(&target, &["rev-parse", "HEAD"]).unwrap(),
            diverged.base
        );
        assert!(!operation_in_progress(&target).unwrap());
    }
}
