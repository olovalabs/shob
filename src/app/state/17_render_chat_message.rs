impl AppState {
    fn render_chat_message(
        message: &Arc<ChatMessage>,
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
        } = options;
        let is_worker = conversation.starts_with("worker-");
        let prefix = if is_worker { "worker-" } else { "" };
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
                ChatRole::Thinking if message.expanded || running && message.streaming => {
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
                    .get_or_init(|| SharedString::from(message.text.as_str()))
                    .clone();
                let can_fold = text.len() > 600
                    || text.bytes().filter(|byte| *byte == b'\n').take(12).count() == 12;
                let folded = can_fold && !message.expanded;
                let action = can_fold.then(|| {
                    div()
                        .id((SharedString::from(format!("{prefix}user-message-disclosure")), index))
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
                            this.toggle_chat_message_expanded(pane_id, is_worker, index, cx);
                        }))
                        .on_key_down(host.listener(move |this, event: &KeyDownEvent, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                this.toggle_chat_message_expanded(pane_id, is_worker, index, cx);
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
                            .max_w(relative(0.70))
                            .min_w_0()
                            .px(px(16.0))
                            .py(px(9.0))
                            .rounded(px(20.0))
                            .bg(tokens.chat().user_background)
                            .border(px(0.5))
                            .border_color(tokens.chat().user_border)
                            .text_size(agent_appearance::FONT_SIZE)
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
                                        .text_size(agent_appearance::FONT_SIZE)
                                        .text_color(tokens.chat().user_foreground),
                                    ),
                            )
                            .children(action),
                    )
                    .child(
                        div()
                            .id((SharedString::from(format!("{prefix}user-message-actions")), index))
                            .opacity(0.)
                            .group_hover("chat-message", |style| style.opacity(1.))
                            .in_focus(|style| style.opacity(1.))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(2.0))
                            .child(chat_copy_button(
                                format!("{prefix}chat-copy-user-{pane_id}-{index}").into(),
                                text.clone(),
                                "Copy prompt".into(),
                                tokens,
                            ))
                            .when(!is_worker, |actions| {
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
                                                && !pane.chat.has_inline_worker()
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

                let stream = message.stream.as_deref().filter(|_| message.streaming);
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
                if stream.is_some_and(|view| view.plain_tail) {
                    body = body.child(chat_stream_preview_notice(tokens))
                        .child(chat_stream_copy(host, pane_id, index, tokens));
                }

                if let Some(range) = copy_range {
                    body = body.child(response_actions::render(
                        message,
                        ChatRowTarget {
                            pane_id,
                            worker: is_worker,
                        },
                        range,
                        host,
                        tokens,
                        window,
                        cx,
                    ));
                }
                body.into_any_element()
            }
            ChatRole::Thinking => {
                let mut row = chat_thinking_row(
                    pane_id,
                    is_worker,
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
            ChatRole::Status if message.text.contains('\n') || message.text.len() > 70 => div()
                .w_full()
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .bg(tokens.card_hover)
                .text_color(tokens.text_primary)
                .text_size(px(12.0))
                .whitespace_normal()
                .child(message.literal.get_or_init(|| SharedString::from(message.text.as_str())).clone())
                .into_any_element(),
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
                        this.toggle_chat_tool_show_full(pane_id, is_worker, index, cx);
                    });
                    chat_tool_card(pane_id, is_worker, index, tool, tokens, host, on_show_more)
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

    fn copy_chat_response(
        &self,
        pane_id: usize,
        worker: bool,
        range: std::ops::RangeInclusive<usize>,
        cx: &mut App,
    ) {
        let Some(pane) = self.pane_ref(pane_id) else { return; };
        let messages = if worker {
            let Some(view) = pane.chat.worker_view.as_ref() else {
                return;
            };
            view.messages.as_slice()
        } else {
            pane.chat.visible_messages()
        };
        let text = messages.get(range).unwrap_or_default().iter()
            .filter(|message| message.role == ChatRole::Assistant && !message.text.is_empty())
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>().join("\n\n");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    }

    fn worker_avatar(avatar: usize, pixel: f32) -> gpui::Div {
        let (_, color) = subagent_chat::AVATARS[avatar];
        Self::render_worker_avatar(avatar, pixel, rgba(color).into())
    }

    fn render_worker_avatar(avatar: usize, pixel: f32, color: Hsla) -> gpui::Div {
        let (pattern, _) = subagent_chat::AVATARS[avatar];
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
                            .bg(color)
                    })
            }))
    }

    fn worker_row_button(
        element: Div,
        (id_prefix, selector_prefix): (&'static str, &'static str),
        pane_id: usize,
        row: &WorkerRowSnapshot,
        host: &UiHost,
    ) -> gpui::Stateful<Div> {
        let index = row.index;
        let id = row.id.clone();
        element
            .id(SharedString::from(format!(
                "{id_prefix}-{pane_id}-{index}-{id}"
            )))
            .debug_selector({
                let id = id.clone();
                move || format!("{selector_prefix}-{id}")
            })
            .tab_index(0)
            .role(gpui::Role::Button)
            .aria_label(row.inline_label.clone())
            .cursor(CursorStyle::PointingHand)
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
    }

    fn render_worker_row_card(
        id_prefix: &'static str,
        selector_prefix: &'static str,
        pane_id: usize,
        row: &WorkerRowSnapshot,
        tokens: ThemeTokens,
        host: &UiHost,
    ) -> AnyElement {
        Self::worker_row_button(div(), (id_prefix, selector_prefix), pane_id, row, host)
            .w_full()
            .min_w_0()
            .min_h(px(32.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(12.0))
            .rounded(px(8.0))
            .bg(tokens.card_bg)
            .text_size(px(13.0))
            .hover(move |style| style.bg(tokens.card_hover))
            .focus_visible(move |style| style.bg(tokens.sidebar_item_active))
            .child(Self::worker_avatar(row.avatar, 3.0))
            .child(
                div()
                    .min_w_0()
                    .max_w(px(180.0))
                    .flex_shrink_0()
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
                line.child(div().flex_1().min_w_0().truncate().text_size(px(12.0))
                    .text_color(tokens.text_muted).child(detail))
            })
            .into_any_element()
    }

    fn render_worker_row(
        pane_id: usize,
        row: &WorkerRowSnapshot,
        tokens: ThemeTokens,
        host: &UiHost,
    ) -> AnyElement {
        let chat = tokens.chat();
        let (_, color) = subagent_chat::AVATARS[row.avatar];
        let ink = crate::theme::readable(
            chat.background.blend(rgba(color).opacity(0.78).into()),
            chat.background,
        );
        Self::worker_row_button(
            tool_activity_row(tokens).h(px(28.)).gap(px(8.)),
            ("subagent", "subagent-row"),
            pane_id,
            row,
            host,
        )
        .rounded(px(5.))
        .when(row.status == "failed", |line| line.text_color(tokens.block_failure))
        .hover(move |line| line.text_color(chat.foreground))
        .focus_visible(move |line| {
            line.bg(tokens.sidebar_item_hover).text_color(chat.foreground)
        })
        .when_some(row.inline_detail.clone(), |line, detail| {
            line.aria_description(detail.clone()).tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(detail.clone()).build(window, cx)
            })
        })
        .child(
            div()
                .size(px(16.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(Self::render_worker_avatar(row.avatar, 2.4, ink)),
        )
        .child(div().min_w_0().truncate().child(row.inline_label.clone()))
        .child(tool_activity_chevron(false, tokens))
        .into_any_element()
    }

    fn attach_worker_view(
        &mut self,
        pane_id: usize,
        index: usize,
        id: &str,
        in_right_panel: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pane) = self.pane_mut(pane_id) else {
            return false;
        };
        let rows = subagent_chat::rows(pane.chat.visible_messages());
        let Some(row) = rows
            .iter()
            .find(|row| row.index == index && row.worker.id == id)
        else {
            return false;
        };
        let shob_session_root = crate::paths::shob_sessions_dir();
        let legacy_session_root = crate::paths::data_dir().join("provider/agent/sessions");
        let path = row.worker.transcript.clone().filter(|path| {
            path.starts_with(&shob_session_root) || path.starts_with(&legacy_session_root)
        });
        let tool = pane.chat.visible_messages()[index].tool.as_ref();
        let native = tool.is_some_and(|tool| tool.name == crate::agent_protocol::subagent_tool::NAME);
        let tool_id = tool.and_then(|tool| tool.id.clone());
        let id = id.to_owned();
        let worker_id = id.clone();
        let load_id = id.clone();
        let load = cx.spawn(async move |this, cx| {
            let mut path = match path {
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
            let mut reader = subagent_chat::TranscriptReader::default();
            loop {
                let running = if native {
                    let Ok(Some(running)) = this.update(cx, |this, _| {
                        let pane = this.pane_ref(pane_id)?;
                        let view = pane.chat.worker_view.as_ref()?;
                        if view.id != load_id || view.index != index {
                            return None;
                        }
                        let tool = pane.chat.visible_messages().get(index)?.tool.as_ref()?;
                        let worker = tool.workers.iter().find(|worker| worker.id == load_id)?;
                        // The launch receipt can precede creation of the child session.
                        if path.is_none() {
                            path = worker.transcript.as_ref()
                                .filter(|file| file.starts_with(&shob_session_root))
                                .cloned();
                        }
                        Some(pane.chat.running && matches!(worker.status_label(), "Starting" | "Running"))
                    }) else {
                        break;
                    };
                    running
                } else {
                    path.is_some()
                };
                let Some(file) = path.clone() else {
                    if !running {
                        break;
                    }
                    cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                    continue;
                };
                let (next, update) = cx.background_executor().spawn(async move {
                    let update = reader.refresh(&file);
                    (reader, update)
                }).await;
                reader = next;
                if let Some((from, messages)) = update
                    && this
                        .update(cx, |this, cx| {
                            if let Some(pane) = this.pane_mut(pane_id)
                                && let Some(view) = pane
                                    .chat
                                    .worker_view
                                    .as_mut()
                                    .filter(|view| view.id == load_id && view.index == index)
                            {
                                let in_right_panel = view.in_right_panel;
                                Self::sync_worker_messages(view, from, messages);
                                pane.chat.sync_worker_preview();
                                pane.chat.notify_worker_view(cx);
                                if !in_right_panel {
                                    cx.notify();
                                }
                            }
                        })
                        .is_err()
                {
                    break;
                }
                if !running {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
            }
        });
        pane.chat.worker_view = Some(WorkerView::new(index, id, in_right_panel, load));
        pane.chat.sync_worker_preview();
        true
    }

    fn restore_worker_view(
        &mut self,
        pane_id: usize,
        index: usize,
        id: &str,
        cx: &mut Context<Self>,
    ) {
        let in_right_panel = self.pane_uses_agent_layout(pane_id);
        if self.attach_worker_view(pane_id, index, id, in_right_panel, cx)
            && let Some(pane) = self.pane_ref(pane_id)
        {
            pane.chat.notify_worker_view(cx);
        }
    }

    fn open_worker_view(
        &mut self,
        pane_id: usize,
        index: usize,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let in_right_panel = self.pane_uses_agent_layout(pane_id);
        if !self.attach_worker_view(pane_id, index, id, in_right_panel, cx) {
            return;
        }
        if in_right_panel {
            self.show_subagents_tab(pane_id, window, cx);
        } else {
            if let Some(pane) = self.pane_ref(pane_id) {
                pane.chat.notify_worker_view(cx);
            }
            cx.notify();
        }
    }

    fn show_subagents_tab(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::workspace_state::ToolPanelTab;

        let mut tabs = self.ordered_tool_panel_tabs(pane_id);
        if !tabs.contains(&ToolPanelTab::Subagents) {
            tabs.push(ToolPanelTab::Subagents);
        }
        let position = tabs.iter().position(|tab| *tab == ToolPanelTab::Subagents);
        if let Some(pane) = self.pane_mut(pane_id).filter(|pane| pane.chat.active) {
            pane.tool_panel_order = tabs;
            pane.subagents_tab_open = true;
            pane.subagents_tab_selected = true;
            pane.context_tab_selected = false;
            Self::set_plan_tab_selected(pane, false, cx);
            pane.tool_panel_hidden = false;
            pane.tool_panel_chooser = None;
            if let Some(position) = position {
                pane.tool_panel_scroll
                    .get_or_insert_with(gpui::ScrollHandle::new)
                    .scroll_to_item(position);
            }
            pane.chat.notify_worker_view(cx);
            self.focus_pane(pane_id, window, cx);
            self.schedule_workspace_save(cx);
            cx.notify();
        }
    }

    fn close_subagents_tab(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        enum Fallback {
            Pane(usize),
            Context,
            Plan,
        }
        let fallback = self.pane_ref(pane_id).and_then(|pane| {
            if !pane.subagents_tab_selected {
                return None;
            }
            if let Some(id) = self.selected_tool_panel(pane).map(|panel| panel.id) {
                Some(Fallback::Pane(id))
            } else if pane.context_tab_open {
                Some(Fallback::Context)
            } else if pane.chat.plan_tab.is_some() {
                Some(Fallback::Plan)
            } else {
                None
            }
        });
        if let Some(pane) = self.pane_mut(pane_id) {
            pane.tool_panel_order
                .retain(|tab| *tab != crate::workspace_state::ToolPanelTab::Subagents);
            pane.subagents_tab_open = false;
            pane.subagents_tab_selected = false;
            pane.chat.worker_view = None;
        }
        match fallback {
            Some(Fallback::Pane(id)) => self.select_tool_panel_tab(pane_id, id, window, cx),
            Some(Fallback::Context) => self.show_context_tab(pane_id, window, cx),
            Some(Fallback::Plan) => self.select_plan_tab(pane_id, window, cx),
            None => {
                self.schedule_workspace_save(cx);
                cx.notify();
            }
        }
    }

    fn back_to_subagents_list(&mut self, pane_id: usize, cx: &mut Context<Self>) {
        if let Some(pane) = self.pane_mut(pane_id) {
            pane.chat.worker_view = None;
            pane.chat.notify_worker_view(cx);
            self.schedule_workspace_save(cx);
            cx.notify();
        }
    }

    fn sync_worker_messages(view: &mut WorkerView, from: usize, mut messages: Vec<Arc<ChatMessage>>) {
        {
            let mut cache = view.row_cache.borrow_mut();
            // An appended tool can join the preceding group.
            cache.invalidate_from(from.saturating_sub(1));
            cache.activity = None;
        }
        let live = view.messages.last().is_some_and(|message| message.streaming);
        let saved_len = view.messages.len() - usize::from(live);
        if live && let Some(saved) = messages.iter_mut().skip(saved_len.saturating_sub(from))
            .find(|message| message.role == ChatRole::Assistant)
            && let Some(rest) = saved.text.strip_prefix(&view.messages[saved_len].text)
        {
            append_chat_stream_delta(&mut view.messages, ChatRole::Assistant, rest, false);
            finish_chat_streaming(&mut view.messages);
            let row = &mut view.messages[saved_len];
            Arc::make_mut(row).source_timestamp = saved.source_timestamp;
            *saved = row.clone();
        }
        view.expanded.retain(|&index| {
            if index < from { return true; }
            let tool_state = |message: &Arc<ChatMessage>| message.tool.as_ref().map(|tool| tool.state);
            view.messages.get(index).and_then(tool_state) != Some(ToolState::Running)
                || messages.get(index - from).and_then(tool_state) == Some(ToolState::Running)
        });
        for &index in &view.expanded {
            if index >= from && let Some(msg) = messages.get_mut(index - from)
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
            if index >= from && let Some(msg) = messages.get_mut(index - from)
                && msg.tool.is_some()
            {
                let row = Arc::make_mut(msg);
                if let Some(tool) = &mut row.tool {
                    tool.show_full = !tool.show_full;
                }
            }
        }
        view.last_saved_reply = messages.iter().rposition(|message| message.role == ChatRole::Assistant)
            .map(|index| from + index)
            .or_else(|| view.last_saved_reply.filter(|&index| index < from));
        let pending = (live && view.last_saved_reply.is_none_or(|index| index < saved_len))
            .then(|| view.messages.pop().unwrap());
        view.messages.truncate(from);
        view.messages.extend(messages);
        view.messages.extend(pending);
    }

    fn worker_preview_notice(
        pane: &TerminalPane,
        row: &subagent_chat::Row<'_>,
    ) -> (Option<SharedString>, Option<SharedString>) {
        let worker = row.worker;
        let running = matches!(worker.status_label(), "Starting" | "Running");
        let live_preview = pane
            .chat
            .visible_messages()
            .get(row.index)
            .and_then(|message| message.tool.as_deref())
            .filter(|tool| {
                running && tool.name == crate::agent_protocol::subagent_tool::NAME && tool.state == ToolState::Running
            })
            .and_then(worker_progress);
        let terminal_notice = row
            .result
            .filter(|_| matches!(worker.status_label(), "Failed" | "Cancelled"))
            .and_then(|text| text.lines().next())
            .filter(|line| !line.is_empty())
            .map(|line| SharedString::from(&line[..line.floor_char_boundary(line.len().min(512))]));
        (live_preview, terminal_notice)
    }

    fn render_worker_transcript_body(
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
        let running = matches!(row.worker.status_label(), "Starting" | "Running");
        let report = row.result.filter(|result| !result.is_empty() && !view.messages.iter().any(|message| {
            matches!(message.role, ChatRole::Assistant | ChatRole::Thinking | ChatRole::Tool)
        }));
        if !view.messages.is_empty() && report.is_none() {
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
        }
    }

    fn render_subagents_surface(
        &self,
        pane: &TerminalPane,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut view = pane.chat.worker_panel_view.borrow_mut();
        let view = view.get_or_insert_with(|| {
            let app = cx.weak_entity();
            let pane_id = pane.id;
            cx.new(|_| SubagentPanelView { app, pane_id })
        });
        let focus = pane
            .chat
            .worker_panel_focus
            .get_or_init(|| cx.focus_handle().tab_stop(true));
        let pane_id = pane.id;
        let panel = view.entity_id();
        div()
            .id(("tool-panel-subagents", pane_id))
            .debug_selector(|| "tool-panel-subagents".into())
            .size_full()
            .track_focus(focus)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                let Some(list) = this
                    .pane_ref(pane_id)
                    .and_then(|pane| pane.chat.worker_view.as_ref())
                    .map(|worker| &worker.list_state)
                else {
                    return;
                };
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
                App::notify(cx, panel);
            }))
            .child(view.clone())
            .into_any_element()
    }

    fn render_subagents_panel_body(
        &self,
        pane: &TerminalPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane_id = pane.id;
        let tokens = self.tokens(cx);
        let visible = pane.chat.visible_messages();
        let rows = subagent_chat::rows(visible);
        if let Some(view) = &pane.chat.worker_view
            && let Some(row) = rows
                .iter()
                .find(|row| row.index == view.index && row.worker.id == view.id)
        {
            let worker = row.worker;
            let (live_preview, terminal_notice) = Self::worker_preview_notice(pane, row);
            let status_color = match worker.status_label() {
                "Completed" => tokens.block_success,
                "Failed" | "Cancelled" | "Interrupted" => tokens.block_failure,
                _ => tokens.text_muted,
            };
            let back = div()
                .id(("subagent-back", pane_id))
                .debug_selector(|| "subagent-back".to_string())
                .size(px(26.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .cursor(CursorStyle::PointingHand)
                .hover(move |style| style.bg(tokens.sidebar_item_hover))
                .tooltip(|window, cx| {
                    gpui_component::tooltip::Tooltip::new("All subagents").build(window, cx)
                })
                .child(
                    svg()
                        .path("icons/arrow-left.svg")
                        .size(px(14.0))
                        .text_color(tokens.text_secondary),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.back_to_subagents_list(pane_id, cx);
                }));
            let body = self.render_worker_transcript_body(pane, view, row, window, cx);
            return div()
                .size_full()
                .bg(tokens.chat().background)
                .font_family(cx.theme().font_family.clone())
                .text_color(tokens.chat().foreground)
                .flex()
                .flex_col()
                .child(
                    div()
                        .w_full()
                        .px(px(12.0))
                        .py(px(10.0))
                        .border_b_1()
                        .border_color(tokens.chat().border)
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(back)
                                .child(Self::worker_avatar(row.avatar, 3.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(13.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(tokens.text_primary)
                                        .child(worker.display_title()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(12.0))
                                        .text_color(status_color)
                                        .child(worker.status_label()),
                                ),
                        )
                        .children(live_preview.or(terminal_notice).map(|text| {
                            div()
                                .id(("subagent-progress", pane_id))
                                .debug_selector(|| "subagent-progress".to_string())
                                .pl(px(34.0))
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.0))
                                .text_color(tokens.text_secondary)
                                .child(text)
                        })),
                )
                .child(div().flex_1().min_h_0().w_full().child(body))
                .into_any_element();
        }

        let host = UiHost::new(cx.weak_entity());
        if rows.is_empty() {
            return div()
                .id(("subagent-panel-list", pane_id))
                .debug_selector(|| "subagent-panel-list".into())
                .size_full()
                .bg(tokens.chat().background)
                .font_family(cx.theme().font_family.clone())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .px(px(24.0))
                .text_center()
                .child(
                    svg()
                        .path("icons/bot.svg")
                        .size(px(22.0))
                        .text_color(tokens.text_muted),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(tokens.text_primary)
                        .child("No subagents in this conversation yet."),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(tokens.text_muted)
                        .child("Click any subagent run in the chat to inspect it here."),
                )
                .into_any_element();
        }

        let snapshots = Self::worker_row_snapshots(&rows);
        let count = snapshots.len();
        div()
            .id(("subagent-panel-list", pane_id))
            .debug_selector(|| "subagent-panel-list".into())
            .size_full()
            .bg(tokens.chat().background)
            .font_family(cx.theme().font_family.clone())
            .overflow_y_scrollbar()
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .max_w(agent_appearance::COLUMN_WIDTH)
                    .px(agent_appearance::GUTTER)
                    .py(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .pb(px(4.0))
                            .text_size(px(12.0))
                            .text_color(tokens.text_muted)
                            .child(format!(
                                "{count} {}",
                                if count == 1 { "subagent" } else { "subagents" }
                            )),
                    )
                    .children(snapshots.into_iter().map(|row| {
                        Self::render_worker_row_card(
                            "subagent-panel",
                            "subagent-panel-row",
                            pane_id,
                            &row.with_progress(visible),
                            tokens,
                            &host,
                        )
                    })),
            )
            .into_any_element()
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
        let worker = row.worker;
        let (live_preview, terminal_notice) = Self::worker_preview_notice(pane, row);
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

        let body = self.render_worker_transcript_body(pane, view, row, window, cx);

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
                let list = if pane.chat.has_inline_worker() {
                    pane.chat
                        .worker_view
                        .as_ref()
                        .map_or(&pane.chat.list_state, |worker| &worker.list_state)
                } else {
                    &pane.chat.list_state
                };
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
