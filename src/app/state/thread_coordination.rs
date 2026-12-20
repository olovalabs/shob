use crate::thread_tools::{
    Action as ThreadAction, Origin as ThreadOrigin, Relation as ThreadRelation,
};

struct DeferredDelegation {
    owner: usize,
    prerequisite: String,
    prompt: String,
}

struct ThreadLaunch {
    title: String,
    prompt: Option<String>,
    model: Option<agent_auth::AgentModel>,
    cwd: PathBuf,
    origin: ThreadOrigin,
    after: Option<String>,
}

#[derive(PartialEq)]
struct ManageBinding {
    generation: String,
    conversation: String,
    session: Option<String>,
    model: Option<agent_auth::AgentModel>,
    cwd: PathBuf,
    trace: Option<u64>,
}

struct HistoryBranch {
    session: String,
    draft: Option<String>,
    attachments: Vec<attachments::AttachedFile>,
    rows: Vec<(bool, String)>,
    clipped: bool,
}

impl AppState {
    fn management_binding(&self, pane_id: usize) -> Result<(ManageBinding, bool), String> {
        let pane = self
            .pane_ref(pane_id)
            .filter(|pane| Self::thread_pane_is_chat(pane) && !pane.chat.has_inline_worker())
            .filter(|_| !self.clear_data_running && self.thread_is_open(pane_id))
            .ok_or("That chat is unavailable. Return to the parent chat if viewing a worker.")?;
        let chat = &pane.chat;
        if chat.selected_model.as_ref().is_some_and(agent_auth::AgentModel::is_acp) {
            return Err("This panel requires the bundled agent.".into());
        }
        let cwd = self.agent_working_directory(pane);
        let ready = !chat.auth_refresh_pending
            && chat.cwd.as_ref() == Some(&cwd)
            && chat.bridge_model == chat.selected_model
            && chat.bridge.as_ref().is_some_and(ModelBridge::worker_available);
        Ok((
            ManageBinding {
                generation: pane.generation.clone(),
                conversation: chat.conversation_key.clone(),
                session: chat.shob_session_id.clone(),
                model: chat.selected_model.clone(),
                cwd,
                trace: chat.bridge.as_ref().map(ModelBridge::trace_id),
            },
            ready,
        ))
    }

    fn connect_management(
        &mut self,
        pane_id: usize,
        expected: ManageBinding,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (current, ready) = self.management_binding(pane_id)?;
        if current != expected {
            return Err("This chat changed. Refresh and review the connection again.".into());
        }
        if ready {
            return Ok(());
        }
        let pane = self.pane_ref(pane_id).unwrap();
        if pane.chat.running || pane.chat.bridge.as_ref().is_some_and(ModelBridge::is_compacting) {
            return Err("Wait for the current turn to finish before reconnecting.".into());
        }
        if self.native_warmup.as_ref().is_some_and(|warm| warm.pane_id == pane_id) {
            self.native_warmup = None;
        }
        // A parked worker cannot accept panel queries before the prompt activation handshake.
        self.pane_mut(pane_id).unwrap().chat.ensure_agent(current.cwd, None)?;
        cx.notify();
        Ok(())
    }

    fn adopt_history_branch(
        &mut self,
        pane_id: usize,
        expected: ManageBinding,
        branch: HistoryBranch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.management_binding(pane_id)?.0 != expected {
            return Err("This chat changed before the branch could be opened.".into());
        }
        let source = self.pane_ref(pane_id).unwrap();
        let prefix = if branch.draft.is_some() { "Rewind" } else { "Fork" };
        let title = source.chat.conversation_title().unwrap_or(&source.title);
        let launch = ThreadLaunch {
            title: format!("{prefix}: {}", thread_tools::clip(title, 158 - prefix.len())),
            prompt: None,
            model: expected.model,
            cwd: expected.cwd,
            origin: ThreadOrigin {
                parent: source.uid.clone(),
                permission: source.chat.permission_mode,
                seed: None,
                relation: ThreadRelation::Fork,
            },
            after: None,
        };
        let (id, _) = self.launch_thread(pane_id, launch, cx)?;
        let save_history = self.settings.restore.agent_history;
        let pane = self.pane_mut(id).unwrap();
        pane.chat.shob_session_id = Some(branch.session);
        pane.attachments = branch.attachments;
        if let Some(draft) = branch.draft {
            pane.chat.agent_draft = draft.clone();
            pane.restore_draft = Some(draft);
        }
        if save_history {
            pane.chat.conversation = Some(conversations::Log::open(&pane.uid, &pane.chat.conversation_key));
        }
        let messages = branch.clipped.then(|| {
            (ChatRole::Status, "Earlier history is retained in the agent journal. Showing a recent excerpt.".into())
        }).into_iter().chain(branch.rows.into_iter().map(|(user, text)| {
            (if user { ChatRole::User } else { ChatRole::Assistant }, text)
        }));
        for (role, text) in messages {
            if let Some(log) = &mut pane.chat.conversation {
                log.append_local(role, &text);
            }
            pane.chat.messages.push(Arc::new(ChatMessage::new(role, text)));
        }
        pane.chat.context_counts();
        if self.focused_pane_id == Some(pane_id) {
            if !self.active_session().is_some_and(|session| session.kind == SessionKind::Agent) {
                window.close_dialog(cx);
            }
            self.open_thread_pane(id, window, cx);
            if self.pane_ref(id).is_some_and(|pane| pane.input_state.is_none()) {
                self.create_pane_input(id, window, cx);
            }
            self.set_chat_mode(id, true, window, cx);
        }
        self.schedule_workspace_save(cx);
        cx.notify();
        Ok(())
    }

    fn stop_chat_turn(&mut self, id: usize, cx: &mut Context<Self>) -> Result<bool, String> {
        let Some(pane) = self.pane_mut(id) else {
            return Ok(false);
        };
        pane.chat.follow_ups_paused = true;
        if !pane.chat.running {
            return Ok(false);
        }
        if pane.chat.staged_turn.take().is_some() {
            pane.chat.running = false;
            pane.chat.turn_cancelled = true;
            pane.chat.status = SessionStatus::Idle;
            self.finish_thread_coordination(id, cx);
            cx.notify();
            return Ok(true);
        }
        let Some(bridge) = pane.chat.bridge.as_mut() else {
            return Ok(false);
        };
        bridge.cancel()?;
        if pane.chat.staged_follow_up.take().is_some() {
            pane.chat.native_follow_up = None;
        }
        crate::stream_timing::turn_cancelled(bridge.trace_id());
        pane.chat.requests.clear();
        // Deltas already in the pipe still belong above the stop marker.
        pane.chat.stop_requested = true;
        cx.notify();
        Ok(true)
    }

    fn thread_pane_is_chat(pane: &TerminalPane) -> bool {
        !pane.tool_panel
            && pane.preview_owner.is_none()
            && (pane.chat.active || pane.one_mode || pane.legacy_chat)
    }

    fn thread_is_open(&self, id: usize) -> bool {
        self.pane_index
            .get(&id)
            .is_some_and(|&(project, session, _)| {
                let session = &self.projects[project].sessions[session];
                !self.pending_session_deletions.contains(&session.id)
                    && !self
                        .sidebar_threads
                        .get(&session.uid)
                        .is_some_and(|state| state.archived)
            })
    }

    fn thread_in_scope(&self, source: usize, target: usize) -> bool {
        let Some(&(project, from, _)) = self.pane_index.get(&source) else {
            return false;
        };
        let Some(&(dest, to, _)) = self.pane_index.get(&target) else {
            return false;
        };
        project == dest
            && (!self.projects[project].projectless
                || self.projects[project].session_dir(&self.projects[project].sessions[from])
                    == self.projects[project].session_dir(&self.projects[project].sessions[to]))
    }

    fn thread_source(
        &self,
        source: &thread_tools::Source,
    ) -> Result<(usize, agent_bridge::PermissionMode), String> {
        let result = match source {
            thread_tools::Source::Native(trace) => self
                .projects
                .iter()
                .flat_map(|project| &project.sessions)
                .flat_map(|session| &session.panes)
                .find(|pane| {
                    pane.chat.running
                        && !pane.chat.plan_mode
                        && !pane.chat.follow_ups_paused
                        && pane
                            .chat
                            .bridge
                            .as_ref()
                            .is_some_and(|bridge| bridge.trace_id() == *trace)
                })
                .map(|pane| (pane.id, pane.chat.permission_mode)),
            #[cfg(unix)]
            thread_tools::Source::Terminal {
                app_id,
                pane_id,
                generation,
            } => STATUS_BUS
                .as_ref()
                .filter(|bus| &bus.app_id == app_id)
                .and_then(|_| self.pane_ref(*pane_id))
                .filter(|pane| &pane.generation == generation)
                .map(|pane| (pane.id, agent_bridge::PermissionMode::Ask)),
        };
        result
            .filter(|(id, _)| !self.clear_data_running && self.thread_is_open(*id))
            .ok_or_else(|| "The calling pane is no longer authorized.".into())
    }

    fn thread_targets(&self, source: usize) -> impl Iterator<Item = &TerminalPane> {
        self.pane_index
            .get(&source)
            .into_iter()
            .flat_map(move |&(project, _, _)| {
                self.projects[project]
                    .sessions
                    .iter()
                    .rev()
                    .filter(|session| {
                        !self.pending_session_deletions.contains(&session.id)
                            && !self
                                .sidebar_threads
                                .get(&session.uid)
                                .is_some_and(|state| state.archived)
                    })
                    .flat_map(|session| &session.panes)
                    .filter(move |pane| {
                        Self::thread_pane_is_chat(pane) && self.thread_in_scope(source, pane.id)
                    })
            })
    }

    fn thread_target(
        &self,
        source: usize,
        thread: &str,
        mode: agent_bridge::PermissionMode,
    ) -> Result<usize, String> {
        self.thread_targets(source)
            .find(|pane| pane.uid == thread && pane.chat.permission_mode.value() <= mode.value())
            .map(|pane| pane.id)
            .ok_or_else(|| "Thread not found in this pane's project and permission scope.".into())
    }

    fn thread_prerequisite(
        &self,
        source: usize,
        prerequisite: &str,
        mode: agent_bridge::PermissionMode,
    ) -> Result<usize, String> {
        let id = self.thread_target(source, prerequisite, mode)?;
        let parent = &self.pane_ref(source).ok_or("Source pane closed.")?.uid;
        let pane = self.pane_ref(id).ok_or("Prerequisite closed.")?;
        let sibling = pane.chat.thread_origin.as_ref().is_some_and(|origin| {
            origin.relation == ThreadRelation::Delegated && &origin.parent == parent
        });
        let active = (pane.chat.running && pane.chat.thread_result_pending && !pane.chat.follow_ups_paused)
            || pane.chat.deferred_delegation.is_some();
        if !sibling || !active {
            return Err("The prerequisite must be an active or waiting delegate created by this pane.".into());
        }
        Ok(id)
    }

    fn thread_model(
        &self,
        source: &TerminalPane,
        selector: Option<&str>,
    ) -> Result<agent_auth::AgentModel, String> {
        let inherited = source
            .chat
            .selected_model
            .as_ref()
            .or(self.settings.default_agent_model.as_ref());
        let model = match selector {
            Some(selector) => inherited
                .into_iter()
                .chain(&self.agent_catalog.data.models)
                .find(|model| agent_model_selector(model) == selector),
            None => inherited,
        };
        model.cloned().ok_or_else(|| {
            selector.map_or_else(
                || "Select a model before starting a thread.".into(),
                |selector| format!("Model {selector:?} is not in Shob's model catalog."),
            )
        })
    }

    fn launch_thread(
        &mut self,
        source: usize,
        launch: ThreadLaunch,
        cx: &mut Context<Self>,
    ) -> Result<(usize, bool), String> {
        let &(project, session, _) = self.pane_index.get(&source).ok_or("Source pane closed.")?;
        let scratch = self.projects[project].sessions[session].scratch_dir.clone();
        let title: SharedString = launch.title.clone().into();
        let mut session = self
            .build_project_session(
                Some(project),
                paths::uid("s"),
                scratch,
                title,
                SessionKind::Agent,
                cx,
            )
            .ok_or("Could not create an agent pane.")?;
        let id = session.id;
        let pane = &mut session.panes[0];
        pane.one_mode = true;
        pane.chat.active = true;
        pane.chat.set_agent_title(launch.title);
        pane.chat.selected_model = launch.model;
        pane.chat.model_explicit = true;
        pane.chat.permission_mode = launch.origin.permission(self.settings.permission_mode);
        pane.chat.thread_origin = Some(launch.origin);
        pane.chat.workspace_override = Some(launch.cwd.clone());
        let mut prompt = launch.prompt;
        if let Some(prerequisite) = launch.after {
            let prompt = prompt.take().ok_or("A waiting delegate requires a prompt.")?;
            pane.chat.messages.push(Arc::new(ChatMessage::new(
                ChatRole::Status,
                format!("Waiting for prerequisite @thread:{prerequisite}."),
            )));
            pane.chat.deferred_delegation = Some(DeferredDelegation { owner: source, prerequisite, prompt });
        }
        self.append_project_session(Some(project), session);
        self.projects[project].expanded = true;
        self.rebuild_session_index();
        let started = prompt.is_some_and(|prompt| {
            let started = self.start_agent_turn(id, prompt.clone(), launch.cwd, cx);
            if !started && let Some(pane) = self.pane_mut(id) {
                pane.chat.thread_result_pending = false;
                pane.chat.status = SessionStatus::Error;
                pane.chat.agent_draft = prompt.clone();
                pane.restore_draft = Some(prompt);
            }
            started
        });
        self.schedule_workspace_save(cx);
        cx.notify();
        Ok((id, started))
    }

    fn thread_description(pane: &TerminalPane) -> serde_json::Value {
        use serde_json::json;
        let state = if pane
            .chat
            .requests
            .iter()
            .any(agent_interaction::Request::alive)
        {
            "blocked"
        } else if pane.chat.running {
            "working"
        } else if pane.chat.deferred_delegation.is_some() {
            "waiting"
        } else if pane.chat.status == SessionStatus::Error || pane.chat.startup_error.is_some() {
            "error"
        } else if pane.chat.turn_cancelled {
            "cancelled"
        } else if pane.chat.follow_ups_paused && !pane.chat.follow_ups.is_empty() {
            "paused"
        } else {
            "idle"
        };
        json!({"thread": pane.uid, "title": pane.chat.conversation_title().unwrap_or(&pane.title),
            "model": pane.chat.selected_model.as_ref().map(agent_model_selector), "state": state,
            "parent": pane.chat.thread_origin.as_ref().map(|origin| &origin.parent),
            "relation": pane.chat.thread_origin.as_ref().map(|origin| origin.relation),
            "working_directory": pane.chat.workspace_override.as_deref().map(Path::to_string_lossy),
            "after": pane.chat.deferred_delegation.as_ref().map(|waiting| &waiting.prerequisite)})
    }

    fn thread_latest_answer(pane: &TerminalPane) -> Option<&str> {
        pane.chat
            .messages
            .iter()
            .rev()
            .take_while(|message| !matches!(message.role, ChatRole::User | ChatRole::Tool))
            .find(|message| {
                matches!(message.role, ChatRole::Assistant | ChatRole::Plan)
                    && !message.streaming
                    && !message.text.trim().is_empty()
            })
            .map(|message| thread_tools::clip(&message.text, thread_tools::MAX_TEXT))
    }

    fn thread_result(pane: &TerminalPane) -> serde_json::Value {
        let mut result = Self::thread_description(pane);
        if !pane.chat.running {
            let key = if pane.chat.turn_cancelled || pane.chat.status == SessionStatus::Error { "partial" } else { "result" };
            result[key] = serde_json::json!(Self::thread_latest_answer(pane));
            if let Some(shell) = pane.chat.messages.iter().rev().take(128)
                .take_while(|m| m.role != ChatRole::User)
                .find_map(|m| m.tool.as_ref()?.shell)
            {
                result["last_shell"] = serde_json::json!(shell);
            }
            if let Some(error) = pane
                .chat
                .startup_error
                .as_ref()
                .or(pane.chat.recovery.as_ref())
            {
                result["error"] =
                    serde_json::json!(thread_tools::clip(error, thread_tools::MAX_TEXT));
            }
        }
        result
    }

    fn thread_read_page(pane: &TerminalPane, before: Option<usize>) -> serde_json::Value {
        let mut result = Self::thread_description(pane);
        let (messages, before) = thread_transcript_page(&pane.chat.messages, before);
        result["messages"] = serde_json::Value::Array(messages);
        result["before"] = serde_json::json!(before);
        result
    }

    fn record_thread_steer(pane: &mut TerminalPane, prompt: &str, cx: &mut Context<Self>) {
        let text = format!("Sent to the current run: {prompt}");
        if let Some(log) = &mut pane.chat.conversation {
            log.append_local(ChatRole::Status, &text);
        }
        pane.chat
            .visible_messages_mut()
            .push(Arc::new(ChatMessage::new(ChatRole::Status, text)));
        pane.chat.mark_active_dirty();
        pane.chat.notify_content(cx);
    }

    fn thread_send(
        &mut self,
        id: usize,
        prompt: String,
        steer: bool,
        cx: &mut Context<Self>,
    ) -> Result<&'static str, String> {
        let pane = self.pane_ref(id).ok_or("Target thread closed.")?;
        if pane.chat.deferred_delegation.is_some() {
            return Err("The target is waiting for a prerequisite. Stop it to make the prompt available for manual editing.".into());
        }
        if pane.chat.plan_mode {
            return Err(
                "The target is in Plan Mode. Leave it from the thread's composer first.".into(),
            );
        }
        if agent_bridge::has_browser_mention(&prompt) {
            return Err(
                "Browser access must be requested by the user in the target thread.".into(),
            );
        }
        if steer && pane.chat.running && pane.chat.native_follow_up.is_none() {
            if !pane.chat.requests.is_empty() {
                return Err(
                    "Answer the target thread's pending request before steering it.".into(),
                );
            }
            let pane = self.pane_mut(id).unwrap();
            pane.chat
                .bridge
                .as_ref()
                .ok_or("The target runtime is unavailable.")?
                .steer(&prompt, None)?;
            Self::record_thread_steer(pane, &prompt, cx);
            self.clear_sidebar_thread_snooze_for_pane(id);
            self.schedule_workspace_save(cx);
            cx.notify();
            return Ok("steered");
        }
        if pane.chat.running || pane.chat.native_follow_up.is_some() || !pane.chat.follow_ups.is_empty() {
            let pane = self.pane_mut(id).unwrap();
            if pane.chat.follow_ups.len() + usize::from(pane.chat.native_follow_up.is_some()) >= 16 {
                return Err("The target's follow-up queue is full.".into());
            }
            pane.chat.follow_ups.push_back(prompt);
            pane.chat.follow_ups_collapsed = false;
            self.schedule_workspace_save(cx);
            cx.notify();
            return Ok("queued");
        }
        let cwd = self.agent_working_directory(pane);
        if self.start_agent_turn(id, prompt, cwd, cx) {
            self.schedule_workspace_save(cx);
            Ok("started")
        } else {
            let chat = &self.pane_ref(id).unwrap().chat;
            Err(chat
                .startup_error
                .as_ref()
                .or(chat.recovery.as_ref())
                .cloned()
                .unwrap_or_else(|| "The target thread could not start.".into()))
        }
    }

    fn apply_thread_call(&mut self, call: thread_tools::Call, cx: &mut Context<Self>) {
        use serde_json::json;
        let thread_tools::Call {
            source,
            action,
            reply,
        } = call;
        if reply.is_closed() {
            return;
        }
        let (id, permission) = match self.thread_source(&source) {
            Ok(source) => source,
            Err(error) => {
                let _ = reply.try_send(Err(error));
                return;
            }
        };
        let response = (|| match action {
            ThreadAction::List => Ok(json!({"threads": self.thread_targets(id)
                .filter(|pane| pane.chat.permission_mode.value() <= permission.value())
                .take(64).map(Self::thread_description).collect::<Vec<_>>()})),
            ThreadAction::Read { thread, before } => {
                let target = self.thread_target(id, &thread, permission)?;
                Ok(Self::thread_read_page(
                    self.pane_ref(target).unwrap(),
                    before,
                ))
            }
            ThreadAction::Send {
                thread,
                message,
                steer,
            } => {
                let target = self.thread_target(id, &thread, permission)?;
                if id == target {
                    return Err("Use the current thread's conversation, not send-to-self.".into());
                }
                let sender = &self.pane_ref(id).unwrap().uid;
                let prompt = format!("Message from @thread:{sender}:\n\n{message}");
                let state = self.thread_send(target, prompt, steer, cx)?;
                Ok(json!({"thread": thread, "delivery": state}))
            }
            ThreadAction::Stop { thread } => {
                let target = self.thread_target(id, &thread, permission)?;
                if id == target {
                    return Err("Stop the calling thread from its composer.".into());
                }
                let stopped = self.stop_thread_with_children(target, permission, cx)?;
                Ok(json!({"thread": thread, "stopped": stopped}))
            }
            ThreadAction::Wait { thread } => {
                let target = self.thread_target(id, &thread, permission)?;
                if id == target {
                    return Err("A thread cannot wait for itself.".into());
                }
                let pane = self.pane_mut(target).unwrap();
                if (!pane.chat.running && pane.chat.deferred_delegation.is_none())
                    || pane
                        .chat
                        .requests
                        .iter()
                        .any(agent_interaction::Request::alive)
                {
                    return Ok(Self::thread_result(pane));
                }
                let parent = pane
                    .chat
                    .thread_origin
                    .as_ref()
                    .filter(|origin| origin.relation == ThreadRelation::Delegated)
                    .map(|origin| origin.parent.clone());
                let parent_wait = self
                    .pane_ref(id)
                    .is_some_and(|pane| Some(&pane.uid) == parent.as_ref());
                let waiters = &mut self.pane_mut(target).unwrap().chat.thread_waiters;
                waiters.retain(|(sender, _)| !sender.is_closed());
                if waiters.len() >= 8 {
                    return Err("Too many callers are waiting for this thread.".into());
                }
                waiters.push((reply.clone(), parent_wait));
                let reply = reply.clone();
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(thread_tools::WAIT_LIMIT)
                        .await;
                    if reply.is_closed() {
                        return;
                    }
                    let result = this
                        .update(cx, |this, _| {
                            this.thread_source(&source)
                                .and_then(|(id, mode)| this.thread_target(id, &thread, mode))
                                .map(|target| Self::thread_result(this.pane_ref(target).unwrap()))
                        })
                        .unwrap_or_else(|_| Err("Shob's workspace closed.".into()));
                    let _ = reply.try_send(result);
                })
                .detach();
                Ok(serde_json::Value::Null)
            }
            ThreadAction::Create {
                title,
                prompt,
                model,
                worktree,
                delegate,
                context,
                after,
            } => {
                let pane = self.pane_ref(id).unwrap();
                if pane
                    .chat
                    .thread_origin
                    .as_ref()
                    .is_some_and(|origin| origin.relation == ThreadRelation::Delegated)
                {
                    return Err("A delegated thread cannot launch more threads.".into());
                }
                if let Some(prerequisite) = after.as_deref() {
                    self.thread_prerequisite(id, prerequisite, permission)?;
                }
                let model = self.thread_model(pane, model.as_deref())?;
                if model.is_acp() && !self.settings.acp_agents_enabled {
                    return Err("Enable ACP agents in Settings before launching this model.".into());
                }
                if agent_bridge::has_browser_mention(&prompt) {
                    return Err(
                        "Browser access must be requested by the user in the target thread.".into(),
                    );
                }
                if self
                    .thread_targets(id)
                    .filter(|target| {
                        (target.chat.running || target.chat.deferred_delegation.is_some())
                            && target
                                .chat
                                .thread_origin
                                .as_ref()
                                .is_some_and(|origin| origin.parent == pane.uid)
                    })
                    .take(8)
                    .count()
                    == 8
                {
                    return Err("This pane already has eight running or waiting threads it started.".into());
                }
                let mut launch = ThreadLaunch {
                    title: title.trim().into(),
                    prompt: Some(prompt),
                    model: Some(model),
                    cwd: self.agent_working_directory(pane),
                    after,
                    origin: ThreadOrigin {
                        parent: pane.uid.clone(),
                        permission,
                        relation: if delegate {
                            ThreadRelation::Delegated
                        } else {
                            ThreadRelation::Started
                        },
                        seed: context,
                    },
                };
                if worktree {
                    if !self.git_worktree_creating.insert(id) {
                        return Err("This pane already has a worktree request.".into());
                    }
                    let reply = reply.clone();
                    cx.spawn(async move |this, cx| {
                        let cwd = launch.cwd.clone();
                        let result = cx
                            .background_executor()
                            .spawn(async move {
                                git_workspace::create_worktree(&cwd, &paths::worktrees_dir(), None)
                            })
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            this.git_worktree_creating.remove(&id);
                            let result = result.and_then(|worktree| {
                                let (_, current) =
                                    this.thread_source(&source).map_err(|error| {
                                        format!(
                                            "{error} Worktree left at {}.",
                                            worktree.path.display()
                                        )
                                    })?;
                                if reply.is_closed() {
                                    return Err("The thread request expired.".into());
                                }
                                launch.origin.permission = launch.origin.permission(current);
                                launch.cwd = worktree.path;
                                this.launch_thread_reply(id, launch, cx)
                            });
                            let _ = reply.try_send(result);
                        });
                    })
                    .detach();
                    return Ok(serde_json::Value::Null);
                }
                self.launch_thread_reply(id, launch, cx)
            }
        })();
        if !matches!(response, Ok(serde_json::Value::Null)) {
            let _ = reply.try_send(response);
        }
    }

    fn launch_thread_reply(
        &mut self,
        source: usize,
        launch: ThreadLaunch,
        cx: &mut Context<Self>,
    ) -> thread_tools::Reply {
        let delegate = launch.origin.relation == ThreadRelation::Delegated;
        let (id, started) = self.launch_thread(source, launch, cx)?;
        let pane = self.pane_mut(id).unwrap();
        pane.chat.thread_result_pending = delegate && started;
        let mut result = Self::thread_result(pane);
        result["started"] = serde_json::json!(started);
        Ok(result)
    }

    fn poll_thread_calls(&mut self, cx: &mut Context<Self>) {
        for _ in 0..8 {
            let Some(call) = thread_tools::try_recv() else {
                return;
            };
            self.apply_thread_call(call, cx);
        }
        agent_bridge::signal_wake();
    }

    fn wake_thread_waiters(&mut self, id: usize) -> bool {
        let Some(pane) = self.pane_mut(id) else {
            return false;
        };
        if pane.chat.thread_waiters.is_empty() {
            return false;
        }
        let result = Self::thread_result(pane);
        let mut delivered_to_parent = false;
        for (reply, parent) in pane.chat.thread_waiters.drain(..) {
            delivered_to_parent |= reply.try_send(Ok(result.clone())).is_ok() && parent;
        }
        delivered_to_parent
    }

    fn settle_thread_dependents(&mut self, id: usize, succeeded: bool, cx: &mut Context<Self>) {
        let mut finished = vec![(id, succeeded)];
        while let Some((id, succeeded)) = finished.pop() {
            let Some(prerequisite) = self.pane_ref(id) else { continue; };
            let next: Vec<_> = self.thread_targets(id)
                .filter(|pane| pane.chat.deferred_delegation.as_ref()
                    .is_some_and(|waiting| waiting.prerequisite == prerequisite.uid))
                .take(8).map(|pane| pane.id).collect();
            for dependent in next {
                let owner = self.pane_ref(dependent).and_then(|pane| {
                    let waiting = pane.chat.deferred_delegation.as_ref()?;
                    let origin = pane.chat.thread_origin.as_ref()?;
                    let parent = self.pane_ref(waiting.owner)?;
                    (parent.uid == origin.parent && !parent.chat.follow_ups_paused && !parent.chat.plan_mode
                        && self.thread_is_open(parent.id) && self.thread_in_scope(dependent, parent.id))
                        .then(|| {
                            let cap = origin.permission(parent.chat.permission_mode);
                            if pane.chat.permission_mode.value() <= cap.value() {
                                pane.chat.permission_mode
                            } else {
                                cap
                            }
                        })
                });
                let pane = self.pane_mut(dependent).unwrap();
                let waiting = pane.chat.deferred_delegation.take().unwrap();
                let can_start = succeeded && !pane.chat.plan_mode;
                if can_start && let Some(permission) = owner {
                    pane.chat.permission_mode = permission;
                    let cwd = self.agent_working_directory(self.pane_ref(dependent).unwrap());
                    if self.start_agent_turn(dependent, waiting.prompt.clone(), cwd, cx) {
                        self.pane_mut(dependent).unwrap().chat.thread_result_pending = true;
                        self.schedule_workspace_save(cx);
                        continue;
                    }
                }
                self.park_deferred_thread(dependent, waiting, "Prerequisite did not complete successfully, or the delegate could not start.", cx);
                finished.push((dependent, false));
            }
        }
    }

    fn park_deferred_thread(
        &mut self,
        id: usize,
        pending: DeferredDelegation,
        reason: &str,
        cx: &mut Context<Self>,
    ) {
        let pane = self.pane_mut(id).unwrap();
        pane.chat.follow_ups.push_front(pending.prompt);
        pane.chat.follow_ups_paused = true;
        pane.chat.follow_ups_collapsed = false;
        pane.chat.visible_messages_mut().push(Arc::new(ChatMessage::new(
            ChatRole::Status,
            format!("{reason} The original prompt is in the paused queue."),
        )));
        pane.chat.notify_content(cx);
        self.wake_thread_waiters(id);
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn finish_thread_coordination(&mut self, id: usize, cx: &mut Context<Self>) {
        let delivered = self.wake_thread_waiters(id);
        let Some(pane) = self.pane_mut(id) else {
            return;
        };
        if !std::mem::take(&mut pane.chat.thread_result_pending) {
            return;
        }
        let succeeded = !pane.chat.running && pane.chat.status == SessionStatus::Done
            && !pane.chat.plan_mode && !pane.chat.follow_ups_paused && Self::thread_latest_answer(pane).is_some();
        self.settle_thread_dependents(id, succeeded, cx);
        let Some(pane) = self.pane_ref(id) else { return; };
        let Some(origin) = &pane.chat.thread_origin else {
            return;
        };
        let child_title = pane.chat.conversation_title().unwrap_or(&pane.title);
        let cancelled = pane.chat.turn_cancelled;
        let status = if cancelled {
            "was cancelled"
        } else if pane.chat.status == SessionStatus::Error {
            "failed"
        } else if !succeeded {
            "stopped without a confirmed answer"
        } else {
            "finished"
        };
        let note = format!(
            "Delegated thread {child_title} {status}: @thread:{}",
            pane.uid
        );
        let parent_uid = origin.parent.clone();
        let Some(parent_id) = self
            .thread_targets(id)
            .find(|parent| parent.uid == parent_uid)
            .map(|parent| parent.id)
        else {
            return;
        };
        let parent = self.pane_mut(parent_id).unwrap();
        if let Some(log) = &mut parent.chat.conversation {
            log.append_local(ChatRole::Status, &note);
        }
        parent
            .chat
            .visible_messages_mut()
            .push(Arc::new(ChatMessage::new(ChatRole::Status, note.clone())));
        parent.chat.notify_content(cx);
        if !cancelled && !delivered && !parent.chat.follow_ups_paused {
            let _ = self.thread_send(
                parent_id,
                format!("{note}\nRead the child result and continue the original task if needed."),
                false,
                cx,
            );
        }
        cx.notify();
    }

    fn stop_session_delegation(&mut self, project: usize, session: usize, cx: &mut Context<Self>) {
        let panes = self.projects[project].sessions[session]
            .panes
            .iter()
            .filter(|pane| {
                Self::is_delegated_thread(pane)
                    || self.thread_targets(pane.id).any(|child| {
                        child.chat.thread_result_pending
                            && child
                                .chat
                                .thread_origin
                                .as_ref()
                                .is_some_and(|origin| origin.parent == pane.uid)
                    })
            })
            .map(|pane| pane.id)
            .collect::<Vec<_>>();
        for id in panes {
            let _ = self.stop_thread_with_children(id, agent_bridge::PermissionMode::Full, cx);
        }
    }

    fn is_delegated_thread(pane: &TerminalPane) -> bool {
        pane.chat
            .thread_origin
            .as_ref()
            .is_some_and(|origin| origin.relation == ThreadRelation::Delegated)
    }

    fn stop_thread_with_children(
        &mut self,
        id: usize,
        mode: agent_bridge::PermissionMode,
        cx: &mut Context<Self>,
    ) -> Result<bool, String> {
        let pane = self.pane_ref(id).ok_or("Target thread closed.")?;
        let children = self
            .thread_targets(id)
            .filter(|target| {
                target.chat.permission_mode.value() <= mode.value()
                    && target.chat.thread_origin.as_ref().is_some_and(|origin| {
                        origin.relation == ThreadRelation::Delegated && origin.parent == pane.uid
                    })
            })
            .map(|pane| pane.id)
            .collect::<Vec<_>>();
        let mut stopped = false;
        let mut failure = None;
        for target in std::iter::once(id).chain(children) {
            if let Some(pane) = self.pane_mut(target) {
                pane.chat.thread_result_pending = false;
                if let Some(waiting) = pane.chat.deferred_delegation.take() {
                    self.park_deferred_thread(target, waiting, "Delegation stopped.", cx);
                    stopped = true;
                }
            }
            self.settle_thread_dependents(target, false, cx);
            match self.stop_chat_turn(target, cx) {
                Ok(value) => stopped |= value,
                Err(error) => {
                    failure.get_or_insert(error);
                }
            }
        }
        failure.map_or(Ok(stopped), Err)
    }

    fn delegated_request<'a>(
        &'a self,
        pane: &TerminalPane,
    ) -> Option<(&'a TerminalPane, &'a agent_interaction::Request)> {
        self.thread_targets(pane.id)
            .filter(|child| {
                child.chat.thread_origin.as_ref().is_some_and(|origin| {
                    origin.relation == ThreadRelation::Delegated && origin.parent == pane.uid
                })
            })
            .find_map(|child| {
                child
                    .chat
                    .requests
                    .front()
                    .filter(|request| request.alive())
                    .map(|request| (child, request))
            })
    }

    fn create_related_thread(
        &mut self,
        pane_id: usize,
        relation: ThreadRelation,
        cx: &mut Context<Self>,
    ) -> Result<usize, String> {
        self.create_related_thread_at(pane_id, relation, None, cx)
    }

    fn create_related_thread_at(
        &mut self,
        pane_id: usize,
        relation: ThreadRelation,
        before: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Result<usize, String> {
        let source = self
            .pane_ref(pane_id)
            .filter(|pane| Self::thread_pane_is_chat(pane))
            .filter(|_| self.thread_is_open(pane_id))
            .ok_or("That chat is unavailable.")?;
        let title = source.chat.conversation_title().unwrap_or(&source.title);
        let prefix = match relation {
            ThreadRelation::Started | ThreadRelation::Delegated => "New thread",
            ThreadRelation::Fork => "Fork",
            ThreadRelation::SideChat => "Side chat",
        };
        let at;
        let prefix = if let Some(end) = before {
            at = format!("{prefix} at #{end}");
            at.as_str()
        } else {
            prefix
        };
        let seed = if matches!(relation, ThreadRelation::Fork | ThreadRelation::SideChat) {
            let (history, _) = thread_transcript_page(&source.chat.messages, before);
            (!history.is_empty()).then(|| serde_json::Value::Array(history).to_string())
        } else {
            None
        };
        let launch = ThreadLaunch {
            title: format!(
                "{prefix}: {}",
                thread_tools::clip(title, 160 - prefix.len() - 2)
            ),
            prompt: None,
            model: source.chat.selected_model.clone(),
            cwd: self.agent_working_directory(source),
            after: None,
            origin: ThreadOrigin {
                parent: source.uid.clone(),
                permission: source.chat.permission_mode,
                seed,
                relation,
            },
        };
        self.launch_thread(pane_id, launch, cx).map(|(id, _)| id)
    }

    fn thread_lineage(&self, pane_id: usize) -> Vec<(usize, SharedString)> {
        let Some(pane) = self.pane_ref(pane_id) else {
            return Vec::new();
        };
        let mut targets = Vec::new();
        for target in self
            .thread_targets(pane_id)
            .filter(|target| target.id != pane_id)
        {
            let label = if pane
                .chat
                .thread_origin
                .as_ref()
                .is_some_and(|origin| origin.parent == target.uid)
            {
                "Source"
            } else if let Some(origin) = target
                .chat
                .thread_origin
                .as_ref()
                .filter(|origin| origin.parent == pane.uid)
            {
                match origin.relation {
                    ThreadRelation::Started => "Started",
                    ThreadRelation::Delegated if !target.chat.requests.is_empty() => "Needs input",
                    ThreadRelation::Delegated => "Delegated",
                    ThreadRelation::Fork => "Fork",
                    ThreadRelation::SideChat => "Side chat",
                }
            } else {
                continue;
            };
            targets.push((
                target.id,
                format!(
                    "{label}: {}",
                    target.chat.conversation_title().unwrap_or(&target.title)
                )
                .into(),
            ));
            if targets.len() == 16 {
                break;
            }
        }
        targets
    }

    fn open_thread_pane(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&(project, session, _)) =
            self.pane_index.get(&id).filter(|_| self.thread_is_open(id))
        else {
            return;
        };
        self.select_session(project, session, window, cx);
        if self.focused_pane_id != Some(id) {
            self.focus_workspace_pane(id, window, cx);
        }
    }

    fn handoff_to_thread(
        &mut self,
        source: usize,
        target: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if source == target
            || !self.thread_in_scope(source, target)
            || !self.thread_is_open(target)
            || !self.pane_ref(target).is_some_and(Self::thread_pane_is_chat)
        {
            return Err("Choose another open chat in this project.".into());
        }
        let pane = self.pane_ref(source).ok_or("Source thread closed.")?;
        let answer = Self::thread_latest_answer(pane)
            .ok_or("This turn does not have a finished reply to share.")?;
        let mut draft = format!("Result from @thread:{}:\n\n{answer}", pane.uid);
        self.open_thread_pane(target, window, cx);
        if self
            .pane_ref(target)
            .is_some_and(|pane| pane.input_state.is_none())
        {
            self.create_pane_input(target, window, cx);
        }
        self.set_chat_mode(target, true, window, cx);
        let input = self
            .pane_ref(target)
            .and_then(|pane| pane.input_state.clone())
            .ok_or("Target composer is unavailable.")?;
        let current = input.read(cx).value();
        if !current.trim().is_empty() {
            draft = format!("{current}\n\n{draft}");
        }
        set_input_text(&input, draft, window, cx);
        input.update(cx, |input, cx| input.focus(window, cx));
        self.schedule_workspace_save(cx);
        Ok(())
    }
}

fn thread_transcript_role(message: &ChatMessage) -> Option<&'static str> {
    if message.text.is_empty() {
        return None;
    }
    match message.role {
        ChatRole::User => Some("user"),
        ChatRole::Assistant | ChatRole::Plan if !message.streaming => Some("assistant"),
        _ => None,
    }
}

fn thread_transcript_page(
    messages: &[Arc<ChatMessage>],
    before: Option<usize>,
) -> (Vec<serde_json::Value>, Option<usize>) {
    use serde_json::json;
    let mut result = Vec::new();
    let mut remaining = thread_tools::MAX_TEXT;
    let end = before.unwrap_or(messages.len()).min(messages.len());
    let floor = end.saturating_sub(256);
    let mut next = floor;
    for (offset, message) in messages[floor..end].iter().enumerate().rev() {
        let Some(role) = thread_transcript_role(message) else {
            continue;
        };
        let pos = floor + offset;
        if remaining == 0 || result.len() == 24 {
            next = pos + 1;
            break;
        }
        let text = thread_tools::clip(&message.text, remaining.min(4096));
        if text.is_empty() {
            next = pos + 1;
            break;
        }
        remaining -= text.len();
        result.push(json!({"position": pos, "role": role, "text": text, "truncated": text.len() != message.text.len()}));
    }
    result.reverse();
    (result, (next > 0).then_some(next))
}

#[cfg(test)]
mod thread_coordination_tests {
    use super::*;
    use crate::resize_tests::{DrawFrame, TestAppContext, open_app};
    use gpui::{Modifiers, VisualContext as _};

    #[test]
    fn thread_transcript_pages_skip_reasoning_and_keep_a_utf8_cursor() {
        let mut messages = vec![Arc::new(ChatMessage::new(
            ChatRole::User,
            "original task".into(),
        ))];
        messages.extend(
            (0..4).map(|_| Arc::new(ChatMessage::new(ChatRole::Assistant, "🙂".repeat(2_000)))),
        );
        messages.push(Arc::new(ChatMessage::new(
            ChatRole::Thinking,
            "private reasoning".into(),
        )));
        let (recent, cursor) = thread_transcript_page(&messages, None);
        assert_eq!(
            recent
                .iter()
                .map(|row| row["position"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            [2, 3, 4]
        );
        assert_eq!(recent[0]["text"].as_str().unwrap().len(), 4096);
        assert_eq!(recent[0]["truncated"], true);
        let (older, cursor) = thread_transcript_page(&messages, cursor);
        assert_eq!(older[0]["text"], "original task");
        assert_eq!(older[1]["position"], 1);
        assert_eq!(cursor, None);
    }

    #[test]
    fn historical_fork_keeps_the_link_and_only_the_selected_context() {
        let mut app = TestAppContext::new();
        let (mut cx, state) = open_app(&mut app);
        cx.update_window_entity(&state, |app, _, cx| {
            app.settings.restore.agent_history = true;
            let source = app.pane_mut(1).unwrap();
            source.one_mode = true;
            source.chat.active = true;
            let uid = source.uid.clone();
            source.chat.messages = vec![
                Arc::new(ChatMessage::new(ChatRole::User, "earlier".into())),
                Arc::new(ChatMessage::new(ChatRole::Assistant, "selected".into())),
                Arc::new(ChatMessage::new(ChatRole::User, "later".into())),
            ];
            let fork = app.create_related_thread_at(1, ThreadRelation::Fork, Some(2), cx).unwrap();
            let child = app.pane_ref(fork).unwrap();
            assert!(!child.chat.running);
            let saved = app.saved_workspace(cx);
            let origin = saved.projects.iter().flat_map(|p| &p.sessions).flat_map(|s| &s.panes)
                .find(|p| p.uid == child.uid).unwrap().chat.thread_origin.as_ref().unwrap();
            assert_eq!(origin.parent, uid);
            assert_eq!(origin.relation, ThreadRelation::Fork);
            let history: Vec<serde_json::Value> =
                serde_json::from_str(origin.seed.as_ref().unwrap()).unwrap();
            assert_eq!(history.len(), 2);
            assert_eq!(history[0]["text"], "earlier");
            assert_eq!(history[1]["text"], "selected");
        });
    }

    #[test]
    fn native_rewind_saves_the_child_journal_and_unsent_draft_without_a_text_seed() {
        let mut app = TestAppContext::new();
        let (mut cx, state) = open_app(&mut app);
        cx.update_window_entity(&state, |app, window, cx| {
            let source = app.pane_mut(1).unwrap();
            source.one_mode = true;
            source.chat.active = true;
            source.chat.shob_session_id = Some("original-journal".into());
            source.chat.messages = vec![Arc::new(ChatMessage::new(
                ChatRole::User,
                "Interrupted request".into(),
            ))];
            let parent = source.uid.clone();
            let (binding, _) = app.management_binding(1).unwrap();
            app.adopt_history_branch(
                1,
                binding,
                HistoryBranch {
                    session: "child-journal".into(),
                    draft: Some("Interrupted request".into()),
                    attachments: Vec::new(),
                    rows: Vec::new(),
                    clipped: false,
                },
                window,
                cx,
            ).unwrap();
            let saved = app.saved_workspace(cx);
            let panes = saved.projects.iter().flat_map(|project| {
                project.sessions.iter().flat_map(|session| &session.panes)
            });
            let child = panes
                .into_iter()
                .find(|pane| pane.chat.shob_session_id.as_deref() == Some("child-journal"))
                .unwrap();
            assert_eq!(child.agent_draft, "Interrupted request");
            let origin = child.chat.thread_origin.as_ref().unwrap();
            assert_eq!((origin.relation, &origin.parent, &origin.seed), (ThreadRelation::Fork, &parent, &None));
            let source = app.pane_ref(1).unwrap();
            assert_eq!(source.chat.shob_session_id.as_deref(), Some("original-journal"));
            assert_eq!(source.chat.messages[0].text, "Interrupted request");
        });
    }

    #[test]
    fn delegated_thread_scope_queue_approval_and_result() {
        use agent_bridge::PermissionMode;
        use agent_interaction::Response;
        let mut app = TestAppContext::new();
        let (mut cx, state) = open_app(&mut app);
        let (request, answer) =
            agent_interaction::request("Review requested change".into(), None, Vec::new(), true);
        let (child, uid, result) = cx.update_window_entity(&state, |app, window, cx| {
            app.projects[0].sessions[0].kind = SessionKind::Agent;
            let source = app.pane_mut(1).unwrap();
            source.one_mode = true;
            source.chat.active = true;
            source.chat.permission_mode = PermissionMode::Full;
            let parent = source.uid.clone();
            let cwd = app.agent_working_directory(app.pane_ref(1).unwrap());
            let launch = ThreadLaunch {
                title: "Reviewer".into(),
                prompt: None,
                model: None,
                cwd,
                after: None,
                origin: ThreadOrigin {
                    parent,
                    relation: ThreadRelation::Delegated,
                    permission: PermissionMode::Auto,
                    seed: None,
                },
            };
            let (child, _) = app.launch_thread(1, launch, cx).unwrap();
            let p = app.pane_mut(child).unwrap();
            p.chat.running = true;
            p.chat.thread_result_pending = true;
            p.chat.messages.push(Arc::new(ChatMessage::new(
                ChatRole::User,
                "Review the change".into(),
            )));
            p.chat.requests.push_back(request);
            let uid = p.uid.clone();
            app.set_permission_mode(PermissionMode::Full, cx);
            assert!(app.thread_target(1, &uid, PermissionMode::Ask).is_err());
            assert_eq!(
                app.thread_target(1, &uid, PermissionMode::Auto).unwrap(),
                child
            );
            assert_eq!(
                app.thread_send(child, "Check the error path".into(), false, cx)
                    .unwrap(),
                "queued"
            );
            assert_eq!(
                app.pane_ref(child)
                    .unwrap()
                    .chat
                    .follow_ups
                    .front()
                    .unwrap(),
                "Check the error path"
            );
            assert_eq!(app.focused_pane_id, Some(1));
            app.open_thread_pane(1, window, cx);
            let (reply, result) = smol::channel::bounded(1);
            app.pane_mut(child)
                .unwrap()
                .chat
                .thread_waiters
                .push((reply, true));
            (child, uid, result)
        });
        cx.draw_frame().unwrap();
        let approve = cx
            .debug_bounds("agent-request-allow")
            .expect("the parent shows its delegate's approval");
        cx.simulate_click(approve.center(), Modifiers::none());
        assert!(matches!(answer.try_recv(), Ok(Response::AllowOnce)));
        cx.update_window_entity(&state, |app, _, cx| {
            let pane = app.pane_mut(child).unwrap();
            pane.chat.messages.push(Arc::new(ChatMessage::new(
                ChatRole::Assistant,
                "One missing error check".into(),
            )));
            pane.chat.running = false;
            app.finish_thread_coordination(child, cx);
            let reply = result.try_recv().unwrap().unwrap();
            assert_eq!(reply["thread"], uid);
            assert_eq!(reply["result"], "One missing error check");
            let parent = app.pane_ref(1).unwrap();
            assert!(
                parent
                    .chat
                    .messages
                    .last()
                    .unwrap()
                    .text
                    .contains(&format!("@thread:{uid}"))
            );
            assert!(
                parent.chat.follow_ups.is_empty(),
                "the waiting parent already received the result"
            );
        });
    }

    #[test]
    fn dependent_delegates_wait_and_only_attempt_launch_after_a_successful_answer() {
        use agent_bridge::PermissionMode;
        let mut app = TestAppContext::new();
        let (mut cx, state) = open_app(&mut app);
        cx.update_window_entity(&state, |app, window, cx| {
            app.settings.acp_agents_enabled = false;
            app.projects[0].sessions[0].kind = SessionKind::Agent;
            let source = app.pane_mut(1).unwrap();
            source.one_mode = true;
            source.chat.active = true;
            source.chat.permission_mode = PermissionMode::Ask;
            let source_uid = source.uid.clone();
            let cwd = app.agent_working_directory(app.pane_ref(1).unwrap());
            let launch = |title: &str, after: Option<String>| ThreadLaunch {
                title: title.into(),
                prompt: after.as_ref().map(|_| format!("Run {title}")),
                model: Some(agent_auth::AgentModel {
                    provider: "disabled-acp-fixture".into(), id: String::new(), backend: agent_auth::ModelBackend::Acp,
                }),
                cwd: cwd.clone(), after,
                origin: ThreadOrigin { parent: source_uid.clone(), relation: ThreadRelation::Delegated, permission: PermissionMode::Ask, seed: None },
            };
            for outcome in ["failed", "completed", "stopped", "closed"] {
                let completed = outcome == "completed";
                let (first, _) = app.launch_thread(1, launch("first", None), cx).unwrap();
                let first_uid = {
                    let pane = app.pane_mut(first).unwrap();
                    pane.chat.running = true;
                    pane.chat.thread_result_pending = true;
                    pane.uid.clone()
                };
                assert_eq!(app.thread_prerequisite(1, &first_uid, PermissionMode::Ask).unwrap(), first);
                let (second, started) = app.launch_thread(1, launch("second", Some(first_uid)), cx).unwrap();
                assert!(!started);
                let waiting = app.pane_ref(second).unwrap();
                assert_eq!(AppState::thread_description(waiting)["state"], "waiting");
                assert!(waiting.has_live_work());
                let second_uid = waiting.uid.clone();
                assert_eq!(app.thread_prerequisite(1, &second_uid, PermissionMode::Ask).unwrap(), second);
                let (third, _) = app.launch_thread(1, launch("third", Some(second_uid.clone())), cx).unwrap();
                let snapshot = app.saved_workspace(cx);
                let saved = snapshot.projects.iter().flat_map(|p| &p.sessions).flat_map(|s| &s.panes)
                    .find(|pane| pane.uid == second_uid).unwrap();
                assert_eq!(saved.queued_messages, ["Run second"]);
                assert!(app.thread_send(second, "bypass prerequisite".into(), false, cx).is_err());
                if outcome == "stopped" {
                    assert!(app.stop_thread_with_children(second, PermissionMode::Ask, cx).unwrap());
                } else if outcome == "closed" {
                    app.close_pane(first, window, cx);
                    assert!(app.pane_ref(first).is_none());
                } else {
                    let pane = app.pane_mut(first).unwrap();
                    pane.chat.running = false;
                    pane.chat.status = if completed { SessionStatus::Done } else { SessionStatus::Error };
                    let (reply, completion) = smol::channel::bounded(1);
                    pane.chat.thread_waiters.push((reply, true));
                    if completed {
                        pane.chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Assistant, "Finished".into())));
                    }
                    app.finish_thread_coordination(first, cx);
                    assert!(completion.try_recv().is_ok());
                }
                let second = &app.pane_ref(second).unwrap().chat;
                assert_eq!(second.startup_error.is_some(), completed, "only a successful prerequisite may attempt startup");
                assert!(second.deferred_delegation.is_none());
                assert!(second.follow_ups_paused);
                assert_eq!(second.follow_ups.front().unwrap(), "Run second");
                let third = &app.pane_ref(third).unwrap().chat;
                assert!(third.startup_error.is_none());
                assert!(third.deferred_delegation.is_none());
                assert!(third.follow_ups_paused);
                assert_eq!(third.follow_ups.front().unwrap(), "Run third");
            }
        });
    }

    #[test]
    fn linked_work_stays_clickable_with_the_working_shelf_collapsed() {
        let mut app = TestAppContext::new();
        let (mut cx, state) = open_app(&mut app);
        cx.update_window_entity(&state, |app, window, cx| {
            app.projects[0].sessions[0].kind = SessionKind::Agent;
            let parent = app.pane_mut(1).unwrap();
            parent.one_mode = true;
            parent.chat.active = true;
            app.open_thread_pane(1, window, cx);
            app.settings.sidebar.working_expanded = false;
            app.projects[0].expanded = false;
            let child = app
                .create_related_thread(1, ThreadRelation::Delegated, cx)
                .unwrap();
            assert_eq!(child, 2);
            let pane = app.pane_mut(child).unwrap();
            pane.chat.running = true;
            pane.chat.status = SessionStatus::Working;
            app.poll_sessions_status_with(&HashMap::new(), cx);
            assert_eq!(app.focused_pane_id, Some(1));
            assert!(!app.settings.sidebar.working_expanded);
        });

        use settings::SidebarLayout;
        for layout in [SidebarLayout::Inbox, SidebarLayout::ProjectFolders, SidebarLayout::ProjectRail] {
            cx.update_window_entity(&state, |app, _, cx| {
                app.settings.sidebar.layout = layout;
                cx.notify();
            });
            cx.draw_frame().unwrap();
            cx.background_executor.advance_clock(SIDEBAR_ROW_MOTION);
            cx.run_until_parked();
            cx.draw_frame().unwrap();
            assert!(
                cx.debug_bounds("session-row-2").is_some(),
                "linked work is visible with {layout:?}"
            );
        }
        let row = cx.debug_bounds("session-row-2").unwrap();
        cx.simulate_click(row.center(), Modifiers::none());
        assert_eq!(state.read_with(&cx, |app, _| app.focused_pane_id), Some(2));
    }
}
