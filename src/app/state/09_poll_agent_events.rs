impl PaneChat {
    // A quick write can start and finish in the same drain. Keep its diff visible
    // briefly without delaying the actual result or replaying previews on restore.
    fn show_quick_edit(&mut self, pane_id: usize, index: usize, cx: &mut Context<AppState>) {
        let Some(tool) = self.messages[index].tool.as_ref() else { return };
        let Some(stamp) = tool.feedback_at else { return };
        if tool.state != ToolState::Completed || tool.expansion_overridden || tool.visible_diff().is_none()
            || self.edit_previews.len() >= chat_diff::MAX_FILES
        {
            return;
        }
        Arc::make_mut(&mut self.messages[index]).tool.as_mut().unwrap().expanded = true;
        self.edit_previews.push((index, stamp));
        if self.edit_fold.is_some() { return; }
        let timer = cx.background_executor().timer(std::time::Duration::from_millis(850));
        self.edit_fold = Some(cx.spawn(async move |app, cx| {
            timer.await;
            let _ = app.update(cx, |app, cx| {
                let Some(pane) = app.pane_mut(pane_id) else { return };
                let chat = &mut pane.chat;
                chat.edit_fold = None;
                while let Some((index, stamp)) = chat.edit_previews.pop() {
                    if let Some(message) = chat.messages.get_mut(index)
                        && message.tool.as_ref().is_some_and(|tool| tool.feedback_at == Some(stamp) && !tool.expansion_overridden)
                    {
                        Arc::make_mut(message).tool.as_mut().unwrap().expanded = false;
                        chat.invalidate_message_row(index);
                    }
                }
                chat.notify_content(cx);
            });
        }));
    }
}

impl AppState {
    fn should_prefetch_agent_catalog(&self, agent_running: bool) -> bool {
        let catalog = &self.agent_catalog;
        if catalog.loaded || catalog.pending.is_some() || catalog.error.is_some() {
            return false;
        }
        // An empty welcome pane cannot send until the picker loads its models.
        // Restored native selectors still need capabilities and legacy Pi import
        // before the user opens Models. ACP has its own discovery path.
        if !agent_running && !self.active_session().is_some_and(|session| {
            session.panes.iter().any(|pane| {
                !pane.tool_panel && pane.chat.active
                    && pane.chat.selected_model.as_ref().is_some_and(|model| !model.is_acp())
            })
        }) {
            return false;
        }
        !self.open_agent_auth_pane()
            .and_then(|id| self.pane_ref(id))
            .and_then(|pane| pane.chat.auth.as_ref().map(|auth| (pane, auth)))
            .is_some_and(|(pane, auth)| {
                auth.page == AgentDialogPage::Models
                    && (auth.live_models_pending.is_some()
                        || self.valid_live_model_catalog(pane, auth).is_some())
            })
    }

    fn prefetch_acp_effort(&mut self) {
        if !self.settings.acp_agents_enabled || !self.startup_loaded || self.clear_data_running
            || self.active_view != ActiveView::Workspace || self.agent_catalog.acp_pending.is_some()
            || self.agent_catalog.acp_effort_pending.is_some() {
            return;
        }
        let Some(pane) = self.active_session().and_then(|session| self.one_mode_pane(session)) else { return; };
        let chat = &pane.chat;
        if !chat.active || chat.running || chat.auth.is_some() || chat.has_inline_worker() { return; }
        let Some(model) = chat.selected_model.as_ref().filter(|model| model.is_acp()) else { return; };
        let cwd = self.agent_working_directory_ref(pane);
        if !cwd.is_absolute() || chat.acp_effort(&self.agent_catalog, Some(cwd)).is_some()
            || (chat.bridge_model.as_ref() == Some(model) && chat.bridge.is_some() && chat.cwd.as_deref() == Some(cwd))
            || (self.agent_catalog.acp_cwd.as_deref() == Some(cwd)
                && self.agent_catalog.acp_effort_failed.as_ref() == Some(model)) {
            return;
        }
        // Restore only the visible model's controls, not every installed CLI.
        let model = model.clone();
        if self.agent_catalog.acp_cwd.as_deref() != Some(cwd) {
            self.agent_catalog.reset_acp_directory(Some(cwd.to_path_buf()));
        }
        self.agent_catalog.probe_acp_effort(Some(model), true);
    }

    fn prefetch_agent_catalog(&mut self, agent_running: bool) -> bool {
        if !self.should_prefetch_agent_catalog(agent_running) {
            return false;
        }
        self.agent_catalog.refresh();
        true
    }

    fn poll_chat_stream(&mut self, trace: u64, cx: &mut Context<Self>) -> Option<bool> {
        let id = self.mounted_chat_panes.borrow().iter().copied().find(|&id| {
            self.pane_ref(id).and_then(|pane| pane.chat.bridge.as_ref())
                .is_some_and(|bridge| bridge.trace_id() == trace)
        })?;
        let save_history = self.settings.restore.agent_history;
        let chat = &mut self.pane_mut(id)?.chat;
        if !chat.view_visible.get() {
            return None;
        }
        let start = crate::stream_timing::enabled().then(std::time::Instant::now);
        let events = chat.bridge.as_ref()?.poll_stream();
        if let Some(start) = start {
            crate::stream_timing::record_since("ui.drain", start);
        }
        let previous = chat.messages.len();
        let mut received = false;
        let mut provider_changed = false;
        let mut display_changed = false;
        let mut worker_changed = false;
        for event in events {
            if let agent_bridge::AgentEvent::WorkerEvent { id, event } = event {
                worker_changed |= chat.apply_worker_event(id, *event);
                continue;
            }
            received = true;
            provider_changed |= chat.record_first_response_provider(&event);
            display_changed |= chat.apply_stream_delta(event, trace, save_history, !cx.reduce_motion());
        }
        if worker_changed {
            chat.notify_worker_view(cx);
        }
        if display_changed {
            chat.context_counts();
            chat.notify_content(cx);
        }
        let pending = chat.stream_tail_pending();
        let rows_changed = previous != chat.messages.len();
        if provider_changed {
            self.schedule_workspace_save(cx);
        }
        if provider_changed || (rows_changed && previous == 0) || (received && self.focused_conversation_pane()
            .is_some_and(|pane| pane.id == id && pane.context_tab_selected && !pane.tool_panel_hidden
                && pane.tool_panel_chooser.is_none() && (rows_changed || pane.chat.context_view.refresh_due())))
        {
            cx.notify();
        }
        Some(pending)
    }

    fn poll_agent_events(&mut self, cx: &mut Context<Self>) -> (bool, bool) {
        let pump_start = crate::stream_timing::enabled().then(std::time::Instant::now);
        let mut changed = self.poll_conversation_title_request(cx);
        let mut session_changed = false;
        let mut changed_providers = Vec::new();
        let mut catalog_invalidated = false;
        let mut streaming = false;
        let mut stream_frame_pending = false;
        let mut titled_panes: Vec<usize> = Vec::new();
        let mut done_panes = Vec::new();
        let mut coordination_events = Vec::new();
        let mut ready_follow_ups = Vec::new();
        let mut removed_providers = Vec::new();
        let save_history = self.settings.restore.agent_history;
        let context_owner = self.focused_conversation_pane().filter(|pane| {
            pane.context_tab_selected && !pane.tool_panel_hidden && pane.tool_panel_chooser.is_none()
        }).map(|pane| pane.id);
        for project in &mut self.projects {
            for session in &mut project.sessions {
                for pane in &mut session.panes {
                    if let Some(request) = &mut pane.chat.automatic_title
                        && let std::task::Poll::Ready(result) = request.poll()
                    {
                        pane.chat.automatic_title = None;
                        changed = true;
                        if let Some(title) = result {
                            pane.chat.set_agent_title(title);
                            titled_panes.push(pane.id);
                            session_changed = true;
                        }
                    }
                    let mut display_changed = false;
                    let showing_transcript = pane.chat.view_visible.get() && !pane.chat.has_inline_worker();
                    if let Some(auth) = pane.chat.auth.as_mut() {
                        if let Some(receiver) = &auth.provider_operation {
                            let result = match receiver.try_recv() {
                                Ok(result) => Some(result),
                                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                    Some(Err("Provider operation stopped unexpectedly.".into()))
                                }
                                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                            };
                            if let Some(result) = result {
                                auth.provider_operation = None;
                                match result {
                                    Ok(change) => {
                                        auth.custom_provider = None;
                                        auth.custom_capabilities = None;
                                        auth.selected = None;
                                        match change {
                                            ProviderChange::Added => {}
                                            ProviderChange::Removed(id) => removed_providers.push(id),
                                            ProviderChange::Updated(id) | ProviderChange::Disconnected(id) => changed_providers.push(id),
                                        }
                                    }
                                    Err(error) => auth.error = Some(error),
                                }
                                catalog_invalidated = true;
                                changed = true;
                            }
                        }
                        let mut finished = None;
                        if let Some(login) = auth.login.as_mut() {
                            while let Some(event) = login.try_event() {
                                changed = true;
                                match event {
                                    agent_auth::LoginEvent::BrowserUrl(url) => {
                                        cx.open_url(&url);
                                        auth.output.push_str("Complete sign-in in your browser.");
                                    }
                                    agent_auth::LoginEvent::Prompt(text) | agent_auth::LoginEvent::Output(text) => {
                                        if auth.output.len() + text.len() > 16 * 1024 {
                                            auth.output.clear();
                                        }
                                        auth.output.push('\n');
                                        auth.output.push_str(&text);
                                    }
                                    agent_auth::LoginEvent::Finished(result) => {
                                        finished = Some(result);
                                        break;
                                    }
                                }
                            }
                        }
                        if let Some(result) = finished {
                            auth.login = None;
                            match result {
                                Ok(()) => {
                                    if let Some(provider) = &auth.selected {
                                        changed_providers.push(provider.clone());
                                    }
                                    auth.error = None;
                                    auth.output.push_str("\nAuthentication complete.");
                                    catalog_invalidated = true;
                                }
                                Err(error) => auth.error = Some(error),
                            }
                        }
                    }
                    if let Some(mut bridge) = pane.chat.bridge.take() {
                        let mut content_changed = false;
                        let mut worker_changed = false;
                        let requests_changed = agent_interaction::update_requests(
                            &mut pane.chat.requests,
                            bridge.poll_requests(),
                        );
                        if !pane.chat.requests.is_empty() {
                            if pane.chat.status != SessionStatus::Blocked || requests_changed {
                                pane.chat.status = SessionStatus::Blocked;
                                changed = true;
                                if !pane.chat.thread_waiters.is_empty() {
                                    coordination_events.push((pane.id, false));
                                }
                            }
                        } else if requests_changed {
                            if pane.chat.running && pane.chat.status == SessionStatus::Blocked {
                                pane.chat.status = SessionStatus::Working;
                            }
                            changed = true;
                        }
                        let mut closed = false;
                        let trace = bridge.trace_id();
                        let drain_start = std::time::Instant::now();
                        let drained = bridge.poll();
                        crate::stream_timing::record_since("ui.drain", drain_start);
                        let previous_messages = pane.chat.messages.len();
                        for event in drained {
                            if let agent_bridge::AgentEvent::WorkerEvent { id, event } = event {
                                worker_changed |= pane.chat.apply_worker_event(id, *event);
                                continue;
                            }
                            if matches!(event, agent_bridge::AgentEvent::Text(_) | agent_bridge::AgentEvent::Thinking(_)) {
                                content_changed = true;
                                let provider_changed = pane.chat.record_first_response_provider(&event);
                                session_changed |= provider_changed;
                                changed |= provider_changed || (context_owner == Some(pane.id) && pane.chat.context_view.refresh_due());
                                display_changed |= pane.chat.apply_stream_delta(
                                    event, trace, save_history, showing_transcript && !cx.reduce_motion(),
                                );
                                continue;
                            }
                            if let agent_bridge::AgentEvent::LiveUsage(usage) = event {
                                pane.chat.preview_usage(&usage);
                                changed = true;
                                continue;
                            }
                            let event_at = chat_timestamp_ms();
                            if let agent_bridge::AgentEvent::NativeFollowUp(delivered) = event {
                                if let Some(prompt) = pane.chat.native_follow_up.take() {
                                    if delivered {
                                        pane.chat.recovery_prompts.turn = pane.chat.recovery_prompts.follow_up.take();
                                        pane.chat.checkpoint_turn_recovery(save_history);
                                        if let Some(index) = finish_worked_turn(&mut pane.chat.messages, event_at) {
                                            pane.chat.invalidate_message_row(index);
                                        }
                                        finish_turn_tools(&mut pane.chat.messages, false);
                                        finish_chat_streaming(&mut pane.chat.messages);
                                        if save_history && let Some(log) = pane.chat.conversation.as_mut() {
                                            log.append_user_at(&prompt, event_at);
                                        }
                                        let mut message = ChatMessage::new(ChatRole::User, prompt);
                                        message.source_timestamp = event_at;
                                        pane.chat.messages.push(Arc::new(message));
                                        pane.chat.notify_content(cx);
                                        content_changed = true;
                                    } else {
                                        pane.chat.follow_ups_paused = true;
                                    }
                                    session_changed = true;
                                    changed = true;
                                }
                                continue;
                            }
                            if matches!(event, agent_bridge::AgentEvent::NativeWorkerCapabilities) {
                                if !pane.chat.running && !pane.chat.auth_refresh_pending
                                    && let Some(model) = pane.chat.selected_model.as_ref().filter(|model| !model.is_acp())
                                    && bridge.can_use_native_model(&agent_model_selector(model), false)
                                {
                                    pane.chat.bridge_model = Some(model.clone());
                                }
                                changed = true;
                                continue;
                            }
                            if matches!(event, agent_bridge::AgentEvent::ToolDraft { .. })
                                && (!pane.chat.running || pane.chat.turn_cancelled)
                            {
                                continue;
                            }
                            if is_task_list_event(&event) {
                                if let Some(list) = task_list_update(&event)
                                    && Self::apply_task_list(pane, list, cx)
                                {
                                    changed = true;
                                    if save_history
                                        && let Some(log) = pane.chat.conversation.as_mut()
                                    {
                                        log.append_event_at(&event, event_at);
                                    }
                                }
                                continue;
                            }
                            let mut persist_event = save_history;
                            if let agent_bridge::AgentEvent::Subagents { tool_id, workers } = &event
                                && let Some(tool) = pane.chat.messages.iter().rev()
                                    .take_while(|message| message.role != ChatRole::User)
                                    .filter_map(|message| message.tool.as_ref())
                                    .find(|tool| tool.id.as_ref() == Some(tool_id))
                            {
                                if tool.workers == *workers
                                    || matches!(workers.as_slice(), [worker] if tool.workers.contains(worker))
                                {
                                    continue;
                                }
                                persist_event = save_history && workers.iter().any(|worker| {
                                    tool.workers.iter().find(|old| old.id == worker.id)
                                        .is_none_or(|old| old.needs_history_update(worker))
                                });
                            }
                            match &event {
                                agent_bridge::AgentEvent::NativePlanState { enabled } => {
                                    pane.chat.plan_transition = false;
                                    pane.chat.plan_mode = *enabled;
                                    if *enabled {
                                        pane.chat.follow_ups_paused = !pane.chat.follow_ups.is_empty();
                                    } else {
                                        pane.chat.pending_plan = None;
                                    }
                                    Self::update_plan_placeholder(pane, cx);
                                    session_changed = true;
                                    changed = true;
                                    continue;
                                }
                                agent_bridge::AgentEvent::NativePlanError(error) => {
                                    pane.chat.plan_transition = false;
                                    pane.chat.startup_error = Some(error.clone());
                                    changed = true;
                                    continue;
                                }
                                agent_bridge::AgentEvent::Closed => pane.chat.plan_transition = false,
                                _ => {}
                            }
                            let apply_start = std::time::Instant::now();
                            worker_changed |= match &event {
                                agent_bridge::AgentEvent::Subagents { .. }
                                | agent_bridge::AgentEvent::WorkerProgress { .. }
                                | agent_bridge::AgentEvent::Done | agent_bridge::AgentEvent::Closed => true,
                                agent_bridge::AgentEvent::ToolUpdate { name, .. } => name == crate::agent_protocol::subagent_tool::NAME,
                                agent_bridge::AgentEvent::ToolEnd { name, .. } => is_agent_tool(name) || name.eq_ignore_ascii_case("wait"),
                                _ => false,
                            };
                            changed |= PaneChat::event_updates_root(&event);
                            content_changed = true;
                            let startup_error = pane.chat.messages.is_empty()
                                && !pane.chat.running
                                && matches!(event, agent_bridge::AgentEvent::Error(_));
                            if matches!(event, agent_bridge::AgentEvent::Done | agent_bridge::AgentEvent::Closed)
                                && (pane.chat.thread_result_pending || !pane.chat.thread_waiters.is_empty())
                            {
                                coordination_events.push((pane.id, true));
                            }
                            match &event {
                                agent_bridge::AgentEvent::Error(error) => {
                                    pane.chat.recovery = Some(
                                        agent_appearance::provider_error_message(error)
                                            .unwrap_or_else(|| error.clone()),
                                    );
                                    pane.chat.follow_ups_paused = true;
                                }
                                agent_bridge::AgentEvent::Done
                                | agent_bridge::AgentEvent::Closed => {
                                    pane.chat.requests.clear();
                                    pane.chat.finish_worker_streams();
                                }
                                _ => {}
                            }
                            if matches!(event, agent_bridge::AgentEvent::Cancelled
                                | agent_bridge::AgentEvent::Done | agent_bridge::AgentEvent::Closed)
                            {
                                pane.chat.finish_requested_stop(save_history);
                            }
                            pane.chat.observe_status_at(&event, event_at);
                            if persist_event
                                && !startup_error
                                && let Some(log) = pane.chat.conversation.as_mut()
                                && !matches!(
                                    &event,
                                    agent_bridge::AgentEvent::Title(_) | agent_bridge::AgentEvent::AcpEffort(_)
                                )
                            {
                                log.append_event_at(&event, event_at);
                            }
                            if pane.preview_owner.is_none()
                                && pane.chat.pull_request.as_ref().and_then(git_hosting::ChatPullRequest::linked).is_none()
                                && let Some(key) = created_chat_pull_request(&pane.chat.messages, &event)
                            {
                                if let Some(branch) = pane.chat.pull_request.as_ref().and_then(git_hosting::ChatPullRequest::creation_lookup) {
                                    self.github_status.end_creation(&git_hosting::PullRequestLookup::Branch(branch.clone()), pane.id);
                                }
                                self.github_status.watch_link(key.clone(), None);
                                pane.chat.pull_request = Some(git_hosting::ChatPullRequest::Linked(key));
                                session_changed = true;
                                changed = true;
                            }
                            match event {
                                agent_bridge::AgentEvent::Done => {
                                    if (pane.chat.status != SessionStatus::Error || pane.chat.turn_cancelled)
                                        && pane.chat.recovery_prompts.turn.take().is_some()
                                    {
                                        pane.chat.checkpoint_turn_recovery(save_history);
                                    }
                                    display_changed = true;
                                    pane.chat.completed_turns =
                                        pane.chat.completed_turns.saturating_add(1);
                                    crate::stream_timing::turn_settled(trace);
                                    if let Some(index) = finish_worked_turn(&mut pane.chat.messages, event_at) {
                                        pane.chat.invalidate_message_row(index);
                                    }
                                    finish_chat_tools(&mut pane.chat.messages);
                                    finish_chat_streaming(&mut pane.chat.messages);
                                    if pane.chat.plan_mode && pane.chat.status == SessionStatus::Done
                                        && let Some(id) = pane.chat.latest_turn_plan().and_then(|message| message.plan_id.clone())
                                        && let Some(cwd) = pane.chat.cwd.clone()
                                    {
                                        pane.chat.pending_plan = Some(agent_plan::Pending { id, cwd });
                                        Self::update_plan_placeholder(pane, cx);
                                        session_changed = true;
                                    }
                                    let since = (!pane.chat.plan_mode).then(|| {
                                        pane.chat.messages.iter().rev().find(|message| message.role == ChatRole::User)
                                            .and_then(|message| message.source_timestamp)
                                    }).flatten();
                                    done_panes.push((pane.id, since));
                                }
                                agent_bridge::AgentEvent::Closed => {
                                    pane.chat.staged_turn = None;
                                    pane.chat.staged_follow_up = None;
                                    session_changed |= pane.chat.native_follow_up.take().is_some();
                                    display_changed = true;
                                    pane.chat.follow_ups_paused = true;
                                    if pane.chat.status == SessionStatus::Error
                                        && pane.chat.recovery.is_none()
                                    {
                                        pane.chat.recovery =
                                            Some("The agent session closed unexpectedly.".into());
                                    }
                                    crate::stream_timing::turn_settled(trace);
                                    if let Some(index) = finish_worked_turn(&mut pane.chat.messages, event_at) {
                                        pane.chat.invalidate_message_row(index);
                                    }
                                    finish_chat_tools(&mut pane.chat.messages);
                                    finish_chat_streaming(&mut pane.chat.messages);
                                    closed = true;
                                }
                                agent_bridge::AgentEvent::Error(_) if startup_error => {
                                    pane.chat.startup_error = pane.chat.recovery.clone();
                                    display_changed = true;
                                }
                                agent_bridge::AgentEvent::AcpEffort(effort) => {
                                    pane.chat.acp_effort = Some(effort);
                                    changed = true;
                                }
                                agent_bridge::AgentEvent::Title(title) => {
                                    pane.chat.set_agent_title(title);
                                    titled_panes.push(pane.id);
                                    session_changed = true;
                                    display_changed = true;
                                }
                                other => {
                                    let live = showing_transcript && !cx.reduce_motion();
                                    let preview = if live
                                        && let agent_bridge::AgentEvent::ToolEnd { id, name, failed: false, .. } = &other
                                        && agent_bridge::is_diff_tool(name)
                                        && let Some(index) = running_chat_tool_index(&pane.chat.messages, id.as_deref(), name)
                                        && let Some(tool) = pane.chat.messages[index].tool.as_ref()
                                        && tool.expanded && tool.visible_diff().is_some()
                                        && tool.feedback_at.is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(500))
                                    {
                                        Some(index)
                                    } else {
                                        None
                                    };
                                    apply_chat_event(&mut pane.chat.messages, other, event_at, live);
                                    if let Some(index) = preview {
                                        pane.chat.show_quick_edit(pane.id, index, cx);
                                    }
                                    display_changed = true;
                                }
                            }
                            crate::stream_timing::record_since("ui.apply", apply_start);
                        }
                        if content_changed {
                            pane.chat.context_counts();
                            changed |= (previous_messages == 0 || context_owner == Some(pane.id))
                                && pane.chat.messages.len() != previous_messages;
                        }
                        if worker_changed {
                            pane.chat.sync_worker_preview();
                            pane.chat.notify_worker_view(cx);
                        }
                        if !pane.chat.bridge_needs_context
                            && let Some(id) = bridge.session_id()
                            && pane.chat.shob_session_id.as_ref() != Some(&id)
                        {
                            session_changed = true;
                            changed = true;
                            pane.chat.shob_session_id = Some(id);
                        }
                        if closed {
                            pane.chat.cwd = None;
                        } else {
                            pane.chat.bridge = Some(bridge);
                        }
                    }
                    if let Some(error) = pane
                        .chat
                        .conversation
                        .as_mut()
                        .and_then(conversations::Log::take_error)
                    {
                        // Persistence failures are visible, but never logged recursively.
                        finish_chat_streaming(&mut pane.chat.messages);
                        pane.chat
                            .messages
                            .push(Arc::new(ChatMessage::new(ChatRole::Error, error)));
                        pane.chat.mark_active_dirty();
                        changed = true;
                    }
                    if showing_transcript {
                        stream_frame_pending |= pane.chat.stream_tail_pending();
                    } else if let Some(message) = pane.chat.messages.last_mut() {
                        display_changed |= publish_chat_stream(message);
                    }
                    if display_changed {
                        pane.chat.notify_content(cx);
                    }
                    if !pane.chat.running
                        && !pane.chat.plan_mode
                        && !pane.chat.follow_ups_paused
                        && pane.chat.native_follow_up.is_none()
                        && !pane.chat.follow_ups.is_empty()
                        && !pane.chat.bridge.as_ref().is_some_and(ModelBridge::model_switch_in_progress)
                    {
                        ready_follow_ups.push(pane.id);
                    }
                    streaming |= pane.chat.running;
                }
            }
        }
        if !removed_providers.is_empty() {
            self.agent_catalog
                .data
                .providers
                .retain(|provider| !removed_providers.contains(&provider.id));
        }
        for provider in changed_providers.into_iter().chain(removed_providers) {
            self.refresh_bridges_for_provider(&provider);
        }
        for project in &mut self.projects {
            for session in &mut project.sessions {
                for pane in &mut session.panes {
                    if pane.chat.auth_refresh_pending && !pane.chat.running && pane.chat.native_follow_up.is_none() {
                        let mut retry = false;
                        let thinking = pane
                            .chat
                            .bridge_model
                            .as_ref()
                            .filter(|model| !model.is_acp() && !pane.chat.native_thinking_levels(model).is_empty())
                            .map(|_| pane.chat.effective_thinking_level());
                        if let Some(bridge) = pane.chat.bridge.as_mut() {
                            let result = bridge.restart_after_auth().and_then(|()| {
                                thinking
                                    .as_deref()
                                    .map_or(Ok(()), |level| bridge.set_thinking_level(level))
                            });
                            match result {
                                Ok(()) => {}
                                // Shob is still opening its
                                // session; retry on the next tick instead of
                                // surfacing a spurious error.
                                Err(error) if error.contains("still starting") => retry = true,
                                Err(error) => {
                                    pane.chat.bridge = None;
                                    pane.chat
                                        .messages
                                        .push(Arc::new(ChatMessage::new(ChatRole::Error, error)));
                                }
                            }
                        }
                        if !retry {
                            pane.chat.auth_refresh_pending = false;
                        }
                        changed = true;
                    }
                }
            }
        }
        if catalog_invalidated {
            self.agent_catalog.invalidate();
        }
        changed |= self.agent_catalog.poll();
        if let Some(id) = self.open_agent_auth_pane()
            && let Some(pane) = self.pane_ref(id)
            && let Some(auth) = pane.chat.auth.as_ref()
            && auth.live_models.is_some()
            && self.valid_live_model_catalog(pane, auth).is_none()
        {
            if let Some(auth) = self.pane_mut(id).and_then(|pane| pane.chat.auth.as_mut()) {
                auth.live_models = None;
            }
            if !self.agent_catalog.loaded {
                self.agent_catalog.refresh();
            }
            changed = true;
        }
        changed |= self.prefetch_agent_catalog(streaming);
        self.prefetch_acp_effort();
        for (id, settled) in coordination_events {
            if settled {
                self.finish_thread_coordination(id, cx);
            } else if self.pane_ref(id).is_some_and(|pane| pane.chat.running) {
                self.wake_thread_waiters(id);
            }
        }
        self.poll_thread_calls(cx);
        for pane_id in ready_follow_ups {
            self.send_queued_follow_up(pane_id, cx);
        }
        for pane_id in titled_panes {
            self.sync_session_title(pane_id);
        }
        for (pane_id, since) in done_panes {
            self.schedule_git_refresh_after_turn(pane_id, since, cx);
        }
        if session_changed {
            self.schedule_workspace_save(cx);
        }
        if let Some(start) = pump_start {
            crate::stream_timing::record_since("ui.pump", start);
        }
        if changed {
            cx.notify();
        }
        (streaming, stream_frame_pending)
    }

    fn queue_chat_stream_frame(
        window: &Window,
        state: gpui::WeakEntity<Self>,
        queued: Rc<std::cell::Cell<bool>>,
    ) {
        if !queued.replace(true) {
            window.on_next_frame(move |_, cx| {
                queued.set(false);
                let _ = state.update(cx, |state, cx| state.publish_chat_streams(cx));
            });
        }
    }

    fn publish_chat_streams(&mut self, cx: &mut Context<Self>) {
        let mounted = std::mem::take(self.mounted_chat_panes.get_mut());
        for &pane_id in &mounted {
            let Some(pane) = self.pane_mut(pane_id) else {
                continue;
            };
            if pane.chat.publish_stream_tail(None) {
                pane.chat.notify_content(cx);
            }
        }
        *self.mounted_chat_panes.get_mut() = mounted;
    }

    /// Per-pane memory and lifecycle totals, for the `SHOB_DIAGNOSTICS` line.
    ///
    /// Every field is an estimate of a named structure, not an allocator
    /// measurement. That is enough to rank consumers and to prove what
    /// hibernation actually gave back.
    fn memory_report(&self, cx: &App) -> session_lifecycle::WorkspaceMemory {
        let mut totals = session_lifecycle::WorkspaceMemory::default();
        for project in &self.projects {
            for session in &project.sessions {
                for pane in &session.panes {
                    let terminal = pane.terminal.read(cx);
                    let view = terminal.memory_usage();
                    let mut entities = pane.chat.retained_entities();
                    if pane.input_state.is_some() {
                        entities += 1;
                    }
                    if pane.files_surface.is_some() {
                        entities += 1;
                    }
                    let mut tasks = 0;
                    if pane.terminal_subscription.is_some() {
                        tasks += 1;
                    }
                    if pane.input_subscription.is_some() {
                        tasks += 1;
                    }
                    let mut threads = terminal.thread_count();
                    if pane.chat.bridge.is_some() {
                        // Count the bridge handle, not Shob's internal workers.
                        tasks += 1;
                        threads += 1;
                    }
                    totals.record(
                        pane.lifecycle.state(),
                        &session_lifecycle::MemoryUsage {
                            grid_bytes: view.grid.grid_bytes,
                            grid_reserved_bytes: view.grid.reserved_bytes,
                            hibernated_text_bytes: view.hibernated_text_bytes,
                            backlog_bytes: view.backlog_bytes,
                            view_cache_bytes: view.renderer_bytes + pane.chat.row_cache_bytes(),
                            message_bytes: pane.chat.message_bytes(),
                            entities,
                            tasks,
                            threads,
                        },
                    );
                }
            }
        }
        totals
    }

    /// Reclaim what an unselected pane does not need.
    ///
    /// Two levels, both reversible without touching the shell:
    /// 1. every idle pane releases render caches. Only the most recently
    ///    viewed native chat gets a short grace period for its idle bridge;
    /// 2. a pane that has been quiet for the configured threshold and has no
    ///    work in flight drops its terminal grid, keeping the PTY, a bounded
    ///    text snapshot and a bounded backlog of whatever arrives while asleep.
    ///
    /// Everything expensive about waking is a render: the grid is rebuilt from
    /// the kept text, so returning to a session never waits on the disk.
    fn release_inactive_resources(&mut self, cx: &mut Context<Self>) -> bool {
        let selected = self.active_session().map(|session| session.id);
        let policy = self.settings.memory.policy();
        let now = std::time::Instant::now();
        let mut session_changed = false;
        let persist_scrollback = self.saves_scrollback();
        let keep_warm = session_lifecycle::recent_native_chat(
            now,
            policy,
            self.projects.iter()
                .flat_map(|project| &project.sessions)
                .filter(|session| Some(session.id) != selected)
                .flat_map(|session| &session.panes)
                .filter(|pane| {
                    let chat = &pane.chat;
                    chat.bridge.is_some() && chat.active && !chat.bridge_needs_context
                        && chat.status != SessionStatus::Error && !pane.has_live_work()
                        && chat.bridge_model == chat.selected_model
                        && chat.selected_model.as_ref().is_some_and(|model| !model.is_acp())
                        && chat.cwd.as_deref() == Some(self.agent_working_directory_ref(pane))
                        && chat.bridge.as_ref().is_some_and(ModelBridge::can_release_idle)
                })
                .map(|pane| (pane.id, pane.lifecycle)),
        );
        // A deep scrollback is thousands of small row allocations, and its drop
        // runs on this thread. Hibernating one pane per tick keeps the freed
        // total bounded instead of stalling a restored 50-session workspace.
        let mut hibernated_this_tick = false;
        for project in &mut self.projects {
            for session in &mut project.sessions {
                for pane in &mut session.panes {
                    let visible = Some(session.id) == selected;
                    let (terminal_dormant, alt_screen) = {
                        let terminal = pane.terminal.read(cx);
                        (
                            terminal.is_hibernated() || terminal.has_pending_scrollback(),
                            terminal.is_alt_screen(),
                        )
                    };
                    if visible || pane.has_live_work() {
                        pane.idle_resources_released = false;
                        if visible {
                            pane.lifecycle.mark_seen(now);
                            if pane.lifecycle.state().is_hibernated() {
                                pane.lifecycle.woke(now);
                            }
                        } else {
                            pane.lifecycle.touch(now);
                        }
                        continue;
                    }
                    // Hibernation is only for a quiet shell prompt. A
                    // foreground command (`command_running`, which covers an
                    // agent CLI that is mid-turn), a full-screen program, or a
                    // preview pane keeps its grid: those repaint on their own
                    // schedule, so an emptied grid would not come back by
                    // itself, and no process is ever stalled or killed behind
                    // the person's back.
                    let quiescent = !terminal_dormant
                        && !pane.command_running
                        && pane.preview_owner.is_none()
                        && !pane.tool_panel
                        && pane.markdown_preview.is_none()
                        && pane.diff_preview.is_none()
                        && !alt_screen;
                    let allowed = quiescent && !hibernated_this_tick;
                    let transition = pane.lifecycle.evaluate(now, policy, allowed);
                    if allowed && transition == session_lifecycle::Transition::ToHibernated {
                        let text = pane.terminal.update(cx, |terminal, _| terminal.hibernate());
                        if let Some(text) = text {
                            hibernated_this_tick = true;
                            pane.idle_resources_released = true;
                            pane.poll_cache = None;
                            pane.screen_scratch = Vec::new();
                            pane.chat.view.borrow_mut().take();
                            pane.chat.focused_scrollbar.borrow_mut().take();
                            let rows = pane.chat.row_cache.borrow_mut().release_cached();
                            let persist = persist_scrollback.then(|| {
                                let counter = self.scrollback_generation.clone();
                                let generation = counter.load(Ordering::SeqCst);
                                (pane.uid.clone(), text, counter, generation)
                            });
                            cx.background_executor()
                                .spawn(async move {
                                    if let Some((uid, text, counter, generation)) = persist {
                                        Self::write_pane_scrollback(&uid, &text, &counter, generation);
                                    }
                                    drop(rows);
                                    session_lifecycle::return_free_pages();
                                })
                                .detach();
                            continue;
                        }
                    }
                    let bridge = if keep_warm != Some(pane.id)
                        && pane.chat.bridge.as_ref().is_some_and(ModelBridge::can_release_idle)
                    {
                        let bridge = pane.chat.bridge.take().unwrap();
                        if !pane.chat.bridge_needs_context
                            && let Some(id) = bridge.session_id()
                            && pane.chat.shob_session_id.as_ref() != Some(&id)
                        {
                            pane.chat.shob_session_id = Some(id);
                            session_changed = true;
                        }
                        pane.chat.bridge_model = None;
                        pane.chat.bridge_resume = None;
                        pane.chat.bridge_needs_context = true;
                        Some(bridge)
                    } else {
                        None
                    };
                    let rows = if !pane.idle_resources_released {
                        pane.idle_resources_released = true;
                        pane.terminal.update(cx, |terminal, _| {
                            terminal.release_idle_resources();
                        });
                        pane.chat.view.borrow_mut().take();
                        pane.chat.focused_scrollbar.borrow_mut().take();
                        pane.screen_scratch = Vec::new();
                        Some(pane.chat.row_cache.borrow_mut().release_cached())
                    } else {
                        None
                    };
                    if bridge.is_some() || rows.is_some() {
                        cx.background_executor()
                            .spawn(async move { drop((bridge, rows)) })
                            .detach();
                    }
                }
            }
        }
        session_changed
    }

    /// Mirror a pane's conversation name onto its session, so the sidebar names
    /// the agent by what it is working on. Panes without a conversation title
    /// (plain shells) keep the OSC-derived title.
    fn sync_session_title(&mut self, pane_id: usize) {
        let Some(&(p_idx, s_idx, _)) = self.pane_index.get(&pane_id) else {
            return;
        };
        let Some(session) = self
            .projects
            .get_mut(p_idx)
            .and_then(|project| project.sessions.get_mut(s_idx))
        else {
            return;
        };
        let primary = self
            .focused_pane_id
            .filter(|id| session.panes.iter().any(|pane| pane.id == *id))
            .or_else(|| {
                (session.kind == SessionKind::Agent)
                    .then(|| {
                        session
                            .panes
                            .iter()
                            .find(|pane| pane.one_mode && !pane.tool_panel && pane.chat.active)
                            .map(|pane| pane.id)
                    })
                    .flatten()
            })
            .or_else(|| session.pane_tree.as_ref().map(|tree| tree.first_leaf()))
            .or_else(|| session.panes.first().map(|pane| pane.id));
        if primary != Some(pane_id) {
            return;
        }
        let Some(title) = session
            .panes
            .iter()
            .find(|pane| pane.id == pane_id)
            .and_then(|pane| pane.chat.conversation_title())
            .map(str::to_string)
        else {
            return;
        };
        if session.title.as_str() == title {
            return;
        }
        session.title = SharedString::from(title);
        session.display_title = truncate_title(&session.title);
    }

    fn submit_local_desktop(
        &mut self,
        pane_id: usize,
        args: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::shob_runtime::local_desktop::Roster;

        if self.clear_data_running {
            return;
        }
        let Some(pane) = self.pane_mut(pane_id) else { return; };
        let Some(input) = pane.input_state.clone() else { return; };
        if !pane.chat.active || pane.chat.visible_running() || !pane.chat.follow_ups.is_empty()
            || pane.chat.native_follow_up.is_some() || !pane.attachments.is_empty()
        {
            window.push_notification(Notification::warning("Use @desktop separately in an idle chat without attachments."), cx);
            return;
        }
        let request = match pane.desktop_roster.prepare(args, pane.chat.plan_mode) {
            Ok(request) => request,
            Err(message) => {
                window.push_notification(Notification::info(message).id::<Roster>(), cx);
                return;
            }
        };
        let generation = pane.generation.clone();
        let target = cx.entity().downgrade();
        let handle = window.window_handle();
        let (cancel, cancelled) = smol::channel::bounded(1);
        pane.input_submitting = true;
        pane.input_cancel = Some(cancel);
        set_input_text(&input, String::new(), window, cx);
        cx.notify();

        // Never store window labels in a conversation, queued prompt or provider context.
        App::spawn(cx, async move |cx: &mut gpui::AsyncApp| {
            let result = smol::future::race(request.run(), async {
                let _ = cancelled.recv().await;
                Err("Desktop request stopped. Check the window before trying again.")
            }).await;
            let _ = handle.update(cx, |_, window, cx| {
                let _ = target.update(cx, |state, cx| {
                    let current = state.focused_pane_id == Some(pane_id)
                        && state.active_view == ActiveView::Workspace;
                    let Some(pane) = state.pane_mut(pane_id).filter(|p| p.generation == generation)
                    else { return; };
                    pane.input_submitting = false;
                    let cancelled = pane.input_cancel.take().is_some_and(|c| !c.is_empty());
                    cx.notify();
                    if !current || !pane.chat.active || cancelled {
                        return;
                    }
                    let note = match result.and_then(|reply| pane.desktop_roster.display(reply)) {
                        Ok(message) => Notification::new().title("Local desktop").message(message).autohide(false),
                        Err(error) => Notification::warning(error),
                    };
                    window.push_notification(note.id::<Roster>(), cx);
                });
            });
        }).detach();
    }

    fn submit_agent_prompt(&mut self, pane_id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.abort_dictation(pane_id);
        let browser_available =
            crate::browser_automation::SUPPORTED || self.browser_install.path().is_some();

        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        if pane.chat.has_inline_worker() || pane.clipboard_image_pending || pane.input_submitting {
            return;
        }
        if pane.chat.selected_model.as_ref().is_some_and(agent_auth::AgentModel::is_acp)
            && let Some(input) = pane.input_state.clone()
        {
            let command = input.read(cx).value().trim().to_owned();
            if let Some(level) = command_argument(&command, "/thinking").or_else(|| command_argument(&command, "/effort")) {
                let effort = self.acp_effort_for_pane(pane);
                let status = if level == "inherit" {
                    self.reset_picker_effort(pane_id, cx);
                    "Reasoning effort: agent default.".into()
                } else if let Some(choice) = effort.and_then(|effort| effort.choices.iter().find(|choice| choice.id == level)) {
                    let status = format!("Reasoning effort: {} (next prompt).", choice.name);
                    self.set_reasoning_effort(pane_id, level, cx);
                    status
                } else if let Some(effort) = effort.filter(|effort| effort.choices.len() > 1) {
                    let choices = effort.choices.iter().map(|choice| choice.id.as_str()).collect::<Vec<_>>().join("|");
                    format!("Usage: /thinking inherit|{choices}.")
                } else {
                    "The selected agent/model has not reported adjustable reasoning effort.".into()
                };
                input.update(cx, |state, cx| state.set_value("", window, cx));
                if let Some(pane) = self.pane_mut(pane_id) {
                    pane.chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Status, status)));
                }
                cx.notify();
                return;
            }
        }
        let cwd = self.agent_working_directory(pane);
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        let Some(input) = pane.input_state.clone() else {
            return;
        };
        let command = input.read(cx).value().trim().to_owned();
        if let Some(args) = crate::shob_runtime::local_desktop::command(&command) {
            self.submit_local_desktop(pane_id, args, window, cx);
            return;
        }
        if command == "@browser" {
            set_input_text(&input, "@browser ".into(), window, cx);
            return;
        }
        let native = !pane.chat.selected_model.as_ref().is_some_and(agent_auth::AgentModel::is_acp);
        if native && command_argument(&command, "/session")
            .and_then(|args| args.split_whitespace().next())
            .is_some_and(|verb| verb.eq_ignore_ascii_case("delete"))
        {
            if let Some(&(project, session, _)) = self.pane_index.get(&pane_id) {
                let id = self.projects[project].sessions[session].id;
                set_input_text(&input, String::new(), window, cx);
                self.confirm_thread_deletion(vec![id], window, cx);
            }
            return;
        }
        if matches!(command.as_str(), "/pin" | "/unpin") {
            if let Some(&(project, session, _)) = self.pane_index.get(&pane_id)
                && let Some(uid) = self.sidebar_thread_uid(project, session)
            {
                set_input_text(&input, String::new(), window, cx);
                if command == "/pin" || self.sidebar_threads.get(&uid).is_some_and(|state| state.pinned) {
                    self.toggle_sidebar_thread_pin(project, session, cx);
                }
            }
            return;
        }
        if command == "/retry" {
            let follow_up = pane.chat.recovery_prompts.turn.is_none();
            if Self::can_restore_interrupted_prompt(pane, follow_up) {
                set_input_text(&input, String::new(), window, cx);
                self.restore_interrupted_prompt(pane_id, follow_up, window, cx);
            } else {
                window.push_notification(Notification::new().message("No interrupted prompt to restore."), cx);
            }
            return;
        }
        if native && matches!(command.as_str(), "/move" | "/cd") {
            set_input_text(&input, String::new(), window, cx);
            self.choose_agent_folder(pane_id, cx);
            return;
        }
        if native && matches!(command.as_str(), "/fork" | "/btw") {
            let relation = if command == "/fork" { ThreadRelation::Fork } else { ThreadRelation::SideChat };
            match self.create_related_thread(pane_id, relation, cx) {
                Ok(id) => {
                    set_input_text(&input, String::new(), window, cx);
                    self.open_thread_pane(id, window, cx);
                }
                Err(error) => {
                    window.push_notification(Notification::new().message(error).with_type(NotificationType::Error), cx);
                }
            }
            return;
        }
        if command == "/rename" {
            if let Some(&(project, session, _)) = self.pane_index.get(&pane_id) {
                let id = self.projects[project].sessions[session].id;
                set_input_text(&input, String::new(), window, cx);
                self.start_thread_rename(id, true, window, cx);
            }
            return;
        }
        if let Some(body) = command_argument(&command, "/queue")
            .or_else(|| command.strip_prefix("->")).or_else(|| command.strip_prefix("=>"))
        {
            if body.trim().is_empty() {
                set_input_text(&input, "/queue ".into(), window, cx);
                return;
            }
            let result = crate::queued_prompts::split(body).and_then(|items| {
                let pending = pane.chat.follow_ups.len() + usize::from(pane.chat.native_follow_up.is_some());
                if pending + items.len() > 16 {
                    Err("Not enough space in the 16-message queue. Nothing was sent.")
                } else if pane.chat.plan_mode || !pane.attachments.is_empty()
                    || items.iter().any(|item| item.starts_with('/') || agent_bridge::has_browser_mention(item)
                        || crate::shob_runtime::local_desktop::command(item).is_some())
                {
                    Err("Queue plain text in chat mode without attachments, browser mentions or commands.")
                } else {
                    Ok(items)
                }
            });
            match result {
                Ok(items) => {
                    let start = !pane.chat.visible_running() && pane.chat.follow_ups.is_empty()
                        && pane.chat.native_follow_up.is_none() && !pane.chat.auth_refresh_pending
                        && !pane.chat.bridge.as_ref().is_some_and(ModelBridge::model_switch_in_progress);
                    pane.chat.follow_ups.extend(items.into_iter().map(str::to_owned));
                    pane.chat.follow_ups_collapsed = false;
                    set_input_text(&input, String::new(), window, cx);
                    if start {
                        pane.chat.follow_ups_paused = false;
                        self.send_queued_follow_up(pane_id, cx);
                    }
                    self.schedule_workspace_save(cx);
                    cx.notify();
                }
                Err(error) => {
                    window.push_notification(Notification::new().message(error).with_type(NotificationType::Error), cx);
                }
            }
            return;
        }
        if native && let Some(text) = command_argument(&command, "/steer") {
            if text.is_empty() {
                set_input_text(&input, "/steer ".into(), window, cx);
                return;
            }
            let result = if !pane.chat.running || pane.chat.native_follow_up.is_some() {
                Err("Steering needs a running turn without a pending native follow-up.")
            } else if !pane.attachments.is_empty() || text.starts_with('/') || text.len() > 64 * 1024
                || crate::shob_runtime::local_desktop::command(text).is_some()
            {
                Err("Steer with plain text up to 64 KiB, without attachments.")
            } else {
                Ok(())
            };
            let result = result.map_err(str::to_owned)
                .and_then(|()| self.thread_send(pane_id, text.to_owned(), true, cx));
            match result {
                Ok(_) => set_input_text(&input, String::new(), window, cx),
                Err(error) => {
                    window.push_notification(Notification::new().message(error).with_type(NotificationType::Error), cx);
                }
            }
            return;
        }
        match command.as_str() {
            "/settings" | "/hotkeys" | "/skills" | "/context" | "/export" | "/resume" | "/subagents" | "/stop" => {
                set_input_text(&input, String::new(), window, cx);
                match command.as_str() {
                    "/context" => self.show_context_tab(pane_id, window, cx),
                    "/export" => self.export_context(pane_id, window, cx),
                    "/resume" => self.open_sidebar_search(window, cx),
                    "/subagents" => self.show_subagents_tab(pane_id, window, cx),
                    "/stop" => {
                        if let Err(error) = self.stop_chat_turn(pane_id, cx) {
                            window.push_notification(Notification::new().message(error).with_type(NotificationType::Error), cx);
                        }
                    }
                    _ => {
                        match command.as_str() {
                            "/hotkeys" => self.settings_section = SettingsSection::Shortcuts,
                            "/skills" => self.settings_section = SettingsSection::Skills,
                            _ => {}
                        }
                        self.open_settings(window, cx);
                    }
                }
                return;
            }
            text if command_argument(text, "/compact").is_some() => {
                let result = if pane.chat.selected_model.as_ref().is_some_and(agent_auth::AgentModel::is_acp) {
                    Err("Context compaction is only available in native chat.".into())
                } else if pane.chat.running || !pane.chat.follow_ups.is_empty()
                    || pane.chat.native_follow_up.is_some() || pane.chat.auth_refresh_pending
                {
                    Err("Wait for the current turn and queued prompts to finish.".into())
                } else if pane.chat.bridge_needs_context || pane.chat.bridge_model != pane.chat.selected_model
                    || pane.chat.cwd.as_ref() != Some(&cwd)
                {
                    Err("Open an active native chat before compacting context.".into())
                } else if let Some(bridge) = &pane.chat.bridge {
                    bridge.compact_context(command_argument(text, "/compact").unwrap_or_default())
                } else {
                    Err("Open an active native chat before compacting context.".into())
                };
                let status = result.map_or_else(
                    |error| error,
                    |()| "Compacting context. Wait for Shob to finish before sending another prompt.".into(),
                );
                input.update(cx, |state, cx| state.set_value("", window, cx));
                pane.chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Status, status)));
                pane.chat.notify_content(cx);
                cx.notify();
                return;
            }
            "/plan" => {
                input.update(cx, |state, cx| state.set_value("", window, cx));
                self.toggle_plan_mode(pane_id, cx);
                return;
            }
            "/diff" => {
                input.update(cx, |state, cx| state.set_value("", window, cx));
                self.open_project_diff(pane_id, window, cx);
                return;
            }
            "/new" => {
                input.update(cx, |state, cx| state.set_value("", window, cx));
                let project_idx = self.projects.iter().position(|project| {
                    project
                        .sessions
                        .iter()
                        .any(|session| session.panes.iter().any(|pane| pane.id == pane_id))
                });
                if let Some(project_idx) = project_idx {
                    self.create_new_session_in_project(project_idx, window, cx);
                    cx.notify();
                }
                return;
            }
            "/help" | "/version" | "/copy" => {
                let status = match command.as_str() {
                    "/help" => chat_commands(native)
                        .map(|(name, description)| format!("{name} — {description}"))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    "/version" => format!("Shob {}", env!("CARGO_PKG_VERSION")),
                    _ => {
                        let reply = pane
                            .chat
                            .visible_messages()
                            .iter()
                            .rev()
                            .find(|message| {
                                message.role == ChatRole::Assistant && !message.text.is_empty()
                            })
                            .map(|message| message.text.clone());
                        if let Some(reply) = reply {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(reply));
                            "Copied the last assistant reply.".to_owned()
                        } else {
                            "No assistant reply to copy yet.".to_owned()
                        }
                    }
                };
                input.update(cx, |state, cx| state.set_value("", window, cx));
                pane.chat
                    .visible_messages_mut()
                    .push(Arc::new(ChatMessage::new(ChatRole::Status, status)));
                cx.notify();
                return;
            }
            _ => {}
        }
        let picker = ["/auth", "/login", "/logout", "/model", "/models", "/switch"].into_iter()
            .find_map(|name| command_argument(&command, name).map(|query| (name, query)));
        if let Some((name, query)) = picker {
            let page = if matches!(name, "/model" | "/models" | "/switch") {
                AgentDialogPage::Models
            } else {
                AgentDialogPage::Auth
            };
            input.update(cx, |state, cx| state.set_value("", window, cx));
            self.open_agent_auth(pane_id, page, window, cx);
            if name == "/switch" && let Some(auth) = self.pane_mut(pane_id).and_then(|pane| pane.chat.auth.as_mut()) {
                auth.temporary_model = true;
            }
            if !query.is_empty()
                && let Some(auth) = self.pane_ref(pane_id).and_then(|pane| pane.chat.auth.as_ref())
            {
                set_input_text(&auth.filter, query.to_owned(), window, cx);
            }
            return;
        }
        let mut prompt = input.read(cx).value().to_string();
        for attachment in &pane.attachments {
            if !prompt.is_empty() {
                prompt.push(' ');
            }
            prompt.push_str(&attachments::prompt_path(&attachment.path));
        }
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            return;
        }
        // Reasoning controls update the session before the next prompt.
        if trimmed == "/quick" || (!native && trimmed == "/fast") {
            input.update(cx, |state, cx| state.set_value("", window, cx));
            self.toggle_fast_mode(pane_id, cx);
            if !self.pane_ref(pane_id).is_some_and(|pane| pane.chat.supports_native_thinking()) {
                return;
            }
            let fast = self
                .pane_ref(pane_id)
                .map(|p| p.chat.fast_mode)
                .unwrap_or(true);
            let msg = if fast {
                "⚡ Fast mode enabled (reduced reasoning for rapid responses)."
            } else {
                "🧠 Using Shob’s default reasoning level."
            };
            if let Some(pane) = self.pane_mut(pane_id) {
                pane.chat
                    .visible_messages_mut()
                    .push(Arc::new(ChatMessage::new(ChatRole::Status, msg.into())));
                if let Some(log) = pane.chat.visible_conversation() {
                    log.append_local(ChatRole::Status, msg);
                }
            }
            cx.notify();
            return;
        }
        if let Some(level) = command_argument(trimmed, "/thinking").or_else(|| command_argument(trimmed, "/effort")) {
            let levels = pane.chat.selected_model.as_ref()
                .filter(|model| !model.is_acp())
                .map(|model| pane.chat.native_thinking_levels(model))
                .unwrap_or_default();
            let status = if levels.is_empty() {
                "The selected model does not advertise adjustable reasoning effort.".to_owned()
            } else if level != "inherit" && !levels.iter().any(|supported| supported == level) {
                format!("Usage: /thinking inherit|{}.", levels.join("|"))
            } else {
                let result = pane
                    .chat
                    .bridge
                    .as_mut()
                    .map(|bridge| bridge.set_thinking_level(level))
                    .unwrap_or(Ok(()));
                match result {
                    Ok(()) => {
                        pane.chat.thinking_override = Some(level.to_owned());
                        if let Some(model) = &pane.chat.selected_model {
                            pane.chat
                                .thinking_by_model
                                .insert(agent_model_selector(model), level.to_owned());
                        }
                        format!("Reasoning effort: {level}.")
                    }
                    Err(error) => format!("Could not set reasoning effort: {error}"),
                }
            };
            input.update(cx, |state, cx| state.set_value("", window, cx));
            pane.chat
                .messages
                .push(Arc::new(ChatMessage::new(ChatRole::Status, status)));
            self.schedule_workspace_save(cx);
            cx.notify();
            return;
        }
        if !pane.chat.plan_mode && !browser_available && agent_bridge::has_browser_mention(trimmed) {
            self.settings_section = SettingsSection::Browser;
            self.open_settings(window, cx);
            return;
        }
        if let Some(pane) = self.pane_ref(pane_id)
            && pane.chat.selected_model.as_ref().is_some_and(|model| !model.is_acp())
            && pane.attachments.iter().any(|attachment| attachment.rpc_mime.is_some())
        {
            let draft = input.read(cx).value().to_string();
            self.submit_native_image_prompt(pane_id, draft, prompt, cwd, window, cx);
            return;
        }
        let save_history = self.settings.restore.agent_history;
        let Some(pane) = self.pane_mut(pane_id) else { return; };
        if trimmed == "/follow-up" {
            set_input_text(&input, "/follow-up ".into(), window, cx);
            return;
        }
        if let Some(queued) = trimmed.strip_prefix("/follow-up ").map(str::trim) {
            if queued.is_empty() || queued.starts_with('/') || !pane.attachments.is_empty()
                || queued.len() > 64 * 1024 || agent_bridge::has_browser_mention(queued)
                || crate::shob_runtime::local_desktop::command(queued).is_some()
            {
                return;
            }
            let queued = queued.to_owned();
            if pane.chat.running && !pane.chat.plan_mode
                && pane.chat.staged_turn.is_none() && !pane.chat.stop_requested
                && !pane.chat.turn_cancelled
                && !pane.chat.auth_refresh_pending && pane.chat.cwd.as_ref() == Some(&cwd)
                && pane.chat.thread_origin.is_none() && pane.chat.thread_waiters.is_empty()
                && pane.chat.requests.is_empty()
                && pane.chat.selected_model == pane.chat.bridge_model
                && pane.chat.follow_ups.is_empty() && pane.chat.native_follow_up.is_none()
                && pane.chat.recovery_prompts.follow_up.is_none()
                // Shob follow-ups reuse the current turn's system prompt.
                && !stream_artifact::requests_format(&queued)
                && pane.chat.messages.iter().rev().find(|message| message.role == ChatRole::User)
                    .is_some_and(|message| !agent_bridge::has_browser_mention(&message.text)
                        && !stream_artifact::requests_format(&message.text))
                && pane.chat.bridge.is_some()
            {
                if save_history {
                    if Self::stage_native_follow_up(pane, queued, cx) {
                        input.update(cx, |state, cx| state.set_value("", window, cx));
                        self.schedule_workspace_save(cx);
                    }
                    cx.notify();
                    return;
                }
                if pane.chat.bridge.as_ref().unwrap().send_native_follow_up(&queued) {
                    pane.chat.recovery_prompts.follow_up = Some(conversations::RecoveryPrompts::text(&queued));
                    pane.chat.native_follow_up = Some(queued);
                    input.update(cx, |state, cx| state.set_value("", window, cx));
                    self.schedule_workspace_save(cx);
                    cx.notify();
                    return;
                }
            }
            if !pane.chat.visible_running() && !pane.chat.plan_mode && pane.chat.native_follow_up.is_none() {
                if self.start_agent_turn(pane_id, queued, cwd, cx) {
                    input.update(cx, |state, cx| state.set_value("", window, cx));
                }
                return;
            }
            if !pane.chat.plan_mode && pane.chat.follow_ups.len() + usize::from(pane.chat.native_follow_up.is_some()) < 16 {
                pane.chat.follow_ups.push_back(queued);
                pane.chat.follow_ups_collapsed = false;
                input.update(cx, |state, cx| state.set_value("", window, cx));
                self.schedule_workspace_save(cx);
                cx.notify();
            }
            return;
        }
        let switching = pane.chat.bridge.as_ref().is_some_and(ModelBridge::model_switch_in_progress);
        if pane.chat.visible_running() || switching {
            if pane.chat.plan_mode || pane.chat.follow_ups.len() + usize::from(pane.chat.native_follow_up.is_some()) >= 16 {
                return;
            }
            if switching && pane.chat.follow_ups.is_empty() {
                pane.chat.follow_ups_paused = false;
            }
            pane.chat.follow_ups.push_back(prompt);
            pane.chat.follow_ups_collapsed = false;
            pane.attachments.clear();
            input.update(cx, |state, cx| state.set_value("", window, cx));
            self.schedule_workspace_save(cx);
            cx.notify();
            return;
        }
        if self.start_agent_turn(pane_id, prompt, cwd, cx) {
            if let Some(pane) = self.pane_mut(pane_id) {
                pane.chat.list_state.follow_tail();
                pane.attachments.clear();
            }
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
    }

    fn stage_native_follow_up(pane: &mut TerminalPane, prompt: String, cx: &mut Context<Self>) -> bool {
        let log = pane
            .chat
            .conversation
            .get_or_insert_with(|| conversations::Log::open(&pane.uid, &pane.chat.conversation_key));
        pane.chat.recovery_prompts.follow_up = Some(conversations::RecoveryPrompts::text(&prompt));
        let write = match log.save_recovery(&pane.chat.recovery_prompts) {
            Ok(write) => write,
            Err(error) => {
                pane.chat.recovery_prompts.follow_up = None;
                pane.chat.recovery = Some(format!("Follow-up not sent: {error}"));
                return false;
            }
        };
        let id = pane.id;
        let generation = pane.generation.clone();
        let trace = pane.chat.bridge.as_ref().unwrap().trace_id();
        pane.chat.native_follow_up = Some(prompt);
        pane.chat.staged_follow_up = Some(cx.spawn(async move |this, cx| {
            let result = wait_for_turn_recovery(write).await;
            let _ = this.update(cx, |this, cx| {
                let Some(pane) = this.pane_mut(id).filter(|pane| {
                    pane.generation == generation && pane.chat.staged_follow_up.is_some()
                }) else {
                    return;
                };
                pane.chat.staged_follow_up = None;
                if result.is_ok() && pane.chat.running && !pane.chat.stop_requested
                    && !pane.chat.turn_cancelled && !pane.chat.auth_refresh_pending
                    && pane.chat.requests.is_empty()
                    && let Some(prompt) = pane.chat.native_follow_up.as_deref()
                    && pane.chat.bridge.as_ref().is_some_and(|bridge| {
                        bridge.trace_id() == trace && bridge.send_native_follow_up(prompt)
                    })
                {
                    return;
                }
                pane.chat.native_follow_up = None;
                pane.chat.follow_ups_paused = true;
                if let Err(error) = result {
                    pane.chat.recovery = Some(format!("Follow-up not sent: {error}"));
                }
                cx.notify();
            });
        }));
        true
    }

    fn submit_native_image_prompt(
        &mut self,
        pane_id: usize,
        draft: String,
        prompt: String,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_mut(pane_id) else { return; };
        if pane.chat.visible_running() || !pane.chat.follow_ups.is_empty() {
            Self::image_draft_error(pane, "Image attachments aren't queued. Send after pending turns finish.".into(), cx);
            return;
        }
        let images: Vec<_> = pane.attachments.iter()
            .filter(|file| file.rpc_mime.is_some())
            .take(attachments::MAX_RPC_IMAGES + 1)
            .cloned()
            .collect();
        let paths: Vec<_> = pane.attachments.iter().map(|file| file.path.clone()).collect();
        let model = pane.chat.selected_model.clone();
        let planning = pane.chat.plan_mode;
        let generation = pane.generation.clone();
        let conversation = pane.chat.conversation_key.clone();
        let Some(input) = pane.input_state.clone() else { return; };
        let window = window.window_handle();
        let target = cx.entity().downgrade();
        let (cancel, cancelled) = smol::channel::bounded(1);
        pane.input_submitting = true;
        pane.input_cancel = Some(cancel);
        cx.notify();
        App::spawn(cx, async move |cx: &mut gpui::AsyncApp| {
            // Cancellation stops dispatch even if the worker is still reading a bounded file.
            let prepared = smol::future::race(
                async { Some(smol::unblock(move || attachments::encode_rpc_images(&images)).await) },
                async { let _ = cancelled.recv().await; None },
            ).await;
            let _ = window.update(cx, |_, window, cx| {
                let _ = target.update(cx, |state, cx| {
                    let Some(pane) = state.pane_ref(pane_id).filter(|pane| pane.generation == generation)
                    else { return; };
                    let unchanged = pane.chat.active &&
                        !pane.chat.visible_running() && pane.chat.follow_ups.is_empty() &&
                        !pane.clipboard_image_pending && pane.chat.selected_model == model &&
                        pane.chat.plan_mode == planning && pane.chat.conversation_key == conversation &&
                        state.agent_working_directory(pane) == cwd &&
                        pane.input_state.as_ref() == Some(&input) &&
                        input.read(cx).value().as_ref() == draft.as_str() &&
                        pane.attachments.iter().map(|file| &file.path).eq(paths.iter());
                    let pane = state.pane_mut(pane_id).unwrap();
                    let cancelled_now = pane.input_cancel.take().is_some_and(|sender| !sender.is_empty());
                    pane.input_submitting = false;
                    cx.notify();
                    let Some(prepared) = prepared else { return; };
                    if cancelled_now {
                        return;
                    }
                    if !unchanged {
                        Self::image_draft_error(pane, "Image prompt changed while preparing. Review it and send again.".into(), cx);
                        return;
                    }
                    let images = match prepared {
                        Ok(images) => images,
                        Err(error) => {
                            Self::image_draft_error(pane, error, cx);
                            return;
                        }
                    };
                    let mode = if planning { agent_bridge::TurnMode::Plan } else { agent_bridge::TurnMode::Chat };
                    if state.start_agent_turn_with_images(pane_id, prompt, cwd, mode, images.into(), cx) {
                        if let Some(pane) = state.pane_mut(pane_id) {
                            pane.attachments.clear();
                        }
                        input.update(cx, |state, cx| state.set_value("", window, cx));
                    }
                });
            });
        }).detach();
    }

    fn image_draft_error(pane: &mut TerminalPane, error: String, cx: &mut Context<Self>) {
        pane.chat.visible_messages_mut().push(Arc::new(ChatMessage::new(ChatRole::Error, error)));
        pane.chat.notify_content(cx);
        cx.notify();
    }
}
