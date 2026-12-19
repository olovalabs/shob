impl AppState {
    fn saved_workspace(&self, cx: &App) -> workspace_state::SavedWorkspace {
        let live_session_uids: HashSet<&str> = self
            .projects
            .iter()
            .flat_map(|project| project.sessions.iter().map(|session| session.uid.as_str()))
            .collect();
        let mut threads: Vec<_> = self
            .sidebar_threads
            .iter()
            .filter(|(uid, state)| {
                live_session_uids.contains(uid.as_str()) && **state != SidebarThreadState::default()
            })
            .map(|(uid, state)| workspace_state::SavedSidebarThread {
                session_uid: uid.clone(),
                pinned: state.pinned,
                pin_order: state.pin_order,
                settled: state.settled,
                snoozed_until_ms: state.snoozed_until_ms,
                archived: state.archived,
                parked_at_ms: state.parked_at_ms,
                title: state.title.as_ref().map(ToString::to_string),
            })
            .collect();
        threads.sort_by(|a, b| a.session_uid.cmp(&b.session_uid));
        let projects = self
            .projects
            .iter()
            .map(|project| {
                let sessions = project
                    .sessions
                    .iter()
                    .map(|session| {
                        // A chat diff snapshots an edit already stored in chat history.
                        // Don't restore it as a working-copy file or an empty terminal tab.
                        let is_saved = |id| session.panes.iter().any(|pane| {
                            pane.id == id && !pane.has_chat_edit_preview()
                        });
                        let mut edits = session.panes.iter().filter(|pane| pane.has_chat_edit_preview()).peekable();
                        let tree = if edits.peek().is_none() {
                            session.pane_tree.as_ref().map(save_pane_tree)
                        } else {
                            edits.fold(session.pane_tree.clone(), |tree, pane| {
                                tree.and_then(|tree| tree.remove(pane.id))
                            }).as_ref().map(save_pane_tree)
                        };
                        let panes: Vec<_> = session
                            .panes
                            .iter()
                            .filter(|pane| !pane.has_chat_edit_preview())
                            .map(|pane| {
                                let live = pane
                                    .input_state
                                    .as_ref()
                                    .map(|input| input.read(cx).value().to_string())
                                    .or_else(|| pane.restore_draft.clone())
                                    .unwrap_or_default();
                                let (draft, agent_draft) = if pane.chat.active {
                                    (pane.chat.terminal_draft.clone(), live)
                                } else {
                                    (live, pane.chat.agent_draft.clone())
                                };
                                workspace_state::SavedPane {
                                    id: pane.id,
                                    uid: pane.uid.clone(),
                                    title: pane.title.clone(),
                                    display_title: pane.display_title.to_string(),
                                    cwd: pane.cwd.clone().or_else(|| self.pane_cwd_path(pane)),
                                    draft,
                                    agent_draft,
                                    plan_mode: pane.chat.plan_mode,
                                    pending_plan: if self.settings.restore.agent_history { pane.chat.pending_plan.clone() } else { None },
                                    queued_messages: pane.chat.deferred_delegation.iter().map(|waiting| waiting.prompt.clone())
                                        .chain(pane.chat.follow_ups.iter().cloned()).take(16).collect(),
                                    command_history: pane
                                        .command_history
                                        .iter()
                                        .rev()
                                        .take(200)
                                        .rev()
                                        .cloned()
                                        .collect(),
                                    chat_active: pane.chat.active || pane.legacy_chat,
                                    one_mode: pane.one_mode,
                                    regular_focus: pane.regular_focus,
                                    tool_panel_owner: pane
                                        .tool_panel
                                        .then_some(pane.preview_owner)
                                        .flatten(),
                                    tool_panel_changes: pane.tool_panel
                                        && pane
                                            .diff_preview
                                            .as_ref()
                                            .is_some_and(|view| !view.file_only),
                                    tool_panel_tab: pane.tool_panel_tab.filter(|id| is_saved(*id)),
                                    tool_panel_order: self
                                        .ordered_tool_panel_tabs(pane.id)
                                        .into_iter()
                                        .filter(|tab| match tab {
                                            workspace_state::ToolPanelTab::Plan => false,
                                            workspace_state::ToolPanelTab::Pane(id) => is_saved(*id),
                                            _ => true,
                                        })
                                        .collect(),
                                    tool_panel_hidden: pane.tool_panel_hidden,
                                    context_tab_open: pane.context_tab_open,
                                    subagents: (pane.subagents_tab_open || pane.chat.worker_view.is_some()).then(|| {
                                        let worker = pane.chat.worker_view.as_ref();
                                        workspace_state::SavedSubagentsTab {
                                            open: pane.subagents_tab_open,
                                            selected: pane.subagents_tab_open && pane.subagents_tab_selected,
                                            worker_index: worker.map(|view| view.index),
                                            worker_id: worker.map(|view| view.id.clone()),
                                        }
                                    }),
                                    context_tab_selected: pane.context_tab_selected,
                                    tool_panel_chooser_open: pane.tool_panel_chooser.is_some(),
                                    tool_panel_file: if pane.tool_panel {
                                        pane.markdown_preview
                                            .as_ref()
                                            .map(|(path, _)| path.clone())
                                            .or_else(|| {
                                                let view = pane
                                                    .diff_preview
                                                    .as_ref()
                                                    .filter(|view| view.file_only)?;
                                                Some(
                                                    view.directory
                                                        .join(&view.file_view.as_ref()?.path),
                                                )
                                            })
                                            .or_else(|| pane.tool_panel_file_restore.clone())
                                    } else {
                                        None
                                    },
                                    tool_panel_chat_ratio: pane.tool_panel_chat_ratio,
                                    files: pane
                                        .files_surface
                                        .as_ref()
                                        .map(|(view, _)| {
                                            let mut saved = view.read(cx).snapshot(cx);
                                            saved.active = pane.files_active;
                                            saved
                                        })
                                        .or_else(|| pane.files_restore.clone()),
                                    #[cfg(embedded_browser)]
                                    browser: pane.browser.as_ref().map(|browser| match browser {
                                        ToolPanelBrowser::Saved(saved) => saved.clone(),
                                        ToolPanelBrowser::Mounted(browser) => {
                                            browser.view.read(cx).snapshot()
                                        }
                                    }),
                                    #[cfg(not(embedded_browser))]
                                    browser: None,
                                    chat: workspace_state::SavedChat {
                                        fast_mode: pane.chat.fast_mode,
                                        thinking_override: pane.chat.thinking_override.clone(),
                                        thinking_by_model: pane.chat.thinking_by_model.clone(),
                                        selected_model: pane.chat.selected_model.clone(),
                                        first_response_provider: pane
                                            .chat
                                            .first_response_provider
                                            .clone(),
                                        model_explicit: pane.chat.model_explicit,
                                        agent_title: pane.chat.agent_title.clone(),
                                        prompt_title: pane.chat.prompt_title.clone(),
                                        shob_session_id: pane.chat.shob_session_id.clone(),
                                        conversation_key: (self.settings.restore.agent_history
                                            || pane.chat.conversation_key != "default")
                                            .then(|| pane.chat.conversation_key.clone()),
                                        created_at: pane.chat.created_at,
                                        workspace_override: pane.chat.workspace_override.clone(),
                                        pull_request: pane.chat.pull_request.clone(),
                                        pull_request_scope: pane.chat.pull_request_scope.clone(),
                                        thread_origin: pane.chat.thread_origin.as_ref().map(|origin| crate::thread_tools::Origin {
                                            parent: origin.parent.clone(),
                                            relation: origin.relation,
                                            permission: origin.permission,
                                            seed: if self.settings.restore.agent_history { origin.seed.clone() } else { None },
                                        }),
                                        models: pane.chat.legacy_models.clone(),
                                    },
                                }
                            })
                            .collect();
                        workspace_state::SavedSession {
                            id: session.id,
                            uid: session.uid.clone(),
                            kind: Some(session.kind),
                            title: session.title.to_string(),
                            display_title: session.display_title.to_string(),
                            logo: session.logo.to_string(),
                            maximized_pane_id: session.maximized_pane_id.filter(|id| is_saved(*id)),
                            focused_pane: self
                                .focused_pane_id
                                .filter(|id| is_saved(*id))
                                .or_else(|| panes.first().map(|pane| pane.id)),
                            tree: tree.unwrap_or_else(|| workspace_state::SavedPaneNode::Leaf {
                                    pane: panes.first().map(|pane| pane.id).unwrap_or(0),
                                }),
                            panes,
                        }
                    })
                    .collect();
                workspace_state::SavedProject {
                    id: project.id,
                    path: project.path.clone(),
                    name: project.name.to_string(),
                    projectless: project.projectless,
                    expanded: project.expanded,
                    active_session: project.active_session_idx,
                    sessions,
                }
            })
            .collect();
        workspace_state::SavedWorkspace {
            version: workspace_state::CURRENT_VERSION,
            active_project: self.active_project().map(|project| project.path.clone()),
            projects,
            threads,
            bots: self.bots.values().cloned().collect(),
        }
    }

    fn saved_settings(&self) -> settings::AppSettings {
        let mut saved = self.settings.clone();
        saved.sidebar.visible = self.sidebar_visible;
        saved.sidebar.width = f32::from(self.sidebar_width);
        saved.theme = self.theme_preference;
        saved.palette_scheme = self.palette_scheme;
        if let Some(window) = self.last_window_bounds {
            saved.window = Some(window);
        }
        saved
    }

    fn mark_dirty(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        self.schedule_workspace_save(cx);
    }

    fn schedule_workspace_save(&mut self, cx: &Context<Self>) {
        if !self.startup_loaded {
            return;
        }
        self.dirty = true;
        if !self.persistence_enabled {
            return;
        }
        let Some(path) = self.persistence_path.clone() else {
            return;
        };
        let generation = self.save_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let generation_counter = self.save_generation.clone();
        self.workspace_save_task = Some(cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            executor.timer(std::time::Duration::from_millis(300)).await;
            let Ok((workspace, settings, edits)) = this.update(cx, |state, cx| {
                (
                    (!state.workspace_cleared).then(|| state.saved_workspace(cx)),
                    state.saved_settings(),
                    state.color_edits.clone(),
                )
            }) else {
                return;
            };
            let saved_edits = executor
                .spawn(async move {
                    if let Some(workspace) = workspace {
                        match workspace_state::save_if_current(
                            &path,
                            &workspace,
                            &generation_counter,
                            generation,
                        ) {
                            Ok(true) => {}
                            Ok(false) => return false,
                            Err(error) => eprintln!("failed to save workspace state: {error}"),
                        }
                    }
                    if let Err(error) = settings::save_preserving_theme_if_current(
                        &settings,
                        &edits,
                        &generation_counter,
                        generation,
                    ) {
                        eprintln!("failed to save settings: {error}");
                        return false;
                    }
                    !edits.is_empty()
                })
                .await;
            if saved_edits {
                let _ = this.update(cx, |state, _| {
                    if state.save_generation.load(Ordering::SeqCst) == generation {
                        state.color_edits = Default::default();
                    }
                });
            }
        }));
    }

    fn save_agent_preferences(&mut self, cx: &Context<Self>) {
        self.schedule_workspace_save(cx);
        if !self.persistence_enabled {
            return;
        }

        let revision = self
            .agent_preferences_generation
            .fetch_add(1, Ordering::SeqCst)
            + 1;
        let generation = self.agent_preferences_generation.clone();
        let model = self.settings.default_agent_model.clone();
        let permission = self.settings.permission_mode;
        self.agent_preferences_save_task = Some(cx.background_executor().spawn(async move {
            if let Err(error) = settings::save_agent_preferences_if_current(
                &paths::settings_path(),
                model,
                permission,
                &generation,
                revision,
            ) {
                eprintln!("failed to save agent preferences: {error}");
            }
        }));
    }

    fn capture_window_bounds(&mut self, cx: &mut App) {
        let handles = cx.windows();
        for handle in handles {
            if let Ok(bounds) = handle.update(cx, |_root, window, _cx| window.window_bounds()) {
                self.last_window_bounds = Some(settings::SavedWindow::from_bounds(bounds));
                break;
            }
        }
    }

    fn pane_scrollback(&self, pane: &TerminalPane, cx: &App) -> Option<String> {
        if pane.is_browser() {
            return None;
        }
        let terminal = pane.terminal.read(cx);
        // Leave an untouched disk snapshot in place until replay has committed.
        if terminal.has_pending_scrollback() || terminal.is_alt_screen() {
            return None;
        }
        let text = terminal.buffer_text(workspace_state::max_scrollback_lines());
        (!text.trim().is_empty()).then_some(text)
    }

    /// Synchronous, best-effort flush used when the window closes or the app
    /// quits. Writes settings, workspace, scrollback and conversation logs so a
    /// normal close never loses the last few seconds of work.
    fn save_all_sync(&mut self, window: Option<&Window>, cx: &mut App) {
        self.flush_shortcut_edits();
        if !self.startup_loaded {
            return;
        }
        if !self.persistence_enabled {
            self.dirty = false;
            return;
        }
        self.save_generation.fetch_add(1, Ordering::SeqCst);
        self.workspace_save_task = None;
        self.agent_preferences_generation.fetch_add(1, Ordering::SeqCst);
        self.agent_preferences_save_task = None;
        if let Some(window) = window {
            self.last_window_bounds =
                Some(settings::SavedWindow::from_bounds(window.window_bounds()));
        } else {
            self.capture_window_bounds(cx);
        }

        if !self.workspace_cleared
            && let Some(path) = &self.persistence_path
            && let Err(error) = workspace_state::save_atomic(path, &self.saved_workspace(cx))
        {
            eprintln!("failed to save workspace state: {error}");
        }
        if let Err(error) = settings::save_preserving_theme(&self.saved_settings(), &self.color_edits) {
            eprintln!("failed to save settings: {error}");
        }

        let generation = self.scrollback_generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.autosave_task = None;
        if self.saves_scrollback() {
            let mut written = HashSet::new();
            for pane in self.projects.iter().flat_map(|project| &project.sessions).flat_map(|session| &session.panes) {
                if written.insert(pane.uid.as_str())
                    && let Some(text) = self.pane_scrollback(pane, cx)
                {
                    Self::write_pane_scrollback(&pane.uid, &text, &self.scrollback_generation, generation);
                }
            }
        }
        conversations::flush_pending();
        self.dirty = false;
    }

    fn saves_scrollback(&self) -> bool {
        self.persistence_enabled && !self.workspace_cleared && self.settings.restore.scrollback
    }

    fn write_pane_scrollback(uid: &str, text: &str, counter: &AtomicU64, generation: u64) {
        if let Err(error) = workspace_state::write_scrollback_if_current(uid, text, counter, generation) {
            eprintln!("failed to save scrollback: {error}");
        }
    }

    fn autosave(&mut self, cx: &mut Context<Self>) {
        if !self.dirty || !self.persistence_enabled || self.autosave_task.is_some() {
            return;
        }
        self.capture_window_bounds(cx);
        self.schedule_workspace_save(cx);
        self.dirty = false;
        let generation = self.scrollback_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let counter = self.scrollback_generation.clone();
        let mut panes = Vec::new();
        if self.saves_scrollback() {
            let mut seen = HashSet::new();
            panes.extend(self.projects.iter().flat_map(|project| &project.sessions)
                .flat_map(|session| &session.panes)
                .filter(|pane| seen.insert(pane.uid.as_str()))
                .map(|pane| pane.id));
        }
        self.autosave_task = Some(cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            for id in panes {
                if counter.load(Ordering::SeqCst) != generation {
                    break;
                }
                let snapshot = this.update(cx, |this, cx| {
                    let pane = this.pane_ref(id)?;
                    Some((pane.uid.clone(), this.pane_scrollback(pane, cx)?))
                });
                let Ok(snapshot) = snapshot else { return };
                if let Some((uid, text)) = snapshot {
                    let counter = counter.clone();
                    executor.spawn(async move {
                        Self::write_pane_scrollback(&uid, &text, &counter, generation);
                    }).await;
                }
            }
            executor.spawn(async { conversations::flush_pending() }).await;
            let _ = this.update(cx, |this, _| this.autosave_task = None);
        }));
    }

    fn apply_saved_workspace(&mut self, restored: RestoreData, cx: &mut Context<Self>) {
        if self.startup_loaded {
            return;
        }
        self.startup_loaded = true;

        self.sidebar_visible = self.settings.sidebar.visible;
        self.sidebar_width = px(self.settings.sidebar.width).max(SIDEBAR_MIN_WIDTH);

        let RestoreData {
            workspace,
            mut scrollbacks,
            transcripts,
        } = restored;
        self.next_id = self.next_id.max(workspace.max_id().saturating_add(1));
        let active_project_path = workspace.active_project.clone();
        let saved_threads = workspace.threads;
        self.bots = workspace
            .bots
            .into_iter()
            .map(|bot| (bot.id.clone(), bot))
            .collect();
        let mut restored_workers: Vec<(usize, usize, String)> = Vec::new();
        let mut focus_by_session: HashMap<usize, Option<usize>> = HashMap::new();

        self.sidebar_threads = saved_threads
            .into_iter()
            .map(|saved| {
                (
                    saved.session_uid,
                    SidebarThreadState {
                        pinned: saved.pinned,
                        pin_order: saved.pin_order,
                        settled: saved.settled,
                        snoozed_until_ms: saved.snoozed_until_ms,
                        archived: saved.archived,
                        parked_at_ms: saved.parked_at_ms,
                        title: saved.title.map(SharedString::from),
                    },
                )
            })
            .collect();
        self.settled_visible_count = SIDEBAR_SETTLED_INITIAL_COUNT;
        self.projects.clear();
        self.active_project_idx = 0;

        for project in workspace.projects {
            if !project.path.is_dir() || self.projects.iter().any(|p| p.path == project.path) {
                continue;
            }
            let project_path = project.path.clone();
            let mut sessions = Vec::new();

            for saved_session in project.sessions {
                let scratch_dir = project
                    .projectless
                    .then(|| project_path.join(&saved_session.uid))
                    .filter(|dir| dir.is_dir());
                let session_dir = scratch_dir.as_ref().unwrap_or(&project_path);
                let mut panes = Vec::new();
                for saved_pane in saved_session.panes {
                    let dir = saved_pane
                        .cwd
                        .clone()
                        .filter(|cwd| cwd.is_dir())
                        .unwrap_or_else(|| session_dir.clone());
                    #[cfg(embedded_browser)]
                    if let Some(owner) = saved_pane.tool_panel_owner
                        && let Some(browser) = saved_pane.browser
                    {
                        let mut pane = self.new_browser_pane(saved_pane.id, owner, dir, browser, cx);
                        if !saved_pane.uid.is_empty() {
                            pane.uid = saved_pane.uid;
                        }
                        panes.push(pane);
                        continue;
                    }
                    let scrollback = if self.settings.restore.scrollback {
                        scrollbacks.remove(&saved_pane.uid)
                    } else {
                        None
                    };
                    let weak = cx.entity().downgrade();
                    let Ok((terminal, pid, generation, terminal_subscription)) =
                        Self::spawn_terminal_view(
                            Some(&dir),
                            self.palette.clone(),
                            weak,
                            saved_pane.id.max(1),
                            scrollback,
                            self.settings.memory.scrollback(),
                            cx,
                        )
                    else {
                        continue;
                    };

                    let title = SharedString::from(if saved_pane.browser.is_some()
                        || saved_pane.title.is_empty()
                    {
                        "terminal".to_string()
                    } else {
                        saved_pane.title.clone()
                    });
                    let display_title =
                        SharedString::from(if saved_pane.browser.is_some() {
                            "Terminal".to_string()
                        } else if saved_pane.display_title.is_empty() {
                            title.to_string()
                        } else {
                            saved_pane.display_title.clone()
                        });
                    let mut pane = TerminalPane::new(
                        saved_pane.id,
                        generation,
                        terminal,
                        title,
                        display_title,
                        pid,
                    );
                    pane.uid = if saved_pane.uid.is_empty() {
                        paths::uid("p")
                    } else {
                        saved_pane.uid.clone()
                    };
                    pane.cwd = Some(dir);
                    pane.one_mode = saved_pane.one_mode;
                    pane.regular_focus = saved_pane.regular_focus;
                    pane.preview_owner = saved_pane.tool_panel_owner;
                    pane.tool_panel = saved_pane.tool_panel_owner.is_some();
                    pane.tool_panel_tab = saved_pane.tool_panel_tab;
                    pane.tool_panel_order = saved_pane.tool_panel_order;
                    pane.tool_panel_order
                        .retain(|tab| *tab != workspace_state::ToolPanelTab::Plan);
                    pane.tool_panel_hidden = saved_pane.tool_panel_hidden;
                    let saved_subagents = saved_pane.subagents.unwrap_or_default();
                    pane.tool_panel_chooser = saved_pane
                        .tool_panel_chooser_open
                        .then(|| cx.focus_handle());
                    pane.tool_panel_file_restore = saved_pane.tool_panel_file;
                    pane.tool_panel_chat_ratio = saved_pane
                        .tool_panel_chat_ratio
                        .filter(|ratio| ratio.is_finite())
                        .map(|ratio| ratio.clamp(0.0, 1.0));
                    if pane.tool_panel && saved_pane.tool_panel_changes {
                        pane.diff_preview = Some(DiffPreview {
                            directory: session_dir.clone(),
                            result: None,
                            expanded: HashSet::new(),
                            tracked_collapsed: false,
                            untracked_collapsed: false,
                            request: 0,
                            file_request: 0,
                            file_view: None,
                            chat_edit: None,
                            file_only: false,
                        });
                    }
                    if let Some(saved) = saved_pane.files {
                        pane.files_active = saved.active;
                        pane.files_restore = Some(saved);
                    }
                    pane.command_history = saved_pane.command_history;
                    pane.restore_draft = Some(saved_pane.draft.clone());
                    pane.legacy_chat = saved_pane.chat_active && !pane.one_mode && !pane.tool_panel;
                    pane.chat.active = saved_pane.chat_active && pane.one_mode && !pane.tool_panel;
                    if pane.chat.active {
                        pane.restore_draft = Some(saved_pane.agent_draft.clone());
                    }
                    pane.chat.fast_mode = saved_pane.chat.fast_mode;
                    pane.chat.thinking_override = saved_pane
                        .chat
                        .thinking_override
                        .clone()
                        .filter(|level| level == "inherit" || agent_auth::native_effort(level));
                    pane.chat.thinking_by_model = agent_auth::restore_efforts(&saved_pane.chat.thinking_by_model);
                    pane.chat.thread_origin = saved_pane.chat.thread_origin.clone();
                    pane.chat.model_explicit = pane.chat.thread_origin.is_some()
                        || (saved_pane.chat.model_explicit && saved_pane.chat.selected_model
                            .as_ref().is_some_and(agent_auth::AgentModel::is_acp));
                    pane.chat.agent_title = saved_pane.chat.agent_title.clone();
                    pane.chat.prompt_title = saved_pane.chat.prompt_title.clone();
                    pane.chat.selected_model = if pane.chat.model_explicit {
                        saved_pane.chat.selected_model.clone()
                    } else {
                        self.settings.default_agent_model.clone()
                    };
                    pane.chat.permission_mode = pane.chat.thread_origin.as_ref()
                        .map_or(self.settings.permission_mode, |origin| origin.permission(self.settings.permission_mode));
                    pane.chat.first_response_provider =
                        saved_pane.chat.first_response_provider.clone();
                    pane.chat.shob_session_id = saved_pane.chat.shob_session_id.clone();
                    pane.chat.pull_request = saved_pane.chat.pull_request.clone();
                    pane.chat.pull_request_scope = saved_pane.chat.pull_request_scope.clone();
                    if let Some(scope) = &pane.chat.pull_request_scope {
                        self.github_status.watch_discovery(scope.branch.clone());
                    }
                    pane.chat.workspace_override = saved_pane
                        .chat
                        .workspace_override
                        .clone()
                        .filter(|path| pane.chat.thread_origin.is_some() || path.is_dir());
                    if let Some(override_dir) = pane.chat.workspace_override.as_ref() {
                        pane.chat.cwd = Some(override_dir.clone());
                    }
                    pane.chat.terminal_draft = saved_pane.draft.clone();
                    pane.chat.agent_draft = saved_pane.agent_draft.clone();
                    pane.chat.plan_mode = saved_pane.plan_mode;
                    if pane.chat.plan_mode && self.settings.restore.agent_history {
                        pane.chat.pending_plan = saved_pane.pending_plan.clone();
                    }
                    pane.chat.follow_ups = saved_pane
                        .queued_messages
                        .iter()
                        .take(16)
                        .cloned()
                        .collect();
                    pane.chat.follow_ups_paused = !pane.chat.follow_ups.is_empty();

                    let saved = &saved_pane.chat;
                    pane.chat.created_at = saved.created_at;
                    pane.chat.legacy_models = saved.models.clone();
                    if let Some(key) = saved.valid_conversation_key() {
                        pane.chat.conversation_key = key.to_owned();
                    } else if self.settings.restore.agent_history
                        && let Some(legacy) = saved.models.iter().find(|legacy| {
                            legacy.model.is_some() && legacy.model == saved.selected_model
                        })
                    {
                        let key = conversations::legacy_conversation_key(legacy.model.as_ref());
                        if legacy.shob_session_id.is_some()
                            || transcripts.contains_key(&transcript_key(&pane.uid, &key))
                        {
                            pane.chat.conversation_key = key;
                            pane.chat.shob_session_id = legacy.shob_session_id.clone();
                            pane.chat.agent_title = legacy.agent_title.clone();
                            pane.chat.prompt_title = legacy.prompt_title.clone();
                        }
                    }
                    if self.settings.restore.agent_history {
                        let key = &pane.chat.conversation_key;
                        pane.chat.conversation = Some(conversations::Log::open(&pane.uid, key));
                        if let Some(restored) = transcripts.get(&transcript_key(&pane.uid, key)) {
                            if pane.chat.pull_request.is_none()
                                && pane.preview_owner.is_none()
                                && let Some(pr) = &restored.created_pull_request
                            {
                                pane.chat.pull_request = Some(git_hosting::ChatPullRequest::Linked(pr.clone()));
                            }
                            pane.chat.messages = restored.messages.clone();
                            pane.chat.recovery_prompts = restored.recovery.clone();
                            for prompt in [
                                &mut pane.chat.recovery_prompts.turn,
                                &mut pane.chat.recovery_prompts.follow_up,
                            ] {
                                if prompt.as_deref().is_some_and(|text| {
                                    pane.chat.agent_draft.strip_prefix(text)
                                        .is_some_and(|rest| rest.is_empty() || rest.starts_with("\n\n"))
                                }) {
                                    *prompt = None;
                                }
                            }
                            pane.chat.checklist.list = restored.checklist.clone();
                            pane.chat.context_counts.set(restored.counts);
                            pane.chat.context_usage = restored.usage.clone();
                            if let Some(total) = restored.usage.total.clone() {
                                pane.chat.set_usage(total);
                            }
                        }
                    }
                    if let Some(pr) = &pane.chat.pull_request {
                        if let Some(key) = pr.linked() {
                            self.github_status.watch_link(key.clone(), None);
                        } else if let Some(branch) = pr.creation_lookup()
                            && !self.github_status.watch_creation(branch.clone(), pane.id)
                        {
                            pane.chat.pull_request = None;
                        }
                    }
                    if let Some(pending) = &pane.chat.pending_plan
                        && pane.chat.latest_turn_plan().and_then(|message| message.plan_id.as_deref()) != Some(&pending.id)
                    {
                        pane.chat.pending_plan = None;
                    }
                    if !pane.one_mode && !pane.tool_panel {
                        pane.legacy_chat |= !pane.chat.agent_draft.is_empty()
                            || !pane.chat.messages.is_empty()
                            || !pane.chat.recovery_prompts.is_empty()
                            || pane.chat.shob_session_id.is_some();
                    }
                    pane.context_tab_open = saved_pane.context_tab_open;
                    pane.context_tab_selected = pane.context_tab_open && saved_pane.context_tab_selected;
                    pane.subagents_tab_open = saved_subagents.open && pane.chat.visible_messages().iter()
                        .any(|message| message.tool.as_ref().is_some_and(|tool| !tool.workers.is_empty()));
                    pane.subagents_tab_selected = pane.subagents_tab_open && saved_subagents.selected;
                    if pane.subagents_tab_open
                        && self.settings.restore.agent_history
                        && let (Some(worker_index), Some(worker_id)) =
                            (saved_subagents.worker_index, saved_subagents.worker_id)
                    {
                        restored_workers.push((pane.id, worker_index, worker_id));
                    }

                    pane.terminal_subscription = Some(terminal_subscription);
                    panes.push(pane);
                }

                if panes.is_empty() {
                    continue;
                }
                let tree = restore_pane_tree(&saved_session.tree);
                let tree = if tree_matches_panes(&tree, &panes)
                    && panes.iter().all(|pane| tree.contains(pane.id))
                {
                    tree
                } else {
                    PaneNode::Leaf(panes[0].id)
                };
                let maximized = saved_session
                    .maximized_pane_id
                    .filter(|id| panes.iter().any(|pane| pane.id == *id));
                let title = SharedString::from(if saved_session.title.is_empty() {
                    "terminal".to_string()
                } else {
                    saved_session.title.clone()
                });
                let display_title = SharedString::from(if saved_session.display_title.is_empty() {
                    title.to_string()
                } else {
                    saved_session.display_title.clone()
                });
                let session_id = saved_session.id.max(1);
                focus_by_session.insert(session_id, saved_session.focused_pane);
                let kind = saved_session.kind.unwrap_or_else(|| {
                    if self.bots.contains_key(&saved_session.uid)
                        || panes.iter().any(|pane| {
                            !pane.tool_panel && (pane.one_mode || pane.chat.active || pane.legacy_chat)
                        })
                    {
                        SessionKind::Agent
                    } else {
                        SessionKind::Terminal
                    }
                });
                sessions.push(Session {
                    id: session_id,
                    kind,
                    uid: if saved_session.uid.is_empty() {
                        paths::uid("s")
                    } else {
                        saved_session.uid.clone()
                    },
                    scratch_dir,
                    title,
                    display_title,
                    logo: if saved_session.logo.is_empty() {
                        logos::default_logo()
                    } else {
                        SharedString::from(saved_session.logo)
                    },
                    pane_tree: Some(tree),
                    maximized_pane_id: maximized,
                    panes,
                    status: SessionStatus::Idle,
                });
            }

            let active_session_idx = project.active_session.min(sessions.len().saturating_sub(1));
            self.projects.push(Project {
                id: if project.id == 0 {
                    let id = self.next_id;
                    self.next_id += 1;
                    id
                } else {
                    project.id
                },
                name: if project.projectless {
                    NO_PROJECT_LABEL.into()
                } else {
                    project.name.into()
                },
                path: project.path,
                projectless: project.projectless,
                sessions,
                active_session_idx,
                expanded: project.expanded,
                visible_session_count: 5,
            });
        }

        self.active_project_idx = active_project_path
            .as_ref()
            .and_then(|path| {
                self.projects
                    .iter()
                    .position(|project| &project.path == path)
            })
            .unwrap_or(0);

        if self.projects.is_empty() {
            let default_dir = std::env::current_dir()
                .ok()
                .or_else(|| directories::UserDirs::new().map(|u| u.home_dir().to_path_buf()))
                .unwrap_or_else(|| std::path::PathBuf::from("/"));
            let name = default_dir
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "project".to_string());
            let id = self.next_id;
            self.next_id += 1;
            let weak = cx.entity().downgrade();
            if let Ok((terminal, pid, generation, terminal_subscription)) =
                Self::spawn_terminal_view(
                    Some(&default_dir),
                    self.palette.clone(),
                    weak,
                    id,
                    None,
                    self.settings.memory.scrollback(),
                    cx,
                )
            {
                let title = SharedString::from("Agent 1");
                let mut pane =
                    TerminalPane::new(id, generation, terminal, title.clone(), title.clone(), pid);
                pane.cwd = Some(default_dir.clone());
                pane.chat.selected_model = self.settings.default_agent_model.clone();
                pane.chat.permission_mode = self.settings.permission_mode;
                pane.terminal_subscription = Some(terminal_subscription);
                let session = Session {
                    id,
                    kind: SessionKind::Agent,
                    uid: paths::uid("s"),
                    scratch_dir: None,
                    title: title.clone(),
                    display_title: title,
                    logo: logos::default_logo(),
                    pane_tree: Some(PaneNode::Leaf(id)),
                    maximized_pane_id: None,
                    panes: vec![pane],
                    status: SessionStatus::Idle,
                };
                self.projects.push(Project {
                    id,
                    name: SharedString::from(name),
                    path: default_dir,
                    projectless: false,
                    sessions: vec![session],
                    active_session_idx: 0,
                    expanded: true,
                    visible_session_count: 5,
                });
                self.focused_pane_id = Some(id);
                self.active_project_idx = 0;
            }
        } else {
            self.focused_pane_id = self.active_session().and_then(|session| {
                focus_by_session
                    .get(&session.id)
                    .copied()
                    .flatten()
                    .filter(|id| session.panes.iter().any(|pane| pane.id == *id))
                    .or_else(|| session.panes.first().map(|pane| pane.id))
            });
        }
        self.restore_missing_bot_threads(cx);

        self.rebuild_session_index();
        self.restore_tool_panel_tabs();
        for (pane_id, worker_index, worker_id) in restored_workers {
            self.restore_worker_view(pane_id, worker_index, &worker_id, cx);
        }
        let restored_changes: Vec<_> = self
            .projects
            .iter()
            .flat_map(|project| &project.sessions)
            .flat_map(|session| &session.panes)
            .filter(|pane| pane.tool_panel && pane.diff_preview.is_some())
            .map(|pane| pane.id)
            .collect();
        for pane_id in restored_changes {
            self.refresh_project_diff(pane_id, cx);
        }
        if let Some(pane_id) = self.focused_pane_id
            && let Some(pane) = self.pane_ref(pane_id)
        {
            let dir = self.agent_working_directory(pane);
            self.schedule_git_refresh(dir, cx);
        }
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn restore_tool_panel_tabs(&mut self) {
        use workspace_state::ToolPanelTab;

        let owners: Vec<_> = self
            .projects
            .iter()
            .flat_map(|project| &project.sessions)
            .flat_map(|session| &session.panes)
            .filter(|pane| {
                pane.context_tab_selected
                    || pane.subagents_tab_selected
                    || pane.tool_panel_tab.is_some()
                    || !pane.tool_panel_order.is_empty()
            })
            .map(|pane| pane.id)
            .collect();
        for id in owners {
            let ordered = self.ordered_tool_panel_tabs(id);
            let Some(owner) = self.pane_mut(id) else {
                continue;
            };
            let selected = if owner.subagents_tab_selected {
                Some(ToolPanelTab::Subagents)
            } else if owner.context_tab_selected {
                Some(ToolPanelTab::Context)
            } else {
                owner.tool_panel_tab.map(ToolPanelTab::Pane)
            };
            if let Some(position) = ordered.iter().position(|tab| Some(*tab) == selected) {
                let scroll = gpui::ScrollHandle::new();
                scroll.scroll_to_item(position);
                owner.tool_panel_scroll = Some(scroll);
            }
            if !owner.tool_panel_order.is_empty() {
                owner.tool_panel_order = ordered;
            }
        }
    }

    pub fn tokens(&self, cx: &App) -> ThemeTokens {
        *crate::theme::active_tokens(cx)
    }

    /// Switch the desktop and terminal palette.
    pub fn set_palette_scheme(
        &mut self,
        scheme: PaletteScheme,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.palette_scheme == scheme {
            return;
        }
        if self.settings.other_mode.is_some() {
            self.palette_scheme = scheme;
            self.apply_theme_preference(window, cx);
            self.schedule_workspace_save(cx);
            return;
        }
        if self.persistence_path.is_some() && self.persistence_enabled && !self.color_edits.restore_defaults {
            match settings::save_theme_change(
                &self.saved_settings(),
                settings::ThemeChange::Palette(scheme),
            ) {
                Ok(saved) => {
                    self.settings.theme_colors = saved.theme_colors;
                    self.color_edits.apply(&mut self.settings.theme_colors);
                    self.theme_preference = saved.theme;
                    self.palette_scheme = saved.palette_scheme;
                }
                Err(error) => {
                    eprintln!("failed to save theme: {error}");
                    return;
                }
            }
        } else {
            self.settings.theme_colors.change_scheme(self.palette_scheme, scheme);
            self.palette_scheme = scheme;
        }
        self.apply_theme_preference(window, cx);
        self.schedule_workspace_save(cx);
    }

    pub fn set_theme_preference(
        &mut self,
        preference: ThemePreference,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.theme_preference == preference {
            return;
        }
        if self.persistence_path.is_some() && self.persistence_enabled && !self.color_edits.restore_defaults {
            match settings::save_theme_change(
                &self.saved_settings(),
                settings::ThemeChange::Preference(preference),
            ) {
                Ok(saved) => {
                    self.settings.theme_colors = saved.theme_colors;
                    self.color_edits.apply(&mut self.settings.theme_colors);
                    self.theme_preference = saved.theme;
                    if self.settings.other_mode.is_none() && !self.color_edits.palette_changed {
                        self.palette_scheme = saved.palette_scheme;
                    }
                }
                Err(error) => {
                    eprintln!("failed to save theme preference: {error}");
                    return;
                }
            }
        } else {
            self.theme_preference = preference;
        }
        self.apply_theme_preference(window, cx);
        self.schedule_workspace_save(cx);
    }

    fn observe_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.observe_window_appearance(window, |state, window, cx| {
            if state.theme_preference == ThemePreference::System {
                state.apply_theme_preference(Some(window), cx);
            }
        })
        .detach();
    }

    pub fn apply_theme_preference(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let appearance = window
            .as_ref()
            .map(|w| w.appearance())
            .unwrap_or_else(|| cx.window_appearance());
        let mode = self.theme_preference.resolve_mode(appearance);
        self.settings.palette_scheme = self.palette_scheme;
        self.settings.activate_mode(mode.is_dark());
        self.palette_scheme = self.settings.palette_scheme;
        let prefs = self.settings.appearance;
        let previous = crate::appearance::current(cx);
        let font_changed = cx.theme().font_family.as_ref() != self.settings.interface_font.family();
        let (mut tokens, palette) = self.settings.theme_colors.resolve(mode, self.palette_scheme);
        prefs.adjust_contrast(&mut tokens);
        let ui_changed = *theme::active_tokens(cx) != tokens;
        let terminal_changed = self.palette != palette;
        if previous != prefs || font_changed {
            prefs.apply(cx);
            if !ui_changed {
                sync_component_fonts(self.settings.interface_font, cx);
            }
            cx.refresh_windows();
        }
        if ui_changed || previous != prefs || font_changed {
            for pane in self.projects.iter().flat_map(|p| &p.sessions).flat_map(|s| &s.panes) {
                if let Some(view) = pane.chat.view.borrow().as_ref() {
                    if let Some(id) = view.read(cx).minimap.as_ref().map(|v| v.entity_id()) {
                        App::notify(cx, id);
                    }
                    App::notify(cx, view.entity_id());
                }
                if let Some(view) = pane.chat.worker_panel_view.borrow().as_ref() {
                    App::notify(cx, view.entity_id());
                }
            }
        }
        if !ui_changed && !terminal_changed {
            cx.notify();
            return;
        }
        self.palette = palette;
        if ui_changed {
            theme::apply_component_theme(mode, tokens, window, cx);
            sync_component_fonts(self.settings.interface_font, cx);
        }

        for project in &mut self.projects {
            for session in &mut project.sessions {
                for pane in &mut session.panes {
                    let mut config = pane.terminal.read(cx).config().clone();
                    config.colors = self.palette.clone();
                    Self::apply_terminal_theme(&mut config, &tokens);
                    if pane.terminal.read(cx).config().same_theme(&config) {
                        continue;
                    }
                    pane.terminal.update(cx, |term, cx| {
                        term.update_config(config, cx);
                    });
                }
            }
        }
        cx.notify();
    }

    fn active_project(&self) -> Option<&Project> {
        self.projects.get(self.active_project_idx)
    }

    #[cfg(test)]
    fn active_project_mut(&mut self) -> Option<&mut Project> {
        self.projects.get_mut(self.active_project_idx)
    }

    fn active_session(&self) -> Option<&Session> {
        let project = self.active_project()?;
        project.sessions.get(project.active_session_idx)
    }

    fn one_mode_pane<'a>(&self, session: &'a Session) -> Option<&'a TerminalPane> {
        let panes = || session.panes.iter().filter(|pane| !pane.tool_panel);
        let focused = self.focused_pane_id.and_then(|id| {
            let pane = session.panes.iter().find(|pane| pane.id == id)?;
            Some(pane.preview_owner.filter(|_| pane.tool_panel).unwrap_or(id))
        });
        panes()
            .find(|pane| pane.chat.active && Some(pane.id) == focused)
            .or_else(|| panes().find(|pane| pane.one_mode))
            .or_else(|| panes().find(|pane| Some(pane.id) == self.focused_pane_id))
            .or_else(|| panes().next())
    }

    /// Panes the person can actually see: the selected screen's panes, minus
    /// the siblings a maximized pane hides.
    fn visible_pane_ids(&self) -> HashSet<usize> {
        if self
            .active_session()
            .is_some_and(|session| session.kind == SessionKind::Agent)
        {
            return self
                .active_session()
                .and_then(|session| self.one_mode_pane(session))
                .map(|pane| {
                    let panel = self.active_tool_panel(pane).map(|panel| panel.id);
                    (!self.tool_panel_chat_is_collapsed(pane))
                        .then_some(pane.id)
                        .into_iter()
                        .chain(panel)
                        .collect()
                })
                .unwrap_or_default();
        }
        self.active_session()
            .map(|session| {
                let max = session.maximized_pane_id;
                session
                    .panes
                    .iter()
                    .filter(|pane| !pane.tool_panel && !pane.one_mode)
                    .filter(|pane| max.is_none_or(|m| m == pane.id))
                    .map(|pane| pane.id)
                    .collect()
            })
            .unwrap_or_default()
    }
}
