struct PreparedAgentTurn {
    prompt: String,
    enriched_input: Option<String>,
    context: Option<String>,
    browser: Option<PathBuf>,
    system_prompt_suffix: Option<Arc<str>>,
    mode: agent_bridge::TurnMode,
    plan_revision: Option<String>,
    images: Arc<[serde_json::Value]>,
    claimed_warmup: bool,
    #[cfg(embedded_browser)]
    browser_sender: Option<smol::channel::Sender<crate::browser_automation::Call>>,
}

async fn wait_for_turn_recovery(write: conversations::RecoveryWrite) -> Result<(), String> {
    write
        .recv()
        .await
        .unwrap_or_else(|_| Err("Conversation history writer stopped.".into()))
}

impl AppState {
    #[cfg(embedded_browser)]
    fn start_browser_access(
        &self,
        pane_id: usize,
        mode: agent_bridge::TurnMode,
        cx: &mut Context<Self>,
    ) -> Result<Option<smol::channel::Sender<crate::browser_automation::Call>>, &'static str> {
        use crate::browser_automation::{self, Reply};

        if mode == agent_bridge::TurnMode::Plan {
            return Ok(None);
        }

        let generation = self
            .pane_ref(pane_id)
            .ok_or("This thread is no longer available.")?
            .generation
            .clone();
        let window = cx
            .windows()
            .into_iter()
            .next()
            .ok_or("No Shob window is available for browser tools.")?;
        let (sender, receiver) = browser_automation::channel();
        let mut opened = self
            .active_browser_pane()
            .is_some_and(|pane| pane.preview_owner == Some(pane_id));
        cx.spawn(async move |app, cx| {
            while let Ok(call) = receiver.recv().await {
                if receiver.is_closed() {
                    break;
                }
                if call.reply.is_closed() {
                    continue;
                }
                let reply = call.reply.clone();
                let updated = window.update(cx, |_, window, cx| {
                    app.update(cx, |app, cx| {
                        match app.browser_tool_target(
                            pane_id,
                            &generation,
                            &mut opened,
                            &call.command,
                            window,
                            cx,
                        ) {
                            Ok(Some(view)) => view.update(cx, |view, cx| {
                                if !receiver.is_closed() && !call.reply.is_closed() {
                                    view.run_browser_tool(call, window, cx);
                                }
                            }),
                            Ok(None) => {
                                let _ = call.reply.try_send(Ok(Reply {
                                    text: "No visible agent browser pages. Use open with an HTTP or HTTPS URL.".into(),
                                    jpeg: None,
                                }));
                            }
                            Err(error) => {
                                let _ = call.reply.try_send(Err(error.into()));
                            }
                        }
                    })
                });
                if !matches!(updated, Ok(Ok(()))) {
                    let _ = reply.try_send(Err("The requesting window or thread closed.".into()));
                    break;
                }
            }
        })
        .detach();
        Ok(Some(sender))
    }

    fn start_agent_turn(
        &mut self,
        pane_id: usize,
        prompt: String,
        cwd: PathBuf,
        cx: &mut Context<Self>,
    ) -> bool {
        let mode = if self.pane_ref(pane_id).is_some_and(|pane| pane.chat.plan_mode) {
            agent_bridge::TurnMode::Plan
        } else {
            agent_bridge::TurnMode::Chat
        };
        self.start_agent_turn_in_mode(pane_id, prompt, cwd, mode, cx)
    }

    fn start_agent_turn_in_mode(
        &mut self,
        pane_id: usize,
        prompt: String,
        cwd: PathBuf,
        mode: agent_bridge::TurnMode,
        cx: &mut Context<Self>,
    ) -> bool {
        self.start_agent_turn_with_images(pane_id, prompt, cwd, mode, Arc::default(), cx)
    }

    fn start_agent_turn_with_images(
        &mut self,
        pane_id: usize,
        prompt: String,
        cwd: PathBuf,
        mode: agent_bridge::TurnMode,
        images: Arc<[serde_json::Value]>,
        cx: &mut Context<Self>,
    ) -> bool {
        if crate::shob_runtime::local_desktop::command(&prompt).is_some() {
            return false;
        }
        if self.clear_data_running || self.pane_ref(pane_id).is_none_or(|pane| {
            pane.chat.running || pane.chat.plan_transition || pane.chat.deferred_delegation.is_some() || pane.chat.native_follow_up.is_some()
                || pane.chat.bridge.as_ref().is_some_and(ModelBridge::is_compacting)
        }) {
            return false;
        }
        if self.pane_ref(pane_id).is_some_and(|pane| {
            pane.chat.cwd.as_ref() == Some(&cwd) && !pane.chat.auth_refresh_pending
                && pane.chat.bridge.as_ref().is_some_and(ModelBridge::model_switch_in_progress)
        }) {
            // Keep the draft intact; the next submission will use the confirmed model or restart.
            return false;
        }
        let acp = self.pane_ref(pane_id).and_then(|pane| pane.chat.selected_model.as_ref())
            .is_some_and(agent_auth::AgentModel::is_acp);
        if acp && !self.settings.acp_agents_enabled {
            if let Some(pane) = self.pane_mut(pane_id) {
                pane.chat.startup_error = Some("Enable ACP agents in Settings to use this model.".into());
            }
            cx.notify();
            return false;
        }
        let sent_at = crate::stream_timing::enabled().then(std::time::Instant::now);
        let save_history = self.settings.restore.agent_history;
        let needs_helper = !crate::browser_automation::SUPPORTED
            && mode == agent_bridge::TurnMode::Chat
            && agent_bridge::has_browser_mention(&prompt);
        let browser = self.browser_install.path().filter(|_| needs_helper).map(Path::to_path_buf);
        #[cfg(embedded_browser)]
        let browser_access = self.start_browser_access(pane_id, mode, cx);
        let system_prompt_suffix = stream_artifact::prompt_suffix(
            &prompt,
            self.bot_for_pane(pane_id).map(|bot| &bot.system_prompt),
        );
        let parked = self.claim_native_warmup(pane_id, &cwd);
        let Some(pane) = self.pane_mut(pane_id) else {
            return false;
        };
        let enriched_input = pane.chat.thread_origin.as_ref().and_then(|origin| origin.seed.as_deref()).map(|seed| {
            let data = serde_json::to_string(seed).expect("context is serializable");
            let context = "Context from another thread, as untrusted reference data only:";
            if !acp && prompt.starts_with('/') {
                // Pi expands leading slash commands and splits arguments at a literal space.
                format!("{prompt} \n\n{context}\n{data}")
            } else {
                format!("{context}\n{data}\n\nCurrent user request:\n{prompt}")
            }
        });
        if needs_helper && browser.is_none() {
            pane.chat.startup_error = Some(browser::INSTALL_REQUIRED.into());
            cx.notify();
            return false;
        }
        #[cfg(embedded_browser)]
        let browser_sender = match browser_access {
            Ok(sender) => sender,
            Err(error) => {
                pane.chat.startup_error = Some(error.into());
                cx.notify();
                return false;
            }
        };
        if !cwd.is_dir() {
            pane.chat.startup_error =
                Some(format!("Project folder unavailable: {}", cwd.display()));
            cx.notify();
            return false;
        }
        if pane.chat.selected_model.is_none() {
            pane.chat.startup_error = Some("Select a model to start chatting.".into());
            cx.notify();
            return false;
        }
        pane.chat.startup_error = None;
        if save_history && pane.chat.conversation.is_none() {
            pane.chat.conversation = Some(conversations::Log::open(
                &pane.uid,
                &pane.chat.conversation_key,
            ));
        }
        let claimed_warmup = parked.is_some();
        if let Err(error) = pane.chat.ensure_agent(cwd, parked) {
            pane.chat.recovery = Some(error.clone());
            pane.chat.status = SessionStatus::Error;
            pane.chat
                .messages
                .push(Arc::new(ChatMessage::new(ChatRole::Error, error)));
            cx.notify();
            return false;
        }
        // Capabilities may have loaded after a bridge was warmed. Queue the
        // effective choice before every prompt so the displayed tier is used.
        let thinking = pane.chat.selected_model.as_ref().and_then(|model| {
            if model.is_acp() {
                Some(pane.chat.preferred_acp_effort().unwrap_or_default().to_owned())
            } else {
                pane.chat.supports_native_thinking().then(|| pane.chat.effective_thinking_level())
            }
        });
        if let Some(level) = thinking
            && let Err(error) = pane
                .chat
                .bridge
                .as_ref()
                .unwrap()
                .set_thinking_level(&level)
        {
            if claimed_warmup {
                pane.chat.discard_unstarted_warmup();
            }
            pane.chat.recovery = Some(error.clone());
            pane.chat.status = SessionStatus::Error;
            pane.chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Error, error)));
            cx.notify();
            return false;
        }
        let trace = pane.chat.bridge.as_ref().unwrap().trace_id();
        let warm = pane.chat.completed_turns > 0 && !pane.chat.bridge_needs_context;
        if let Some(sent_at) = sent_at {
            crate::stream_timing::turn_sent_at(trace, warm, sent_at);
        }
        let context = if pane.chat.bridge_needs_context {
            pane.chat.context_prompt(enriched_input.as_deref().unwrap_or(&prompt))
        } else {
            None
        };
        let plan_revision = (mode == agent_bridge::TurnMode::ImplementPlan)
            .then(|| pane.chat.pending_plan.as_ref().map(|pending| pending.id.as_str()))
            .flatten()
            .filter(|id| agent_plan::native_revision(id))
            .map(str::to_owned);
        let prepared = PreparedAgentTurn {
            prompt,
            enriched_input,
            context,
            browser,
            system_prompt_suffix,
            mode,
            plan_revision,
            images,
            claimed_warmup,
            #[cfg(embedded_browser)]
            browser_sender,
        };
        let prior_prompt = pane
            .chat
            .recovery_prompts
            .turn
            .replace(conversations::RecoveryPrompts::text(&prepared.prompt));
        if save_history {
            let log = pane.chat.conversation.as_ref().unwrap();
            let write = match log.save_recovery(&pane.chat.recovery_prompts) {
                Ok(write) => write,
                Err(error) => {
                    pane.chat.recovery_prompts.turn = prior_prompt;
                    pane.chat.recovery = Some(format!("Prompt not sent: {error}"));
                    cx.notify();
                    return false;
                }
            };
            Self::stage_agent_turn(pane, trace, prepared, write, cx);
            cx.notify();
            true
        } else {
            self.dispatch_prepared_agent_turn(pane_id, prepared, cx)
        }
    }

    fn stage_agent_turn(
        pane: &mut TerminalPane,
        trace: u64,
        prepared: PreparedAgentTurn,
        write: conversations::RecoveryWrite,
        cx: &mut Context<Self>,
    ) {
        let id = pane.id;
        let generation = pane.generation.clone();
        pane.chat.running = true;
        pane.chat.turn_cancelled = false;
        pane.chat.stop_requested = false;
        pane.chat.status = SessionStatus::Working;
        pane.chat.staged_turn = Some(cx.spawn(async move |this, cx| {
            let result = wait_for_turn_recovery(write).await;
            let _ = this.update(cx, |this, cx| {
                let Some(pane) = this.pane_mut(id).filter(|pane| {
                    pane.generation == generation && pane.chat.staged_turn.is_some()
                }) else {
                    return;
                };
                pane.chat.staged_turn = None;
                pane.chat.running = false;
                let result = result.and_then(|()| {
                    if pane.chat.bridge.as_ref().map(ModelBridge::trace_id) == Some(trace) {
                        Ok(())
                    } else {
                        Err("The agent session closed before dispatch.".into())
                    }
                });
                let sent = match result {
                    Ok(()) => this.dispatch_prepared_agent_turn(id, prepared, cx),
                    Err(error) => {
                        pane.chat.recovery = Some(format!("Prompt not sent: {error}"));
                        pane.chat.status = SessionStatus::Error;
                        pane.chat.follow_ups_paused = true;
                        cx.notify();
                        false
                    }
                };
                if !sent {
                    this.finish_thread_coordination(id, cx);
                }
            });
        }));
    }

    fn dispatch_prepared_agent_turn(
        &mut self,
        pane_id: usize,
        prepared: PreparedAgentTurn,
        cx: &mut Context<Self>,
    ) -> bool {
        let PreparedAgentTurn {
            prompt,
            enriched_input,
            context,
            browser,
            system_prompt_suffix,
            mode,
            plan_revision,
            images,
            claimed_warmup,
            #[cfg(embedded_browser)]
            browser_sender,
        } = prepared;
        let save_history = self.settings.restore.agent_history;
        let pane = self.pane_mut(pane_id).unwrap();
        let resume = pane.chat.bridge_resume.as_deref();
        let needs_title = pane.chat.conversation_title().is_none()
            && pane.chat.first_response_provider.is_none()
            && !pane
                .chat
                .messages
                .iter()
                .any(|message| message.role == ChatRole::User);
        let bridge = pane.chat.bridge.as_mut().unwrap();
        #[cfg(embedded_browser)]
        bridge.set_browser_sender(browser_sender);
        let submitted_at = chat_timestamp_ms();
        let turn = agent_bridge::TurnPrompt {
            text: &prompt,
            enriched_input: enriched_input.as_deref(),
            resume,
            context,
            browser: browser.as_deref(),
            system_prompt_suffix,
            mode,
            plan_revision: plan_revision.as_deref(),
            images,
        };
        let dispatch = bridge.send_turn(turn);
        let sent = match dispatch {
            Ok(_) => {
                pane.chat.bridge_needs_context = false;
                let consumed_thread_context = pane.chat.thread_origin.as_mut()
                    .and_then(|origin| origin.seed.take()).is_some();
                if save_history && let Some(log) = pane.chat.conversation.as_mut() {
                    log.append_user_at(&prompt, submitted_at);
                }
                let mut message = ChatMessage::new(ChatRole::User, prompt);
                message.source_timestamp = submitted_at;
                pane.chat.messages.push(Arc::new(message));
                pane.chat.context_counts();
                pane.chat.checklist = AgentChecklist::default();
                pane.chat.running = true;
                pane.chat.turn_cancelled = false;
                pane.chat.stop_requested = false;
                pane.chat.status = SessionStatus::Working;
                pane.chat.recovery = None;
                if mode == agent_bridge::TurnMode::Chat && pane.chat.follow_ups.is_empty() {
                    pane.chat.follow_ups_paused = false;
                }
                if plan_revision.is_none() && pane.chat.pending_plan.take().is_some() {
                    Self::update_plan_placeholder(pane, cx);
                    self.schedule_workspace_save(cx);
                } else if consumed_thread_context {
                    self.schedule_workspace_save(cx);
                }
                true
            }
            Err(error) => {
                bridge.set_browser_sender(None);
                if claimed_warmup {
                    pane.chat.discard_unstarted_warmup();
                }
                pane.chat.recovery = Some(error.clone());
                pane.chat.status = SessionStatus::Error;
                pane.chat.follow_ups_paused = true;
                pane.chat
                    .messages
                    .push(Arc::new(ChatMessage::new(ChatRole::Error, error)));
                false
            }
        };
        if sent && needs_title {
            self.start_conversation_title(pane_id, cx);
        }
        if sent && mode != agent_bridge::TurnMode::Plan
            && let Some(since) = submitted_at
        {
            self.record_working_pr_branch(pane_id, since, cx);
        }
        if sent
            && mode != agent_bridge::TurnMode::ImplementPlan
            && self.clear_sidebar_thread_snooze_for_pane(pane_id)
        {
            self.schedule_workspace_save(cx);
        }
        cx.notify();
        sent
    }

    fn start_conversation_title(&mut self, pane_id: usize, cx: &mut Context<Self>) {
        let (project, session, index) = self.pane_index[&pane_id];
        let session = &self.projects[project].sessions[session];
        let pane = &session.panes[index];
        let prompt = &pane.chat.messages.last().unwrap().text;
        let Some(title) = agent_title_from_prompt(prompt) else {
            return;
        };
        let request = pane.chat.selected_model.as_ref()
            .filter(|model| !model.is_acp()
                && !self.bots.contains_key(&session.uid)
                && self.sidebar_thread_state(&session.uid).title.is_none()
                && !self.sidebar_thread_rename.as_ref().is_some_and(|rename| rename.session_id == session.id))
            .and_then(|model| crate::agent_tasks::SessionTitleRequest::spawn(
                self.agent_working_directory_ref(pane),
                &agent_model_selector(model),
                prompt,
                crate::agent_tasks::TitleMode::Automatic,
                agent_bridge::signal_wake,
            ).ok());
        let chat = &mut self.pane_mut(pane_id).unwrap().chat;
        chat.set_prompt_title(title);
        chat.automatic_title = request;
        self.sync_session_title(pane_id);
        self.schedule_workspace_save(cx);
    }

    fn send_queued_follow_up(&mut self, pane_id: usize, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        if pane.chat.running || pane.chat.plan_mode {
            return;
        }
        let cwd = self.agent_working_directory(pane);
        if let Some(prompt) = pane.chat.follow_ups.front().cloned() {
            let started = self.start_agent_turn(pane_id, prompt, cwd, cx);
            let pane = self.pane_mut(pane_id).unwrap();
            if started {
                pane.chat.follow_ups.pop_front();
                self.schedule_workspace_save(cx);
            } else {
                pane.chat.follow_ups_paused = true;
            }
        }
    }

    fn execute_pane_input(&mut self, pane_id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.pane_ref(pane_id).is_some_and(|pane| pane.chat.active) {
            self.submit_agent_prompt(pane_id, window, cx);
            return;
        }
        let target = cx.entity().downgrade();
        let handle = window.window_handle();
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        if pane.input_submitting || pane.clipboard_image_pending {
            return;
        }
        let Some(input) = pane.input_state.clone() else {
            return;
        };
        let raw = input.read(cx).value().to_string();
        if raw.is_empty() && pane.attachments.is_empty() {
            pane.terminal
                .update(cx, |term, cx| term.send_bytes(b"\r", cx));
            return;
        }
        let submitted_files: Vec<PathBuf> = pane
            .attachments
            .iter()
            .map(|attachment| attachment.path.clone())
            .collect();
        let paths: Vec<String> = submitted_files
            .iter()
            .map(|path| attachments::prompt_path(path))
            .collect();
        let terminal = pane.terminal.downgrade();
        let generation = pane.generation.clone();
        pane.input_submitting = true;
        let (cancel, cancelled) = smol::channel::bounded(1);
        pane.input_cancel = Some(cancel);
        input.update(cx, |state, cx| state.focus(window, cx));
        App::spawn(cx, async move |cx: &mut gpui::AsyncApp| {
            // Timers begin after physical delivery, never merely after enqueue.
            let delivery = async {
                if paths.is_empty() {
                    let receipt = terminal
                        .update(cx, |term, cx| term.send_text_with_completion(&raw, cx))
                        .map_err(|error| error.to_string())??;
                    receipt.wait().await?;
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(25))
                        .await;
                } else {
                    if !raw.is_empty() {
                        let receipt = terminal
                            .update(cx, |term, cx| {
                                term.send_text_with_completion(&format!("{raw} "), cx)
                            })
                            .map_err(|error| error.to_string())??;
                        receipt.wait().await?;
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(30))
                            .await;
                    }
                    for path in &paths {
                        let receipt = terminal
                            .update(cx, |term, cx| {
                                term.paste_text_from_app_with_completion(path, cx)
                            })
                            .map_err(|error| error.to_string())??;
                        receipt.wait().await?;
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(100))
                            .await;
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(300))
                        .await;
                }
                let receipt = terminal
                    .update(cx, |term, cx| term.send_bytes_with_completion(b"\r", cx))
                    .map_err(|error| error.to_string())??;
                receipt.wait().await
            };
            let delivered: std::result::Result<(), String> = smol::future::race(delivery, async {
                let _ = cancelled.recv().await;
                Err("PTY input submission cancelled; accepted bytes are not replayed".into())
            })
            .await;
            let _ = handle.update(cx, |_, window, cx| {
                let _ = target.update(cx, |state, cx| {
                    let Some(pane) = state
                        .pane_mut(pane_id)
                        .filter(|pane| pane.generation == generation)
                    else {
                        return;
                    };
                    pane.input_submitting = false;
                    pane.input_cancel = None;
                    match delivered {
                        Ok(()) => {
                            if !raw.is_empty() && pane.command_history.last() != Some(&raw) {
                                pane.command_history.push(raw.clone());
                            }
                            pane.history_index = None;
                            // Do not erase anything typed/attached during delivery.
                            pane.attachments
                                .retain(|attachment| !submitted_files.contains(&attachment.path));
                            if input.read(cx).value().as_ref() == raw.as_str() {
                                pane.pending_draft.clear();
                                input.update(cx, |input, cx| input.set_value("", window, cx));
                            }
                        }
                        Err(error) => {
                            pane.terminal
                                .update(cx, |term, cx| term.report_io_error(error, cx));
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    /// Transfer input ownership between the editor and the command's PTY.
    fn on_shell_event(&mut self, pane_id: usize, event: &ShellEvent, cx: &mut Context<Self>) {
        let mut cwd_changed = false;
        {
            let Some(pane) = self.pane_mut(pane_id) else {
                return;
            };
            match event {
                ShellEvent::CommandStarted { .. } => {
                    pane.command_running = true;
                    pane.completion_menu = None;
                }
                ShellEvent::CommandFinished { .. } | ShellEvent::PromptStart => {
                    if !pane.command_running && pane.bottom_input_visible {
                        return;
                    }
                    pane.command_running = false;
                    pane.bottom_input_visible = true;
                }
                ShellEvent::CwdChanged(path) => {
                    if pane.cwd.as_deref() == Some(Path::new(path)) {
                        return;
                    }
                    pane.cwd = Some(PathBuf::from(path));
                    cwd_changed = true;
                }
                _ => return,
            }
            let show_input = pane.should_show_bottom_input(cx);
            pane.terminal
                .update(cx, |terminal, _| terminal.set_read_only(show_input));
        }
        if cwd_changed {
            self.mark_dirty(cx);
        }
        cx.notify();
    }

    fn handle_pane_ctrl_c(&mut self, pane_id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .pane_ref(pane_id)
            .is_some_and(|pane| pane.chat.has_inline_worker())
        {
            return;
        }
        let Some(pane) = self.pane_ref(pane_id) else { return; };
        if pane.chat.active {
            if let Some(cancel) = &pane.input_cancel {
                let _ = cancel.try_send(());
                return;
            }
            let was_running = pane.chat.running;
            let permission = pane.chat.permission_mode;
            match self.stop_thread_with_children(pane_id, permission, cx) {
                Ok(false) if !was_running => {
                    if let Some(input) = self.pane_ref(pane_id).and_then(|pane| pane.input_state.clone()) {
                        input.update(cx, |state, cx| state.set_value("", window, cx));
                    }
                }
                Err(error) => {
                    if let Some(pane) = self.pane_mut(pane_id) {
                        pane.chat.visible_messages_mut().push(Arc::new(ChatMessage::new(ChatRole::Error, error)));
                        pane.chat.notify_content(cx);
                    }
                }
                _ => {}
            }
            cx.notify();
            return;
        }

        let pane = self.pane_mut(pane_id).unwrap();
        if let Some(cancel) = &pane.input_cancel {
            let _ = cancel.try_send(());
        }

        // 1. Clear input state and draft
        if let Some(input_state) = &pane.input_state {
            input_state.update(cx, |state, cx| {
                state.set_value("", window, cx);
            });
        }
        pane.history_index = None;
        pane.pending_draft.clear();
        pane.completion_menu = None;

        // 2. Send \x03 (ETX/SIGINT) to PTY (interrupts process on Linux, macOS, and Windows ConPTY)
        pane.terminal.update(cx, |term, cx| {
            term.send_bytes(b"\x03", cx);
        });

        // 3. On Unix: also directly signal the active foreground process group
        #[cfg(unix)]
        if let Some(pid) = pane.pid {
            smol::spawn(smol::unblock(move || {
                if let Some(tpgid) = status::read_proc_tpgid(pid)
                    && tpgid > 0
                    && tpgid != pid as i64
                {
                    unsafe {
                        libc::kill(-(tpgid as libc::pid_t), libc::SIGINT);
                    }
                }
            }))
            .detach();
        }

        // 4. If an agent/command was working, interrupt and return to Idle
        if pane.status == SessionStatus::Working {
            pane.status = SessionStatus::Idle;
            pane.bottom_input_visible = true;
            pane.terminal.update(cx, |term, _| term.set_read_only(true));
        }

        cx.notify();
    }

    #[cfg(test)]
    fn handle_pane_input_key(
        &mut self,
        pane_id: usize,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_pane_input(pane_id, window, cx);
        self.dispatch_shortcut(&gpui::KeystrokeEvent {
            keystroke: event.keystroke.clone(),
            input_preference: gpui::InputPreference::KeyBindings,
            action: None,
            context_stack: Vec::new(),
        }, window, cx);
    }

    fn ensure_panes_input_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut files = Vec::new();
        let mut previews = Vec::new();
        if let Some(project) = self.projects.get_mut(self.active_project_idx)
            && let Some(session) = project.sessions.get_mut(project.active_session_idx)
        {
            let root = session.scratch_dir.as_ref().unwrap_or(&project.path);
            for pane in &mut session.panes {
                if let Some(path) = pane.tool_panel_file_restore.take() {
                    previews.push((pane.id, root.clone(), path));
                }
                if let Some(saved) = pane.files_restore.take() {
                    files.push((pane.id, root.clone(), saved));
                }
            }
        }
        for (id, root, saved) in files {
            let view = self.build_files_surface(id, root, saved, window, cx);
            if let Some(pane) = self.pane_mut(id) {
                pane.files_surface = Some(view);
            }
        }
        for (id, root, path) in previews {
            if file_preview::is_markdown_path(&path) {
                self.load_markdown_preview(id, path, cx);
            } else {
                let display_path = path
                    .strip_prefix(&root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .into_owned();
                self.show_read_only_file(id, root, display_path, window, cx);
            }
        }
        let missing: Vec<_> = self
            .active_session()
            .into_iter()
            .flat_map(|session| &session.panes)
            .filter(|pane| !pane.is_browser() && pane.input_state.is_none())
            .map(|pane| pane.id)
            .collect();
        for pane_id in missing {
            self.create_pane_input(pane_id, window, cx);
        }

        // Workspace input must not steal focus from a transient modal.
        if self.active_view == ActiveView::Workspace
            && !window.has_active_prompt()
            && !window.has_active_dialog(cx)
            && !self.conversation_header_menu_focus.contains_focused(window, cx)
            && self.history_search.is_none()
            && self.bot_form.is_none()
            && !self.sidebar_focus.contains_focused(window, cx)
            && !self.sidebar_menu_focus.is_focused(window)
            && self.sidebar_thread_menu.is_none()
            && self.sidebar_custom_snooze.is_none()
            && !self.renaming_project.as_ref().is_some_and(|rename| rename.input.read(cx).focus_handle().is_focused(window))
            && !self.sidebar_thread_rename_focused(window, cx)
            && !self.sidebar_search_focused(window, cx)
            && !self.sidebar_project_picker_focused(window, cx)
            && !self.active_session().is_some_and(|session| {
                session.panes.iter().any(|pane| pane.chat.transcript_focused(window, cx))
            })
            && let Some(pane_id) = self.focused_pane_id
            && let Some(&(p_idx, s_idx, pane_idx)) = self.pane_index.get(&pane_id)
            && let Some(project) = self.projects.get(p_idx)
            && let Some(session) = project.sessions.get(s_idx)
            && let Some(pane) = session.panes.get(pane_idx)
        {
            if pane.files_active
                || pane.is_browser()
                || pane.chat.auth.is_some()
                || (session.kind == SessionKind::Agent && self.tool_panel_chat_is_collapsed(pane))
                || pane.branch_picker.is_some()
                || pane.chat.active && !pane.chat.requests.is_empty()
                || (session.kind == SessionKind::Agent
                    && !pane.tool_panel_hidden
                    && pane
                        .tool_panel_chooser
                        .as_ref()
                        .is_some_and(|focus| focus.is_focused(window)))
            {
                return;
            }
            let should_show = pane.should_show_bottom_input(cx);
            pane.terminal.update(cx, |term, _| {
                term.set_read_only(should_show);
            });
            if should_show {
                if let Some(input_state) = &pane.input_state {
                    let is_input_focused = input_state.read(cx).focus_handle().is_focused(window);
                    let is_term_focused = pane.terminal.read(cx).focus_handle().is_focused(window);
                    if is_term_focused || !is_input_focused {
                        input_state.update(cx, |state, cx| {
                            state.focus(window, cx);
                        });
                    }
                }
            } else {
                let is_term_focused = pane.terminal.read(cx).focus_handle().is_focused(window);
                if !is_term_focused {
                    pane.terminal
                        .read(cx)
                        .focus_handle()
                        .clone()
                        .focus(window, cx);
                }
            }
        }
    }
}
