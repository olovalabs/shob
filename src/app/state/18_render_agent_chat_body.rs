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

fn chat_needs_scroll_to_bottom(list: &TranscriptListState) -> bool {
    !list.is_following_tail() && list.is_scrolled_to_end() == Some(false)
}

fn worker_detail(text: &str) -> Option<SharedString> {
    let prefix = &text[..text.floor_char_boundary(text.len().min(512))];
    let line = first_line(prefix).trim();
    (!line.is_empty()).then(|| clip_tool_text(line, 112).0.into())
}

fn worker_progress(tool: &ChatTool) -> Option<SharedString> {
    if tool.acp_child.is_some() { return None; }
    worker_detail(&tool.preview).or_else(|| worker_detail(&tool.display.view.subtitle))
}

impl AppState {
    fn render_agent_chat_body(
        &self,
        pane: &TerminalPane,
        minimap: &mut Option<Entity<ChatMinimap>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let visible = pane.chat.visible_messages();
        let pane_id = pane.id;
        if visible.is_empty() {
            minimap.take();
            return div()
                .relative()
                .size_full()
                .overflow_hidden()
                .children(self.welcome_background(pane_id, window, cx).map(|backdrop| match backdrop {
                    WelcomeBackdrop::Wallpaper(image) => image.render(pane_id, self.tokens(cx)),
                    WelcomeBackdrop::Layer(layer) => layer,
                }))
                .child(self.render_agent_welcome(pane_id, cx).h_full())
                .into_any_element();
        }

        let running = pane.chat.visible_running();
        self.render_chat_transcript(
            pane_id,
            pane.chat.list_source(running),
            ("agent-chat", pane_id),
            "agent-chat",
            false,
            Some(minimap),
            window,
            cx,
        )
    }

    fn welcome_background(
        &self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<WelcomeBackdrop> {
        if let Some(choice) = self.settings.welcome_wallpaper {
            self.loaded_wallpaper.set(Some(choice));
            let source = (choice, WALLPAPER_DISPLAY);
            let Some(image) = window.use_asset::<WallpaperAsset>(&source, cx)? else {
                let retry = wallpaper_source_path(choice).is_none().then(|| {
                    div()
                        .id(("welcome-wallpaper-retry", pane_id))
                        .absolute()
                        .right(px(16.0))
                        .bottom(px(16.0))
                        .child(
                            Button::new("retry-wallpaper")
                                .small()
                                .outline()
                                .label("Retry wallpaper download")
                                .on_click(move |_, window, cx| {
                                    cx.remove_asset::<WallpaperAsset>(&source);
                                    window.refresh();
                                }),
                        )
                });
                return retry.map(WelcomeBackdrop::Layer);
            };
            return Some(WelcomeBackdrop::Wallpaper(image));
        }
        let mode = self.settings.beautify;
        let layer = (mode != settings::Beautify::Off).then(|| {
            div()
                .id(("welcome-clouds", pane_id))
                .absolute()
                .inset_0()
                .debug_selector(|| "welcome-clouds".into())
                .child(beautify::layer(
                    mode,
                    self.tokens(cx).chat().background.l > 0.5,
                    pane_id,
                    window,
                    cx,
                ))
        });
        layer.map(WelcomeBackdrop::Layer)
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
                agent_appearance::content(div(), cx)
                    .when(!appearance::current(cx).full_width, |title| title.max_w(agent_appearance::COLUMN_WIDTH))
                    .text_size(agent_appearance::content_size(cx) * 1.8)
                    .line_height(relative(32. / 27.))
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
        minimap_slot: Option<&mut Option<Entity<ChatMinimap>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let render_start = std::time::Instant::now();
        let tokens = self.tokens(cx);
        let agent_layout = self.pane_uses_agent_layout(pane_id);
        let conversation = source.conversation_key;
        let row_start = std::time::Instant::now();
        let row_cache = Self::build_chat_rows_from(&source);
        let cached = row_cache.borrow();
        let rows = &cached.rows;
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
        drop(cached);
        let minimap = if let Some(slot) = minimap_slot {
            let has_multiple_prompts = {
                let mut cache = row_cache.borrow_mut();
                let cache = &mut *cache;
                let index = cache.minimap.get_or_insert_with(ChatMinimapIndex::default);
                index.sync(&cache.rows[..row_count]);
                index.prompts.len() >= 2
            };
            if has_multiple_prompts {
                let minimap = slot.get_or_insert_with(|| {
                    cx.new(|cx| ChatMinimap::new(row_cache.clone(), source.list_state.clone(), conversation, tokens, window, cx))
                });
                let viewport = minimap.update(cx, |minimap, cx| {
                    minimap.sync_context(conversation, tokens, cx);
                    minimap.viewport.clone()
                });
                Some((minimap.clone(), viewport, row_cache.clone()))
            } else {
                slot.take();
                None
            }
        } else {
            row_cache.borrow_mut().minimap.take();
            None
        };
        source.sync_rows(row_count, std::hash::Hasher::finish(&hasher));
        let host = UiHost::new(cx.weak_entity());
        let snapshot = Rc::new(ChatSnapshot {
            native: !worker && self.pane_ref(pane_id).is_some_and(|pane| {
                !pane.chat.selected_model.as_ref().is_some_and(agent_auth::AgentModel::is_acp)
            }),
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
            rows: row_cache,
            list_state: Some(source.list_state.clone()),
            preserve_anchor: !source.list_state.is_following_tail(),
            host,
        });
        let list_state = source.list_state.clone();
        let view = window.current_view();
        let use_focused_scrollbar = agent_layout && !worker;
        let focused_scrollbar = self
            .pane_ref(pane_id)
            .filter(|_| use_focused_scrollbar)
            .and_then(|pane| {
                let scrollbar = pane.chat.focused_scrollbar.borrow();
                Some((scrollbar.as_ref()?.entity_id(), pane.chat.scrollbar_metrics.clone()))
            });
        let has_minimap = minimap.is_some();
        let (minimap_view, minimap_geometry) = match minimap {
            Some((entity, viewport, rows)) => (Some(entity.clone()), Some((entity.entity_id(), viewport, rows))),
            None => (None, None),
        };
        let chat_view = div()
            .id(id)
            .debug_selector(move || debug_name.to_string())
            .size_full()
            .bg(tokens.chat().background)
            .flex()
            .justify_center()
            .when(has_minimap, |chat| {
                let list = list_state.clone();
                chat.px(chat_minimap::SIDE_INSET).on_scroll(move |event, _, cx| {
                    let distance = -event.delta.pixel_delta(px(20.)).y;
                    if distance != px(0.) {
                        if list.scroll_by(distance) {
                            cx.notify(view);
                        }
                        cx.stop_propagation();
                    }
                })
            })
            .child(transcript_list(list_state.clone(), move |index, window, cx| {
                Self::render_transcript_row(&snapshot, index, worker, window, cx)
            }));

        let show_jump = chat_needs_scroll_to_bottom(&list_state);
        let scroll_to_bottom_btn = if show_jump {
            let btn_id = if worker {
                ("subagent-scroll-to-bottom-btn", pane_id)
            } else {
                ("scroll-to-bottom-btn", pane_id)
            };
            let chat = tokens.chat();
            let button = div()
                    .id(btn_id)
                    .debug_selector(|| "scroll-to-bottom-btn".to_string())
                    .occlude()
                    .tab_index(0)
                    .role(gpui::Role::Button)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(32.0))
                    .aria_label("Scroll to end")
                    .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new("Scroll to end").build(window, cx))
                    .rounded_full()
                    .bg(chat.background)
                    .border_1()
                    .border_color(chat.border)
                    .shadow_md()
                    .themed_shadow(cx)
                    .text_size(px(12.0))
                    .text_color(chat.foreground)
                    .hover(|s| s.bg(tokens.sidebar_item_hover))
                    .focus_visible(move |s| s.border_color(chat.foreground))
                    .child(svg().path("icons/arrow-down.svg").size(px(16.0)).text_color(chat.foreground))
                    .on_key_down({
                        let list = list_state.clone();
                        move |event, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                list.follow_tail();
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
                                list.follow_tail();
                                cx.notify(view);
                            }
                        },
                    );
            Some(div().absolute().left_0().right_0().bottom(px(10.0)).flex().justify_center().child(button))
        } else {
            None
        };

        let scrollbar = (!use_focused_scrollbar).then(|| {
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
            agent_appearance::column(cx)
                .debug_selector(|| "agent-live-status".to_string())
                .pb(px(6.0))
                .flex_shrink_0()
                .child(Self::render_chat_activity(
                    ChatRowTarget {
                        pane_id,
                        worker: false,
                    },
                    tokens,
                    work_started_at,
                    &activity,
                    true,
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
                    move |bounds, _, cx| {
                        if let Some((entity, viewport, rows)) = &minimap_geometry {
                            let rows = rows.borrow();
                            if let Some(index) = &rows.minimap {
                                let geometry = ChatMinimapViewport::measure(
                                    bounds, &list_state, &index.prompts, appearance::current(cx).full_width,
                                );
                                if viewport.replace(geometry) != geometry {
                                    cx.notify(*entity);
                                }
                            }
                        }
                        if let Some((scrollbar, metrics)) = focused_scrollbar {
                            let geometry = (
                                list_state.scroll_px_offset_for_scrollbar(),
                                list_state.max_offset_for_scrollbar(),
                            );
                            if metrics.replace(geometry) != geometry {
                                cx.notify(scrollbar);
                            }
                        }
                        if chat_needs_scroll_to_bottom(&list_state) != show_jump {
                            cx.notify(view);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .children(scrollbar)
            .children(minimap_view.map(|minimap| {
                div().absolute().inset_0().child(minimap.cached(StyleRefinement::default().size_full()))
            }))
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

    fn worker_row_snapshots(rows: &[subagent_chat::Row<'_>]) -> Vec<WorkerRowSnapshot> {
        rows.iter()
            .map(|row| {
                let title = row.worker.display_title();
                let status = worker_status_label(row.worker.status_label());
                let review = row.result.filter(|_| row.worker.status_label() == "Completed")
                    .and_then(review::Report::parse);
                let detail = row.worker.activity.as_deref().and_then(worker_detail)
                    .or_else(|| row.result.filter(|_| review.is_none()).and_then(worker_detail));
                WorkerRowSnapshot {
                    index: row.index,
                    id: row.worker.id.clone(),
                    avatar: row.avatar,
                    inline_label: format!("{title} {status}").into(),
                    title,
                    status,
                    detail,
                    review,
                }
            })
            .collect()
    }

    #[cfg(test)]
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
        let same_conversation = cache.conversation.as_deref() == Some(source.conversation_key);
        if !same_conversation || visible.len() < cache.message_count || cache.state.cursor > visible.len() {
            let scroll_rows = if same_conversation {
                std::mem::take(&mut cache.scroll_rows)
            } else {
                Vec::new()
            };
            *cache = ChatRowCache {
                conversation: Some(source.conversation_key.to_owned()),
                scroll_rows,
                dirty: true,
                workers_dirty: true,
                ..Default::default()
            };
        }
        let tail = visible
            .last()
            .map_or(0, |message| Arc::as_ptr(message) as usize);
        if (!cache.dirty || cache.refresh_group_tail)
            && (visible.len() != cache.message_count || tail != cache.tail)
        {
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
        if cache.workers_dirty {
            let workers = Self::worker_row_snapshots(&subagent_chat::rows(visible));
            // A later wait can change the original launch, even across turns.
            if let Some((old, new)) = cache.workers.iter().zip(&workers).find(|(old, new)| {
                old.index != new.index || old.id != new.id || old.is_active() != new.is_active()
            }) {
                let from = old.index.min(new.index);
                cache.invalidate_from(from);
            } else if let Some(removed) = cache.workers.get(workers.len()) {
                let from = removed.index;
                cache.invalidate_from(from);
            }
            cache.workers = workers;
            cache.workers_dirty = false;
        }
        if !cache.dirty {
            return std::rc::Rc::clone(source.row_cache);
        }
        cache.message_count = visible.len();
        cache.running = running;
        cache.tail = tail;
        cache.dirty = false;
        let ChatRowCache {
            rows,
            checkpoints,
            state,
            activity,
            workers,
            refresh_group_tail,
            ..
        } = &mut *cache;
        #[cfg(test)]
        let kept_rows = rows.len();
        let ChatRowCheckpoint {
            mut cursor,
            mut turn_start,
            mut last_assistant_row,
            mut worked,
        } = *state;
        if std::mem::take(refresh_group_tail) {
            // All open calls share the group's checkpoint and keep their scroll keys.
            checkpoints.push(*checkpoints.last().expect("an open group has a header"));
            rows.push(ChatRow::ToolCall {
                index: cursor - 1,
                message: Arc::clone(&visible[cursor - 1]),
                live: true,
            });
        }
        while cursor < visible.len() {
            let checkpoint = ChatRowCheckpoint {
                cursor,
                turn_start,
                last_assistant_row,
                worked,
            };
            if worked.is_some_and(|range| cursor >= range.end) { worked = None; }
            let message = &visible[cursor];
            if message.worked_end > cursor && worked.is_none_or(|range| range.start != cursor) {
                checkpoints.push(checkpoint);
                let details = &visible[cursor..message.worked_end];
                let range = WorkedRange {
                    has_workers: details.iter().any(|detail| detail.tool.as_deref().is_some_and(ChatTool::is_worker_tool)),
                    start: cursor,
                    end: message.worked_end,
                    answer: message.worked_answer,
                    open: false,
                };
                let (mut calls, mut has_failure, mut has_details) = (0, false, false);
                let mut stopped = false;
                for (offset, detail) in details.iter().enumerate() {
                    has_details |= !range.visible_when_folded(cursor + offset, detail);
                    stopped |=
                        detail.role == ChatRole::Status && detail.text == STOPPED_TURN_STATUS;
                    if let Some(tool) = &detail.tool {
                        if let Some(report) = &tool.codemode_report {
                            calls += report.calls.len();
                            has_failure = has_failure || report.calls.iter().any(|call| {
                                call.state == crate::agent_protocol::CodemodeCallState::Failed
                            });
                        } else {
                            calls += if chat_batch::is_batch(&tool.name) { chat_batch::known_count(tool).unwrap_or(1) } else { 1 };
                            has_failure = has_failure || tool.state == ToolState::Failed
                                || tool.batch_result.as_ref().is_some_and(|result| result.failed_count() > 0);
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
                // Only fold successful work with a final answer. Never hide an unanswered turn.
                let expanded = outcome.is_some() || has_failure || message.worked_answer != Some(message.worked_end - 1);
                let toggled = source.toggled_rows.is_some_and(|keys| keys.contains(&ChatRowKey(cursor, ChatRowKind::Worked)));
                let open = expanded != toggled;
                rows.push(ChatRow::Worked {
                    start: cursor,
                    elapsed_ms: message.worked_ms,
                    report: message.worked_report.clone(),
                    outcome,
                    open,
                    has_details,
                    calls,
                });
                worked = Some(WorkedRange { open, ..range });
                continue;
            }
            if let Some(range) = worked.filter(|range| !range.open && !range.visible_when_folded(cursor, message)) {
                while cursor < range.end && !range.visible_when_folded(cursor, &visible[cursor]) {
                    cursor += 1;
                }
                continue;
            }
            let read_end = worked.map_or(visible.len(), |range| range.end);
            if message.tool.as_deref().is_some_and(ChatTool::is_worker_tool) {
                let start = cursor;
                cursor += 1;
                while cursor < read_end && visible[cursor].tool.as_deref().is_some_and(ChatTool::is_worker_tool) {
                    cursor += 1;
                }
                let first = workers.partition_point(|row| row.index < start);
                let end = workers.partition_point(|row| row.index < cursor);
                let batch = &workers[first..end];
                if batch.is_empty() {
                    continue;
                }
                let running = batch.iter().filter(|row| row.is_active()).count();
                let total = batch.len();
                let expanded = source.toggled_rows.is_some_and(|keys| keys.contains(&ChatRowKey(start, ChatRowKind::Subagents)));
                let compact = running.min(3);
                let shown = if expanded { total } else { compact };
                checkpoints.push(checkpoint);
                rows.push(ChatRow::Subagents { start, running, total, expanded });
                let active = (first..end).filter(|&slot| workers[slot].is_active());
                let past = (first..end).rev().filter(|&slot| !workers[slot].is_active());
                for (position, slot) in active.chain(past).take(shown).enumerate() {
                    checkpoints.push(checkpoint);
                    rows.push(ChatRow::Worker { start, slot, position, last: position + 1 == shown });
                }
                if compact > 0 && total > compact {
                    checkpoints.push(checkpoint);
                    rows.push(ChatRow::WorkerToggle { start, hidden: total - shown });
                }
                continue;
            }
            if tool_file_activity::starts_read_group(visible, cursor, read_end) {
                let start = cursor;
                while cursor < read_end
                    && tool_file_activity::compact_read(&visible[cursor]).is_some()
                {
                    cursor += 1;
                }
                let reads = &visible[start..cursor];
                let toggled = |kind| source.toggled_rows.is_some_and(|keys| {
                    keys.contains(&ChatRowKey(start, kind))
                });
                let (mut active, mut failed, mut unfinished) = (0, 0, 0);
                for tool in reads.iter().filter_map(|read| read.tool.as_ref()) {
                    match tool.state {
                        ToolState::Running => active += 1,
                        ToolState::Failed => failed += 1,
                        ToolState::Unknown => unfinished += 1,
                        ToolState::Completed => {}
                    }
                }
                let open = toggled(ChatRowKind::ReadGroup)
                    || (active > 0 && !toggled(ChatRowKind::ReadGroupClosed));
                checkpoints.push(checkpoint);
                rows.push(ChatRow::ReadGroup {
                    start,
                    summary: tool_file_activity::ReadSummary {
                        count: reads.len(), active, failed, unfinished, open,
                    },
                    timed: (!open && crate::stream_timing::enabled()).then(|| Arc::from(reads)),
                });
                if open {
                    for (offset, message) in reads.iter().enumerate() {
                        checkpoints.push(checkpoint);
                        rows.push(ChatRow::ReadPath {
                            index: start + offset,
                            message: message.clone(),
                            last: offset + 1 == reads.len(),
                        });
                    }
                }
                continue;
            }
            if message.role == ChatRole::Thinking || (message.role == ChatRole::Tool
                && message.tool.as_ref().is_some_and(|tool| tool.groups_with_activity()))
            {
                let start = cursor;
                let mut has_live_reasoning = false;
                let mut running_calls = 0;
                while let Some(message) = visible.get(cursor)
                    && worked.is_none_or(|range| cursor < range.end)
                {
                    if tool_file_activity::starts_read_group(visible, cursor, read_end) {
                        break;
                    }
                    if message.role == ChatRole::Thinking {
                        has_live_reasoning |= message.streaming;
                    } else if let Some(tool) = message.tool.as_ref().filter(|tool| {
                        message.role == ChatRole::Tool && tool.groups_with_activity()
                    }) {
                        running_calls += usize::from(tool.state == ToolState::Running);
                    } else { break; }
                    cursor += 1;
                }
                let live = worked.is_none() && (has_live_reasoning || running_calls > 0);
                checkpoints.push(checkpoint);
                if cursor == start + 1 {
                    rows.push(ChatRow::Message {
                        index: start,
                        message: message.clone(),
                        live,
                        copy_range: None,
                    });
                } else {
                    let messages = &visible[start..cursor];
                    // The next request can extend the trailing group even with no calls in flight.
                    let live = live || (running && worked.is_none() && cursor == visible.len());
                    let key = ChatRowKey::tools(start, messages.len(), live);
                    let open = live != source.toggled_rows.is_some_and(|keys| keys.contains(&key));
                    let (icon, label) = if running_calls > 0 {
                        (gpui_component::IconName::GalleryVerticalEnd, "Tool activity".into())
                    } else {
                        summarize_tool_kinds(
                            messages
                                .iter()
                                .filter_map(|message| message.tool.as_ref())
                                .map(|tool| tool.display.activity()),
                        )
                    };
                    rows.push(ChatRow::ToolGroup {
                        start,
                        messages: if !open && crate::stream_timing::enabled() {
                            ToolGroupMembers::Timed(Arc::from(messages))
                        } else {
                            ToolGroupMembers::Count(messages.len())
                        },
                        summary: ToolGroupSummary {
                            icon,
                            label: label.into(),
                            running: running_calls,
                        },
                        live,
                        open,
                    });
                    if open {
                        for (offset, message) in messages.iter().enumerate() {
                            checkpoints.push(checkpoint);
                            rows.push(ChatRow::ToolCall {
                                index: start + offset,
                                message: message.clone(),
                                live,
                            });
                        }
                    }
                }
                continue;
            }
            if cursor + 1 == visible.len() && message.role == ChatRole::Assistant && message.streaming
                && message.text.trim() == "."
            {
                break;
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

    fn worker_tree_shortcut(&mut self, pane_id: usize, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if event.keystroke.key != "a" || event.keystroke.modifiers != gpui::Modifiers::alt() {
            return;
        }
        let Some(pane) = self.pane_ref(pane_id) else { return };
        let target = {
            let cache = pane.chat.row_cache.borrow();
            cache.rows.iter().rev().find_map(|row| match row {
                ChatRow::Subagents { start, running, total, expanded } if *total > (*running).min(3) => Some((*start, *expanded)),
                _ => None,
            })
        };
        if let Some((start, expanded)) = target {
            self.toggle_chat_fold(pane_id, false, ChatRowKey(start, ChatRowKind::Subagents), expanded, cx);
            cx.stop_propagation();
        }
    }

    #[cfg(test)]
    fn render_chat_row(
        snapshot: &ChatSnapshot,
        index: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        Self::render_transcript_row(snapshot, index, false, window, cx).0
    }

    fn render_transcript_row(
        snapshot: &ChatSnapshot,
        index: usize,
        worker: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> (AnyElement, bool) {
        let cached = snapshot.rows.borrow();
        let Some(row) = cached.rows.get(index) else {
            return (div().into_any_element(), true);
        };
        let tokens = *crate::theme::active_tokens(cx);
        let measurement = ChatRowMeasurement {
            ready: std::cell::Cell::new(true),
            list_row: snapshot.list_state.as_ref().map(|list| (list, index, snapshot.preserve_anchor)),
        };
        let measurement_ready = Some(&measurement);
        let fold_header = |prefix: &'static str, key: ChatRowKey, was_open: bool| {
            let start = key.0;
            let pane_id = snapshot.pane_id;
            let id_prefix = if worker { "worker-" } else { "" };
            tool_activity_row(tokens)
                .id(SharedString::from(format!("{id_prefix}{prefix}-{pane_id}-{start}")))
                .debug_selector(move || format!("{prefix}-{start}"))
                .tab_index(0)
                .role(gpui::Role::Button)
                .aria_expanded(was_open)
                .hover(move |style| style.text_color(tokens.chat().foreground))
                .focus_visible(move |style| style.text_color(tokens.chat().foreground))
                .on_key_down(snapshot.host.listener(move |this, event: &KeyDownEvent, _, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        this.toggle_chat_fold(pane_id, worker, key, was_open, cx);
                    }
                }))
                .on_mouse_down(MouseButton::Left, snapshot.host.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_chat_fold(pane_id, worker, key, was_open, cx);
                }))
        };
        let deferred = match row {
            ChatRow::DeferredAssistant { index, .. } => snapshot.host.app.upgrade().and_then(|app| {
                let chat = &app.read(cx).pane_ref(snapshot.pane_id)?.chat;
                let message = chat.messages.get(*index)?;
                (!worker
                    && chat.conversation_key == snapshot.conversation.as_ref()
                    && chat.messages.len() == index + 1
                    && chat.running
                    && message.role == ChatRole::Assistant
                    && message.streaming)
                    .then(|| Arc::clone(message))
            }),
            _ => None,
        };
        let message_row = match row {
            ChatRow::Message { index, message, live, copy_range } => {
                Some((*index, message, *live, *copy_range))
            }
            ChatRow::DeferredAssistant { index, .. } => {
                deferred.as_ref().map(|message| (*index, message, true, None))
            }
            _ => None,
        };
        let inner: AnyElement = match row {
            ChatRow::Subagents { start, running, total, expanded } => {
                let more = *total > (*running).min(3);
                let summary = if *running == 0 { format!("· {total} past") } else { format!("· {running} running") };
                let line = div().debug_selector(|| "live-workers".into())
                    .w_full().flex().items_center().gap(px(8.)).font_family(MONO_FONT).text_size(px(13.))
                    .child(div().text_color(tokens.link).font_weight(gpui::FontWeight::SEMIBOLD).child("Subagents"))
                    .child(div().flex_1().truncate().text_color(tokens.chat().muted).child(summary))
                    .when(more, |line| line.child("Alt+A"));
                if more {
                    fold_header("worker-group", ChatRowKey(*start, ChatRowKind::Subagents), *expanded)
                        .h(px(20.)).when(*running == 0, |line| line.debug_selector(|| "toggle-live-workers".into()))
                        .child(line).into_any_element()
                } else {
                    line.h(px(20.)).into_any_element()
                }
            }
            ChatRow::Worker { slot, .. } => {
                let row = &cached.workers[*slot];
                let detail = row.detail.clone().or_else(|| {
                    let app = snapshot.host.app.upgrade()?;
                    let pane = app.read(cx).pane_ref(snapshot.pane_id)?;
                    let tool = pane.chat.visible_messages().get(row.index)?.tool.as_deref()?;
                    (!worker && row.is_active() && tool.workers.len() == 1).then(|| worker_progress(tool)).flatten()
                });
                let line = div().w_full().min_w_0().h(px(24.)).flex().items_center()
                    .font_family(MONO_FONT).text_size(px(13.)).text_color(tokens.chat().muted)
                    .child(Self::worker_avatar(row.avatar, 18., tokens.is_dark))
                    .child(div().ml(px(6.)).max_w(px(220.)).truncate().font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(if row.status == "failed" { tokens.block_failure } else { tokens.link })
                        .child(row.title.clone()))
                    .when(!row.is_active() || detail.is_none(), |line| line.child(div().ml(px(8.)).child(row.status)))
                    .when_some(detail, |line, text| line.child(div().ml(px(8.)).min_w_0().flex_1().truncate().child(text)));
                if worker {
                    line.into_any_element()
                } else {
                    Self::worker_row_button(line, snapshot.pane_id, row, &snapshot.host)
                        .hover(move |style| style.text_color(tokens.chat().foreground))
                        .focus_visible(move |style| style.bg(tokens.sidebar_item_active))
                        .into_any_element()
                }
            }
            ChatRow::WorkerToggle { start, hidden } => {
                fold_header("worker-more", ChatRowKey(*start, ChatRowKind::Subagents), *hidden == 0)
                    .debug_selector(|| "toggle-live-workers".into())
                    .h(px(19.)).font_family(MONO_FONT).text_size(px(13.))
                    .child(if *hidden == 0 { "… collapse".to_owned() } else { format!("… {hidden} more — expand") })
                    .into_any_element()
            }
            ChatRow::Worked {
                start,
                elapsed_ms,
                report,
                outcome,
                open,
                has_details,
                calls,
            } => {
                let start = *start;
                let pane_id = snapshot.pane_id;
                let label = match outcome {
                    Some(outcome) => elapsed_ms.map_or_else(
                        || (*outcome).to_owned(),
                        |elapsed| {
                            format!("{outcome} · {}", agent_appearance::work_duration(elapsed))
                        },
                    ),
                    None => elapsed_ms
                        .map_or_else(|| "Worked".to_string(), agent_appearance::worked_label),
                };
                let calls = *calls;
                let was_open = *open;
                let id_prefix = if worker { "worker-" } else { "" };
                div()
                    .id((SharedString::from(format!("{id_prefix}worked-turn")), start))
                    .debug_selector(move || format!("worked-turn-{start}"))
                    .w_full()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_color(tokens.chat().muted)
                    .when(calls > 0, |header| header.tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(format!(
                            "{calls} tool {}", if calls == 1 { "call" } else { "calls" }
                        )).build(window, cx)
                    }))
                    .when(*has_details, |header| {
                        header.tab_index(0).role(gpui::Role::Button).aria_expanded(*open).cursor_pointer()
                            .hover(move |style| style.text_color(tokens.chat().foreground))
                            .focus_visible(move |style| style.text_color(tokens.chat().foreground))
                            .on_mouse_down(MouseButton::Left, snapshot.host.listener(move |this, _: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.toggle_chat_fold(pane_id, worker, ChatRowKey(start, ChatRowKind::Worked), was_open, cx);
                            }))
                            .on_key_down(snapshot.host.listener(move |this, event: &KeyDownEvent, _, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                    cx.stop_propagation();
                                    this.toggle_chat_fold(pane_id, worker, ChatRowKey(start, ChatRowKind::Worked), was_open, cx);
                                }
                            }))
                    })
                    .child(div().debug_selector(|| "worked-turn-label".into()).min_w_0().truncate()
                        .when(*outcome == Some("Failed"), |label| label.text_color(tokens.block_failure))
                        .child(label))
                    .when_some(report.clone(), |header, report| header.child(
                        div().debug_selector(|| "turn-report".into()).min_w_0().truncate().text_size(px(12.)).child(report)
                    ))
                    .when(*has_details, |header| header.child(tool_activity_chevron(*open, tokens)))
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
                let key = ChatRowKey::tools(start, messages.len(), *live);
                let was_open = *open;
                let mut group = fold_header("tool-group", key, was_open)
                    .child(tool_activity_icon(summary.icon.clone()))
                    .child(div().min_w_0().truncate().child(summary.label.clone()))
                    .when(*live && summary.running > 0, |row| {
                        row.child(format!("· {} running", summary.running))
                    })
                    .child(tool_activity_chevron(*open, tokens));
                if let ToolGroupMembers::Timed(messages) = messages {
                    for message in messages.iter() {
                        if let Some(marker) = tool_paint_marker(message.tool.as_ref().and_then(|tool| tool.id.as_deref()), false) {
                            group = group.relative().child(marker);
                        }
                    }
                }
                group.into_any_element()
            }
            ChatRow::ReadGroup { start, summary, timed } => {
                tool_file_activity::read_group(
                    ChatRowTarget { pane_id: snapshot.pane_id, worker },
                    *start, summary, timed.as_deref(), tokens, &snapshot.host,
                ).into_any_element()
            }
            ChatRow::ReadPath { index, message, last } => {
                tool_file_activity::read_path(
                    ChatRowTarget { pane_id: snapshot.pane_id, worker },
                    *index, message, *last, tokens, &snapshot.host,
                ).into_any_element()
            }
            ChatRow::ToolCall { index, message, live } => div()
                .w_full()
                .pl(px(8.0))
                .child(tool_activity_branch(tokens).child(Self::render_chat_message(
                    message,
                    ChatMessageOptions {
                        native: snapshot.native,
                        latest_prompt: false,
                        pane_id: snapshot.pane_id,
                        conversation: snapshot.conversation.as_ref(),
                        index: *index,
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
                )))
                .into_any_element(),
            ChatRow::Message { .. } | ChatRow::DeferredAssistant { .. } => {
                let Some((index, message, live, copy_range)) = message_row else {
                    return (div().into_any_element(), false);
                };
                Self::render_chat_message(
                    message,
                    ChatMessageOptions {
                        native: snapshot.native,
                        latest_prompt: cached.state.turn_start == index + 1,
                        pane_id: snapshot.pane_id,
                        conversation: snapshot.conversation.as_ref(),
                        index,
                        running: live,
                        copy_range,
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
            }
            ChatRow::Running(activity) => Self::render_chat_activity(
                ChatRowTarget {
                    pane_id: snapshot.pane_id,
                    worker,
                },
                tokens,
                snapshot.work_started_at,
                activity,
                true,
                window,
                cx,
            )
            .into_any_element(),
        };
        let focused_user = snapshot.focused_layout
            && matches!(row, ChatRow::Message { message, .. } if message.role == ChatRole::User);
        let row_gap = match row {
            _ if focused_user => 20.0,
            ChatRow::Subagents { running, expanded, .. } if *running > 0 || *expanded => 0.0,
            ChatRow::Worker { last, .. } if !last || matches!(cached.rows.get(index + 1), Some(ChatRow::WorkerToggle { .. })) => 0.0,
            ChatRow::DeferredAssistant { .. } => 0.0,
            ChatRow::Message { message, copy_range: None, .. }
                if message.role == ChatRole::Assistant => 0.0,
            ChatRow::ToolGroup { open: true, .. } => 0.0,
            ChatRow::ReadGroup { summary, .. } => if summary.open { 0.0 } else { 5.0 },
            ChatRow::ReadPath { last, .. } => if *last { 5.0 } else { 0.0 },
            ChatRow::Message { message, .. }
                if message.tool.as_ref().is_some_and(|tool| tool.file_matches.is_some()) => 5.0,
            ChatRow::ToolCall { .. }
                if matches!(cached.rows.get(index + 1), Some(ChatRow::ToolCall { .. })) => 0.0,
            _ => 10.0,
        };
        let mut content = agent_appearance::column(cx)
            .debug_selector(move || {
                if worker {
                    "subagent-chat-row"
                } else {
                    "agent-chat-row"
                }
                .to_string()
            })
            .font_family(cx.theme().font_family.clone())
            .text_color(tokens.chat().foreground)
            .when(focused_user, |row| row.pt(px(24.0)))
            .child(inner);
        // A height correction can expose a deferred tail after the render's visibility check.
        if !worker
            && let Some((index, message, true, _)) = message_row
            && pending_chat_stream(message)
        {
            let pane_id = snapshot.pane_id;
            let conversation = snapshot.conversation.clone();
            let app = snapshot.host.app.clone();
            content = content.relative().child(
                canvas(|_, _, _| (), move |bounds, _, window, _| {
                    if bounds.intersects(&window.content_mask().bounds) {
                        window.on_next_frame(move |_, cx| {
                            let _ = app.update(cx, |state, cx| {
                                if let Some(pane) = state.pane_mut(pane_id)
                                    && pane.chat.conversation_key == conversation.as_ref()
                                    && pane.chat.messages.len() == index + 1
                                    && pane.chat.view_visible.get()
                                    && pane.chat.publish_stream_tail(None)
                                {
                                    pane.chat.notify_content(cx);
                                }
                            });
                        });
                    }
                }).absolute().inset_0(),
            );
        }
        // Standalone worker transcripts have no composer footer.
        if worker && let Some(ChatRow::Running(activity)) = cached.rows.get(index + 1) {
            content = content.flex().flex_col().gap(px(row_gap)).pb(px(12.0)).child(
                Self::render_chat_activity(
                    ChatRowTarget {
                        pane_id: snapshot.pane_id,
                        worker: true,
                    },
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
        let mut row_id = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(&(snapshot.pane_id, worker, row.scroll_key()), &mut row_id);
        let row_id = gpui::ElementId::NamedInteger(
            snapshot.conversation.clone(),
            std::hash::Hasher::finish(&row_id),
        );
        (
            div()
                .id(row_id)
                .w_full()
                .flex()
                .justify_center()
                // Keep the insets in the measured content so the scrollbar and wheel share endpoints.
                .when(index == 0, |row| row.pt(px(8.0)))
                .when(index + 1 == cached.list_item_count(), |row| row.pb(px(20.0)))
                .child(content)
                .into_any_element(),
            measurement.ready.get(),
        )
    }

    fn render_chat_activity(
        target: ChatRowTarget,
        tokens: ThemeTokens,
        work_started_at: Option<u64>,
        activity: &ChatActivity,
        animate: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let prefix = target.prefix();
        let pane_id = target.pane_id;
        let ChatActivity {
            label,
            tooltip,
            failed,
        } = activity;
        let failed = *failed;
        let timer = work_started_at.map(|started_at| {
            let color = tokens.text_muted;
            let timer = window.use_keyed_state(SharedString::from(format!("{prefix}chat-work-timer-{pane_id}-{started_at}")), cx, |_, cx| {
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
            .id((SharedString::from(format!("{prefix}agent-activity")), pane_id))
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
                    (SharedString::from(format!("{prefix}chat-activity-loader")), pane_id),
                    tokens.text_muted,
                    window,
                    cx,
                ))
            })
            .when(!failed && (!animate || cx.reduce_motion()), |status| {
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
