use super::*;
use git_hosting::{ChatPullRequest, GitHubBranch, PullRequestLookup, PullRequestScope};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BranchPickerItem {
    Existing(git_workspace::BranchInfo),
    Create(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct GitRequest {
    serial: u64,
    mutation: bool,
}

const BRANCH_ROW_HEIGHT: f32 = 28.0;

fn filtered_branch_items(
    snapshot: Option<&git_workspace::GitWorkspaceSnapshot>,
    query: &str,
) -> Vec<BranchPickerItem> {
    let Some(snapshot) = snapshot else {
        let sanitized = git_workspace::sanitize_new_ref_name(query);
        return if sanitized.is_empty() {
            Vec::new()
        } else {
            vec![BranchPickerItem::Create(sanitized)]
        };
    };

    let trimmed = query.trim();
    let needle = trimmed.to_lowercase();
    let mut items: Vec<BranchPickerItem> = snapshot
        .branches
        .iter()
        .filter(|branch| needle.is_empty() || branch.name.to_lowercase().contains(&needle))
        .cloned()
        .map(BranchPickerItem::Existing)
        .collect();

    if !trimmed.is_empty() {
        let sanitized = git_workspace::sanitize_new_ref_name(trimmed);
        let exact_local_exists = snapshot
            .branches
            .iter()
            .any(|b| !b.is_remote && b.name == sanitized);
        if !sanitized.is_empty() && !exact_local_exists {
            items.push(BranchPickerItem::Create(sanitized));
        }
    }

    items
}

impl AppState {
    pub(crate) fn close_workspace_popovers(&mut self, pane_id: usize, cx: &mut Context<Self>) {
        if let Some(pane) = self.pane_mut(pane_id) {
            let changed =
                pane.workspace_menu_open || pane.project_menu_open || pane.branch_picker.is_some();
            pane.workspace_menu_open = false;
            pane.project_menu_open = false;
            pane.branch_picker = None;
            if changed {
                cx.notify();
            }
        }
    }

    fn begin_git_request(&mut self, dir: &Path, mutation: bool) -> Option<GitRequest> {
        if self
            .git_requests
            .get(dir)
            .is_some_and(|request| request.mutation || !mutation)
        {
            return None;
        }
        self.git_request_serial = self.git_request_serial.wrapping_add(1);
        let request = GitRequest {
            serial: self.git_request_serial,
            mutation,
        };
        self.git_requests.insert(dir.to_path_buf(), request);
        Some(request)
    }

    fn finish_git_request(&mut self, dir: &Path, request: GitRequest) -> bool {
        if self.git_requests.get(dir) != Some(&request) {
            return false;
        }
        self.git_requests.remove(dir);
        true
    }

    pub(crate) fn schedule_git_refresh(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.schedule_git_refresh_with_scope(dir, None, cx);
    }

    pub(crate) fn schedule_git_refresh_after_turn(
        &mut self,
        pane_id: usize,
        since: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        let dir = self.agent_working_directory(pane);
        let scope = since
            .filter(|_| pane.preview_owner.is_none())
            .map(|since| (pane_id, pane.generation.clone(), (since / 1_000) as i64));
        self.schedule_git_refresh_with_scope(dir, scope, cx);
    }

    fn schedule_git_refresh_with_scope(
        &mut self,
        dir: PathBuf,
        scope: Option<(usize, String, i64)>,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = self.begin_git_request(&dir, false) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let inspect_dir = dir.clone();
            let snapshot = cx
                .background_executor()
                .spawn(async move { git_workspace::inspect(&inspect_dir) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.finish_git_request(&dir, request) {
                    if let Some((pane_id, generation, since)) = scope
                        && this.pane_ref(pane_id).is_some_and(|pane| {
                            pane.generation == generation
                                && this.agent_working_directory_ref(pane) == dir
                        })
                    {
                        this.record_pr_scope(
                            pane_id,
                            snapshot.pull_request_topic().cloned(),
                            since,
                            cx,
                        );
                    }
                    this.apply_git_snapshot(dir, snapshot, cx);
                }
            });
        })
        .detach();
    }

    fn github_branch_for_pane(&self, pane_id: usize) -> Option<&GitHubBranch> {
        let pane = self.pane_ref(pane_id)?;
        self.git_snapshots
            .get(self.agent_working_directory_ref(pane))?
            .github
            .as_ref()
    }

    pub(crate) fn schedule_chat_pull_request_refresh(
        &mut self,
        pane_id: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        let (lookup, seconds) = match &pane.chat.pull_request {
            Some(ChatPullRequest::Linked(key)) => (PullRequestLookup::Linked(key.clone()), 16),
            Some(ChatPullRequest::Creating { branch, .. }) => {
                (PullRequestLookup::Branch(branch.clone()), 8)
            }
            None | Some(ChatPullRequest::Unlinked | ChatPullRequest::Dismissed(_)) => {
                let Some(branch) = self.github_branch_for_pane(pane_id) else {
                    return;
                };
                (PullRequestLookup::Branch(branch.clone()), 12)
            }
        };
        self.refresh_pull_request(lookup, Duration::from_secs(seconds), cx);
    }

    pub(crate) fn refresh_sidebar_pull_requests(&mut self, cx: &mut Context<Self>) {
        if let Some(lookup) = self.github_status.watching() {
            self.refresh_pull_request(lookup, Duration::ZERO, cx);
        }
    }

    fn refresh_pull_request(
        &mut self,
        lookup: PullRequestLookup,
        interval: Duration,
        cx: &mut Context<Self>,
    ) {
        if !self.github_status.begin(&lookup, interval) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let query = lookup.clone();
            let result = cx
                .background_executor()
                .spawn(async move { query.read().await })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.apply_pull_request_result(&lookup, result, cx)
            });
        })
        .detach();
    }

    pub(crate) fn apply_pull_request_result(
        &mut self,
        lookup: &PullRequestLookup,
        result: Result<Option<git_hosting::PullRequest>, String>,
        cx: &mut Context<Self>,
    ) {
        let success = result.is_ok();
        let changed = self.github_status.finish(lookup, result);
        if changed {
            cx.notify();
        }
        let PullRequestLookup::Branch(branch) = lookup else {
            return;
        };
        let Some(entry) = self.github_status.get(lookup) else {
            return;
        };
        let Some(pane_id) = entry.creating_pane else {
            if changed && success {
                self.discover_branch_pull_request(branch, cx);
            }
            return;
        };
        let Some(creation @ ChatPullRequest::Creating { started_at, .. }) = self
            .pane_ref(pane_id)
            .and_then(|pane| pane.chat.pull_request.as_ref())
            .filter(|pr| pr.creation_lookup() == Some(branch))
        else {
            self.github_status.end_creation(lookup, pane_id);
            return;
        };
        if success
            && let Some((key, pr)) = entry.pr.as_ref().and_then(|pr| {
                creation
                    .created_key(branch, pr)
                    .map(|key| (key, pr.clone()))
            })
        {
            self.github_status.end_creation(lookup, pane_id);
            self.link_chat_pull_request(pane_id, key, Some(pr), cx);
        } else if git_hosting::unix_time()
            > started_at.saturating_add(git_hosting::CREATION_WINDOW_SECS)
        {
            self.clear_chat_pull_request(pane_id, cx);
        }
    }

    pub(crate) fn record_working_pr_branch(
        &mut self,
        pane_id: usize,
        since: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self
            .pane_ref(pane_id)
            .filter(|pane| pane.preview_owner.is_none())
        else {
            return;
        };
        let branch = self
            .git_snapshots
            .get(self.agent_working_directory_ref(pane))
            .and_then(git_workspace::GitWorkspaceSnapshot::pull_request_topic)
            .cloned();
        if branch.is_some() {
            self.record_pr_scope(pane_id, branch, (since / 1_000) as i64, cx);
        }
    }

    fn record_pr_scope(
        &mut self,
        pane_id: usize,
        branch: Option<GitHubBranch>,
        since: i64,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        if pane
            .chat
            .pull_request_scope
            .as_ref()
            .map(|scope| &scope.branch)
            == branch.as_ref()
        {
            return;
        }
        pane.chat.pull_request_scope = branch
            .clone()
            .map(|branch| PullRequestScope { branch, since });
        self.schedule_workspace_save(cx);
        if let Some(branch) = branch {
            self.github_status.watch_discovery(branch.clone());
            self.discover_branch_pull_request(&branch, cx);
        }
    }

    fn discover_branch_pull_request(&mut self, branch: &GitHubBranch, cx: &mut Context<Self>) {
        let lookup = PullRequestLookup::Branch(branch.clone());
        let Some(pr) = self
            .github_status
            .get(&lookup)
            .filter(|entry| entry.creating_pane.is_none() && entry.error.is_none())
            .and_then(|entry| entry.pr.as_ref())
            .cloned()
        else {
            return;
        };
        let key = branch.pr_key(pr.number);
        let mut owner = None;
        for pane in self
            .projects
            .iter()
            .flat_map(|project| &project.sessions)
            .flat_map(|session| &session.panes)
        {
            if matches!(pane.chat.pull_request.as_ref(), Some(ChatPullRequest::Linked(previous) | ChatPullRequest::Dismissed(previous)) if previous == &key)
            {
                return;
            }
            if pane.preview_owner.is_none()
                && pane.chat.pull_request_scope.as_ref().is_some_and(|scope| {
                    &scope.branch == branch && scope.since > 0 && scope.since <= pr.created_at
                })
                && owner.replace(pane.id).is_some()
            {
                return;
            }
        }
        if let Some(pane_id) = owner
            && self.pane_ref(pane_id).is_some_and(|pane| {
                matches!(
                    pane.chat.pull_request,
                    None | Some(ChatPullRequest::Dismissed(_))
                )
            })
        {
            self.link_chat_pull_request(pane_id, key, Some(pr), cx);
        }
    }

    fn chat_can_link_pull_request(&self, pane_id: usize) -> bool {
        self.pane_ref(pane_id).is_some_and(|pane| {
            pane.chat
                .pull_request
                .as_ref()
                .is_none_or(|pr| !pr.is_assigned())
        })
    }

    pub(crate) fn start_chat_pull_request(
        &mut self,
        pane_id: usize,
        branch: GitHubBranch,
        url: url::Url,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.chat_can_link_pull_request(pane_id)
            || self.github_branch_for_pane(pane_id) != Some(&branch)
        {
            return;
        }
        if !self.github_status.watch_creation(branch.clone(), pane_id) {
            window.push_notification(Notification::new()
                .message("Another chat is already waiting for a pull request from this branch, or too many lookups are pending.")
                .with_type(NotificationType::Warning), cx);
            return;
        }
        self.pane_mut(pane_id).unwrap().chat.pull_request = Some(ChatPullRequest::Creating {
            branch,
            started_at: git_hosting::unix_time(),
        });
        self.schedule_workspace_save(cx);
        cx.notify();
        cx.open_url(url.as_str());
        self.schedule_chat_pull_request_refresh(pane_id, cx);
    }

    pub(crate) fn link_branch_pull_request(
        &mut self,
        pane_id: usize,
        branch: &GitHubBranch,
        number: u64,
        cx: &mut Context<Self>,
    ) {
        if !self.chat_can_link_pull_request(pane_id)
            || self.github_branch_for_pane(pane_id) != Some(branch)
        {
            return;
        }
        let lookup = PullRequestLookup::Branch(branch.clone());
        if let Some(pr) = self
            .github_status
            .get(&lookup)
            .and_then(|entry| entry.pr.as_ref())
            .filter(|pr| pr.number == number)
            .cloned()
        {
            self.link_chat_pull_request(pane_id, branch.pr_key(number), Some(pr), cx);
        }
    }

    pub(crate) fn open_link_pull_request_dialog(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.chat_can_link_pull_request(pane_id) {
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Pull request URL or #42")
                .max_bytes(1024)
        });
        let form = input.clone();
        let owner = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let input = form.clone();
            let owner = owner.clone();
            let close = owner.clone();
            let submit = move |window: &mut Window, cx: &mut App| {
                    let value = input.read(cx).value();
                    owner.update(cx, |this, cx| {
                        if !this.chat_can_link_pull_request(pane_id) { return true; }
                        let Some(key) = git_hosting::PullRequestKey::from_reference(&value, this.github_branch_for_pane(pane_id)) else {
                            window.push_notification(Notification::new()
                                .message("Enter a GitHub pull request URL or its number in this repository.")
                                .with_type(NotificationType::Warning), cx);
                            return false;
                        };
                        this.link_chat_pull_request(pane_id, key, None, cx);
                        this.schedule_chat_pull_request_refresh(pane_id, cx);
                        true
                    }).unwrap_or(true)
            };
            let submit_key = submit.clone();
            let cancel_key = close.clone();
            dialog.title("Link pull request").confirm()
                .button_props(gpui_component::dialog::DialogButtonProps::default().ok_text("Link"))
                .child(div().id("link-pr-form").debug_selector(|| "link-pr-form".into())
                    .child(Input::new(&form))
                    .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                        match event.keystroke.key.as_str() {
                            "escape" => {},
                            "enter" if submit_key(window, cx) => {},
                            "enter" => { cx.stop_propagation(); return; }
                            _ => return,
                        }
                        cx.stop_propagation();
                        window.close_dialog(cx);
                        let _ = cancel_key.update(cx, |_, cx| cx.notify());
                    }))
                .on_close(move |_, _, cx| { let _ = close.update(cx, |_, cx| cx.notify()); })
                .on_ok(move |_, window, cx| submit(window, cx))
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn link_chat_pull_request(
        &mut self,
        pane_id: usize,
        key: git_hosting::PullRequestKey,
        pr: Option<git_hosting::PullRequest>,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        pane.chat.pull_request = Some(ChatPullRequest::Linked(key.clone()));
        self.github_status.watch_link(key, pr);
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    pub(crate) fn clear_chat_pull_request(&mut self, pane_id: usize, cx: &mut Context<Self>) {
        let Some(pr) = self
            .pane_mut(pane_id)
            .and_then(|pane| pane.chat.pull_request.as_mut())
        else {
            return;
        };
        if !pr.is_assigned() {
            return;
        }
        match std::mem::replace(pr, ChatPullRequest::Unlinked) {
            ChatPullRequest::Unlinked | ChatPullRequest::Dismissed(_) => return,
            ChatPullRequest::Creating { branch, .. } => self
                .github_status
                .end_creation(&PullRequestLookup::Branch(branch), pane_id),
            ChatPullRequest::Linked(key) => {
                *pr = ChatPullRequest::Dismissed(key.clone());
                let lookup = PullRequestLookup::Linked(key.clone());
                let cutoff = self
                    .github_status
                    .get(&lookup)
                    .and_then(|entry| entry.pr.as_ref())
                    .filter(|pr| pr.created_at > 0)
                    .map_or_else(git_hosting::unix_time, |pr| pr.created_at.saturating_add(1));
                if let Some(scope) = self
                    .pane_mut(pane_id)
                    .and_then(|pane| pane.chat.pull_request_scope.as_mut())
                {
                    scope.since = scope.since.max(cutoff);
                }
                let shared = self
                    .projects
                    .iter()
                    .flat_map(|project| &project.sessions)
                    .flat_map(|session| &session.panes)
                    .any(|pane| {
                        pane.chat
                            .pull_request
                            .as_ref()
                            .and_then(ChatPullRequest::linked)
                            == Some(&key)
                    });
                if !shared {
                    self.github_status.forget_link(key);
                }
            }
        }
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    pub(crate) fn apply_git_snapshot(
        &mut self,
        dir: PathBuf,
        snapshot: git_workspace::GitWorkspaceSnapshot,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.git_snapshots.get(&dir) == Some(&snapshot) {
            return false;
        }
        let affected: Vec<_> = self
            .projects
            .iter()
            .flat_map(|project| &project.sessions)
            .flat_map(|session| &session.panes)
            .filter(|pane| {
                pane.branch_picker
                    .as_ref()
                    .is_some_and(|picker| picker.directory == dir)
            })
            .map(|pane| pane.id)
            .collect();
        let restored_scope = snapshot
            .pull_request_topic()
            .filter(|_| snapshot.is_worktree)
            .and_then(|branch| {
                let mut panes = self
                    .projects
                    .iter()
                    .flat_map(|project| &project.sessions)
                    .flat_map(|session| &session.panes)
                    .filter(|pane| {
                        pane.preview_owner.is_none()
                            && pane.chat.workspace_override.as_ref() == Some(&dir)
                    });
                let pane = panes.next()?;
                if panes.next().is_some() || pane.chat.pull_request_scope.is_some() {
                    return None;
                }
                let since = pane.chat.created_at.or_else(|| {
                    pane.chat
                        .messages
                        .iter()
                        .find(|message| message.role == ChatRole::User)?
                        .source_timestamp
                })?;
                Some((pane.id, branch.clone(), (since / 1_000) as i64))
            });
        self.git_snapshots.insert(dir, snapshot);
        if let Some((pane_id, branch, since)) = restored_scope {
            self.record_pr_scope(pane_id, Some(branch), since, cx);
        }
        for pane_id in affected {
            self.update_branch_choices(pane_id, false, cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn apply_workspace_override(
        &mut self,
        pane_id: usize,
        new_override: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let Some(project_path) = self
            .pane_index
            .get(&pane_id)
            .and_then(|&(project_idx, _, _)| self.projects.get(project_idx))
            .map(|project| project.path.clone())
        else {
            return;
        };

        let target_dir = new_override.clone().unwrap_or_else(|| project_path.clone());
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        if pane.chat.running {
            return;
        }
        pane.workspace_choice = pane.workspace_choice.wrapping_add(1);
        let changed = pane.chat.workspace_override != new_override
            || pane.chat.cwd.as_ref() != Some(&target_dir);
        pane.chat.workspace_override = new_override;
        pane.workspace_menu_open = false;
        pane.project_menu_open = false;
        pane.branch_picker = None;
        if changed {
            pane.chat.pull_request_scope = None;
            pane.chat.bridge = None;
            pane.chat.bridge_model = None;
            pane.chat.bridge_resume = None;
            pane.chat.shob_session_id = None;
            pane.chat.cwd = Some(target_dir.clone());
            pane.chat.bridge_needs_context = !pane.chat.messages.is_empty();
        }
        let scope = pane
            .chat
            .workspace_override
            .as_ref()
            .map(|_| (pane_id, pane.generation.clone(), git_hosting::unix_time()));
        if changed {
            self.schedule_workspace_save(cx);
        }
        self.schedule_git_refresh_with_scope(target_dir, scope, cx);
        cx.notify();
    }

    fn select_current_checkout(
        &mut self,
        pane_id: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        if pane.chat.running {
            return;
        }
        let active_dir = self.agent_working_directory(pane);
        let main_path = self
            .git_snapshots
            .get(&active_dir)
            .and_then(|snap| snap.main_worktree_path.clone());
        let project_path = self
            .pane_index
            .get(&pane_id)
            .and_then(|&(project_idx, _, _)| self.projects.get(project_idx))
            .map(|project| project.path.clone());

        let new_override = match (main_path, project_path) {
            (Some(main), Some(proj))
                if !git_workspace::paths_equal(&main, &proj) && main.is_dir() =>
            {
                Some(main)
            }
            _ => None,
        };
        self.apply_workspace_override(pane_id, new_override, cx);
    }

    fn select_existing_worktree(
        &mut self,
        pane_id: usize,
        worktree_path: PathBuf,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !worktree_path.is_dir() {
            return;
        }
        let project_path = self
            .pane_index
            .get(&pane_id)
            .and_then(|&(project_idx, _, _)| self.projects.get(project_idx))
            .map(|project| project.path.clone());
        let new_override = if project_path
            .as_ref()
            .is_some_and(|proj| git_workspace::paths_equal(proj, &worktree_path))
        {
            None
        } else {
            Some(worktree_path)
        };
        self.apply_workspace_override(pane_id, new_override, cx);
    }

    pub(super) fn create_and_switch_worktree(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        if pane.chat.running || self.git_worktree_creating.contains(&pane_id) {
            return;
        }
        let source_dir = self.agent_working_directory(pane);
        let workspace_choice = pane.workspace_choice;
        let base_branch = self
            .git_snapshots
            .get(&source_dir)
            .and_then(|snap| snap.current_branch.clone());
        let Some(request) = self.begin_git_request(&source_dir, true) else {
            return;
        };

        if let Some(pane) = self.pane_mut(pane_id) {
            pane.workspace_menu_open = false;
            pane.branch_picker = None;
            pane.project_menu_open = false;
        }
        self.git_worktree_creating.insert(pane_id);
        cx.notify();

        let worktrees_root = paths::worktrees_dir();
        cx.spawn_in(window, async move |this, cx| {
            let work_dir = source_dir.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let wt = git_workspace::create_worktree(
                        &work_dir,
                        &worktrees_root,
                        base_branch.as_deref(),
                    )?;
                    let wt_snapshot = git_workspace::inspect(&wt.path);
                    let src_snapshot = git_workspace::inspect(&work_dir);
                    Ok::<_, String>((src_snapshot, wt, wt_snapshot))
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.git_worktree_creating.remove(&pane_id);
                this.finish_git_request(&source_dir, request);
                cx.notify();
                match result {
                    Ok((src_snapshot, wt, wt_snapshot)) => {
                        this.apply_git_snapshot(source_dir, src_snapshot, cx);
                        this.apply_git_snapshot(wt.path.clone(), wt_snapshot, cx);
                        if this
                            .pane_ref(pane_id)
                            .is_some_and(|pane| pane.workspace_choice == workspace_choice)
                        {
                            this.apply_workspace_override(pane_id, Some(wt.path), cx);
                        }
                    }
                    Err(error) => {
                        window.push_notification(
                            Notification::new()
                                .title("Could not create worktree")
                                .message(error)
                                .with_type(NotificationType::Error),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn open_branch_picker(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        if pane.branch_picker.is_some() {
            self.close_branch_picker(pane_id, window, cx);
            return;
        }

        let active_dir = self.agent_working_directory(pane);
        self.schedule_git_refresh(active_dir.clone(), cx);

        let filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search or create branch..."));
        filter.update(cx, |state, cx| state.focus(window, cx));
        let subscription = cx.subscribe_in(
            &filter,
            window,
            move |this: &mut Self, _input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.update_branch_choices(pane_id, true, cx);
                } else if let InputEvent::PressEnter { .. } = event {
                    this.confirm_branch_picker_selection(pane_id, window, cx);
                }
            },
        );

        if let Some(pane) = self.pane_mut(pane_id) {
            pane.workspace_menu_open = false;
            pane.project_menu_open = false;
            pane.permission_menu_open = false;
            pane.plus_menu_open = false;
            pane.branch_picker = Some(BranchPickerState {
                input: filter,
                selected: 0,
                directory: active_dir,
                items: Rc::from([]),
                sizes: Rc::new(Vec::new()),
                scroll: VirtualListScrollHandle::new(),
                _subscription: subscription,
            });
            self.update_branch_choices(pane_id, true, cx);
        }
    }

    fn update_branch_choices(&mut self, pane_id: usize, reset: bool, cx: &mut Context<Self>) {
        let Some(picker) = self
            .pane_ref(pane_id)
            .and_then(|pane| pane.branch_picker.as_ref())
        else {
            return;
        };
        let query = picker.input.read(cx).value();
        let choices = filtered_branch_items(self.git_snapshots.get(&picker.directory), &query);
        let Some(picker) = self
            .pane_mut(pane_id)
            .and_then(|pane| pane.branch_picker.as_mut())
        else {
            return;
        };
        if reset {
            picker.selected = 0;
            picker.scroll.set_offset(gpui::point(px(0.0), px(0.0)));
        } else {
            picker.selected = picker.selected.min(choices.len().saturating_sub(1));
        }
        if &*picker.items != choices.as_slice() {
            picker.sizes = Rc::new(vec![size(px(0.0), px(BRANCH_ROW_HEIGHT)); choices.len()]);
            picker.items = choices.into();
        }
        cx.notify();
    }

    fn close_branch_picker(&mut self, pane_id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = self.pane_mut(pane_id)
            && pane.branch_picker.take().is_some()
        {
            if pane.should_show_bottom_input(cx)
                && let Some(input_state) = &pane.input_state
            {
                input_state.update(cx, |state, cx| state.focus(window, cx));
            }
            cx.notify();
        }
    }

    fn move_branch_picker_selection(
        &mut self,
        pane_id: usize,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        let Some(picker) = pane.branch_picker.as_ref() else {
            return;
        };
        let items = &picker.items;
        if items.is_empty() {
            return;
        }
        let len = items.len() as isize;
        let next = (picker.selected.min(items.len() - 1) as isize + delta).rem_euclid(len) as usize;
        if let Some(pane) = self.pane_mut(pane_id)
            && let Some(picker) = pane.branch_picker.as_mut()
        {
            picker.selected = next;
            picker
                .scroll
                .scroll_to_item(next, gpui::ScrollStrategy::Top);
            cx.notify();
        }
    }

    fn confirm_branch_picker_selection(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(selected) = self
            .pane_ref(pane_id)
            .and_then(|pane| pane.branch_picker.as_ref())
            .map(|picker| picker.selected)
        else {
            return;
        };
        self.select_branch_item(pane_id, selected, window, cx);
    }

    fn select_branch_item(
        &mut self,
        pane_id: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        let Some(picker) = pane.branch_picker.as_ref() else {
            return;
        };
        if pane.chat.running {
            window.push_notification(
                Notification::new()
                    .title("Agent turn in progress")
                    .message("Stop the current turn before switching branches.")
                    .with_type(NotificationType::Warning),
                cx,
            );
            return;
        }
        let Some(item) = picker.items.get(index).cloned() else {
            return;
        };
        let active_dir = picker.directory.clone();

        self.close_branch_picker(pane_id, window, cx);

        if let BranchPickerItem::Existing(branch) = &item
            && let Some(worktree_path) = branch.worktree_path.as_ref()
            && !git_workspace::paths_equal(worktree_path, &active_dir)
            && worktree_path.is_dir()
        {
            self.select_existing_worktree(pane_id, worktree_path.clone(), window, cx);
            return;
        }
        let Some(request) = self.begin_git_request(&active_dir, true) else {
            window.push_notification(
                Notification::new()
                    .title("Git operation in progress")
                    .message("Wait for the current operation before switching branches.")
                    .with_type(NotificationType::Warning),
                cx,
            );
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let dir = active_dir.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    match item {
                        BranchPickerItem::Existing(branch) => {
                            git_workspace::checkout_branch(&dir, &branch.name, branch.is_remote)?;
                        }
                        BranchPickerItem::Create(name) => {
                            git_workspace::create_and_checkout_branch(&dir, &name)?;
                        }
                    }
                    Ok::<_, String>(git_workspace::inspect(&dir))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.finish_git_request(&active_dir, request) {
                    return;
                }
                match result {
                    Ok(snapshot) => {
                        if this.pane_ref(pane_id).is_some_and(|pane| {
                            this.agent_working_directory_ref(pane) == active_dir
                        }) {
                            this.record_pr_scope(
                                pane_id,
                                snapshot.pull_request_topic().cloned(),
                                git_hosting::unix_time(),
                                cx,
                            );
                        }
                        this.apply_git_snapshot(active_dir, snapshot, cx);
                    }
                    Err(error) => window.push_notification(
                        Notification::new()
                            .title("Could not switch branch")
                            .message(error)
                            .with_type(NotificationType::Error),
                        cx,
                    ),
                };
            });
        })
        .detach();
    }

    fn switch_agent_project(
        &mut self,
        project_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(pane_id) = self.focused_pane_id {
            self.close_workspace_popovers(pane_id, cx);
        }
        let Some(project) = self.projects.get(project_idx) else {
            return;
        };
        if project.sessions.is_empty() {
            self.create_project_session(project_idx, SessionKind::Agent, window, cx);
        } else {
            self.activate_project(project_idx, window, cx);
        }
        if let Some(pane) = self.focused_pane_id.and_then(|id| self.pane_ref(id)) {
            let dir = self.agent_working_directory(pane);
            self.schedule_git_refresh(dir, cx);
        }
    }

    fn open_project_folder_from_switcher(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_workspace_popovers(pane_id, cx);
        cx.spawn_in(window, async move |this, cx| {
            let Some(folder) = rfd::AsyncFileDialog::new().pick_folder().await else {
                return;
            };
            let path = folder.path().to_path_buf();
            let _ = this.update_in(cx, |this, window, cx| {
                this.open_project_path(path, window, cx);
                if let Some(active_pane) = this.focused_pane_id.and_then(|id| this.pane_ref(id)) {
                    let dir = this.agent_working_directory(active_pane);
                    this.schedule_git_refresh(dir, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn render_composer_context_strip(
        &self,
        pane: &TerminalPane,
        tokens: &ThemeTokens,
        in_pill_footer: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let pane_id = pane.id;
        let active_dir = self.agent_working_directory_ref(pane);
        let snapshot = self.git_snapshots.get(active_dir);

        let left_group = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .min_w_0()
            .child(self.render_workspace_selector(pane, active_dir, snapshot, tokens, window, cx))
            .children(self.render_branch_selector(pane, active_dir, snapshot, tokens, window, cx));

        let show_usage = in_pill_footer
            && pane.chat.worker_view.is_none()
            && pane.chat.usage.as_ref().is_some_and(|usage| {
                usage.input != 0
                    || usage.output != 0
                    || usage.cache_read != 0
                    || usage.cache_write != 0
                    || usage.cost.is_some_and(|cost| cost > 0.0)
            });

        let mut right_group = div().flex().items_center().gap(px(6.0)).flex_shrink_0();

        if show_usage {
            let detail = pane.chat.usage_detail.clone();
            right_group = right_group.child(
                div()
                    .id(("agent-usage", pane_id))
                    .debug_selector(|| "agent-usage".into())
                    .text_size(px(10.0))
                    .text_color(tokens.text_muted)
                    .truncate()
                    .child(pane.chat.usage_label.clone())
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(detail.clone()).build(window, cx)
                    }),
            );
        }

        right_group = right_group.child(self.render_project_selector(pane, tokens, window, cx));

        div()
            .id(("composer-context-strip", pane_id))
            .debug_selector(|| "composer-context-strip".into())
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .when(in_pill_footer, |strip| strip.mt(px(6.0)).min_h(px(22.0)))
            .when(!in_pill_footer, |strip| {
                strip.pt(px(6.0)).px(px(6.0)).min_h(px(24.0))
            })
            .child(left_group)
            .child(right_group)
            .into_any_element()
    }
}

include!("workspace_switcher/render_workspace_selector.rs");
include!("workspace_switcher/render_branch_selector.rs");
include!("workspace_switcher/render_project_selector.rs");
