struct ChatWorkTimer {
    started_at: u64,
    color: Hsla,
    _ticker: gpui::Task<()>,
}

impl Render for ChatWorkTimer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let elapsed = chat_timestamp_ms()
            .unwrap_or(self.started_at)
            .saturating_sub(self.started_at);
        div()
            .flex_shrink_0()
            .whitespace_nowrap()
            .text_size(px(12.0))
            .text_color(self.color)
            .child(format!("({})", agent_appearance::work_duration(elapsed)))
    }
}

fn chat_needs_scroll_to_bottom(list: &ListState) -> bool {
    let at_end = list.is_scrolled_to_end();
    !list.is_following_tail() && at_end != Some(true)
}

const ACTIVITY_VIEWPORT_HEIGHT: Pixels = px(216.0);
const ACTIVITY_INLINE_ROWS: usize = 8;
const ACTIVITY_PREVIEW_ROWS: usize = 6;
const ACTIVITY_MIN_HIDDEN_ROWS: usize = 3;

fn hidden_activity_rows(count: usize) -> usize {
    let hidden = count.saturating_sub(ACTIVITY_PREVIEW_ROWS);
    if hidden >= ACTIVITY_MIN_HIDDEN_ROWS {
        hidden
    } else {
        0
    }
}

impl AppState {
    fn render_agent_chat_body(
        &self,
        pane: &TerminalPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let visible = pane.chat.visible_messages();
        if let Some(view) = &pane.chat.worker_view {
            let workers = subagent_chat::rows(visible);
            if let Some(worker) = workers
                .iter()
                .find(|row| row.index == view.index && row.worker.id == view.id)
            {
                return self.render_worker_view(pane, view, worker, window, cx);
            }
        }
        let pane_id = pane.id;
        if visible.is_empty() {
            return self.render_agent_welcome(pane_id, cx).h_full().into_any_element();
        }

        let running = pane.chat.visible_running();
        self.render_chat_transcript(
            pane_id,
            pane.chat.list_source(running),
            ("agent-chat", pane_id),
            "agent-chat",
            false,
            window,
            cx,
        )
    }

    fn render_agent_welcome(&self, pane_id: usize, cx: &App) -> gpui::Stateful<Div> {
        let foreground = self.tokens(cx).chat().foreground;
        let title = self.active_project().map_or_else(
            || "What should we work on?".to_owned(),
            |project| format!("What should we do in {}?", project.name),
        );
        div()
            .id(("agent-default-screen", pane_id))
            .debug_selector(|| "agent-default-screen".into())
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(14.0))
            .px(agent_appearance::GUTTER)
            .text_center()
            .text_color(foreground)
            .child(if let Some(bot) = self.bot_for_pane(pane_id) {
                bot_avatar::avatar(bot.avatar, px(40.0)).into_any_element()
            } else {
                svg()
                    .path("shob-agent-wordmark.svg")
                    .w_full()
                    .max_w(px(300.0))
                    .h(px(105.0))
                    .text_color(foreground)
                    .into_any_element()
            })
            .child(
                div()
                    .max_w(agent_appearance::COLUMN_WIDTH)
                    .text_size(px(27.0))
                    .line_height(px(32.0))
                    .child(title),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_chat_transcript(
        &self,
        pane_id: usize,
        source: ChatListSource<'_>,
        id: (&'static str, usize),
        debug_name: &'static str,
        worker: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let render_start = std::time::Instant::now();
        let tokens = self.tokens(cx);
        let agent_layout = self.pane_uses_agent_layout(pane_id);
        let conversation = source.conversation_key;
        let row_start = std::time::Instant::now();
        let activity_changed = source.row_cache.borrow().running != source.running;
        let row_cache = Self::build_chat_rows_from(&source);
        let cached = row_cache.borrow();
        let rows = &cached.rows;
        let active_row = cached.state.active_row;
        crate::stream_timing::record_since("ui.render_rows", row_start);

        let activity = match rows.last() {
            Some(ChatRow::Running(activity)) => Some(activity.clone()),
            _ => None,
        };
        let row_count = if worker {
            cached.list_item_count()
        } else {
            rows.len() - usize::from(activity.is_some())
        };
        let work_started_at = activity.as_ref().and_then(|_| {
            cached.state.turn_start.checked_sub(1)
                .and_then(|index| source.messages.get(index))
                .and_then(|message| message.source_timestamp)
        });
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(conversation, &mut hasher);
        source.sync_rows(row_count, std::hash::Hasher::finish(&hasher));
        if worker && activity_changed && row_count > 0 {
            source.remeasure_row(row_count - 1);
        }
        for index in source.dirty_messages.take() {
            if let Some(row) = rows.iter().position(|row| chat_row_contains(row, index)) {
                source.remeasure_row(row);
            }
        }
        if source.active_dirty.replace(false) {
            let latest_content = active_row.or_else(|| {
                rows.iter()
                    .rposition(|row| !matches!(row, ChatRow::Running(_)))
            });
            if source.activity_dirty.replace(false) {
                for (index, row) in rows.iter().enumerate().rev() {
                    if matches!(row, ChatRow::Message { message, .. } if message.role == ChatRole::User)
                    {
                        break;
                    }
                    // A section can fold or receive more output after the reply starts.
                    if (matches!(row, ChatRow::ToolGroup { .. } | ChatRow::Subagents { .. })
                        || matches!(row, ChatRow::Message { message, .. } if message.tool.as_ref().is_some_and(|tool| tool.expanded || tool.display.shell_command.is_some())))
                        && Some(index) != latest_content
                    {
                        source.remeasure_row(index);
                    }
                }
            }
            if let Some(row) = latest_content {
                source.remeasure_row(row);
            }
        }
        drop(cached);
        let host = UiHost::new(cx.weak_entity());
        let snapshot = Rc::new(ChatSnapshot {
            markdown: self.pane_ref(pane_id).map(|pane| {
                gpui_component::text::AgentMarkdownContext {
                    pane_id,
                    base: Arc::from(self.agent_working_directory_ref(pane)),
                }
            }),
            work_started_at,
            focused_layout: agent_layout,
            pane_id,
            conversation: conversation.into(),
            tokens,
            rows: row_cache,
            unready_row: std::cell::Cell::new(None),
            list_state: Some(source.list_state.clone()),
            preserve_anchor: !source.list_state.is_following_tail(),
            host,
        });
        let list_state = source.list_state.clone();
        let measurement = Rc::downgrade(&snapshot);
        list_state.set_item_measurement_readiness(move |index, _| {
            measurement.upgrade().is_none_or(|snapshot| snapshot.unready_row.get() != Some(index))
        });
        let view = window.current_view();
        let chat_view = div()
            .id(id)
            .debug_selector(move || debug_name.to_string())
            .size_full()
            .bg(tokens.chat().background)
            .flex()
            .justify_center()
            .on_scroll({
                let list = list_state.clone();
                move |event, _, cx| {
                    // The list consumes the wheel delta first. Keep an explicit move to the
                    // end pinned even if provisional Markdown grows on the next layout.
                    if event.delta.pixel_delta(px(20.0)).y < px(0.0)
                        && !list.is_following_tail()
                        && list.is_scrolled_to_end() == Some(true)
                    {
                        list.set_follow_mode(FollowMode::Tail);
                        cx.notify(view);
                    }
                }
            })
            .child(
                list(list_state.clone(), move |index, window, cx| {
                    Self::render_transcript_row(&snapshot, index, worker, window, cx)
                })
                .size_full(),
            );

        let previous_width = list_state.viewport_bounds().size.width;
        let show_jump = chat_needs_scroll_to_bottom(&list_state);
        let scroll_to_bottom_btn = if show_jump {
            let btn_id = if worker {
                ("subagent-scroll-to-bottom-btn", pane_id)
            } else {
                ("scroll-to-bottom-btn", pane_id)
            };
            Some(
                div()
                    .id(btn_id)
                    .debug_selector(|| "scroll-to-bottom-btn".to_string())
                    .absolute()
                    .bottom(px(if agent_layout { 10.0 } else { 16.0 }))
                    .when(worker && agent_layout, |button| {
                        button
                            .left(relative(0.5))
                            .ml(-px(16.0))
                            .size(px(32.0))
                            .justify_center()
                    })
                    .when(!worker && agent_layout, |button| {
                        button
                            .left(relative(0.5))
                            .ml(-px(64.0))
                            .w(px(128.0))
                            .justify_center()
                    })
                    .when(!agent_layout, |button| button.right(px(24.0)))
                    .when(!worker || !agent_layout, |button| {
                        button.gap(px(5.0)).px(px(10.0)).py(px(5.0))
                    })
                    .tab_index(0)
                    .cursor(CursorStyle::PointingHand)
                    .flex()
                    .items_center()
                    .rounded_full()
                    .bg(tokens.pane_header_bg)
                    .border_1()
                    .border_color(tokens.border)
                    .shadow_md()
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(tokens.text_primary)
                    .hover(|s| s.bg(tokens.sidebar_item_hover))
                    .child(
                        svg()
                            .path(if agent_layout {
                                "icons/arrow-down.svg"
                            } else {
                                "icons/chevron-down.svg"
                            })
                            .size(px(if worker && agent_layout { 16.0 } else { 11.0 }))
                            .text_color(tokens.text_primary),
                    )
                    .when(!worker || !agent_layout, |button| {
                        button.child(if worker { "Scroll to bottom" } else { "Jump to latest" })
                    })
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(if worker { "Scroll to bottom" } else { "Jump to latest" }).build(window, cx)
                    })
                    .on_key_down({
                        let list = list_state.clone();
                        move |event, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                list.set_follow_mode(FollowMode::Tail);
                                cx.notify(view);
                            }
                        }
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        {
                            let list = list_state.clone();
                            move |_, _, cx| {
                                cx.stop_propagation();
                                list.set_follow_mode(FollowMode::Tail);
                                cx.notify(view);
                            }
                        },
                    ),
            )
        } else {
            None
        };

        let scrollbar = (!agent_layout || worker).then(|| {
            let scrollbar = ChatScrollbarHandle {
                list: list_state.clone(),
                focused_track: None,
            }
            .element()
            .id(if worker {
                ("subagent-chat-scrollbar", pane_id)
            } else {
                ("agent-chat-scrollbar", pane_id)
            });
            let scrollbar = if agent_layout {
                scrollbar.scrollbar_show(gpui_component::scroll::ScrollbarShow::Always)
            } else {
                scrollbar
            };
            div().absolute().inset_0().child(scrollbar)
        });

        let status = activity.filter(|_| !worker).map(|activity| {
            div()
                .debug_selector(|| "agent-live-status".to_string())
                .w_full()
                .max_w(agent_appearance::COLUMN_WIDTH)
                .px(agent_appearance::GUTTER)
                .pb(px(6.0))
                .flex_shrink_0()
                .child(Self::render_chat_activity(
                    pane_id,
                    tokens,
                    work_started_at,
                    &activity,
                    false,
                    window,
                    cx,
                ))
        });
        crate::stream_timing::record_since("ui.render_chat", render_start);
        let transcript = div()
            .relative()
            .w_full()
            .flex_1()
            .min_h_0()
            .child(chat_view)
            .child(
                canvas(
                    move |_, window, cx| {
                        let width = list_state.viewport_bounds().size.width;
                        // GPUI discards offscreen height hints on the first layout and after a reflow.
                        let restore_hints = width > px(0.0)
                            && width != previous_width
                            && row_count > 0
                            && list_state.is_scrolled_to_end().is_none();
                        if restore_hints || chat_needs_scroll_to_bottom(&list_state) != show_jump {
                            window.defer(cx, move |_, cx| {
                                if restore_hints {
                                    list_state.with_uniform_item_height(CHAT_ROW_HEIGHT_HINT);
                                }
                                cx.notify(view);
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .children(scrollbar)
            .children(scroll_to_bottom_btn);
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .child(transcript)
            .children(status)
            .into_any_element()
    }

    fn build_chat_rows(
        chat: &PaneChat,
        running: bool,
    ) -> std::rc::Rc<std::cell::RefCell<ChatRowCache>> {
        Self::build_chat_rows_from(&chat.list_source(running))
    }

    fn build_chat_rows_from(
        source: &ChatListSource<'_>,
    ) -> std::rc::Rc<std::cell::RefCell<ChatRowCache>> {
        let visible = source.messages;
        let running = source.running;
        let mut cache = source.row_cache.borrow_mut();
        if cache.conversation.as_deref() != Some(source.conversation_key)
            || visible.len() < cache.message_count
            || cache.state.cursor > visible.len()
        {
            *cache = ChatRowCache {
                conversation: Some(source.conversation_key.to_owned()),
                dirty: true,
                workers_dirty: true,
                ..Default::default()
            };
        }
        let tail = visible
            .last()
            .map_or(0, |message| Arc::as_ptr(message) as usize);
        if !cache.dirty && (visible.len() != cache.message_count || tail != cache.tail) {
            let from = visible.len().min(cache.message_count).saturating_sub(1);
            cache.invalidate_from(from);
            cache.activity = None;
            if visible[from..].iter().any(|message| {
                message
                    .tool
                    .as_ref()
                    .is_some_and(|tool| !tool.workers.is_empty())
            }) {
                cache.invalidate_workers();
            }
        }
        if running != cache.running {
            let from = cache
                .state
                .last_assistant_row
                .and_then(|row| cache.checkpoints.get(row))
                .map_or(visible.len().saturating_sub(1), |checkpoint| {
                    checkpoint.cursor
                });
            cache.invalidate_from(from);
            cache.activity = None;
        }
        if !cache.dirty {
            return std::rc::Rc::clone(source.row_cache);
        }
        if cache.workers_dirty {
            cache.workers = subagent_chat::rows(visible)
                .into_iter()
                .map(|row| WorkerRowSnapshot {
                    index: row.index,
                    id: row.worker.id.clone(),
                    avatar: row.avatar,
                    title: row.worker.display_title(),
                    status: worker_status_label(row.worker.status_label()),
                })
                .collect();
            cache.workers_dirty = false;
        }
        cache.message_count = visible.len();
        cache.running = running;
        cache.tail = tail;
        cache.dirty = false;
        let ChatRowCache {
            rows,
            checkpoints,
            state,
            workers,
            activity,
            ..
        } = &mut *cache;
        #[cfg(test)]
        let kept_rows = rows.len();
        let ChatRowCheckpoint {
            mut cursor,
            mut turn_start,
            mut last_assistant_row,
            mut active_row,
            mut worked,
        } = *state;
        let mut worker_index = workers.partition_point(|worker| worker.index < cursor);
        while cursor < visible.len() {
            let checkpoint = ChatRowCheckpoint {
                cursor,
                turn_start,
                last_assistant_row,
                active_row,
                worked,
            };
            if worked.is_some_and(|range| cursor >= range.end) { worked = None; }
            let message = &visible[cursor];
            if message.worked_end > cursor && worked.is_none_or(|range| range.start != cursor) {
                let open = source.expanded_turns.get(source.conversation_key).is_some_and(|turns| turns.contains(&cursor));
                checkpoints.push(checkpoint);
                let details = &visible[cursor..message.worked_end];
                let (mut calls, mut failed, mut has_details) = (0, 0, false);
                let mut last_shell = None;
                let mut stopped = false;
                for (offset, detail) in details.iter().enumerate() {
                    has_details |= Some(cursor + offset) != message.worked_answer
                        && detail.role != ChatRole::Plan;
                    stopped |=
                        detail.role == ChatRole::Status && detail.text == STOPPED_TURN_STATUS;
                    if let Some(tool) = &detail.tool {
                        calls += if chat_batch::is_batch(&tool.name) { chat_batch::known_count(tool).unwrap_or(1) } else { 1 };
                        failed += tool.batch_result.as_ref().map_or(0, |result| result.failed_count())
                            .max(usize::from(tool.state == ToolState::Failed));
                        if !open && tool.display.shell_command.is_some() && !tool.output.is_empty() {
                            last_shell = Some(detail.clone());
                        }
                    }
                }
                let outcome = if stopped {
                    Some("Stopped")
                } else if message
                    .worked_answer
                    .is_some_and(|index| visible[index].role == ChatRole::Error)
                {
                    Some("Failed")
                } else {
                    None
                };
                rows.push(ChatRow::Worked {
                    start: cursor,
                    elapsed_ms: message.worked_ms,
                    outcome,
                    open,
                    has_details,
                    calls,
                    failed,
                    last_shell,
                });
                worked = Some(WorkedRange {
                    start: cursor,
                    end: message.worked_end,
                    answer: message.worked_answer,
                    open,
                });
                continue;
            }
            if let Some(range) = worked.filter(|range| !range.open && range.answer != Some(cursor) && message.role != ChatRole::Plan) {
                while cursor < range.end && range.answer != Some(cursor) && visible[cursor].role != ChatRole::Plan {
                    cursor += 1;
                }
                worker_index = workers.partition_point(|worker| worker.index < cursor);
                continue;
            }
            if message
                .tool
                .as_ref()
                .is_some_and(|tool| !tool.workers.is_empty())
            {
                let start = cursor;
                while cursor < visible.len()
                    && visible[cursor]
                        .tool
                        .as_ref()
                        .is_some_and(|tool| !tool.workers.is_empty())
                {
                    cursor += 1;
                }
                if worker_index < workers.len() && workers[worker_index].index < cursor {
                    let mut block = Vec::new();
                    while worker_index < workers.len() && workers[worker_index].index < cursor {
                        block.push(workers[worker_index].clone());
                        worker_index += 1;
                    }
                    if block.iter().any(WorkerRowSnapshot::is_active) {
                        active_row = Some(rows.len());
                    }
                    checkpoints.push(checkpoint);
                    rows.push(ChatRow::Subagents { start, rows: block });
                }
                continue;
            }
            if message.role == ChatRole::Thinking || (message.role == ChatRole::Tool
                && message.tool.as_ref().is_some_and(|tool| !chat_batch::is_batch(&tool.name)))
            {
                let start = cursor;
                let mut has_live_reasoning = false;
                let mut running_calls = 0;
                let mut failed_calls = 0;
                while let Some(message) = visible.get(cursor)
                    && worked.is_none_or(|range| cursor < range.end)
                {
                    if message.role == ChatRole::Thinking {
                        has_live_reasoning |= message.streaming;
                    } else if let Some(tool) = message.tool.as_ref().filter(|tool| {
                        message.role == ChatRole::Tool && tool.workers.is_empty() && !chat_batch::is_batch(&tool.name)
                    }) {
                        running_calls += usize::from(tool.state == ToolState::Running);
                        failed_calls += usize::from(tool.state == ToolState::Failed);
                    } else { break; }
                    cursor += 1;
                }
                let live = worked.is_none()
                    && running
                    && (has_live_reasoning || running_calls > 0 || cursor == visible.len());
                let open = live
                    || source
                        .expanded_tool_groups
                        .get(source.conversation_key)
                        .is_some_and(|groups| groups.contains(&start));
                if running && cursor == visible.len() {
                    active_row = Some(rows.len());
                }
                checkpoints.push(checkpoint);
                if cursor == start + 1 && (message.tool.is_some() || worked.is_some()) {
                    rows.push(ChatRow::Message {
                        index: start,
                        message: message.clone(),
                        live,
                        copy_range: None,
                    });
                } else {
                    let messages = &visible[start..cursor];
                    let (icon, label) = summarize_tool_activity(
                        messages
                            .iter()
                            .filter_map(|message| message.tool.as_ref())
                            .map(|tool| tool.display.view.title.as_str()),
                    );
                    rows.push(ChatRow::ToolGroup {
                        start,
                        messages: Arc::from(messages),
                        summary: ToolGroupSummary {
                            icon,
                            label: label.into(),
                            running: running_calls,
                            failed: failed_calls,
                        },
                        live,
                        open,
                    });
                }
                continue;
            }
            if message.role == ChatRole::User {
                turn_start = cursor + 1;
                last_assistant_row = None;
            }
            let copy_range = if message.role == ChatRole::Assistant && !message.text.is_empty() {
                if let Some(previous) = last_assistant_row
                    && let ChatRow::Message { copy_range, .. } = &mut rows[previous]
                {
                    *copy_range = None;
                }
                last_assistant_row = Some(rows.len());
                Some((turn_start, cursor))
            } else {
                None
            };
            let live = running && cursor + 1 == visible.len();
            if message.streaming
                || message
                    .tool
                    .as_ref()
                    .is_some_and(|tool| tool.state == ToolState::Running)
            {
                active_row = Some(rows.len());
            }
            checkpoints.push(checkpoint);
            rows.push(ChatRow::Message {
                index: cursor,
                message: Arc::clone(message),
                live,
                copy_range,
            });
            cursor += 1;
        }
        *state = ChatRowCheckpoint {
            cursor,
            turn_start,
            last_assistant_row,
            active_row,
            worked,
        };
        if running {
            if let Some(previous) = last_assistant_row
                && let ChatRow::Message { copy_range, .. } = &mut rows[previous]
            {
                *copy_range = None;
            }
            let activity = activity.get_or_insert_with(|| {
                let (label, failed) = chat_activity_label(visible);
                ChatActivity {
                    tooltip: chat_activity_tooltip(visible, &label).into(),
                    label: label.into(),
                    failed,
                }
            });
            checkpoints.push(*state);
            rows.push(ChatRow::Running(activity.clone()));
        }
        #[cfg(test)]
        {
            let built = rows.len() - kept_rows;
            cache.built_rows += built;
        }
        std::rc::Rc::clone(source.row_cache)
    }

    #[cfg(test)]
    fn render_chat_row(
        snapshot: &ChatSnapshot,
        index: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        Self::render_transcript_row(snapshot, index, false, window, cx)
    }

    fn render_transcript_row(
        snapshot: &ChatSnapshot,
        index: usize,
        worker: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let cached = snapshot.rows.borrow();
        let Some(row) = cached.rows.get(index) else {
            return div().into_any_element();
        };
        let tokens = snapshot.tokens;
        let measurement = ChatRowMeasurement {
            ready: std::cell::Cell::new(true),
            list_row: snapshot.list_state.as_ref().map(|list| (list, index, snapshot.preserve_anchor)),
        };
        let measurement_ready = Some(&measurement);
        let inner: AnyElement = match row {
            ChatRow::Worked {
                start,
                elapsed_ms,
                outcome,
                open,
                has_details,
                calls,
                failed,
                last_shell,
            } => {
                let start = *start;
                let pane_id = snapshot.pane_id;
                let mut label = match outcome {
                    Some(outcome) => elapsed_ms.map_or_else(
                        || (*outcome).to_owned(),
                        |elapsed| {
                            format!("{outcome} · {}", agent_appearance::work_duration(elapsed))
                        },
                    ),
                    None => elapsed_ms
                        .map_or_else(|| "Worked".to_string(), agent_appearance::worked_label),
                };
                if *calls > 0 {
                    label.push_str(&format!(" · {calls} tool {}", if *calls == 1 { "call" } else { "calls" }));
                }
                div()
                    .id(("worked-turn", start))
                    .debug_selector(move || format!("worked-turn-{start}"))
                    .w_full()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(tokens.chat().border)
                    .text_size(px(13.))
                    .text_color(tokens.text_secondary)
                    .when(*has_details, |header| {
                        header.tab_index(0).role(gpui::Role::Button).cursor_pointer()
                            .hover(move |style| style.text_color(tokens.chat().foreground))
                            .focus_visible(move |style| style.text_color(tokens.chat().foreground))
                            .on_mouse_down(MouseButton::Left, snapshot.host.listener(move |this, _: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.toggle_worked_turn(pane_id, start, cx);
                            }))
                            .on_key_down(snapshot.host.listener(move |this, event: &KeyDownEvent, _, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                    cx.stop_propagation();
                                    this.toggle_worked_turn(pane_id, start, cx);
                                }
                            }))
                    })
                    .child(div().debug_selector(|| "worked-turn-label".into()).min_w_0().truncate()
                        .when(*outcome == Some("Failed"), |label| label.text_color(tokens.block_failure))
                        .child(label))
                    .when(*failed > 0, |header| header.child(
                        div().flex_shrink_0().text_color(tokens.block_failure)
                            .child(format!("· {failed} failed")),
                    ))
                    .when(*has_details, |header| header.child(tool_activity_chevron(*open, tokens)))
                    .when_some(last_shell.as_ref().and_then(|message| message.tool.as_ref()), |header, tool| {
                        header
                            .when_some(tool_paint_marker(tool.id.as_deref(), false), |header, marker| header.relative().child(marker))
                            .when_some(shell_output_preview(tool, tokens), |header, preview| header.child(preview.text_size(px(12.0))))
                    })
                    .into_any_element()
            }
            ChatRow::Subagents { start, rows } => {
                let rendered = rows
                    .iter()
                    .map(|row| {
                        Self::render_worker_row(snapshot.pane_id, row, tokens, &snapshot.host)
                    })
                    .collect::<Vec<_>>();
                div()
                    .debug_selector({
                        let start = *start;
                        move || format!("subagent-list-{start}")
                    })
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .pb(px(10.0))
                    .border_b_1()
                    .border_color(tokens.border_subtle)
                    .child(
                        div()
                            .pb(px(7.0))
                            .text_size(px(14.0))
                            .text_color(tokens.text_muted)
                            .child("Subagents"),
                    )
                    .children(rendered)
                    .into_any_element()
            }
            ChatRow::ToolGroup {
                start,
                messages,
                summary,
                live,
                open,
            } => {
                let start = *start;
                let mut group = div().w_full().min_w_0().flex().flex_col();
                if !live {
                    let mut last_shell = None;
                    if !*open {
                        for tool in messages.iter().filter_map(|message| message.tool.as_ref()) {
                            if let Some(marker) = tool_paint_marker(tool.id.as_deref(), false) {
                                group = group.relative().child(marker);
                            }
                            if tool.display.shell_command.is_some() && !tool.output.is_empty() {
                                last_shell = Some(tool);
                            }
                        }
                    }
                    let pane_id = snapshot.pane_id;
                    group = group.child(
                        tool_activity_row(tokens)
                            .id(SharedString::from(format!("tool-group-{pane_id}-{start}")))
                            .debug_selector(move || format!("tool-group-{start}"))
                            .tab_index(0)
                            .hover(move |style| style.text_color(tokens.chat().foreground))
                            .focus_visible(move |style| style.text_color(tokens.chat().foreground))
                            .on_key_down(snapshot.host.listener(move |this, event: &KeyDownEvent, _, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                    cx.stop_propagation();
                                    this.toggle_chat_tool_group(pane_id, start, cx);
                                }
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                snapshot
                                    .host
                                    .listener(move |this, _: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_chat_tool_group(pane_id, start, cx);
                                    }),
                            )
                            .child(tool_activity_icon(summary.icon.clone()))
                            .child(div().min_w_0().truncate().child(summary.label.clone()))
                            .when(summary.failed > 0, |row| {
                                row.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_color(tokens.block_failure)
                                        .child(format!("· {} failed", summary.failed)),
                                )
                            })
                            .child(tool_activity_chevron(*open, tokens)),
                    );
                    if !*open
                        && let Some(preview) = last_shell.and_then(|tool| shell_output_preview(tool, tokens))
                    {
                        group = group.child(preview.pl(px(22.0)).text_size(px(12.0)));
                    }
                } else if summary.running > 1 || summary.failed > 0 {
                    group = group.child(
                        tool_activity_row(tokens)
                            .cursor(CursorStyle::Arrow)
                            .child(tool_activity_icon(summary.icon.clone()))
                            .child(div().min_w_0().truncate().child(summary.label.clone()))
                            .when(summary.failed > 0, |row| {
                                row.child(
                                    div()
                                        .text_color(tokens.block_failure)
                                        .child(format!("· {} failed", summary.failed)),
                                )
                            })
                            .when(summary.running > 0, |row| {
                                row.child(format!("· {} running", summary.running))
                            }),
                    );
                }
                if *open {
                    let hidden = if *live {
                        0
                    } else {
                        hidden_activity_rows(messages.len())
                    };
                    let overflow = (hidden > 0).then(|| {
                        window.use_keyed_state(
                            SharedString::from(format!(
                                "tool-overflow-{}-{}-{start}",
                                snapshot.pane_id, snapshot.conversation
                            )),
                            cx,
                            |_, _| false,
                        )
                    });
                    let show_all = overflow.as_ref().is_some_and(|state| *state.read(cx));
                    let visible = if show_all {
                        messages.len()
                    } else {
                        messages.len() - hidden
                    };
                    let details = if visible > ACTIVITY_INLINE_ROWS {
                        Self::render_activity_list(snapshot, start, messages.clone(), *live, window, cx)
                    } else {
                        div().w_full().min_w_0().flex().flex_col()
                            .when(!*live, |details| details.pl(px(22.0)))
                            .children(messages[..visible].iter().enumerate().map(
                                |(offset, message)| {
                                    Self::render_chat_message(
                                        message,
                                        ChatMessageOptions {
                                            pane_id: snapshot.pane_id,
                                            conversation: snapshot.conversation.as_ref(),
                                            index: start + offset,
                                            running: *live,
                                            copy_range: None,
                                        },
                                        &snapshot.host,
                                        ChatRenderContext {
                                            tokens,
                                            window,
                                            cx,
                                            measurement_ready,
                                            markdown: snapshot.markdown.as_ref(),
                                        },
                                    )
                                },
                            ))
                    };
                    if let Some(overflow) = overflow {
                        let list = snapshot.list_state.clone();
                        let view = window.current_view();
                        group = group.child(details).child(
                            div()
                                .id(("tool-overflow", start))
                                .debug_selector(move || format!("tool-overflow-{start}"))
                                .pl(px(22.0))
                                .child(
                                    Button::new("tool-overflow-toggle")
                                        .small()
                                        .ghost()
                                        .label(if show_all {
                                            "Show fewer calls".to_owned()
                                        } else {
                                            format!("Show {hidden} more")
                                        })
                                        .on_click(move |_, _, cx| {
                                            overflow
                                                .update(cx, |show_all, _| *show_all = !*show_all);
                                            if let Some(list) = &list {
                                                list.remeasure_items(index..index + 1);
                                            }
                                            cx.notify(view);
                                        }),
                                ),
                        );
                    } else if !*live && !cx.reduce_motion() {
                        use gpui::{Animation, AnimationExt};
                        group = group.child(div().id(("tool-details", start)).child(details.with_animation(
                            "tool-details-reveal",
                            Animation::new(std::time::Duration::from_millis(150))
                                .with_easing(gpui::ease_out_quint()),
                            |details, progress| details.opacity(0.55 + 0.45 * progress),
                        )));
                    } else {
                        group = group.child(details);
                    }
                }
                group.into_any_element()
            }
            ChatRow::Message {
                index,
                message,
                live,
                copy_range,
            } => Self::render_chat_message(
                message,
                ChatMessageOptions {
                    pane_id: snapshot.pane_id,
                    conversation: snapshot.conversation.as_ref(),
                    index: *index,
                    running: *live,
                    copy_range: *copy_range,
                },
                &snapshot.host,
                ChatRenderContext {
                    tokens,
                    window,
                    cx,
                    measurement_ready,
                    markdown: snapshot.markdown.as_ref(),
                },
            ),
            ChatRow::Running(activity) => Self::render_chat_activity(
                snapshot.pane_id,
                tokens,
                snapshot.work_started_at,
                activity,
                true,
                window,
                cx,
            )
            .into_any_element(),
        };
        snapshot.unready_row.set((!measurement.ready.get()).then_some(index));
        let live_tools = matches!(row, ChatRow::ToolGroup { live: true, .. });
        let focused_user = snapshot.focused_layout
            && matches!(row, ChatRow::Message { message, .. } if message.role == ChatRole::User);
        let row_gap = if focused_user {
            24.0
        } else if live_tools {
            0.0
        } else if matches!(row, ChatRow::Worked { .. } | ChatRow::ToolGroup { .. }) {
            14.0
        } else {
            12.0
        };
        let mut content = div()
            .debug_selector(|| "agent-chat-row".to_string())
            .w_full()
            .min_w_0()
            .max_w(agent_appearance::COLUMN_WIDTH)
            .px(agent_appearance::GUTTER)
            .font_family(cx.theme().font_family.clone())
            .text_size(agent_appearance::FONT_SIZE)
            .line_height(agent_appearance::LINE_HEIGHT)
            .text_color(tokens.chat().foreground)
            .when(focused_user, |row| row.pt(px(24.0)))
            .child(inner);
        // Standalone worker transcripts have no composer footer.
        if worker && let Some(ChatRow::Running(activity)) = cached.rows.get(index + 1) {
            content = content.flex().flex_col().gap(px(row_gap)).pb(px(12.0)).child(
                Self::render_chat_activity(
                    snapshot.pane_id,
                    tokens,
                    snapshot.work_started_at,
                    activity,
                    !snapshot.preserve_anchor,
                    window,
                    cx,
                ),
            );
        } else {
            content = content.pb(px(row_gap));
        }
        div()
            .w_full()
            .flex()
            .justify_center()
            // Keep the insets in the measured content so the scrollbar and wheel share endpoints.
            .when(index == 0, |row| row.pt(px(8.0)))
            .when(index + 1 == cached.list_item_count(), |row| row.pb(px(20.0)))
            .child(content)
            .into_any_element()
    }

    fn render_activity_list(
        snapshot: &ChatSnapshot,
        start: usize,
        messages: Arc<[Arc<ChatMessage>]>,
        live: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let pane_id = snapshot.pane_id;
        let conversation = snapshot.conversation.clone();
        let host = snapshot.host.clone();
        let markdown = snapshot.markdown.clone();
        let tokens = snapshot.tokens;
        let count = messages.len();
        let id = SharedString::from(format!("activity-list-{pane_id}-{conversation}-{start}"));
        let state = window
            .use_keyed_state(id.clone(), cx, |_, _| {
                let list = ListState::new(count, ListAlignment::Top, px(72.0))
                    .with_uniform_item_height(px(26.0));
                if live {
                    list.set_follow_mode(FollowMode::Tail);
                }
                list
            })
            .read(cx)
            .clone();
        let old = state.item_count();
        if old != count {
            state.splice(old.min(count)..old, count.saturating_sub(old));
        }
        let unready = Rc::new(std::cell::Cell::new(None));
        let item_unready = unready.clone();
        state.set_item_measurement_readiness(move |index, _| unready.get() != Some(index));
        let scrollbar = ChatScrollbarHandle {
            list: state.clone(),
            focused_track: None,
        }
        .element()
        .id("activity-scrollbar")
        .scrollbar_show(gpui_component::scroll::ScrollbarShow::Always);
        let measured_list = state.clone();
        let preserve_anchor = !state.is_following_tail();
        let keyboard_list = state.clone();
        let wheel_list = state.clone();
        let reflow_list = state.clone();
        let previous_width = state.viewport_bounds().size.width;
        let view = window.current_view();
        div()
            .w_full()
            .when(!live, |details| details.pl(px(22.0)))
            .child(
                div()
                    .id(id)
                    .debug_selector(|| "chat-activity-scroll".into())
                    .relative()
                    .h(ACTIVITY_VIEWPORT_HEIGHT)
                    .w_full()
                    .tab_index(0)
                    .aria_label("Tool activity")
                    .on_scroll(move |event, _, cx| {
                        if live
                            && event.delta.pixel_delta(px(20.0)).y < px(0.0)
                            && !wheel_list.is_following_tail()
                            && wheel_list.is_scrolled_to_end() == Some(true)
                        {
                            wheel_list.set_follow_mode(FollowMode::Tail);
                            cx.notify(view);
                        }
                        cx.stop_propagation();
                    })
                    .on_key_down(move |event, window, cx| {
                        let distance = match event.keystroke.key.as_str() {
                            "pageup" => -ACTIVITY_VIEWPORT_HEIGHT,
                            "pagedown" => ACTIVITY_VIEWPORT_HEIGHT,
                            _ => return,
                        };
                        keyboard_list.scroll_by(distance);
                        cx.stop_propagation();
                        window.refresh();
                    })
                    .child(
                        list(state, move |offset, window, cx| {
                            let measurement = ChatRowMeasurement {
                                ready: std::cell::Cell::new(true),
                                list_row: Some((&measured_list, offset, preserve_anchor)),
                            };
                            let row = Self::render_chat_message(
                                &messages[offset],
                                ChatMessageOptions {
                                    pane_id,
                                    conversation: &conversation,
                                    index: start + offset,
                                    running: live,
                                    copy_range: None,
                                },
                                &host,
                                ChatRenderContext {
                                    tokens,
                                    window,
                                    cx,
                                    measurement_ready: Some(&measurement),
                                    markdown: markdown.as_ref(),
                                },
                            );
                            item_unready.set((!measurement.ready.get()).then_some(offset));
                            div().w_full().pr(px(14.0)).child(row).into_any_element()
                        })
                        .size_full(),
                    )
                    .child(
                        canvas(
                            move |_, window, cx| {
                                let width = reflow_list.viewport_bounds().size.width;
                                if width > px(0.0)
                                    && width != previous_width
                                    && reflow_list.is_scrolled_to_end().is_none()
                                {
                                    let list = reflow_list.clone();
                                    window.defer(cx, move |_, cx| {
                                        list.with_uniform_item_height(px(26.0));
                                        cx.notify(view);
                                    });
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(div().absolute().inset_0().child(scrollbar)),
            )
    }

    fn render_chat_activity(
        pane_id: usize,
        tokens: ThemeTokens,
        work_started_at: Option<u64>,
        activity: &ChatActivity,
        animate: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let ChatActivity {
            label,
            tooltip,
            failed,
        } = activity;
        let failed = *failed;
        let timer = work_started_at.map(|started_at| {
            let color = tokens.text_muted;
            let timer = window.use_keyed_state(SharedString::from(format!("chat-work-timer-{pane_id}-{started_at}")), cx, |_, cx| {
                let executor = cx.background_executor().clone();
                let ticker = cx.spawn(async move |timer, cx| loop {
                    executor.timer(std::time::Duration::from_secs(1)).await;
                    if timer.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                });
                ChatWorkTimer { started_at, color, _ticker: ticker }
            });
            if timer.read(cx).color != color {
                timer.update(cx, |timer, cx| {
                    timer.color = color;
                    cx.notify();
                });
            }
            timer
        });
        div()
            .flex()
            .items_center()
            .w_full()
            .min_w_0()
            .gap(px(6.0))
            .py(px(2.0))
            .id(("agent-activity", pane_id))
            .debug_selector(|| "agent-activity".to_string())
            .tooltip({
                let tooltip = tooltip.clone();
                move |_, cx| {
                    cx.new(|_| gpui_component::tooltip::Tooltip::new(tooltip.clone()))
                        .into()
                }
            })
            .when(failed, |status| {
                status.child(
                    svg()
                        .path("icons/x.svg")
                        .size(px(14.0))
                        .text_color(tokens.block_failure),
                )
            })
            .when(!failed && animate && !cx.reduce_motion(), |status| {
                status.child(animated_agent_loader(
                    ("chat-activity-loader", pane_id),
                    tokens.text_muted,
                    window,
                    cx,
                ))
            })
            .when(!failed && !animate && !cx.reduce_motion(), |status| {
                use gpui::{Animation, AnimationExt};

                let color = tokens.text_muted;
                status.child(sidebar_loader(0.0, color).with_animation(
                    SharedString::from(format!("chat-activity-wave-{work_started_at:?}-{label}")),
                    Animation::new(std::time::Duration::from_millis(3250)).with_max_fps(15.0),
                    move |_, phase| sidebar_loader((phase * 5.0).rem_euclid(1.0), color),
                ))
            })
            .when(!failed && cx.reduce_motion(), |status| {
                status.child(sidebar_loader(0.0, tokens.text_muted))
            })
            .child(
                div()
                    .text_color(if failed {
                        tokens.block_failure
                    } else {
                        tokens.text_secondary
                    })
                    .text_size(px(13.0))
                    .min_w_0()
                    .truncate()
                    .child(label.clone()),
            )
            .children(timer)
    }

    fn open_project_script_form(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Script name"));
        let command =
            cx.new(|cx| InputState::new(window, cx).placeholder("Command, e.g. cargo test"));
        name.update(cx, |state, cx| state.focus(window, cx));
        self.project_script_form = Some((pane_id, name, command));
        cx.notify();
    }

    fn save_project_script(&mut self, cx: &mut Context<Self>) {
        let Some((pane, name, command)) = &self.project_script_form else {
            return;
        };
        let name = name.read(cx).value().trim().to_owned();
        let command = command.read(cx).value().trim().to_owned();
        if name.is_empty() || name.len() > 128 || command.is_empty() || command.len() > 4096 {
            return;
        }
        let Some(&(project, _, _)) = self.pane_index.get(pane) else {
            return;
        };
        let scripts = self
            .settings
            .project_scripts
            .entry(self.projects[project].path.clone())
            .or_default();
        if scripts.len() >= 32 {
            return;
        }
        scripts.push(settings::ProjectScript { name, command });
        self.project_script_form = None;
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn run_project_script(
        &mut self,
        source: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(&(project, _, _)) = self.pane_index.get(&source) else {
            return;
        };
        let Some(script) = self
            .settings
            .project_scripts
            .get(&self.projects[project].path)
            .and_then(|s| s.get(index))
            .cloned()
        else {
            return;
        };
        let next_id = self.next_id;
        self.create_project_session(project, SessionKind::Terminal, window, cx);
        if self.focused_pane_id != Some(next_id) {
            return;
        }
        let Some(input) = self.pane_ref(next_id).and_then(|p| p.input_state.clone()) else {
            return;
        };
        set_input_text(&input, script.command, window, cx);
        self.execute_pane_input(next_id, window, cx);
    }

    fn open_project_editor(
        &mut self,
        pane_id: usize,
        selected: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(directory) = self
            .pane_ref(pane_id)
            .map(|pane| self.agent_working_directory(pane))
        else {
            return;
        };
        let explicit_selection = selected.is_some();
        let preferred = selected.or_else(|| self.settings.preferred_editor.clone());
        self.editor_picker_open = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let (editors, result) = cx
                .background_executor()
                .spawn(async move {
                    let editors = Self::discover_project_editors();
                    let editor = Self::preferred_project_editor(&editors, preferred.as_deref());
                    let result = if let Some((name, executable)) = editor {
                        std::process::Command::new(executable)
                            .arg(&directory)
                            .spawn()
                            .map(|_| Some(name.clone()))
                    } else {
                        paths::open_in_file_manager(&directory).map(|_| None)
                    };
                    (editors, result)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.available_editors = editors;
                match result {
                    Ok(Some(name))
                        if explicit_selection || this.settings.preferred_editor.is_none() =>
                    {
                        this.settings.preferred_editor = Some(name);
                        this.schedule_workspace_save(cx);
                    }
                    Err(error) => window.push_notification(
                        Notification::new()
                            .title("Could not open project")
                            .message(error.to_string())
                            .with_type(NotificationType::Error),
                        cx,
                    ),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_project_editors(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let editors = cx
                .background_executor()
                .spawn(async { Self::discover_project_editors() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.available_editors = editors;
                cx.notify();
            });
        })
        .detach();
    }

    fn preferred_project_editor<'a>(
        editors: &'a [(String, PathBuf)],
        preferred: Option<&str>,
    ) -> Option<&'a (String, PathBuf)> {
        editors
            .iter()
            .find(|(name, _)| preferred == Some(name.as_str()))
            .or_else(|| editors.first())
    }
}
