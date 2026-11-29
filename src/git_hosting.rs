use serde::{Deserialize, Serialize};
use smol::{Timer, future::race, io::AsyncReadExt, process::Command};
use std::{
    collections::HashMap,
    path::Path,
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use url::Url;

const MAX_OUTPUT: u64 = 1024 * 1024;
pub(crate) const CREATION_WINDOW_SECS: i64 = 1800;

pub(crate) fn unix_time() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as i64)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct GitHubBranch {
    pub(crate) head: GitHubRepo,
    pub(crate) base: GitHubRepo,
    pub(crate) name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(crate) struct GitHubRepo {
    owner: Arc<str>,
    name: Arc<str>,
}

impl TryFrom<String> for GitHubRepo {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let (owner, name) = value.split_once('/').ok_or("Invalid GitHub repository")?;
        Self::from_parts(owner, name).ok_or("Invalid GitHub repository")
    }
}

impl From<GitHubRepo> for String {
    fn from(repo: GitHubRepo) -> Self {
        format!("{}/{}", repo.owner, repo.name)
    }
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
        Self::from_parts(owner, name.strip_suffix(".git").unwrap_or(name))
    }

    fn from_parts(owner: &str, name: &str) -> Option<Self> {
        let valid = |s: &str| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && s.len() <= 100
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        };
        (valid(owner) && valid(name)).then(|| Self {
            owner: owner.to_ascii_lowercase().into(),
            name: name.to_ascii_lowercase().into(),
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

    pub(crate) fn pr_key(&self, number: u64) -> PullRequestKey {
        PullRequestKey {
            repo: self.base.clone(),
            number,
        }
    }

    async fn pull_request(&self) -> Result<Option<PullRequest>, String> {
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
                "[.[] | {number,title,state,draft,merged_at,created_at,head: .head.repo.full_name}]",
            ],
            Duration::from_secs(15),
        )
        .await?;
        select_pr(&json, self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct PullRequestKey {
    repo: GitHubRepo,
    pub(crate) number: u64,
}

impl PullRequestKey {
    pub(crate) fn from_reference(text: &str, branch: Option<&GitHubBranch>) -> Option<Self> {
        let text = text.trim();
        Self::from_url(text).or_else(|| {
            let number = text.strip_prefix('#').unwrap_or(text).parse::<u64>().ok()?;
            (number > 0).then_some(branch?.pr_key(number))
        })
    }

    pub(crate) fn from_url(text: &str) -> Option<Self> {
        let url = Url::parse(text.trim()).ok()?;
        if url.scheme() != "https"
            || url.host_str() != Some("github.com")
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        let mut segments = url.path_segments()?;
        let repo = GitHubRepo::from_parts(segments.next()?, segments.next()?)?;
        if segments.next()? != "pull" {
            return None;
        }
        let number = segments.next()?.parse().ok()?;
        (number != 0 && matches!(segments.next(), None | Some(""))).then_some(Self { repo, number })
    }

    pub(crate) fn url(&self) -> Url {
        let mut url = self.repo.url();
        url.path_segments_mut()
            .unwrap()
            .push("pull")
            .push(&self.number.to_string());
        url
    }

    async fn lookup(&self) -> Result<PullRequest, String> {
        let endpoint = format!(
            "repos/{}/{}/pulls/{}",
            self.repo.owner, self.repo.name, self.number
        );
        let json = command(
            "gh",
            None,
            &[
                "api",
                "--hostname",
                "github.com",
                &endpoint,
                "--jq",
                "{number,title,state,draft,merged_at,created_at}",
            ],
            Duration::from_secs(15),
        )
        .await?;
        let row: RemotePullRequest = serde_json::from_str(&json)
            .map_err(|_| "GitHub returned an invalid pull request response.")?;
        if row.number != self.number {
            return Err("GitHub returned a different pull request.".into());
        }
        Ok(row.into_pr())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ChatPullRequest {
    Creating {
        branch: GitHubBranch,
        started_at: i64,
    },
    Linked(PullRequestKey),
    // Transcript replay must not reattach a PR the user removed.
    Unlinked,
    Dismissed(PullRequestKey),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PullRequestScope {
    pub(crate) branch: GitHubBranch,
    pub(crate) since: i64,
}

impl ChatPullRequest {
    pub(crate) fn is_assigned(&self) -> bool {
        matches!(self, Self::Creating { .. } | Self::Linked(_))
    }

    pub(crate) fn linked(&self) -> Option<&PullRequestKey> {
        match self {
            Self::Linked(key) => Some(key),
            Self::Creating { .. } | Self::Unlinked | Self::Dismissed(_) => None,
        }
    }

    pub(crate) fn creation_lookup(&self) -> Option<&GitHubBranch> {
        match self {
            Self::Creating { branch, .. } => Some(branch),
            Self::Linked(_) | Self::Unlinked | Self::Dismissed(_) => None,
        }
    }

    pub(crate) fn created_key(
        &self,
        branch: &GitHubBranch,
        pr: &PullRequest,
    ) -> Option<PullRequestKey> {
        let Self::Creating {
            branch: expected,
            started_at,
        } = self
        else {
            return None;
        };
        (expected == branch
            && pr.created_at > *started_at
            && pr.created_at <= started_at.saturating_add(CREATION_WINDOW_SECS))
        .then(|| branch.pr_key(pr.number))
    }
}

pub(crate) fn created_pull_request(command: &str, output_tail: &str) -> Option<PullRequestKey> {
    if command.len() > 16 * 1024 {
        return None;
    }
    let mut quote = None;
    let mut escaped = false;
    let mut commands = command
        .split(|ch| {
            if std::mem::take(&mut escaped) {
                return false;
            }
            if ch == '\\' && quote != Some('\'') {
                escaped = true;
            } else if quote == Some(ch) {
                quote = None;
            } else if quote.is_none() {
                if matches!(ch, '\'' | '"' | '`') {
                    quote = Some(ch);
                } else {
                    return matches!(ch, '\n' | ';' | '&' | '|');
                }
            }
            false
        })
        .map(str::trim)
        .filter(|part| !part.is_empty());
    for _ in 0..12 {
        let part = commands.next()?;
        let mut words = part.split_whitespace();
        match (words.next(), words.next(), words.next()) {
            (Some("gh"), Some("pr"), Some("create")) if commands.next().is_none() => {
                let mut urls = output_tail
                    .lines()
                    .rev()
                    .map(str::trim)
                    .filter(|line| line.starts_with("https://github.com/") && line.len() <= 400)
                    .filter_map(PullRequestKey::from_url);
                let key = urls.next()?;
                return urls.all(|other| other == key).then_some(key);
            }
            (Some("cd"), _, _) | (Some("git"), Some("add" | "commit" | "push"), _) => {}
            _ => break,
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PullRequestLookup {
    Branch(GitHubBranch),
    Linked(PullRequestKey),
}

impl PullRequestLookup {
    pub(crate) async fn read(&self) -> Result<Option<PullRequest>, String> {
        match self {
            Self::Branch(branch) => branch.pull_request().await,
            Self::Linked(key) => key.lookup().await.map(Some),
        }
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
    pub(crate) state: PullRequestState,
    pub(crate) created_at: i64,
}

#[derive(Deserialize)]
struct RemotePullRequest {
    number: u64,
    title: String,
    state: String,
    draft: bool,
    merged_at: Option<String>,
    created_at: Option<String>,
    head: Option<String>,
}

impl RemotePullRequest {
    fn into_pr(self) -> PullRequest {
        PullRequest {
            number: self.number,
            title: self.title.chars().take(256).collect(),
            state: if self.merged_at.is_some() {
                PullRequestState::Merged
            } else if self.state != "open" {
                PullRequestState::Closed
            } else if self.draft {
                PullRequestState::Draft
            } else {
                PullRequestState::Open
            },
            created_at: self
                .created_at
                .as_deref()
                .and_then(|date| chrono::DateTime::parse_from_rfc3339(date).ok())
                .map_or(i64::MIN, |date| date.timestamp()),
        }
    }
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
    Ok(Some(row.into_pr()))
}

#[derive(Default)]
pub(crate) struct PullRequestCache {
    pending: Option<PullRequestLookup>,
    entries: HashMap<PullRequestLookup, CachedPullRequest>,
}

pub(crate) struct CachedPullRequest {
    checked: Option<Instant>,
    pub(crate) creating_pane: Option<usize>,
    discover: bool,
    pub(crate) pr: Option<PullRequest>,
    pub(crate) error: Option<String>,
}

impl CachedPullRequest {
    fn due(&self, interval: Duration) -> bool {
        let interval = if self.error.is_some() {
            interval.max(Duration::from_secs(30))
        } else {
            interval
        };
        self.checked
            .is_none_or(|checked| checked.elapsed() >= interval)
    }
}

impl PullRequestCache {
    pub(crate) fn checked(&self, lookup: &PullRequestLookup) -> bool {
        self.entries
            .get(lookup)
            .is_some_and(|entry| entry.checked.is_some())
    }

    pub(crate) fn get(&self, lookup: &PullRequestLookup) -> Option<&CachedPullRequest> {
        self.entries.get(lookup)
    }

    pub(crate) fn watching(&self) -> Option<PullRequestLookup> {
        if self.pending.is_some() {
            return None;
        }
        self.entries
            .iter()
            .filter(|(lookup, entry)| {
                let interval = if entry.creating_pane.is_some() {
                    8
                } else if entry.discover || matches!(lookup, PullRequestLookup::Linked(_)) {
                    60
                } else {
                    return false;
                };
                entry.due(Duration::from_secs(interval))
            })
            .min_by_key(|(_, entry)| entry.checked)
            .map(|(lookup, _)| lookup.clone())
    }

    fn entry(&mut self, lookup: PullRequestLookup) -> Option<&mut CachedPullRequest> {
        if self.entries.len() >= 128 && !self.entries.contains_key(&lookup) {
            let oldest = self
                .entries
                .iter()
                .filter(|(key, entry)| {
                    entry.creating_pane.is_none() && Some(*key) != self.pending.as_ref()
                })
                .min_by_key(|(key, entry)| {
                    (matches!(key, PullRequestLookup::Linked(_)), entry.checked)
                })
                .map(|(key, _)| key.clone())?;
            self.entries.remove(&oldest);
        }
        Some(self.entries.entry(lookup).or_insert(CachedPullRequest {
            checked: None,
            creating_pane: None,
            discover: false,
            pr: None,
            error: None,
        }))
    }

    pub(crate) fn watch_link(&mut self, key: PullRequestKey, pr: Option<PullRequest>) {
        if let Some(entry) = self.entry(PullRequestLookup::Linked(key))
            && entry.pr.is_none()
        {
            entry.pr = pr;
        }
    }

    pub(crate) fn forget_link(&mut self, key: PullRequestKey) {
        let lookup = PullRequestLookup::Linked(key);
        self.entries.remove(&lookup);
    }

    pub(crate) fn watch_discovery(&mut self, branch: GitHubBranch) {
        if let Some(entry) = self.entry(PullRequestLookup::Branch(branch)) {
            entry.discover = true;
        }
    }

    pub(crate) fn watch_creation(&mut self, branch: GitHubBranch, pane: usize) -> bool {
        let Some(entry) = self.entry(PullRequestLookup::Branch(branch)) else {
            return false;
        };
        if entry.creating_pane.is_some_and(|owner| owner != pane) {
            return false;
        }
        entry.creating_pane = Some(pane);
        entry.checked = None;
        true
    }

    pub(crate) fn end_creation(&mut self, lookup: &PullRequestLookup, pane: usize) {
        if let Some(entry) = self.entries.get_mut(lookup)
            && entry.creating_pane == Some(pane)
        {
            entry.creating_pane = None;
        }
    }

    pub(crate) fn begin(&mut self, lookup: &PullRequestLookup, interval: Duration) -> bool {
        if self.pending.is_some() || self.get(lookup).is_some_and(|entry| !entry.due(interval)) {
            return false;
        }
        if self.entry(lookup.clone()).is_none() {
            return false;
        }
        self.pending = Some(lookup.clone());
        true
    }

    pub(crate) fn finish(
        &mut self,
        lookup: &PullRequestLookup,
        result: Result<Option<PullRequest>, String>,
    ) -> bool {
        if self.pending.as_ref() != Some(lookup) {
            return false;
        }
        self.pending = None;
        let Some(entry) = self.entries.get_mut(lookup) else {
            return false;
        };
        let first = entry.checked.replace(Instant::now()).is_none();
        match result {
            Ok(pr) => {
                let changed = first || entry.pr != pr || entry.error.is_some();
                entry.pr = pr;
                entry.error = None;
                changed
            }
            Err(error) => {
                let changed = entry.error.as_ref() != Some(&error);
                entry.error = Some(error);
                changed
            }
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
        let key =
            PullRequestKey::from_url("https://github.com/TEAM/repo/pull/42#discussion").unwrap();
        assert_eq!(key, branch().pr_key(42));
        assert!(
            PullRequestKey::from_url("https://github.com.evil.test/team/repo/pull/42").is_none()
        );
        assert!(PullRequestKey::from_url("https://github.com/team/repo/issues/42").is_none());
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
                    branch.pr_key(pr.number).url().as_str(),
                    format!("https://github.com/team/repo/pull/{}", pr.number)
                );
            }
        }
    }

    #[test]
    fn pr_cache_keeps_last_known_state_on_failure_without_leaking_between_branches() {
        let branch = branch();
        let candidate = PullRequestLookup::Branch(branch.clone());
        let linked = PullRequestLookup::Linked(branch.pr_key(1));
        let mut cache = PullRequestCache::default();
        assert!(cache.begin(&candidate, Duration::ZERO));
        assert!(!cache.begin(&linked, Duration::ZERO));
        let pr = PullRequest {
            number: 1,
            title: "Change".into(),
            state: PullRequestState::Open,
            created_at: 42,
        };
        assert!(cache.finish(&candidate, Ok(Some(pr.clone()))));
        assert!(cache.watching().is_none());
        assert!(cache.get(&linked).is_none());
        assert!(!cache.begin(&candidate, Duration::from_secs(8)));
        cache.watch_link(branch.pr_key(1), Some(pr.clone()));
        assert_eq!(cache.watching(), Some(linked.clone()));
        assert!(cache.begin(&linked, Duration::ZERO));
        assert!(cache.finish(&linked, Err("offline".into())));
        let entry = cache.get(&linked).unwrap();
        assert_eq!(entry.pr.as_ref(), Some(&pr));
        assert_eq!(entry.error.as_deref(), Some("offline"));
        assert_eq!(cache.get(&candidate).unwrap().error, None);
        assert!(!cache.begin(&linked, Duration::ZERO));
    }

    #[test]
    fn create_handoff_does_not_claim_an_old_pr_or_another_branch() {
        let branch = branch();
        let other = GitHubBranch {
            name: "other".into(),
            ..branch.clone()
        };
        let intent = ChatPullRequest::Creating {
            branch: branch.clone(),
            started_at: 100,
        };
        let mut pr = PullRequest {
            number: 1,
            title: "Change".into(),
            state: PullRequestState::Open,
            created_at: 100,
        };
        assert!(intent.created_key(&branch, &pr).is_none());
        pr.created_at += 1;
        assert_eq!(intent.created_key(&branch, &pr), Some(branch.pr_key(1)));
        assert!(intent.created_key(&other, &pr).is_none());
        pr.created_at += CREATION_WINDOW_SECS;
        assert!(intent.created_key(&branch, &pr).is_none());
    }
}
