use serde::Deserialize;
use smol::{Timer, future::race, io::AsyncReadExt, process::Command};
use std::{
    collections::HashMap,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};
use url::Url;

const MAX_OUTPUT: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct GitHubBranch {
    pub(crate) head: GitHubRepo,
    pub(crate) base: GitHubRepo,
    pub(crate) name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct GitHubRepo {
    owner: String,
    name: String,
}

impl GitHubRepo {
    pub(crate) fn from_remote(remote: &str) -> Option<Self> {
        let path = if let Some(path) = remote.strip_prefix("git@github.com:") {
            path.to_owned()
        } else {
            let url = Url::parse(remote).ok()?;
            if !matches!(url.scheme(), "https" | "http" | "ssh")
                || url.host_str() != Some("github.com")
                || url.port().is_some()
            {
                return None;
            }
            url.path().trim_start_matches('/').to_owned()
        };
        let (owner, name) = path.trim_end_matches('/').split_once('/')?;
        let name = name.strip_suffix(".git").unwrap_or(name);
        let valid = |s: &str| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && s.len() <= 100
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        };
        (valid(owner) && valid(name)).then(|| Self {
            owner: owner.to_ascii_lowercase(),
            name: name.to_ascii_lowercase(),
        })
    }

    fn url(&self) -> Url {
        Url::parse(&format!("https://github.com/{}/{}", self.owner, self.name)).unwrap()
    }
}

impl GitHubBranch {
    pub(crate) fn compare_url(&self, base_branch: Option<&str>) -> Url {
        let mut url = self.base.url();
        let mut segments = url.path_segments_mut().unwrap();
        segments.push("compare");
        if self.base == self.head {
            segments.push(&self.name);
        } else if let Some(base) = base_branch {
            segments.push(&format!(
                "{base}...{}:{}:{}",
                self.head.owner, self.head.name, self.name
            ));
        }
        drop(segments);
        url.query_pairs_mut().append_pair("expand", "1");
        url
    }

    pub(crate) async fn pull_request(&self) -> Result<Option<PullRequest>, String> {
        let endpoint = format!("repos/{}/{}/pulls", self.base.owner, self.base.name);
        let head = format!("head={}:{}", self.head.owner, self.name);
        let json = command(
            "gh",
            None,
            &[
                "api",
                "--hostname",
                "github.com",
                "--method",
                "GET",
                &endpoint,
                "--raw-field",
                &head,
                "--raw-field",
                "state=all",
                "--raw-field",
                "per_page=30",
                "--raw-field",
                "sort=created",
                "--raw-field",
                "direction=desc",
                "--jq",
                "[.[] | {number,title,state,draft,merged_at,head: .head.repo.full_name}]",
            ],
            Duration::from_secs(15),
        )
        .await?;
        select_pr(&json, self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PullRequestState {
    Draft,
    Open,
    Merged,
    Closed,
}

impl PullRequestState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Draft => "Draft",
            Self::Open => "Open",
            Self::Merged => "Merged",
            Self::Closed => "Closed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PullRequest {
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) url: Url,
    pub(crate) state: PullRequestState,
}

#[derive(Deserialize)]
struct RemotePullRequest {
    number: u64,
    title: String,
    state: String,
    draft: bool,
    merged_at: Option<String>,
    head: Option<String>,
}

fn select_pr(json: &str, branch: &GitHubBranch) -> Result<Option<PullRequest>, String> {
    let rows: Vec<RemotePullRequest> = serde_json::from_str(json)
        .map_err(|_| "GitHub returned an invalid pull request response.")?;
    let head = format!("{}/{}", branch.head.owner, branch.head.name);
    let rows = rows.into_iter().filter(|row| {
        row.head
            .as_ref()
            .is_some_and(|repo| repo.eq_ignore_ascii_case(&head))
    });
    // GitHub sorts newest first. Prefer an active PR over an older closed one.
    let Some(row) = rows.min_by_key(|row| row.state != "open") else {
        return Ok(None);
    };
    let mut url = branch.base.url();
    url.path_segments_mut()
        .unwrap()
        .push("pull")
        .push(&row.number.to_string());
    Ok(Some(PullRequest {
        number: row.number,
        title: row.title.chars().take(256).collect(),
        url,
        state: if row.merged_at.is_some() {
            PullRequestState::Merged
        } else if row.state != "open" {
            PullRequestState::Closed
        } else if row.draft {
            PullRequestState::Draft
        } else {
            PullRequestState::Open
        },
    }))
}

#[derive(Default)]
pub(crate) struct PullRequestCache {
    pending: Option<GitHubBranch>,
    entries: HashMap<GitHubBranch, CachedPullRequest>,
}

pub(crate) struct CachedPullRequest {
    checked: Instant,
    pub(crate) pr: Option<PullRequest>,
    pub(crate) error: Option<String>,
}

impl PullRequestCache {
    pub(crate) fn get(&self, branch: &GitHubBranch) -> Option<&CachedPullRequest> {
        self.entries.get(branch)
    }

    pub(crate) fn is_pending(&self, branch: &GitHubBranch) -> bool {
        self.pending.as_ref() == Some(branch)
    }

    pub(crate) fn next_sidebar_refresh(&self) -> Option<GitHubBranch> {
        if self.pending.is_some() {
            return None;
        }
        self.entries
            .iter()
            .filter(|(_, entry)| {
                entry.error.is_none() && entry.checked.elapsed() >= Duration::from_secs(300)
            })
            .min_by_key(|(_, entry)| entry.checked)
            .map(|(branch, _)| branch.clone())
    }

    pub(crate) fn begin(&mut self, branch: &GitHubBranch, force: bool) -> bool {
        if self.pending.is_some()
            || (!force
                && self
                    .entries
                    .get(branch)
                    .is_some_and(|entry| entry.checked.elapsed() < Duration::from_secs(45)))
        {
            return false;
        }
        self.pending = Some(branch.clone());
        true
    }

    pub(crate) fn finish(
        &mut self,
        branch: GitHubBranch,
        result: Result<Option<PullRequest>, String>,
    ) {
        self.pending = None;
        if self.entries.len() >= 128
            && !self.entries.contains_key(&branch)
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.checked)
                .map(|(key, _)| key.clone())
        {
            self.entries.remove(&oldest);
        }
        let entry = self
            .entries
            .entry(branch)
            .or_insert_with(|| CachedPullRequest {
                checked: Instant::now(),
                pr: None,
                error: None,
            });
        entry.checked = Instant::now();
        match result {
            Ok(pr) => {
                entry.pr = pr;
                entry.error = None;
            }
            Err(error) => entry.error = Some(error),
        }
    }
}

pub(crate) async fn command(
    program: &str,
    dir: Option<&Path>,
    args: &[&str],
    timeout: Duration,
) -> Result<String, String> {
    race(
        async {
            let mut cmd = Command::new(program);
            if let Some(dir) = dir {
                cmd.current_dir(dir);
            }
            let mut child = cmd
                .args(args)
                .env("GH_PROMPT_DISABLED", "1")
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GCM_INTERACTIVE", "never")
                .env("NO_COLOR", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| {
                    if program == "gh" && e.kind() == std::io::ErrorKind::NotFound {
                        "Install GitHub CLI (gh) and run gh auth login to show pull requests."
                            .to_owned()
                    } else {
                        format!("Could not start {program}: {e}")
                    }
                })?;
            let stdout = child.stdout.take().unwrap();
            let stderr = child.stderr.take().unwrap();
            async fn read(stream: impl smol::io::AsyncRead + Unpin) -> Result<String, String> {
                let mut bytes = Vec::new();
                stream
                    .take(MAX_OUTPUT + 1)
                    .read_to_end(&mut bytes)
                    .await
                    .map_err(|e| e.to_string())?;
                if bytes.len() as u64 > MAX_OUTPUT {
                    return Err("Command output exceeded 1 MiB.".to_owned());
                }
                Ok(String::from_utf8_lossy(&bytes).into_owned())
            }
            let (stdout, stderr) = smol::future::try_zip(read(stdout), read(stderr)).await?;
            if child.status().await.map_err(|e| e.to_string())?.success() {
                Ok(stdout)
            } else if stderr.trim().is_empty() {
                Err(format!("{program} failed"))
            } else {
                Err(stderr.trim().chars().take(600).collect())
            }
        },
        async {
            Timer::after(timeout).await;
            Err(format!("{program} timed out"))
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn branch() -> GitHubBranch {
        GitHubBranch {
            head: GitHubRepo::from_remote("git@github.com:alice/fork.git").unwrap(),
            base: GitHubRepo::from_remote("https://github.com/TEAM/repo.git").unwrap(),
            name: "feature/new#ui".into(),
        }
    }

    #[test]
    fn github_urls_are_scoped_to_the_configured_repo() {
        for unsupported in [
            "https://github.com.example.com/team/repo",
            "https://github.com@other.example/team/repo",
            "https://github.com/team/repo/pulls",
            "https://github.com/team/%2F..",
        ] {
            assert!(GitHubRepo::from_remote(unsupported).is_none());
        }
        let url = branch().compare_url(Some("main"));
        assert_eq!(
            url.as_str(),
            "https://github.com/team/repo/compare/main...alice:fork:feature%2Fnew%23ui?expand=1"
        );
    }

    #[test]
    fn pr_status_prefers_an_active_match_and_distinguishes_merged_from_closed() {
        let branch = branch();
        let foreign = r#"{"number":12,"title":"Unrelated", "state":"open","draft":false,"merged_at":null,"head":"alice/other"}"#;
        let draft = r#"{"number":11,"title":"WIP", "state":"open","draft":true,"merged_at":null,"head":"Alice/Fork"}"#;
        let merged = r#"{"number":10,"title":"Shipped", "state":"closed","draft":false,"merged_at":"2026-05-01T00:00:00Z","head":"alice/fork"}"#;
        let closed = r#"{"number":9,"title":"Abandoned", "state":"closed","draft":false,"merged_at":null,"head":"alice/fork"}"#;
        for (json, expected) in [
            (
                format!("[{foreign},{merged},{closed},{draft}]"),
                Some((11, PullRequestState::Draft)),
            ),
            (
                format!("[{foreign},{merged},{closed}]"),
                Some((10, PullRequestState::Merged)),
            ),
            (format!("[{closed}]"), Some((9, PullRequestState::Closed))),
            (format!("[{foreign}]"), None),
        ] {
            let pr = select_pr(&json, &branch).unwrap();
            assert_eq!(pr.as_ref().map(|pr| (pr.number, pr.state)), expected);
            if let Some(pr) = pr {
                assert_eq!(
                    pr.url.as_str(),
                    format!("https://github.com/team/repo/pull/{}", pr.number)
                );
            }
        }
    }

    #[test]
    fn pr_cache_keeps_last_known_state_on_failure_without_leaking_between_branches() {
        let branch = branch();
        let other = GitHubBranch {
            name: "different".into(),
            ..branch.clone()
        };
        let mut cache = PullRequestCache::default();
        assert!(cache.begin(&branch, false));
        assert!(!cache.begin(&other, true));
        let pr = PullRequest {
            number: 1,
            title: "Change".into(),
            url: branch.base.url(),
            state: PullRequestState::Open,
        };
        cache.finish(branch.clone(), Ok(Some(pr.clone())));
        assert!(!cache.begin(&branch, false));
        assert!(cache.begin(&branch, true));
        cache.finish(branch.clone(), Err("offline".into()));
        let entry = cache.get(&branch).unwrap();
        assert_eq!(entry.pr.as_ref(), Some(&pr));
        assert_eq!(entry.error.as_deref(), Some("offline"));
        assert!(cache.get(&other).is_none());
        assert!(cache.begin(&branch, true));
        cache.finish(branch.clone(), Ok(None));
        let entry = cache.get(&branch).unwrap();
        assert!(entry.pr.is_none() && entry.error.is_none());
    }
}
