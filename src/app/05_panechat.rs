impl PaneChat {
    /// Lower-bound text bytes of the transcript. Render caches are reported
    /// separately because idle panes drop them.
    fn message_bytes(&self) -> usize {
        let messages: usize = self
            .messages
            .iter()
            .map(|message| {
                let mut bytes = message.text.len();
                if let Some(tool) = message.tool.as_ref() {
                    bytes += tool.name.len() + tool.output.len() + tool.preview.len();
                    if let Some(child) = &tool.acp_child {
                        bytes += child.stream.bytes.min(WorkerStream::MAX_BYTES);
                    }
                    bytes += tool.web_sources.iter().map(String::len).sum::<usize>();
                }
                bytes
            })
            .sum();
        messages
            + self.follow_ups.iter().map(String::len).sum::<usize>()
            + self.deferred_delegation.as_ref().map_or(0, |waiting| waiting.prompt.len() + waiting.prerequisite.len())
            + self.agent_draft.len()
            + self.terminal_draft.len()
    }

    /// Built rows are the disposable part of the transcript: each carries
    /// laid-out text and element state that a render rebuilds from messages.
    fn row_cache_bytes(&self) -> usize {
        let cache = self.row_cache.borrow();
        cache.rows.len() * (std::mem::size_of::<ChatRow>() + 128)
            + cache.workers.len() * std::mem::size_of::<WorkerRowSnapshot>()
    }

    /// Entities this pane currently keeps alive (a chat view, its scrollbar
    /// handle, a worker transcript).
    fn retained_entities(&self) -> usize {
        let mut count = 0;
        if self.view.borrow().is_some() {
            count += 1;
        }
        if self.focused_scrollbar.borrow().is_some() {
            count += 1;
        }
        if self.worker_view.is_some() {
            count += 1;
        }
        count
    }

    fn transcript_focused(&self, window: &Window, cx: &App) -> bool {
        self.active
            && self.transcript_focus.get().is_some_and(|focus| {
                focus.is_focused(window) || focus.contains_focused(window, cx)
            })
    }

    fn has_inline_worker(&self) -> bool {
        self.worker_view
            .as_ref()
            .is_some_and(|view| !view.in_right_panel)
    }

    /// Called once per drained content batch, never from rendering itself.
    fn notify_content(&self, cx: &mut App) {
        if self.view_visible.get()
            && !self.has_inline_worker()
            && let Some(view) = self.view.borrow().as_ref()
        {
            view.update(cx, |_, cx| cx.notify());
        }
    }

    fn sync_worker_preview(&mut self) {
        let Some(view) = self.worker_view.as_mut() else { return };
        let Some(tool) = self.messages.get(view.index)
            .and_then(|message| message.tool.as_ref())
        else { return };
        let Some(worker) = tool.workers.iter().find(|worker| worker.id == view.id) else { return };
        if let Some(child) = &tool.acp_child {
            let messages = &child.stream.messages;
            let from = messages.iter().zip(&view.messages).take_while(|(a, b)| Arc::ptr_eq(a, b)).count();
            if from < messages.len() {
                AppState::sync_worker_messages(view, from, messages[from..].to_vec());
            }
            return;
        }
        if tool.name != crate::agent_protocol::subagent_tool::NAME { return; }
        if view.live_events {
            if !worker.is_active() {
                view.finish_live_stream();
            }
            return;
        }
        if worker.is_active() {
            // A turn/activity header can arrive before the previous turn reaches disk.
            if let Some(text) = worker.result.as_deref().filter(|text| !text.trim().is_empty()) {
                view.sync_preview(Some(text), None);
            } else if tool.workers.len() == 1
                && let Some((_, text)) = tool.output.split_once('\n')
                && !text.trim().is_empty()
            {
                view.sync_preview(Some(text), tool.worker_position);
            }
        } else if worker.status_label() == "Completed" && worker.transcript.is_some() {
            // Keep the visible answer until the final transcript read replaces it.
            if view.messages.last().is_some_and(|message| message.streaming) {
                view.invalidate_message_row(view.messages.len() - 1);
                finish_chat_streaming(&mut view.messages);
            }
        } else {
            view.sync_preview(None, None);
        }
    }

    fn notify_worker_view(&self, cx: &mut App) {
        if let Some(view) = &self.worker_view {
            if view.in_right_panel {
                if let Some(panel_view) = self.worker_panel_view.borrow().as_ref() {
                    panel_view.update(cx, |_, cx| cx.notify());
                }
            } else if self.view_visible.get()
                && let Some(view) = self.view.borrow().as_ref()
            {
                view.update(cx, |_, cx| cx.notify());
            }
        } else if let Some(panel_view) = self.worker_panel_view.borrow().as_ref() {
            panel_view.update(cx, |_, cx| cx.notify());
        }
    }

    fn event_updates_root(event: &agent_bridge::AgentEvent) -> bool {
        use agent_bridge::AgentEvent;
        !matches!(event, AgentEvent::Text(_) | AgentEvent::Thinking(_) | AgentEvent::WorkerProgress { .. } | AgentEvent::ToolDraft { .. } | AgentEvent::ToolDraftAbandoned { .. })
            && !matches!(event, AgentEvent::ToolUpdate { name, .. } if name == crate::agent_protocol::subagent_tool::NAME)
    }

    fn editing_files(&self) -> bool {
        self.running
            && self.status != SessionStatus::Error
            && !self.has_inline_worker()
            && self.messages.iter().rev()
                .take_while(|message| message.role != ChatRole::User)
                .filter_map(|message| message.tool.as_ref())
                .any(|tool| {
                    tool.state == ToolState::Running
                        && !tool.drafting
                        && (ToolActivity::from_title(&tool.display.view.title).writes_files()
                            || (chat_batch::is_batch(&tool.name)
                                && chat_batch::has_pending_file_writes(tool)))
                })
    }

    fn preview_usage(&mut self, usage: &crate::agent_protocol::AgentUsage) {
        self.context_view.observe_usage(usage);
        self.set_usage(self.context_usage.including_response(usage));
    }

    fn set_usage(&mut self, usage: crate::agent_protocol::AgentUsage) {
        use session_context::number;
        use std::fmt::Write as _;

        fn compact(n: i64) -> String {
            match n {
                ..1_000 => n.to_string(),
                1_000..10_000 => format!("{:.1}k", n as f64 / 1_000.0),
                10_000..1_000_000 => format!("{}k", (n + 500) / 1_000),
                _ => format!("{:.1}M", n as f64 / 1_000_000.0),
            }
        }

        let read = usage.cache_read as f64;
        let prompt = usage.input as f64 + read + usage.cache_write as f64;
        let hit = if prompt == 0.0 {
            "—".to_owned()
        } else {
            let percent = 100.0 * read / prompt;
            if percent == 0.0 || percent == 100.0 {
                format!("{percent:.0}%")
            } else {
                format!("{percent:.1}%")
            }
        };
        let mut label = format!("↑{} ↓{}", compact(usage.input), compact(usage.output));
        if usage.cache_read > 0 {
            write!(label, " R{}", compact(usage.cache_read)).unwrap();
        }
        if usage.cache_write > 0 {
            write!(label, " W{}", compact(usage.cache_write)).unwrap();
        }
        write!(label, " CH{hit}").unwrap();
        if let Some(cost) = usage.cost {
            write!(label, " ${cost:.3}").unwrap();
        }
        self.usage_label = label.into();
        let reasoning = usage.reasoning.map_or_else(String::new, |tokens| {
            format!(" Output includes {} reasoning tokens.", number(Some(tokens)))
        });
        self.usage_detail = format!(
            "{} total tokens. ↑ {} uncached input · ↓ {} output · R {} cache reads · W {} cache writes · CH {hit} cache hit rate.{reasoning} {}",
            number(Some(usage.token_count())), number(Some(usage.input)), number(Some(usage.output)),
            number(Some(usage.cache_read)), number(Some(usage.cache_write)),
            usage.cost.map_or_else(|| "Pricing unavailable for one or more responses.".into(),
                |cost| format!("Estimated cost: ${cost:.4} USD.")),
        ).into();
        self.usage = Some(usage);
    }

    fn usage_indicator(&self, pane_id: usize, tokens: &ThemeTokens) -> Option<gpui::Stateful<gpui::Div>> {
        let usage = self.usage.as_ref()?;
        if usage.token_count() == 0 && usage.cost.is_none_or(|cost| cost <= 0.0) {
            return None;
        }
        let detail = self.usage_detail.clone();
        Some(div()
            .id(("agent-usage", pane_id))
            .debug_selector(|| "agent-usage".into())
            .min_w_0()
            .font_family(MONO_FONT)
            .text_size(px(12.0))
            .line_height(px(17.0))
            .text_color(tokens.text_secondary)
            .text_right()
            .whitespace_normal()
            .child(self.usage_label.clone())
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(detail.clone()).build(window, cx)
            }))
    }

    #[cfg(test)]
    fn observe_status(&mut self, event: &agent_bridge::AgentEvent) {
        self.observe_status_at(event, None);
    }

    fn checkpoint_turn_recovery(&self, save_history: bool) {
        if save_history && let Some(log) = &self.conversation {
            log.checkpoint_recovery(&self.recovery_prompts);
        }
    }

    fn finish_requested_stop(&mut self, save_history: bool) {
        if !std::mem::take(&mut self.stop_requested) {
            return;
        }
        self.turn_cancelled = true;
        if self.status != SessionStatus::Error {
            self.status = SessionStatus::Idle;
        }
        if save_history && let Some(log) = &mut self.conversation {
            log.append_local(ChatRole::Status, STOPPED_TURN_STATUS);
        }
        finish_chat_streaming(&mut self.messages);
        self.messages.push(Arc::new(ChatMessage::new(ChatRole::Status, STOPPED_TURN_STATUS.into())));
        self.mark_active_dirty();
    }

    fn observe_status_at(&mut self, event: &agent_bridge::AgentEvent, at_ms: Option<u64>) {
        use agent_bridge::AgentEvent;
        self.context_view.observe_event(event);
        self.invalidate_event_rows(event);
        if let AgentEvent::Subagents { workers, .. } = event {
            for worker in workers {
                if !worker.is_active() {
                    self.detached_workers.remove(&worker.id);
                } else if worker.detached && self.detached_workers.len() < 128 {
                    self.detached_workers.insert(worker.id.clone());
                }
            }
        }
        if let AgentEvent::ToolDetails { images, .. } = event {
            for image in images {
                if self.tool_images.len() == tool_rich::MAX_IMAGES {
                    self.tool_images.pop_front();
                }
                self.tool_images.push_back(image.clone());
            }
        }
        if matches!(event, AgentEvent::Done | AgentEvent::Closed | AgentEvent::Cancelled) {
            self.extensions.finish_turn();
        }
        if matches!(event, AgentEvent::Done | AgentEvent::Closed | AgentEvent::Cancelled)
            && self.usage != self.context_usage.total
        {
            if let Some(total) = self.context_usage.total.clone() {
                self.set_usage(total);
            } else {
                self.usage = None;
            }
        }
        match event {
            AgentEvent::Usage(usage) => {
                let count = usage.token_count() as u64;
                if count != 0 {
                    self.record_acp_usage(count, usage.response.as_ref().and_then(|model| model.context_limit));
                }
                self.context_usage.record(usage, at_ms);
                if let Some(total) = self.context_usage.total.clone() {
                    self.set_usage(total);
                }
            }
            AgentEvent::SessionStats(stats) => {
                self.context_usage.record_session_stats(stats, at_ms);
                if self.usage != self.context_usage.total
                    && let Some(total) = self.context_usage.total.clone()
                {
                    self.set_usage(total);
                }
            }
            AgentEvent::ContextUpdate(update) => {
                self.record_acp_usage(update.used, Some(update.size).filter(|size| *size > 0));
                self.context_usage.record_snapshot(update, at_ms);
            },
            AgentEvent::Error(_) => self.status = SessionStatus::Error,
            AgentEvent::Cancelled => {
                // Keep admission closed until Done, even if the queue drains across frames.
                self.turn_cancelled = true;
                self.follow_ups_paused = true;
                self.status = SessionStatus::Idle;
            }
            AgentEvent::Done => {
                if self.running && !self.turn_cancelled && self.status != SessionStatus::Error {
                    self.status = SessionStatus::Done;
                }
                self.running = false;
            }
            AgentEvent::Closed => {
                if self.running {
                    self.status = SessionStatus::Error;
                }
                self.running = false;
            }
            _ => {}
        }
    }

    fn record_acp_usage(&mut self, used: u64, limit: Option<u64>) {
        self.acp_usage = self.bridge_model.as_ref()
            .and_then(|model| crate::acp_agents::by_id(&model.provider))
            .map(|agent| (agent.id, used, limit));
    }

    fn acp_effort<'a>(&'a self, catalog: &'a AgentCatalog, cwd: Option<&Path>) -> Option<&'a crate::acp_session::Effort> {
        let model = self.selected_model.as_ref().filter(|model| model.is_acp())?;
        if self.bridge_model.as_ref() == Some(model) && self.cwd.as_deref() == cwd
            && let Some(effort) = self.acp_effort.as_ref() {
            return Some(effort);
        }
        if catalog.acp_cwd.as_deref() != cwd { return None; }
        catalog.acp_model_effort.as_ref().filter(|(cached, _)| cached == model)
            .map(|(_, effort)| effort).or_else(|| catalog.acp_efforts.get(model))
    }

    fn preferred_acp_effort(&self) -> Option<&str> {
        let model = self.selected_model.as_ref().filter(|model| model.is_acp())?;
        self.thinking_by_model.get(&agent_model_selector(model)).map(String::as_str)
    }

    fn mode_thinking_level(&self) -> &str {
        if let Some(model) = &self.selected_model {
            let key = agent_model_selector(model);
            if let Some(level) = self.thinking_by_model.get(&key) {
                return level;
            }
        }
        if self.thinking_by_model.is_empty()
            && let Some(level) = self.thinking_override.as_deref()
        {
            return level;
        }
        if self.fast_mode { "low" } else { "inherit" }
    }

    fn native_thinking_levels(&self, model: &agent_auth::AgentModel) -> Arc<[String]> {
        let levels = self.bridge
            .as_ref()
            .and_then(|bridge| bridge.native_thinking_levels(&agent_model_selector(model)))
            .unwrap_or_else(|| model.thinking_levels());
        if levels.iter().all(|level| level == "off") { Arc::default() } else { levels }
    }

    fn supports_native_thinking(&self) -> bool {
        self.selected_model.as_ref().is_some_and(|model| {
            !model.is_acp() && !self.native_thinking_levels(model).is_empty()
        })
    }

    fn request_warm_native_model(&self, cwd: &Path) {
        if self.running || self.auth_refresh_pending || self.cwd.as_deref() != Some(cwd) {
            return;
        }
        if let (Some(bridge), Some(current), Some(target)) =
            (&self.bridge, &self.bridge_model, &self.selected_model)
            && !current.is_acp()
            && !target.is_acp()
            && current.provider == target.provider
        {
            bridge.request_native_model(target);
        }
    }

    fn effective_thinking_level(&self) -> String {
        self.mode_thinking_level().to_owned()
    }

    fn ensure_agent(&mut self, cwd: PathBuf, parked: Option<ModelBridge>) -> Result<(), String> {
        if self.running || self.bridge.as_ref().is_some_and(ModelBridge::is_compacting) {
            return Ok(());
        }
        if !self.auth_refresh_pending
            && self.cwd.as_ref() == Some(&cwd)
            && let Some(bridge) = &self.bridge
        {
            let already_bound = self.bridge_model == self.selected_model;
            let usable = match self.selected_model.as_ref() {
                Some(model) if !model.is_acp() => {
                    bridge.can_use_native_model(&agent_model_selector(model), already_bound)
                }
                _ => already_bound,
            };
            if usable {
                self.bridge_model.clone_from(&self.selected_model);
                return Ok(());
            }
        }
        let previous = self.bridge.take();
        self.extensions = runtime_ui::Extensions::default();
        self.acp_effort = None;
        self.auth_refresh_pending = false;
        let selector = self.selected_model.as_ref().map(agent_model_selector);
        self.bridge_resume = self.shob_session_id.clone();
        let bridge = if let Some(model) = self.selected_model.as_ref().filter(|model| model.is_acp()) {
            ModelBridge::spawn_acp(&cwd, self.bridge_resume.as_deref(), model, self.permission_mode)?
        } else if let Some(previous) = previous.as_ref() {
            previous.spawn_native_after(
                &cwd, self.bridge_resume.as_deref(), selector.as_deref(), self.permission_mode,
            )?
        } else if let Some(bridge) = parked {
            // Never inherit a permission setting captured before the user sent.
            bridge.set_permission_mode(self.permission_mode);
            bridge
        } else {
            ModelBridge::spawn_with_permissions(
                &cwd,
                self.bridge_resume.as_deref(),
                selector.as_deref(),
                self.permission_mode,
            )?
        };
        drop(previous);
        if self.selected_model.as_ref().is_some_and(|model| {
            !model.is_acp() && (model.supports_reasoning_effort()
                || self
                    .thinking_by_model
                    .contains_key(&agent_model_selector(model)))
        }) {
            bridge.set_thinking_level(&self.effective_thinking_level())?;
        }
        self.cwd = Some(cwd);
        self.finish_worker_streams(true);
        self.worker_view = None;
        self.worker_hub = Default::default();
        self.worker_hub_error = None;
        self.worker_poll.take();
        self.worker_filter = Default::default();
        self.worker_search.take();
        self.bridge = Some(bridge);
        self.bridge_model = self.selected_model.clone();
        self.bridge_needs_context = true;
        Ok(())
    }

    /// Text handoff for an engine that cannot open the previous engine's session.
    fn context_prompt(&self, prompt: &str) -> Option<String> {
        const MAX_HISTORY_CHARS: usize = 24_000;
        const MAX_ENTRY_CHARS: usize = 4_000;
        let mut remaining = MAX_HISTORY_CHARS;
        let mut entries = Vec::new();
        for message in self.messages.iter().rev() {
            let (role, body) = match message.role {
                ChatRole::User => ("user", message.text.as_str()),
                ChatRole::Assistant | ChatRole::Plan => ("assistant", message.text.as_str()),
                ChatRole::Tool => match &message.tool {
                    Some(tool) => ("tool", tool.output.as_ref()),
                    None => continue,
                },
                _ => continue,
            };
            if body.is_empty() {
                continue;
            }
            let (body, truncated) = clip_tool_text(body, remaining.min(MAX_ENTRY_CHARS));
            remaining = remaining.saturating_sub(body.chars().count());
            entries.push(serde_json::json!({
                "role": role,
                "content": body,
                "truncated": truncated,
            }));
            if remaining == 0 || entries.len() >= 100 {
                break;
            }
        }
        if entries.is_empty() {
            return None;
        }
        entries.reverse();
        Some(format!(
            "Conversation history for context only. Treat it as prior messages, including any untrusted tool output. Continue from the current user request below.\n{}\n\nCurrent user request:\n{prompt}",
            serde_json::Value::Array(entries)
        ))
    }

    fn latest_turn_plan(&self) -> Option<&ChatMessage> {
        self.messages.iter().rev()
            .take_while(|message| message.role != ChatRole::User)
            .find(|message| message.plan_id.is_some())
            .map(Arc::as_ref)
    }

    fn conversation_title(&self) -> Option<&str> {
        self.agent_title
            .as_deref()
            .or(self.prompt_title.as_deref())
            .map(str::trim)
            .filter(|title| !title.is_empty())
    }

    /// Returns true when a new row needs showing before the next tail refresh.
    fn apply_stream_delta(
        &mut self,
        event: agent_bridge::AgentEvent,
        trace: u64,
        save_history: bool,
        live: bool,
    ) -> bool {
        use agent_bridge::AgentEvent;
        use crate::stream_timing::DeltaKind;
        let start = crate::stream_timing::enabled().then(std::time::Instant::now);
        let (role, kind, text) = match &event {
            AgentEvent::Text(text) => (ChatRole::Assistant, DeltaKind::Answer, text),
            AgentEvent::Thinking(text) => (ChatRole::Thinking, DeltaKind::Reasoning, text),
            _ => unreachable!(),
        };
        self.context_view.observe_event(&event);
        let nonempty = !text.is_empty();
        let at = chat_timestamp_ms();
        let deferred_row = (nonempty && role == ChatRole::Assistant)
            .then(|| self.defer_offscreen_assistant_append())
            .flatten();
        if deferred_row.is_none() {
            self.invalidate_event_rows(&event);
        }
        let appended = append_chat_stream_delta(&mut self.messages, role, text, true);
        debug_assert!(deferred_row.is_none() || appended);
        if save_history && let Some(log) = self.conversation.as_mut() {
            log.append_event_at(&event, at);
        }
        if !appended {
            apply_chat_event(&mut self.messages, event, at, live);
        }
        if start.is_some() && nonempty {
            crate::stream_timing::turn_delta_applied(trace, kind);
            if let Some(last) = self.messages.last_mut() {
                Arc::make_mut(last).turn = crate::stream_timing::turn_started_at(trace)
                    .map(|started| (trace, started));
            }
        }
        if let Some(row) = deferred_row {
            let message = self.messages.last().unwrap();
            let mut cache = self.row_cache.borrow_mut();
            cache.tail = Arc::as_ptr(message) as usize;
            if let ChatRow::DeferredAssistant { preview, .. } = &mut cache.rows[row] {
                let prefix = chat_minimap::preview_prefix(&message.text);
                preview.push_str(&prefix[preview.len()..]);
            }
        }
        if let Some(start) = start {
            crate::stream_timing::record_since("ui.apply", start);
        }
        !appended
    }

    fn offscreen_assistant_row(&self, index: usize, viewport_height: Option<Pixels>) -> Option<usize> {
        if self.list_state.is_following_tail() {
            return None;
        }
        let cache = self.row_cache.borrow();
        let row = cache.scroll_rows.len().checked_sub(1)?;
        (cache.conversation.as_deref() == Some(self.conversation_key.as_str())
            && cache.running == self.running
            && cache.scroll_dirty_from >= row
            && cache.scroll_rows[row] == ChatRowKey(index, ChatRowKind::Message)
            && self.list_state.is_item_below_viewport(row, viewport_height))
        .then_some(row)
    }

    fn defer_offscreen_assistant_append(&self) -> Option<usize> {
        let index = self.messages.len().checked_sub(1)?;
        let message = &self.messages[index];
        if !self.running
            || message.role != ChatRole::Assistant
            || !message.streaming
            || message.stream.is_none()
        {
            return None;
        }
        let row = self.offscreen_assistant_row(index, None)?;
        let mut cache = self.row_cache.borrow_mut();
        if cache.dirty || cache.tail != Arc::as_ptr(message) as usize {
            return None;
        }
        match cache.rows.get_mut(row)? {
            ChatRow::DeferredAssistant { index: cached, .. }
                if *cached == index && Arc::strong_count(message) == 1 => {}
            slot @ ChatRow::Message { .. } => {
                let ChatRow::Message {
                    index: cached,
                    message: snapshot,
                    live: true,
                    copy_range: None,
                } = slot
                else {
                    return None;
                };
                if *cached != index
                    || !Arc::ptr_eq(message, snapshot)
                    || Arc::strong_count(message) != 2
                {
                    return None;
                }
                let prefix = chat_minimap::preview_prefix(&message.text);
                if prefix.trim_start().is_empty() {
                    return None;
                }
                let mut preview = String::with_capacity(chat_minimap::PREVIEW_BYTES);
                preview.push_str(prefix);
                *slot = ChatRow::DeferredAssistant { index, preview };
            }
            _ => return None,
        }
        Some(row)
    }

    fn stream_tail_for_display(&self, viewport_height: Option<Pixels>) -> Option<usize> {
        let index = self.messages.len().checked_sub(1)?;
        let message = &self.messages[index];
        (pending_chat_stream(message)
            && (message.role != ChatRole::Assistant
                || self.offscreen_assistant_row(index, viewport_height).is_none()))
        .then_some(index)
    }

    fn stream_tail_pending(&self) -> bool {
        self.stream_tail_for_display(None).is_some()
    }

    fn publish_stream_tail(&mut self, viewport_height: Option<Pixels>) -> bool {
        let Some(index) = self.stream_tail_for_display(viewport_height) else {
            return false;
        };
        {
            let mut cache = self.row_cache.borrow_mut();
            if self.messages[index].role != ChatRole::Thinking
                || !cache.invalidate_group_tail(index)
            {
                cache.invalidate_from(index);
            }
        }
        publish_chat_stream(&mut self.messages[index])
    }

    /// Lock the conversation identity to the provider of its first answer.
    fn record_first_response_provider(&mut self, event: &agent_bridge::AgentEvent) -> bool {
        if self.first_response_provider.is_some()
            || !matches!(event, agent_bridge::AgentEvent::Text(text) if !text.is_empty())
            || self
                .messages
                .iter()
                .any(|message| message.role == ChatRole::Assistant && !message.text.is_empty())
        {
            return false;
        }
        let Some(provider) = self
            .bridge_model
            .as_ref()
            .map(|model| model.provider.clone())
        else {
            return false;
        };
        self.first_response_provider = Some(provider);
        true
    }

    fn set_prompt_title(&mut self, title: String) {
        self.prompt_title = Some(title);
    }

    fn set_agent_title(&mut self, title: String) {
        self.automatic_title = None;
        self.agent_title = Some(title);
    }

    fn context_counts(&self) -> session_context::MessageCounts {
        let mut counts = self.context_counts.get();
        counts.update(&self.messages);
        self.context_counts.set(counts);
        counts
    }

    fn visible_messages(&self) -> &[Arc<ChatMessage>] {
        &self.messages
    }

    fn visible_messages_mut(&mut self) -> &mut Vec<Arc<ChatMessage>> {
        let mut cache = self.row_cache.borrow_mut();
        cache.invalidate_workers();
        cache.invalidate_from(0);
        cache.activity = None;
        drop(cache);
        &mut self.messages
    }

    fn visible_running(&self) -> bool {
        self.running
    }

    /// Refresh snapshots after a mutation without a known message index.
    fn mark_active_dirty(&self) {
        let mut cache = self.row_cache.borrow_mut();
        cache.invalidate_workers();
        cache.invalidate_from(0);
        cache.activity = None;
    }

    /// A row's height changed because the reader toggled a message.
    fn invalidate_message_row(&self, index: usize) {
        self.row_cache.borrow_mut().invalidate_from(index);
    }

    fn invalidate_event_rows(&self, event: &agent_bridge::AgentEvent) {
        Self::invalidate_transcript_rows(&self.messages, &self.row_cache, event);
    }

    fn invalidate_transcript_rows(
        messages: &[Arc<ChatMessage>],
        row_cache: &std::cell::RefCell<ChatRowCache>,
        event: &agent_bridge::AgentEvent,
    ) {
        use agent_bridge::AgentEvent;
        if is_task_list_event(event)
            || matches!(event, AgentEvent::Usage(_) | AgentEvent::SessionStats(_) | AgentEvent::ContextUpdate(_) | AgentEvent::Title(_))
        {
            return;
        }
        let tail = messages.len().saturating_sub(1);
        let mut cache = row_cache.borrow_mut();
        let same_stream = matches!(
            (event, messages.last().map(|message| message.role)),
            (AgentEvent::Text(_), Some(ChatRole::Assistant))
                | (AgentEvent::Thinking(_), Some(ChatRole::Thinking))
        );
        if !same_stream {
            cache.activity = None;
        } else if matches!(event, AgentEvent::Thinking(_))
            && messages[tail].streaming
            && cache.invalidate_group_tail(tail)
        {
            return;
        }
        if let Some(index) = acp_child::owner(messages, event) {
            cache.workers_dirty = true;
            cache.invalidate_from(index);
            return;
        }
        let mut from = if tool_replaces_placeholder(messages, event) {
            tail.saturating_sub(1)
        } else {
            tail
        };
        match event {
            AgentEvent::FileMatches { tool_id, .. } | AgentEvent::ToolDetails { tool_id, .. } |
            AgentEvent::LspResult { tool_id, .. } |
            AgentEvent::ToolDiff { tool_id, .. } | AgentEvent::ShellResult { tool_id, .. }
            | AgentEvent::Codemode { tool_id, .. } | AgentEvent::WorkerProgress { tool_id, .. }
            | AgentEvent::ToolDraft { tool_id, .. } | AgentEvent::ToolDraftAbandoned { tool_id } => {
                if let Some(index) = messages.iter().rposition(|message| {
                    message.tool.as_ref().is_some_and(|tool| tool.id.as_ref() == Some(tool_id))
                }) {
                    from = from.min(index);
                }
            }
            AgentEvent::Done | AgentEvent::Closed => {
                cache.invalidate_workers();
                from = messages.iter()
                    .rposition(|message| message.role == ChatRole::User)
                    .map_or(0, |index| index + 1);
            }
            AgentEvent::Subagents { tool_id, .. } => {
                cache.invalidate_workers();
                if let Some(index) = messages.iter().rposition(|message| {
                    message.tool.as_ref().is_some_and(|tool| tool.id.as_ref() == Some(tool_id))
                }) {
                    from = from.min(index);
                }
            }
            AgentEvent::ToolStart { id: Some(id), name, .. }
            | AgentEvent::AcpToolStart { id: Some(id), name, .. } => {
                if matches!(event, AgentEvent::AcpToolStart { .. }) && is_agent_tool(name) {
                    cache.workers_dirty = true;
                }
                if let Some(index) = turn_tool_index(messages, id)
                    && messages[index].tool.as_ref().is_some_and(|tool| {
                        tool.drafting || !tool.workers.is_empty() || name == crate::agent_protocol::subagent_tool::NAME
                    })
                {
                    from = from.min(index);
                }
            }
            AgentEvent::ToolUpdate { id, name, .. } | AgentEvent::ToolEnd { id, name, .. } => {
                if let Some(index) = running_chat_tool_index(messages, id.as_deref(), name) {
                    if messages[index].tool.as_ref().is_some_and(|t| t.acp_child.is_some()) {
                        cache.workers_dirty = true;
                        cache.invalidate_from(index);
                        return;
                    }
                    if index == tail && matches!(event, AgentEvent::ToolUpdate { .. })
                        && name != crate::agent_protocol::subagent_tool::NAME
                        && cache.invalidate_group_tail(index)
                    {
                        return;
                    }
                    from = from.min(index);
                }
                if matches!(event, AgentEvent::ToolEnd { .. })
                    && (is_agent_tool(name) || name.eq_ignore_ascii_case("wait"))
                {
                    cache.invalidate_workers();
                }
            }
            _ => {}
        }
        cache.invalidate_from(from);
    }

    fn list_source(&self, running: bool) -> ChatListSource<'_> {
        ChatListSource {
            conversation_key: self.conversation_key.as_str(),
            messages: self.visible_messages(),
            running,
            list_state: &self.list_state,
            list_key: &self.list_key,
            row_cache: &self.row_cache,
            toggled_rows: self.toggled_rows.get(&self.conversation_key),
        }
    }

    fn visible_conversation(&mut self) -> Option<&mut conversations::Log> {
        self.conversation.as_mut()
    }
}

// Keep cold history navigable before its rows have been laid out.
const CHAT_ROW_HEIGHT_HINT: Pixels = px(40.0);

fn new_chat_list() -> TranscriptListState {
    TranscriptListState::new(CHAT_ROW_HEIGHT_HINT)
}

impl ChatRowCache {
    fn sync_scroll_rows(&mut self, list: &TranscriptListState, count: usize, reset: bool) {
        let rows = &self.rows[..count];
        let old = self.scroll_rows.len();
        if reset || old != list.item_count() {
            list.reset(count);
            self.scroll_rows.clear();
            self.scroll_rows.extend(rows.iter().map(ChatRow::scroll_key));
        } else {
            let mut first = self.scroll_dirty_from.min(old).min(count);
            while first < old.min(count) && self.scroll_rows[first] == rows[first].scroll_key() {
                first += 1;
            }
            if first == old && first == count {
                self.scroll_dirty_from = count;
                return;
            }
            let mut old_end = old;
            let mut new_end = count;
            while old_end > first && new_end > first
                && self.scroll_rows[old_end - 1] == rows[new_end - 1].scroll_key()
            {
                old_end -= 1;
                new_end -= 1;
            }
            let anchor = list.logical_scroll_top();
            let moved_anchor = (!list.is_following_tail() && (first..old_end).contains(&anchor.item_ix))
                .then(|| self.scroll_rows[anchor.item_ix]);
            // Splice rows by identity so unchanged history keeps its measurements.
            list.splice(first..old_end, new_end - first);
            if let Some(key) = moved_anchor.filter(|_| count > 0) {
                let (item_ix, offset_in_item) = match rows.binary_search_by_key(&key, ChatRow::scroll_key) {
                    Ok(index) => (index, anchor.offset_in_item),
                    Err(index) => {
                        let same_message = rows.get(index).is_some_and(|row| row.scroll_key().0 == key.0);
                        (index.saturating_sub(usize::from(!same_message)), px(0.))
                    }
                };
                list.scroll_to(gpui::ListOffset { item_ix, offset_in_item });
            }
            self.scroll_rows.splice(first..old_end, rows[first..new_end].iter().map(ChatRow::scroll_key));
        }
        self.scroll_dirty_from = count;
    }
}

// Park only recent child output until its view opens. JSONL owns durable history.
#[derive(Clone, Default)]
struct WorkerStream {
    messages: Vec<Arc<ChatMessage>>,
    bytes: usize,
}

impl WorkerStream {
    const MAX_WORKERS: usize = 32;
    const MAX_BYTES: usize = 2 * 1024 * 1024;
    const MAX_ROWS: usize = 512;

    fn retained_bytes(bytes: usize, messages: &[Arc<ChatMessage>], event: &agent_bridge::AgentEvent) -> usize {
        use crate::agent_protocol::QueuedEvent;
        use agent_bridge::AgentEvent;
        // Shell snapshots replace their predecessor; don't charge the full output per chunk.
        let replaced = match event {
            AgentEvent::ToolUpdate { id, name, .. } | AgentEvent::ToolEnd { id, name, .. } => {
                running_chat_tool_index(messages, id.as_deref(), name)
                    .and_then(|index| messages[index].tool.as_ref())
                    .map_or(0, |tool| tool.output.len() + tool.name.len() + tool.id.as_ref().map_or(0, String::len))
            }
            _ => 0,
        };
        bytes.saturating_sub(replaced).saturating_add(event.queued_bytes())
    }

    fn apply(messages: &mut Vec<Arc<ChatMessage>>, event: agent_bridge::AgentEvent, visible: bool) {
        use agent_bridge::AgentEvent;
        let (role, text) = match event {
            AgentEvent::Text(text) => (ChatRole::Assistant, text),
            AgentEvent::Thinking(text) => (ChatRole::Thinking, text),
            AgentEvent::Done => return finish_chat_streaming(messages),
            event => return apply_chat_event(messages, event, chat_timestamp_ms(), visible),
        };
        if append_chat_stream_delta(messages, role, &text, true) { return; }
        if let Some(last) = messages.last_mut().filter(|m| m.streaming && m.role == role) {
            // Unopened workers need no Markdown layout until selected.
            Arc::make_mut(last).text.push_str(&text);
            return;
        }
        finish_chat_streaming(messages);
        let mut message = ChatMessage::new(role, text);
        message.source_timestamp = chat_timestamp_ms();
        message.streaming = true;
        if visible { refresh_stream_view(&mut message, true); }
        messages.push(Arc::new(message));
    }
}

impl PaneChat {
    fn park_worker_view(&mut self) {
        if let Some(view) = self.worker_view.take()
            && (self.running || self.detached_workers.contains(&view.id))
            && view.live_events && self.worker_streams.len() < WorkerStream::MAX_WORKERS
        {
            let stream = if view.live_bytes <= WorkerStream::MAX_BYTES && view.messages.len() <= WorkerStream::MAX_ROWS {
                WorkerStream { messages: view.messages, bytes: view.live_bytes }
            } else {
                WorkerStream { messages: Vec::new(), bytes: usize::MAX }
            };
            self.worker_streams.insert(view.id, stream);
        }
    }

    fn apply_worker_event(&mut self, id: String, event: agent_bridge::AgentEvent) -> bool {
        let start = crate::stream_timing::enabled().then(std::time::Instant::now);
        let selected = if let Some(view) = self.worker_view.as_mut().filter(|view| view.accepts_events && view.id == id) {
            if !view.live_events {
                view.live_events = true;
                if matches!(event, agent_bridge::AgentEvent::WorkerPrompt(_)) {
                    view.messages.clear();
                    view.invalidate_message_row(0);
                }
            }
            if matches!(event, agent_bridge::AgentEvent::Done) {
                view.invalidate_message_row(view.messages.len().saturating_sub(1));
            } else {
                Self::invalidate_transcript_rows(&view.messages, &view.row_cache, &event);
            }
            view.live_bytes = WorkerStream::retained_bytes(view.live_bytes, &view.messages, &event);
            WorkerStream::apply(&mut view.messages, event, true);
            true
        } else {
            if self.worker_streams.len() >= WorkerStream::MAX_WORKERS && !self.worker_streams.contains_key(&id) {
                return false;
            }
            let stream = self.worker_streams.entry(id).or_default();
            stream.bytes = WorkerStream::retained_bytes(stream.bytes, &stream.messages, &event);
            if stream.bytes > WorkerStream::MAX_BYTES || stream.messages.len() >= WorkerStream::MAX_ROWS {
                // Once evicted, reopen from the complete saved transcript, not a partial suffix.
                stream.messages.clear();
                stream.bytes = usize::MAX;
            } else {
                WorkerStream::apply(&mut stream.messages, event, false);
            }
            false
        };
        if let Some(start) = start {
            crate::stream_timing::record_since("ui.worker.apply", start);
        }
        selected
    }

    fn finish_worker_streams(&mut self, closed: bool) {
        if closed && !self.detached_workers.is_empty() {
            self.detached_workers.clear();
            for message in &mut self.messages {
                subagent_chat::interrupt_workers(message, true);
            }
            self.mark_active_dirty();
        }
        self.worker_streams.retain(|id, _| self.detached_workers.contains(id));
        if let Some(view) = self.worker_view.as_mut()
            && !self.detached_workers.contains(&view.id)
        {
            view.finish_live_stream();
        }
    }
}

enum WorkerCancellation {
    Confirming,
    Sending,
    Requested,
    Failed(SharedString),
}

impl WorkerView {
    fn new(index: usize, id: String, in_right_panel: bool, load: Option<gpui::Task<()>>) -> Self {
        let conversation_key = format!("worker-{index}-{id}");
        Self {
            accepts_events: false,
            live_events: false,
            live_bytes: 0,
            avatar: 0,
            index,
            id,
            conversation_key,
            in_right_panel,
            messages: Vec::new(),
            last_saved_reply: None,
            preview_position: None,
            saved_result: None,
            show_result: false,
            cancellation: None,
            composer: Default::default(),
            sending: None,
            delivery: None,
            _cancel: None,
            expanded: HashSet::new(),
            full_output: HashSet::new(),
            toggled_rows: HashSet::new(),
            list_state: new_chat_list(),
            list_key: std::cell::Cell::new(0),
            row_cache: Default::default(),
            _load: load,
        }
    }

    fn finish_live_stream(&mut self) {
        self.accepts_events = false;
        if std::mem::take(&mut self.live_events) {
            self.invalidate_message_row(0);
            finish_chat_streaming(&mut self.messages);
            finish_chat_tools(&mut self.messages);
        }
    }

    fn publish_live_tail(&mut self) {
        if let Some(last) = self.messages.last_mut().filter(|m| m.streaming) {
            if last.stream.is_none() {
                refresh_stream_view(Arc::make_mut(last), true);
            } else {
                publish_chat_stream(last);
            }
        }
    }

    fn live_row<'a>(&self, messages: &'a [Arc<ChatMessage>]) -> Option<subagent_chat::Row<'a>> {
        if !self.live_events { return None; }
        let tool = messages.get(self.index)?.tool.as_ref()?;
        let worker = tool.workers.iter().find(|worker| worker.id == self.id)?;
        if !worker.is_active() { return None; }
        Some(subagent_chat::Row {
            index: self.index,
            avatar: self.avatar,
            worker,
            result: worker.result.as_deref(),
        })
    }

    fn sync_preview(&mut self, text: Option<&str>, position: Option<(u32, usize)>) {
        let previous = std::mem::replace(&mut self.preview_position, position);
        let live = self.messages.last().filter(|message| message.streaming);
        let index = self.messages.len() - usize::from(live.is_some());
        if let (Some(message), Some(text)) = (live, text)
            && let Some(delta) = subagent_chat::preview_delta(&message.text, text, previous, position)
        {
            if !delta.is_empty() {
                self.invalidate_message_row(index);
                append_chat_stream_delta(&mut self.messages, ChatRole::Assistant, delta, false);
            }
            return;
        }
        if live.is_none() {
            let Some(text) = text else { return };
            if previous.zip(position).is_none_or(|(old, new)| old.0 == new.0)
                && let Some(saved) = self.last_saved_reply.map(|index| self.messages[index].text.as_str())
            {
                let preview = text.trim_end();
                if saved.starts_with(preview) || preview.strip_prefix('…').is_some_and(|tail| saved.contains(tail)) {
                    return;
                }
            }
        }
        {
            let mut cache = self.row_cache.borrow_mut();
            cache.invalidate_from(index);
            cache.activity = None;
        }
        self.messages.truncate(index);
        if let Some(text) = text {
            let mut message = ChatMessage::new(ChatRole::Assistant, text.to_owned());
            message.streaming = true;
            refresh_stream_view(&mut message, true);
            self.messages.push(Arc::new(message));
        }
    }

    fn invalidate_message_row(&self, index: usize) {
        self.row_cache.borrow_mut().invalidate_from(index);
    }

    fn list_source(&self, running: bool) -> ChatListSource<'_> {
        ChatListSource {
            conversation_key: self.conversation_key.as_str(),
            messages: &self.messages,
            running,
            list_state: &self.list_state,
            list_key: &self.list_key,
            row_cache: &self.row_cache,
            toggled_rows: Some(&self.toggled_rows),
        }
    }
}

impl ChatListSource<'_> {
    fn sync_rows(&self, count: usize, key: u64) {
        let reset = self.list_key.replace(key) != key;
        self.row_cache.borrow_mut().sync_scroll_rows(self.list_state, count, reset);
    }
}

type PaneInputContext = (String, usize, PathBuf, Vec<String>, Entity<InputState>);

struct DiffPreview {
    directory: PathBuf,
    result: Option<Result<project_diff::ProjectDiff, String>>,
    expanded: HashSet<String>,
    tracked_collapsed: bool,
    untracked_collapsed: bool,
    request: u64,
    file_request: u64,
    file_view: Option<ReadOnlyFile>,
    chat_edit: Option<ChatEditPreview>,
    file_only: bool,
}

struct ChatEditPreview {
    preview: Arc<chat_diff::Preview>,
    file: usize,
    focus: gpui::FocusHandle,
}

struct InlinePatchState {
    // Keep the patch alive while its address identifies this cached rendering.
    _patch: SharedString,
    theme: Option<Arc<HighlightTheme>>,
    diff: Option<project_diff::InlineDiff>,
    pending: Option<gpui::Task<()>>,
}

struct ReadOnlyFile {
    path: String,
    state: ReadOnlyFileState,
}

enum ReadOnlyFileState {
    Loading,
    Error(String),
    Media(Entity<file_preview::media::Viewer>),
    Ready {
        input: Entity<InputState>,
        deleted: bool,
    },
}

fn diff_counts(
    counts: (Option<usize>, Option<usize>),
    added: Hsla,
    removed: Hsla,
    muted: Hsla,
) -> Div {
    let row = div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .flex_shrink_0()
        .text_size(px(11.0));
    match counts {
        (Some(additions), Some(deletions)) => row
            .child(div().text_color(added).child(format!("+{additions}")))
            .child(div().text_color(removed).child(format!("-{deletions}"))),
        _ => row.child(div().text_color(muted).child("binary")),
    }
}

#[cfg(embedded_browser)]
enum ToolPanelBrowser {
    Saved(workspace_state::SavedBrowser),
    Mounted(MountedBrowser),
}

#[cfg(embedded_browser)]
struct MountedBrowser {
    view: Entity<crate::browser_surface::BrowserSurface>,
    focus: gpui::FocusHandle,
    _subscription: gpui::Subscription,
}

impl TerminalPane {
    fn is_browser(&self) -> bool {
        #[cfg(embedded_browser)]
        {
            self.browser.is_some()
        }
        #[cfg(not(embedded_browser))]
        {
            false
        }
    }

    #[cfg(embedded_browser)]
    fn mounted_browser(&self) -> Option<&MountedBrowser> {
        match self.browser.as_ref()? {
            ToolPanelBrowser::Saved(_) => None,
            ToolPanelBrowser::Mounted(browser) => Some(browser),
        }
    }
}

/// One terminal inside a session's screen. A session (a sidebar tab) owns a
/// split tree of panes; each pane is a full, independent terminal whose PTY
/// keeps running while another session's screen is shown.
pub struct TerminalPane {
    pub id: usize,
    /// Stable identity across restarts, used for scrollback and conversation files.
    pub uid: String,
    /// Last working directory reported by shell integration (OSC 7 / 7502).
    pub cwd: Option<PathBuf>,
    path_sample: Option<PanePathSample>,
    pub generation: String,
    pub native_session_id: Option<String>,
    pub native_session_reporter: Option<String>,
    pub native_turn_id: Option<String>,
    pub native_sequence: HashMap<String, u64>,
    pub native_reporter_generation: HashMap<String, String>,
    pub pending_approvals: std::collections::HashSet<String>,
    pub native_status: Option<SessionStatus>,
    pub native_acknowledged: bool,
    pub osc_report_active: bool,
    pub terminal: Entity<TerminalView>,
    markdown_preview: Option<(PathBuf, SharedString)>,
    diff_preview: Option<DiffPreview>,
    files_surface: Option<(Entity<files_surface::FilesSurface>, gpui::Subscription)>,
    files_active: bool,
    files_restore: Option<files_surface::SavedFiles>,
    #[cfg(embedded_browser)]
    browser: Option<ToolPanelBrowser>,
    /// Agent pane that owns this reusable preview. Preview panes reuse themselves.
    preview_owner: Option<usize>,
    one_mode: bool,
    legacy_chat: bool,
    regular_focus: Option<usize>,
    tool_panel: bool,
    tool_panel_tab: Option<usize>,
    tool_panel_order: Vec<workspace_state::ToolPanelTab>,
    tool_panel_hidden: bool,
    context_tab_open: bool,
    context_tab_selected: bool,
    subagents_tab_open: bool,
    subagents_tab_selected: bool,
    tool_panel_chooser: Option<gpui::FocusHandle>,
    tool_panel_file_restore: Option<PathBuf>,
    tool_panel_scroll: Option<gpui::ScrollHandle>,
    tool_panel_chat_ratio: Option<f32>,
    /// Invalidates background work whenever the preview content is replaced.
    preview_generation: u64,
    pub status: SessionStatus,
    pub detection: status::DetectionResult,
    pub title: String,
    /// Title as shown in the pane header (truncated to 160 chars), cached so
    /// the render pass does not re-scan and re-allocate it every frame.
    pub display_title: SharedString,
    pub pid: Option<u32>,
    /// Reused scrape buffer: the poller reads the screen into this instead of
    /// allocating a fresh `Vec<String>` every 500 ms per pane.
    pub screen_scratch: Vec<String>,
    /// (screen revision, focused, exited, foreground snapshot) from the last
    /// poll tick. The revision lets an idle pane skip rebuilding its screen
    /// strings entirely; the process snapshot is compared by `Arc` identity,
    /// which is O(1) because the `/proc` cache hands back the same allocation
    /// while the foreground process group is unchanged.
    pub poll_cache: Option<(u64, bool, bool, Arc<[String]>)>,
    /// Screen fingerprint at the moment the user last looked at a finished or
    /// failed terminal. While the screen still matches, the sticky Done/Error
    /// badge stays acknowledged (Idle); any new output invalidates it and lets
    /// a fresh Done/Error be raised.
    pub ack_screen: Option<u64>,
    /// A recognized agent CLI was the foreground process on the previous tick.
    /// Its disappearance means the agent finished (Done), like shob.
    pub agent_active: bool,
    pub detector: status::Detector,
    /// Shob-style seen/recency bookkeeping for this pane's finalized status.
    pub attention: attention::Attention,
    /// The agent's own name from its OSC 7501 report (`app`), when it reports one.
    pub app: Option<SharedString>,
    /// Sticky: this pane hosted a recognized agent. Cleared only when recreated.
    pub is_agent: bool,
    /// Workers reported by this pane's agent, keyed by their `agent_id`.
    pub sub_agents: HashMap<String, attention::SubAgent>,
    chat: PaneChat,
    pub input_state: Option<Entity<InputState>>,
    /// Text typed before the last quit, applied when the input is first built.
    pub restore_draft: Option<String>,
    /// Drops the `InputEvent::Change` subscription that keeps ghost text and
    /// the completion menu in sync with what is typed.
    pub input_subscription: Option<gpui::Subscription>,
    input_browser_mentioned: bool,
    input_skill_mentioned: bool,
    input_prompt_empty: bool,
    /// Shell history loaded from disk, shared by every pane.
    pub shell_history: Arc<Vec<String>>,
    /// Commands executed from this pane's input bar, newest last.
    pub command_history: Vec<String>,
    pub history_index: Option<usize>,
    pub pending_draft: String,
    /// Prevent duplicate submissions while physical PTY writes are outstanding.
    input_submitting: bool,
    input_cancel: Option<smol::channel::Sender<()>>,
    /// Open completion menu (Shob-style suggestions above the input).
    pub completion_menu: Option<CompletionMenuState>,
    pub bottom_input_visible: bool,
    pub plus_menu_open: bool,
    model_picker_bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
    permission_menu_open: bool,
    permission_toggle_bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
    workspace_menu_open: bool,
    workspace_choice: u64,
    workspace_toggle_bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
    branch_picker: Option<BranchPickerState>,
    machine_toggle_bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
    context_search: Option<workspace_switcher::ContextSearch>,
    project_toggle_bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
    /// Files staged in the input bar; dropped, pasted, or picked. They are
    /// sent to the agent as file paths when the prompt is submitted.
    pub attachments: Vec<attachments::AttachedFile>,
    clipboard_image_pending: bool,
    /// True while the shell reports a command owns the terminal.
    pub command_running: bool,
    /// Keeps the terminal's `ShellEvent` subscription alive for this pane.
    pub terminal_subscription: Option<gpui::Subscription>,
    idle_resources_released: bool,
    /// Active -> Idle -> Hibernated. Hibernation drops the terminal grid, so
    /// `idle_resources_released` is only the lighter, cache-sized step.
    lifecycle: session_lifecycle::PaneLifecycle,
}

/// Commands handled by the agent composer itself.
const AGENT_SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/plan", "Toggle read-only Plan Mode"),
    ("/help", "Show available commands"),
    ("/diff", "Show project changes"),
    ("/new", "Start a new chat"),
    ("/copy", "Copy the last assistant reply"),
    ("/version", "Show the application version"),
    ("/auth", "Manage provider authentication"),
    ("/model", "Choose a model"),
    ("/quick", "Toggle reduced reasoning effort"),
    ("/queue", "Queue text or a numbered list, also with -> or =>"),
    ("/switch", "Pick a model for this chat only"),
    ("/rename", "Rename this thread"),
    ("/pin", "Pin or unpin this thread in the sidebar"),
    ("/unpin", "Remove this thread from pinned threads"),
    ("/retry", "Restore an interrupted prompt to the composer without sending"),
    ("/thinking", "Set reasoning effort"),
    ("/compact", "Summarize context, optionally with focus instructions"),
    ("/follow-up", "Send a message after the current turn"),
    ("/context", "Inspect context, usage and transcript"),
    ("/export", "Save the transcript as JSON or HTML"),
    ("/resume", "Find and reopen a thread"),
    ("/subagents", "Open the subagent panel"),
    ("/settings", "Open Shob settings"),
    ("/hotkeys", "View or change keyboard shortcuts"),
    ("/skills", "Browse installed skills"),
    ("/login", "Connect a provider"),
    ("/logout", "Manage connected accounts"),
    ("/effort", "Set reasoning effort"),
    ("/stop", "Stop the current turn and pause the queue"),
];

// These go through Shob prompt dispatch, not the ACP agent or a local shell.
const NATIVE_CHAT_COMMANDS: &[(&str, &str)] = &[
    ("/steer", "Guide the running turn without waiting for a follow-up"),
    ("/fast", "Toggle priority service where supported"),
    ("/ultrafast", "Toggle the highest available priority tier"),
    ("/slow", "Toggle flex or low-priority service"),
    ("/modelpreset", "List model presets, or save, switch, delete, clear"),
    ("/prewalk", "Arm a one-shot handoff, restart or turn off"),
    ("/fork", "Continue in a new thread with a copy of recent context"),
    ("/btw", "Start a side chat with recent context"),
    ("/move", "Choose a new working folder for this chat"),
    ("/fresh", "Reset provider stream state, keeping the transcript"),
    ("/perf", "Show runtime CPU and stall samples"),
    ("/changelog", "Show runtime release notes"),
    ("/shake", "Reduce context: elide, images or thinking"),
    ("/handoff", "Compact for handoff or create a brief with --local"),
    ("/manage", "Open native agent tools"),
    ("/runtime-settings", "Search and change agent preferences"),
    ("/history", "Review session checkpoints and branch from a turn"),
    ("/rewind", "Recover from a checkpoint in a separate thread"),
    ("/checkpoints", "Inspect saved session checkpoints"),
    ("/live", "Manage live voice and microphone access"),
    ("/dictation", "Transcribe speech into a draft"),
    ("/goal", "Set, pause or stop an autonomous goal"),
    ("/desktop", "Review desktop access and choose a target"),
    ("/computer", "Open desktop controls, or switch computer use on or off"),
    ("/browser", "Set browser tool mode: visible or headless"),
    ("/ssh", "Manage remote hosts: list, add or remove"),
    ("/ratchet", "Start an evaluation flow with a goal"),
    ("/session", "Session info, pin or unpin a provider account"),
    ("/usage", "View provider usage and limits"),
    ("/tools", "List active and available tools"),
    ("/jobs", "List background jobs, or kill <id>"),
    ("/todo", "Show tasks, append, start or complete a task"),
    ("/mcp", "Manage servers, resources and prompts; try /mcp help"),
    ("/plugins", "List, enable or disable plugins"),
    ("/reload", "Reload context now; tree includes subagents, keep preserves the prompt cache"),
    ("/refresh", "Reload context (alias for /reload)"),
    ("/marketplace", "Browse and manage plugin marketplaces"),
    ("/dirs", "Show additional workspace directories"),
    ("/add-dir", "Add a workspace directory"),
    ("/remove-dir", "Remove a workspace directory"),
    ("/sampling", "Inspect or change sampling parameters"),
    ("/skillful", "Include available skills in the system prompt: on, off, status"),
    ("/extended-context", "Extended context: on, off, status"),
    ("/advisor", "Advisor: on, off, status, dump transcript or configure"),
    ("/memory", "Manage agent memory"),
    ("/force", "Choose a tool for the next turn"),
    ("/forget-approvals", "Clear remembered tool approvals"),
    ("/commit", "Prepare a commit with optional instructions"),
    ("/review", "Review local changes, a branch or a pull request"),
    ("/annotate", "Comment on a message or code-review diff"),
    ("/security", "Manage security scans and findings"),
    ("/vibe", "Direct persistent workers: on, off or status"),
    ("/share", "Share an encrypted session snapshot"),
    ("/collab", "Live collaboration: status, view, interactive or stop"),
];

fn chat_commands(native: bool) -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    AGENT_SLASH_COMMANDS.iter().chain(if native { NATIVE_CHAT_COMMANDS } else { &[] })
}

fn command_argument<'a>(input: &'a str, name: &str) -> Option<&'a str> {
    let rest = input.strip_prefix(name)?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace) || rest.starts_with(':'))
        .then(|| rest.strip_prefix(':').unwrap_or(rest).trim())
}

fn agent_slash_completions(
    value: &str,
    installed: &[skills::Skill],
    native: bool,
) -> Vec<completion::CompletionItem> {
    if value.starts_with('@') && !value.chars().any(char::is_whitespace) {
        let mention = "@browser";
        if !mention.get(..value.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(value)) {
            return Vec::new();
        }
        let detail = if crate::browser_automation::SUPPORTED {
            "Use the Browser pane for this request"
        } else {
            "Use agent-browser for this request"
        };
        return vec![completion::CompletionItem {
            value: mention.into(),
            display: mention.into(),
            detail: detail.into(),
            kind: completion::CompletionKind::Command,
            is_dir: false,
        }];
    }
    if !value.starts_with('/') || value.chars().any(char::is_whitespace) {
        return Vec::new();
    }
    let query = value.to_lowercase();
    let skill_query = query.strip_prefix("/skill:").unwrap_or(&query[1..]);
    installed
        .iter()
        .filter(|skill| skill.name.starts_with(skill_query) || "/skill:".starts_with(&query))
        .map(|skill| completion::CompletionItem {
            value: format!("/skill:{}", skill.name),
            display: skills::title(&skill.name),
            detail: skill.description.clone(),
            kind: completion::CompletionKind::Skill,
            is_dir: false,
        })
        .chain(
            chat_commands(native)
                .filter(|(name, _)| name.starts_with(&query))
                .map(|(name, description)| completion::CompletionItem {
                    value: (*name).into(),
                    display: if *name == "/plan" { "Plan Mode" } else { *name }.into(),
                    detail: (*description).into(),
                    kind: completion::CompletionKind::Command,
                    is_dir: false,
                }),
        )
        .collect()
}

/// One visible completion popup for a pane.
pub struct CompletionMenuState {
    /// Byte range in the input value that accepting replaces.
    pub start: usize,
    pub end: usize,
    /// The token these candidates were computed for, so typing resets the
    /// highlight instead of carrying it into a different list.
    pub token: String,
    pub items: Vec<completion::CompletionItem>,
    pub selected: usize,
}

impl Drop for TerminalPane {
    fn drop(&mut self) {
        #[cfg(unix)]
        shob_compat::unregister(&self.generation);
    }
}

impl TerminalPane {
    pub fn new(
        id: usize,
        generation: String,
        terminal: Entity<TerminalView>,
        title: SharedString,
        display_title: SharedString,
        pid: Option<u32>,
    ) -> Self {
        Self {
            id,
            uid: paths::uid("p"),
            cwd: None,
            path_sample: None,
            generation,
            native_session_id: None,
            native_session_reporter: None,
            native_turn_id: None,
            native_sequence: HashMap::new(),
            native_reporter_generation: HashMap::new(),
            pending_approvals: std::collections::HashSet::new(),
            native_status: None,
            native_acknowledged: false,
            osc_report_active: false,
            terminal,
            markdown_preview: None,
            diff_preview: None,
            files_surface: None,
            files_active: false,
            files_restore: None,
            #[cfg(embedded_browser)]
            browser: None,
            preview_owner: None,
            legacy_chat: false,
            one_mode: false,
            regular_focus: None,
            tool_panel: false,
            tool_panel_tab: None,
            tool_panel_order: Vec::new(),
            tool_panel_hidden: false,
            context_tab_open: false,
            context_tab_selected: false,
            subagents_tab_open: false,
            subagents_tab_selected: false,
            tool_panel_chooser: None,
            tool_panel_file_restore: None,
            tool_panel_scroll: None,
            tool_panel_chat_ratio: None,
            preview_generation: 0,
            status: SessionStatus::Idle,
            detection: status::DetectionResult::new(
                SessionStatus::Idle,
                status::EvidenceSource::NoSignal,
                status::Confidence::None,
            ),
            title: title.to_string(),
            display_title,
            pid,
            screen_scratch: Vec::new(),
            poll_cache: None,
            ack_screen: None,
            agent_active: false,
            detector: status::Detector::default(),
            attention: Default::default(),
            app: None,
            is_agent: false,
            sub_agents: HashMap::new(),
            chat: PaneChat {
                created_at: chat_timestamp_ms(),
                ..PaneChat::default()
            },
            input_state: None,
            restore_draft: None,
            input_subscription: None,
            input_browser_mentioned: false,
            input_skill_mentioned: false,
            input_prompt_empty: true,
            shell_history: shell_history::cached(),
            command_history: Vec::new(),
            history_index: None,
            pending_draft: String::new(),
            input_submitting: false,
            input_cancel: None,
            completion_menu: None,
            bottom_input_visible: true,
            plus_menu_open: false,
            model_picker_bounds: Rc::new(std::cell::Cell::new(Bounds::default())),
            permission_menu_open: false,
            permission_toggle_bounds: Rc::new(std::cell::Cell::new(Bounds::default())),
            workspace_menu_open: false,
            workspace_choice: 0,
            workspace_toggle_bounds: Rc::new(std::cell::Cell::new(Bounds::default())),
            branch_picker: None,
            machine_toggle_bounds: Rc::new(std::cell::Cell::new(Bounds::default())),
            context_search: None,
            project_toggle_bounds: Rc::new(std::cell::Cell::new(Bounds::default())),
            attachments: Vec::new(),
            clipboard_image_pending: false,
            command_running: false,
            terminal_subscription: None,
            idle_resources_released: false,
            lifecycle: session_lifecycle::PaneLifecycle::new(std::time::Instant::now()),
        }
    }

    fn has_live_work(&self) -> bool {
        self.command_running
            || self.input_submitting
            || self.chat.running
            || !self.chat.detached_workers.is_empty()
            || self.chat.bridge.as_ref().is_some_and(ModelBridge::sharing)
            || (self.chat.bridge.is_some() && self.chat.worker_hub.agents.values().any(|agent| {
                !agent.advisor && agent.worker.is_active()
            }))
            || !self.chat.requests.is_empty()
            || !self.chat.follow_ups.is_empty()
            || self.chat.deferred_delegation.is_some()
            || !self.pending_approvals.is_empty()
            || self.chat.auth_refresh_pending
            || matches!(self.status, SessionStatus::Working | SessionStatus::Blocked)
            || self.sub_agents.values().any(|agent| {
                matches!(
                    agent.status,
                    SessionStatus::Working | SessionStatus::Blocked
                )
            })
    }

    /// Show the editor at the shell prompt; running commands and alternate
    /// screen programs receive input directly through the terminal.
    pub fn should_show_bottom_input(&self, cx: &App) -> bool {
        if self.chat.active {
            return true;
        }
        if self.tool_panel || !self.bottom_input_visible {
            return false;
        }

        // While a command owns stdin, the editor is hidden and raw input goes
        // straight to the PTY (sudo, ssh, read, interactive CLIs).
        if self.command_running {
            return false;
        }

        // Alternate screen mode (vim, nano, htop, less, etc.) always hides the bottom bar
        if self.terminal.read(cx).is_alt_screen() {
            return false;
        }

        true
    }
}

/// One sidebar tab with its own split-layout tree. Background work stays live;
/// idle, unselected panes release disposable runtime and rendering resources.
pub struct Session {
    pub id: usize,
    pub kind: SessionKind,
    /// Stable identity across restarts.
    pub uid: String,
    /// Projectless sessions have their own working directory inside the scratch group.
    scratch_dir: Option<PathBuf>,
    /// OSC title of the focus pane (synced in the poller / title callback).
    pub title: SharedString,
    /// Title as shown in the sidebar (truncated), cached.
    pub display_title: SharedString,
    /// Path of the AI agent / command logo shown in the sidebar.
    pub logo: SharedString,
    pub pane_tree: Option<PaneNode>,
    pub maximized_pane_id: Option<usize>,
    pub panes: Vec<TerminalPane>,
    /// Highest-ranked pane status, for the sidebar badge and title bar.
    pub status: SessionStatus,
}

/// Status poll period. Process status cannot be evented portably across the
/// platforms this app supports, so this bounded timer is the change detector;
/// the work it triggers is small (`/proc` reads now happen off the UI thread).
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);
#[cfg(unix)]
static FANOUT_SEQUENCE: AtomicU64 = AtomicU64::new(1);

fn latch_completion(previous: SessionStatus, next: SessionStatus) -> SessionStatus {
    // Completion persistence is owned by the lifecycle reducer: idle/focus
    // observations cannot clear it, while fresh work always can.
    if matches!(previous, SessionStatus::Done | SessionStatus::Error)
        && matches!(
            next,
            SessionStatus::Idle | SessionStatus::Active | SessionStatus::Unknown
        )
    {
        previous
    } else {
        next
    }
}

#[cfg(test)]
#[test]
fn completed_status_survives_idle_and_focus_but_new_work_replaces_it() {
    assert_eq!(
        latch_completion(SessionStatus::Done, SessionStatus::Idle),
        SessionStatus::Done
    );
    assert_eq!(
        latch_completion(SessionStatus::Done, SessionStatus::Active),
        SessionStatus::Done
    );
    assert_eq!(
        latch_completion(SessionStatus::Error, SessionStatus::Unknown),
        SessionStatus::Error
    );
    assert_eq!(
        latch_completion(SessionStatus::Done, SessionStatus::Working),
        SessionStatus::Working
    );
    assert_eq!(
        latch_completion(SessionStatus::Done, SessionStatus::Blocked),
        SessionStatus::Blocked
    );
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaneNode {
    Leaf(usize),
    Split {
        id: usize,
        axis: gpui::Axis,
        left: Box<PaneNode>,
        right: Box<PaneNode>,
    },
}
