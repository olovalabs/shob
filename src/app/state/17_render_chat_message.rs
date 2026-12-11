impl AppState {
    fn render_chat_message(
        message: &ChatMessage,
        options: ChatMessageOptions<'_>,
        host: &UiHost,
        render: ChatRenderContext<'_>,
    ) -> AnyElement {
        let ChatMessageOptions {
            pane_id,
            conversation,
            index,
            running,
            copy_range,
            ..
        } = options;
        let ChatRenderContext {
            tokens,
            window,
            cx,
            measurement_ready,
            markdown,
        } = render;
        let mut paint_marker = None;
        if !message.text.is_empty()
            && let Some((turn, started)) = message.turn
            && crate::stream_timing::turn_started_at(turn) == Some(started)
        {
            let kind = match message.role {
                ChatRole::Assistant => Some(crate::stream_timing::DeltaKind::Answer),
                ChatRole::Thinking if message.expanded => {
                    Some(crate::stream_timing::DeltaKind::Reasoning)
                }
                _ => None,
            };
            if let Some(kind) = kind
                && crate::stream_timing::turn_paint_due(turn, kind)
            {
                // The canvas paints with this row, so the sample is the frame
                // that actually made the text visible rather than the next
                // scheduled frame.
                paint_marker = Some(
                    canvas(
                        |_, _, _| (),
                        move |_, _, _, _| {
                            if crate::stream_timing::turn_started_at(turn) == Some(started) {
                                crate::stream_timing::turn_painted(turn, kind);
                            }
                        },
                    )
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .size(px(1.0))
                    .into_any_element(),
                );
            }
        }
        let inner: AnyElement = match message.role {
            ChatRole::Plan => Self::render_plan_card(
                message,
                pane_id,
                conversation,
                index,
                host,
                ChatRenderContext {
                    tokens,
                    window,
                    cx,
                    measurement_ready,
                    markdown,
                },
            ),
            ChatRole::User => {
                let text = message
                    .literal
                    .get_or_init(|| SharedString::from(message.text.clone()))
                    .clone();
                let can_fold = text.len() > 600
                    || text.bytes().filter(|byte| *byte == b'\n').take(12).count() == 12;
                let folded = can_fold && !message.expanded;
                let action = can_fold.then(|| {
                    div()
                        .id(("user-message-disclosure", index))
                        .debug_selector(move || format!("user-message-disclosure-{index}"))
                        .occlude()
                        .self_start()
                        .mt(px(6.0))
                        .px(px(4.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .text_size(px(12.0))
                        .text_color(tokens.chat().muted)
                        .tab_index(0)
                        .role(gpui::Role::Button)
                        .cursor_pointer()
                        .hover(move |button| button.text_color(tokens.chat().foreground))
                        .focus_visible(move |button| button.text_color(tokens.chat().foreground))
                        .child(if folded { "Show more" } else { "Show less" })
                        .on_mouse_down(MouseButton::Left, host.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_chat_message_expanded(pane_id, index, cx);
                        }))
                        .on_key_down(host.listener(move |this, event: &KeyDownEvent, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                this.toggle_chat_message_expanded(pane_id, index, cx);
                            }
                        }))
                });
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_end()
                    .child(
                        div()
                            .debug_selector(|| "chat-user-bubble".into())
                            .max_w(relative(0.82))
                            .min_w_0()
                            .px(px(12.0))
                            .py(px(8.0))
                            .rounded(px(10.0))
                            .bg(tokens.chat().user_background)
                            .border(px(0.5))
                            .border_color(tokens.chat().user_border)
                            .text_size(px(14.0))
                            .line_height(agent_appearance::LINE_HEIGHT)
                            .child(
                                div()
                                    .min_w_0()
                                    .when(folded, |body| {
                                        body.max_h(agent_appearance::LINE_HEIGHT * 12.)
                                            .overflow_hidden()
                                    })
                                    .child(
                                        TextView::markdown(
                                            SharedString::from(format!(
                                                "agent-user-{pane_id}-{conversation}-{index}"
                                            )),
                                            text.clone(),
                                            window,
                                            cx,
                                        )
                                        .style(
                                            tokens
                                                .chat()
                                                .markdown(
                                                    cx.theme().is_dark(),
                                                    true,
                                                    cx.theme().highlight_theme.clone(),
                                                )
                                                .agent_context(markdown),
                                        )
                                        .selectable(true)
                                        .text_size(px(14.0))
                                        .text_color(tokens.chat().user_foreground),
                                    ),
                            )
                            .children(action),
                    )
                    .child(
                        div()
                            .id(("user-message-actions", index))
                            .opacity(0.)
                            .group_hover("chat-message", |style| style.opacity(1.))
                            .in_focus(|style| style.opacity(1.))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(2.0))
                            .child(chat_copy_button(
                                format!("chat-copy-user-{pane_id}-{index}").into(),
                                text.clone(),
                                "Copy prompt".into(),
                                tokens,
                            ))
                            .when(!conversation.starts_with("worker-"), |actions| {
                                let text = text.clone();
                                actions.child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "chat-edit-user-{pane_id}-{index}"
                                        )))
                                        .tab_index(0)
                                        .size(px(22.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(5.0))
                                        .text_color(tokens.text_muted)
                                        .cursor(CursorStyle::PointingHand)
                                        .hover(move |style| {
                                            style
                                                .bg(tokens.sidebar_item_hover)
                                                .text_color(tokens.text_primary)
                                        })
                                        .tooltip(|window, cx| {
                                            gpui_component::tooltip::Tooltip::new(
                                                "Edit in empty composer",
                                            )
                                            .build(window, cx)
                                        })
                                        .on_click(host.listener(move |this, _, window, cx| {
                                            if let Some(pane) = this.pane_ref(pane_id)
                                                && pane.chat.worker_view.is_none()
                                                && let Some(input) = pane.input_state.clone()
                                                && input.read(cx).value().trim().is_empty()
                                            {
                                                input.update(cx, |input, cx| {
                                                    input.set_value(text.clone(), window, cx);
                                                    input.focus(window, cx);
                                                });
                                            }
                                        }))
                                        .child(
                                            svg()
                                                .path("icons/pencil.svg")
                                                .size(px(14.0))
                                                .text_color(tokens.text_muted),
                                        ),
                                )
                            }),
                    )
                    .into_any_element()
            }
            ChatRole::Assistant => {
                let id =
                    SharedString::from(format!("agent-markdown-{pane_id}-{conversation}-{index}"));
                let markdown_text_color = tokens.chat().foreground;
                let mut body = div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .text_size(agent_appearance::FONT_SIZE)
                    .line_height(agent_appearance::LINE_HEIGHT)
                    .text_color(markdown_text_color);

                let stream = message.stream.as_ref().filter(|_| message.streaming);
                let canvas_pending = stream.is_some_and(|view| view.canvas.first.is_some());
                let canvas = (!message.streaming).then(|| message.canvas_reply()).flatten();
                if canvas_pending || canvas.is_some_and(|reply| reply.has_artifact && reply.update != Some(None)) {
                    body = body.child(render_canvas_artifact(
                        &options, canvas_pending,
                        canvas.and_then(|reply| reply.update.as_ref()?.as_ref()),
                        host, tokens, measurement_ready,
                    ));
                }
                let markdown_source = stream.map_or_else(|| message.markdown().into(), ChatMarkdown::from);
                body = body.child(chat_markdown_view(
                    id,
                    markdown_source,
                    agent_appearance::FONT_SIZE,
                    rems(0.65),
                    markdown_text_color,
                    ChatRenderContext { tokens, window, cx, measurement_ready, markdown },
                    true,
                ));
                if stream.is_some_and(|view| view.artifact_pending) {
                    let chat = tokens.chat();
                    body = body.child(div()
                        .debug_selector(|| "chat-stream-artifact-pending".into())
                        .w_full().rounded(px(8.0)).border_1().border_color(chat.border)
                        .bg(chat.surface).px(px(12.0)).py(px(8.0))
                        .text_size(px(12.0)).text_color(chat.muted)
                        .child("Receiving interactive preview…"));
                }
                if !canvas_pending && stream.is_some_and(|view| view.plain_tail) {
                    body = body.child(chat_stream_preview_notice(tokens))
                        .child(chat_stream_copy(host, pane_id, index, tokens));
                }

                if let Some((start, end)) = copy_range {
                    body = body.child(
                        div()
                            .id(SharedString::from(format!(
                                "chat-copy-assistant-{pane_id}-{index}"
                            )))
                            .tab_index(0)
                            .size(px(20.0))
                            .opacity(0.0)
                            .group_hover("chat-message", |style| style.opacity(1.0))
                            .in_focus(|style| style.opacity(1.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.0))
                            .cursor(CursorStyle::PointingHand)
                            .text_color(tokens.text_muted)
                            .hover(move |style| {
                                style
                                    .bg(tokens.sidebar_item_hover)
                                    .text_color(tokens.text_primary)
                            })
                            .tooltip(|window, cx| {
                                gpui_component::tooltip::Tooltip::new("Copy full response")
                                    .build(window, cx)
                            })
                            .role(gpui::Role::Button)
                            .aria_label("Copy full response")
                            .on_click(host.listener(move |this, _, _, cx| {
                                this.copy_chat_response(pane_id, start..=end, cx);
                            }))
                            .on_key_down(host.listener(move |this, event: &KeyDownEvent, _, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                    cx.stop_propagation();
                                    this.copy_chat_response(pane_id, start..=end, cx);
                                }
                            }))
                            .child(
                                svg()
                                    .path("icons/copy.svg")
                                    .size(px(12.0))
                                    .text_color(tokens.text_muted),
                            ),
                    );
                }
                body.into_any_element()
            }
            ChatRole::Thinking => {
                let mut row = chat_thinking_row(
                    pane_id,
                    index,
                    message,
                    running,
                    host,
                    ChatRenderContext {
                        tokens,
                        window,
                        cx,
                        measurement_ready,
                        markdown,
                    },
                );
                if message.expanded && message.stream.as_ref().is_some_and(|view| view.plain_tail) {
                    row = row.child(chat_stream_copy(host, pane_id, index, tokens));
                }
                row.into_any_element()
            }
            ChatRole::Status => div()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    div()
                        .max_w(px(520.0))
                        .truncate()
                        .px(px(10.0))
                        .py(px(3.0))
                        .rounded_full()
                        .bg(tokens.card_hover)
                        .text_size(px(11.0))
                        .text_color(tokens.text_muted)
                        .child(message.text.clone()),
                )
                .into_any_element(),
            ChatRole::Tool => {
                if let Some(tool) = &message.tool {
                    let on_show_more = host.listener(move |this, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.toggle_chat_tool_show_full(pane_id, index, cx);
                    });
                    chat_tool_card(pane_id, index, tool, tokens, host, on_show_more)
                        .into_any_element()
                } else {
                    div()
                        .w_full()
                        .min_w_0()
                        .h(px(22.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .px(px(4.0))
                        .text_size(px(12.0))
                        .text_color(tokens.text_muted)
                        .child(message.text.clone())
                        .into_any_element()
                }
            }
            ChatRole::Error => div()
                .w_full()
                .min_w_0()
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .bg(tokens.block_failure.opacity(0.08))
                .border_1()
                .border_color(tokens.block_failure.opacity(0.35))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(tokens.block_failure)
                        .child("Error"),
                )
                .child(
                    div()
                        .w_full()
                        .whitespace_normal()
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .line_height(agent_appearance::LINE_HEIGHT)
                        .text_color(tokens.block_failure)
                        .child(message.text.clone()),
                )
                .into_any_element(),
        };

        if let Some(marker) = paint_marker {
            div()
                .group("chat-message")
                .debug_selector(move || format!("chat-message-{index}"))
                .w_full()
                .min_w_0()
                .relative()
                .child(marker)
                .child(inner)
                .into_any_element()
        } else {
            div().group("chat-message").debug_selector(move || format!("chat-message-{index}")).w_full().min_w_0().child(inner).into_any_element()
        }
    }

    fn copy_chat_response(&self, pane_id: usize, range: std::ops::RangeInclusive<usize>, cx: &mut App) {
        let Some(pane) = self.pane_ref(pane_id) else { return; };
        let messages = pane.chat.worker_view.as_ref().map_or_else(
            || pane.chat.visible_messages(),
            |view| view.messages.as_slice(),
        );
        let text = messages.get(range).unwrap_or_default().iter()
            .filter(|message| message.role == ChatRole::Assistant && !message.text.is_empty())
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>().join("\n\n");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    }

    fn worker_avatar(avatar: usize, pixel: f32) -> gpui::Div {
        let (pattern, color) = subagent_chat::AVATARS[avatar];
        div()
            .relative()
            .size(px(pixel * 5.0))
            .flex_shrink_0()
            .children(pattern.into_iter().enumerate().flat_map(|(y, row)| {
                (0..5)
                    .filter(move |x| row & (0b10000 >> x) != 0)
                    .map(move |x| {
                        div()
                            .absolute()
                            .left(px(x as f32 * pixel))
                            .top(px(y as f32 * pixel))
                            .size(px(pixel))
                            .bg(rgba(color))
                    })
            }))
    }

    fn render_worker_row(
        pane_id: usize,
        row: &WorkerRowSnapshot,
        tokens: ThemeTokens,
        host: &UiHost,
    ) -> AnyElement {
        let index = row.index;
        let id = row.id.clone();
        div()
            .id(SharedString::from(format!(
                "subagent-{pane_id}-{index}-{id}"
            )))
            .debug_selector({
                let id = id.clone();
                move || format!("subagent-row-{id}")
            })
            .w_full()
            .min_w_0()
            .min_h(px(32.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(12.0))
            .rounded(px(8.0))
            .bg(tokens.chat().user_background)
            .text_size(px(13.0))
            .tab_index(0)
            .role(gpui::Role::Button)
            .cursor(CursorStyle::PointingHand)
            .hover(move |style| style.bg(tokens.sidebar_item_hover))
            .focus_visible(move |style| style.bg(tokens.sidebar_item_hover))
            .child(Self::worker_avatar(row.avatar, 3.0))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(tokens.text_primary)
                    .child(row.title.clone()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(match row.status {
                        "finished" => tokens.block_success,
                        "failed" => tokens.block_failure,
                        _ => tokens.text_muted,
                    })
                    .child(row.status),
            )
            .when_some(row.detail.clone(), |line, detail| {
                line.child(div().min_w_0().truncate().text_size(px(12.0))
                    .text_color(tokens.text_muted).child(detail))
            })
            .on_key_down(host.listener({
                let id = id.clone();
                move |this, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        this.open_worker_view(pane_id, index, &id, window, cx);
                    }
                }
            }))
            .on_click(host.listener(move |this, _, window, cx| {
                this.open_worker_view(pane_id, index, &id, window, cx);
            }))
            .into_any_element()
    }

    fn open_worker_view(
        &mut self,
        pane_id: usize,
        index: usize,
        id: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        let rows = subagent_chat::rows(pane.chat.visible_messages());
        let Some(row) = rows
            .iter()
            .find(|row| row.index == index && row.worker.id == id)
        else {
            return;
        };
        let shob_session_root = crate::paths::shob_sessions_dir();
        let legacy_session_root = crate::paths::data_dir().join("provider/agent/sessions");
        let path = row.worker.transcript.clone().filter(|path| {
            path.starts_with(&shob_session_root) || path.starts_with(&legacy_session_root)
        });
        let tool = pane.chat.visible_messages()[index].tool.as_ref();
        let native = tool.is_some_and(|tool| tool.name == embedded::subagent_tool::NAME);
        let tool_id = tool.and_then(|tool| tool.id.clone());
        let id = id.to_owned();
        let worker_id = id.clone();
        let load_id = id.clone();
        let load = cx.spawn(async move |this, cx| {
            let path = match path {
                Some(path) => Some(path),
                None if native => None,
                None => {
                    cx.background_executor()
                        .spawn(async move {
                            subagent_chat::find_legacy_transcript(&worker_id, &tool_id?)
                        })
                        .await
                }
            };
            let Some(path) = path else { return };
            let mut previous = None;
            loop {
                let running = if native {
                    let Ok(Some(running)) = this.update(cx, |this, _| {
                        let pane = this.pane_mut(pane_id)?;
                        let view = pane.chat.worker_view.as_ref()?;
                        (view.id == load_id && view.index == index).then(|| {
                            pane.chat.running
                                && pane.chat.visible_messages().get(index)
                                    .and_then(|message| message.tool.as_ref())
                                    .is_some_and(|tool| tool.state == ToolState::Running)
                        })
                    }) else {
                        break;
                    };
                    running
                } else {
                    true
                };
                let file = path.clone();
                let snapshot = cx
                    .background_executor()
                    .spawn(async move {
                        let meta = std::fs::metadata(&file).ok()?;
                        let stamp = (meta.len(), meta.modified().ok());
                        if previous == Some(stamp) {
                            return None;
                        }
                        Some((stamp, subagent_chat::read_transcript(&file)?))
                    })
                    .await;
                if let Some((stamp, messages)) = snapshot {
                    previous = Some(stamp);
                    if this
                        .update(cx, |this, cx| {
                            if let Some(pane) = this.pane_mut(pane_id)
                                && let Some(view) = pane
                                    .chat
                                    .worker_view
                                    .as_mut()
                                    .filter(|view| view.id == load_id && view.index == index)
                            {
                                Self::sync_worker_messages(view, messages);
                                pane.chat.notify_worker_view(cx);
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                if !running {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
            }
        });
        pane.chat.worker_view = Some(WorkerView::new(index, id, load));
        pane.chat.notify_worker_view(cx);
        cx.notify();
    }

    fn sync_worker_messages(view: &mut WorkerView, mut messages: Vec<Arc<ChatMessage>>) {
        for &index in &view.expanded {
            if let Some(msg) = messages.get_mut(index)
                && (msg.tool.is_some() || msg.role == ChatRole::Thinking)
            {
                let row = Arc::make_mut(msg);
                if let Some(tool) = &mut row.tool {
                    tool.expanded = !tool.expanded;
                } else {
                    row.expanded = !row.expanded;
                }
            }
        }
        for &index in &view.full_output {
            if let Some(msg) = messages.get_mut(index)
                && msg.tool.is_some()
            {
                let row = Arc::make_mut(msg);
                if let Some(tool) = &mut row.tool {
                    tool.show_full = !tool.show_full;
                }
            }
        }
        view.messages = messages;
        {
            let mut cache = view.row_cache.borrow_mut();
            cache.invalidate_from(0);
            cache.activity = None;
        }
    }

    fn render_worker_view(
        &self,
        pane: &TerminalPane,
        view: &WorkerView,
        row: &subagent_chat::Row<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane_id = pane.id;
        let tokens = self.tokens(cx);
        let markdown_context = gpui_component::text::AgentMarkdownContext {
            pane_id,
            base: Arc::from(self.agent_working_directory_ref(pane)),
        };
        let worker = row.worker;
        let running = matches!(worker.status_label(), "Starting" | "Running");
        let live_preview = pane.chat.visible_messages().get(row.index)
            .and_then(|message| message.tool.as_ref())
            .filter(|tool| {
                running && tool.name == embedded::subagent_tool::NAME && tool.state == ToolState::Running
            })
            .and_then(|tool| tool.output.lines().rev().find(|line| !line.trim().is_empty()))
            .map(|line| {
                let start = line.ceil_char_boundary(line.len().saturating_sub(512));
                SharedString::from(&line[start..])
            });
        let terminal_notice = row.result
            .filter(|_| matches!(worker.status_label(), "Failed" | "Cancelled"))
            .and_then(|text| text.lines().next())
            .filter(|line| !line.is_empty())
            .map(|line| SharedString::from(&line[..line.floor_char_boundary(line.len().min(512))]));
        let back = div()
            .id(("subagent-back", pane_id))
            .debug_selector(|| "subagent-back".to_string())
            .ml(px(-8.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(6.0))
            .cursor(CursorStyle::PointingHand)
            .hover(move |style| style.bg(tokens.sidebar_item_hover))
            .text_size(px(12.0))
            .text_color(tokens.text_secondary)
            .child(
                svg()
                    .path("icons/arrow-left.svg")
                    .size(px(13.0))
                    .text_color(tokens.text_secondary),
            )
            .child("Back to parent chat")
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(pane) = this.pane_mut(pane_id) {
                    pane.chat.worker_view = None;
                    pane.chat.notify_content(cx);
                    this.focus_pane_input(pane_id, window, cx);
                }
            }));

        let has_reply = view.messages.iter().any(|message| {
            matches!(
                message.role,
                ChatRole::Assistant | ChatRole::Thinking | ChatRole::Tool
            )
        });
        let report = (!has_reply)
            .then(|| row.result.filter(|result| !result.is_empty()))
            .flatten();

        let body = if !view.messages.is_empty() && report.is_none() {
            self.render_chat_transcript(
                pane_id,
                view.list_source(running),
                ("subagent-transcript", pane_id),
                "subagent-transcript",
                true,
                None,
                window,
                cx,
            )
        } else {
            let conversation = view.conversation_key.as_str();
            let host = UiHost::new(cx.weak_entity());
            let mut column = div()
                .w_full()
                .min_w_0()
                .max_w(agent_appearance::COLUMN_WIDTH)
                .px(agent_appearance::GUTTER)
                .py(px(16.0))
                .font_family(cx.theme().font_family.clone())
                .text_size(agent_appearance::FONT_SIZE)
                .line_height(agent_appearance::LINE_HEIGHT)
                .text_color(tokens.chat().foreground)
                .flex()
                .flex_col()
                .gap(px(12.0));
            let agent_layout = self.pane_uses_agent_layout(pane_id);
            for (index, message) in view.messages.iter().enumerate() {
                column = column.child(
                    div()
                        .when(
                            agent_layout && message.role == ChatRole::User,
                            |item| item.pt(px(8.0)).pb(px(12.0)),
                        )
                        .child(Self::render_chat_message(
                            message,
                            ChatMessageOptions {
                                pane_id,
                                conversation,
                                index,
                                running: message.streaming,
                                copy_range: None,
                                inline_canvas: None,
                                canvas_controls: false,
                            },
                            &host,
                            ChatRenderContext {
                                tokens,
                                window,
                                cx,
                                measurement_ready: None,
                                markdown: Some(&markdown_context),
                            },
                        )),
                );
            }
            if let Some(result) = report {
                column = column.child(chat_markdown(
                    format!("subagent-report-{pane_id}-{conversation}").into(),
                    result.to_owned(),
                    agent_appearance::FONT_SIZE,
                    rems(1.0),
                    tokens.chat().foreground,
                    ChatRenderContext {
                        tokens,
                        window,
                        cx,
                        measurement_ready: None,
                        markdown: Some(&markdown_context),
                    },
                ));
            } else if view.messages.is_empty() {
                let text = if running {
                    "Waiting for the subagent’s first message…"
                } else {
                    "No transcript or report was saved for this subagent."
                };
                column = column.child(
                    div()
                        .text_size(agent_appearance::FONT_SIZE)
                        .text_color(tokens.text_muted)
                        .child(text),
                );
            }
            div()
                .id(("subagent-transcript", pane_id))
                .debug_selector(|| "subagent-transcript".to_string())
                .size_full()
                .bg(tokens.chat().background)
                .overflow_y_scroll()
                .flex()
                .justify_center()
                .child(column)
                .into_any_element()
        };

        div()
            .size_full()
            .bg(tokens.chat().background)
            .font_family(cx.theme().font_family.clone())
            .text_color(tokens.chat().foreground)
            .flex()
            .flex_col()
            .child(
                div().w_full().flex().justify_center().child(
                    div()
                        .w_full()
                        .min_w_0()
                        .max_w(agent_appearance::COLUMN_WIDTH)
                        .px(agent_appearance::GUTTER)
                        .pt(px(12.0))
                        .pb(px(12.0))
                        .border_b_1()
                        .border_color(tokens.chat().border)
                        .flex()
                        .flex_col()
                        .items_start()
                        .child(back)
                        .child(
                            div()
                                .w_full()
                                .mt(px(8.0))
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .child(Self::worker_avatar(row.avatar, 4.0))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(agent_appearance::FONT_SIZE)
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(tokens.text_primary)
                                                .child(worker.display_title()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(tokens.text_muted)
                                                .child(format!(
                                                    "Subagent · {}",
                                                    worker.status_label()
                                                )),
                                        )
                                        .children(live_preview.or(terminal_notice).map(|text| {
                                            div()
                                                .id(("subagent-progress", pane_id))
                                                .debug_selector(|| "subagent-progress".to_string())
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(12.0))
                                                .text_color(tokens.text_secondary)
                                                .child(text)
                                        })),
                                ),
                        ),
                ),
            )
            .child(div().flex_1().min_h_0().w_full().child(body))
            .into_any_element()
    }

    fn render_agent_chat(
        &self,
        pane: &TerminalPane,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        pane.chat.view_visible.set(true);
        self.mounted_chat_panes.borrow_mut().push(pane.id);
        let mut view = pane.chat.view.borrow_mut();
        let view = view.get_or_insert_with(|| {
            let app = cx.weak_entity();
            let pane_id = pane.id;
            cx.new(|_| AgentChatView {
                app,
                pane_id,
                minimap: None,
                #[cfg(test)]
                renders: 0,
            })
        });
        let focus = pane
            .chat
            .transcript_focus
            .get_or_init(|| cx.focus_handle().tab_stop(true));
        let pane_id = pane.id;
        let transcript = view.entity_id();
        let chat = div()
            .id(("transcript-focus", pane_id))
            .size_full()
            .track_focus(focus)
            .aria_label("Agent transcript")
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                let Some(pane) = this.pane_ref(pane_id) else {
                    return;
                };
                let list = pane.chat.worker_view.as_ref()
                    .map_or(&pane.chat.list_state, |worker| &worker.list_state);
                match event.keystroke.key.as_str() {
                    "home" => list.scroll_to(gpui::ListOffset::default()),
                    "end" => list.follow_tail(),
                    "pageup" => {
                        list.scroll_by(-list.viewport_bounds().size.height);
                    }
                    "pagedown" => {
                        list.scroll_by(list.viewport_bounds().size.height);
                    }
                    _ => return,
                }
                cx.stop_propagation();
                App::notify(cx, transcript);
            }))
            .child(view.clone().cached(StyleRefinement::default().size_full()))
            .into_any_element();
        if !pane.chat.editing_files() {
            return chat;
        }
        let summary = self
            .project_change_counts
            .get(self.agent_working_directory_ref(pane))
            .and_then(Option::as_ref)
            .filter(|summary| summary.files > 0);
        let tokens = self.tokens(cx);
        let pane_id = pane.id;
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .child(div().flex_1().min_h_0().w_full().child(chat))
            .child(
                div().pb(px(6.0)).child(
                    div()
                        .id(("agent-change-summary", pane_id))
                        .debug_selector(|| "agent-change-summary".into())
                        .tab_index(0)
                        .role(gpui::Role::Button)
                        .aria_label("Review working tree changes")
                        .rounded_full()
                        .border_1()
                        .border_color(tokens.chat().border)
                        .bg(tokens.card_bg)
                        .hover(move |style| style.bg(tokens.card_hover))
                        .focus_visible(move |style| style.border_color(tokens.ring))
                        .px(px(11.0))
                        .h(px(27.0))
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .text_size(px(12.0))
                        .text_color(tokens.text_secondary)
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new("Review working tree changes")
                                .build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_project_diff(pane_id, window, cx);
                        }))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                this.open_project_diff(pane_id, window, cx);
                            }
                        }))
                        .when_some(summary, |pill, summary| {
                            let files = summary.files;
                            pill.child(format!("{files} {} changed", if files == 1 { "file" } else { "files" }))
                                .child(div().text_color(tokens.block_success).child(format!("+{}", summary.additions)))
                                .child(div().text_color(tokens.block_failure).child(format!("-{}", summary.deletions)))
                        })
                        .when(summary.is_none(), |pill| pill.child("Editing files…")),
                ),
            )
            .into_any_element()
    }
}
