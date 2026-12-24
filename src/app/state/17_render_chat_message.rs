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
                            .child(
                                div()
                                    .min_w_0()
                                    .when(folded, |body| {
                                        body.max_h(agent_appearance::line_height(cx) * 12.)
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
                                        .style(tokens.chat().markdown(true, cx).agent_context(markdown))
                                        .map(|view| chat_message_view(view, measurement_ready, cx))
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
                                let annotate = message.clone();
                                actions.child(
                                    tool_path_link(
                                        format!("chat-annotate-user-{pane_id}-{index}").into(),
                                        "Annotate a line".into(),
                                        host,
                                        move |this, window, cx| this.annotate_message(pane_id, annotate.clone(), window, cx),
                                    )
                                    .px(px(4.)).text_size(px(11.)).text_color(tokens.chat().muted)
                                    .hover(move |s| s.text_color(tokens.chat().foreground))
                                    .child("Annotate"),
                                ).child(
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
                    .text_color(markdown_text_color);

                let stream = message.stream.as_deref().filter(|_| message.streaming);
                let markdown_source = stream.map_or_else(|| message.markdown().into(), ChatMarkdown::from);
                body = body.child(chat_markdown_view(
                    id,
                    markdown_source,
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
            ChatRole::Status if let Some(kind) = message.notice => {
                let accent = kind.color(tokens);
                agent_appearance::content(div(), cx)
                    .debug_selector(move || format!("runtime-notice-{index}"))
                    .w_full().px_3().py_2().rounded_md().bg(tokens.card_hover)
                    .border_l_2().border_color(accent)
                    .child(div().text_xs().text_color(accent).child(kind.label()))
                    .child(div().mt_1().whitespace_normal().text_color(tokens.text_primary)
                        .child(message.literal.get_or_init(|| SharedString::from(message.text.as_str())).clone()))
                    .into_any_element()
            }
            ChatRole::Status if message.text.contains('\n') || message.text.len() > 70 => agent_appearance::content(div(), cx)
                .w_full()
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .bg(tokens.card_hover)
                .text_color(tokens.text_primary)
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
                    agent_appearance::code(div(), cx)
                        .w_full()
                        .whitespace_normal()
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

    fn worker_avatar(avatar: usize, size: f32, dark: bool) -> gpui::Img {
        let (light_path, dark_path) = subagent_chat::AVATARS[avatar];
        gpui::img(if dark { dark_path } else { light_path })
            .size(px(size))
            .flex_shrink_0()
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
        depth: usize,
        tokens: ThemeTokens,
        host: &UiHost,
    ) -> AnyElement {
        Self::worker_row_button(div(), (id_prefix, selector_prefix), pane_id, row, host)
            .ml(px(14.0) * depth.min(6) as f32)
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
            .child(Self::worker_avatar(row.avatar, 15., tokens.is_dark))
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
                        "failed" | "was cancelled" | "was interrupted" => tokens.block_failure,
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
        Self::worker_row_button(
            tool_activity_row(tokens).h(px(28.)).gap(px(8.)),
            ("subagent", "subagent-row"),
            pane_id,
            row,
            host,
        )
        .rounded(px(5.))
        .when(row.status == "failed", |line| line.text_color(tokens.block_failure))
        .when(row.status == "finished", |line| line.text_color(tokens.block_success))
        .hover(move |line| line.text_color(chat.foreground))
        .focus_visible(move |line| {
            line.bg(tokens.sidebar_item_hover).text_color(chat.foreground)
        })
        .when_some(row.detail.clone(), |line, detail| {
            line.aria_description(detail.clone()).tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(detail.clone()).build(window, cx)
            })
        })
        .child(Self::worker_avatar(row.avatar, 15., tokens.is_dark))
        .child(div().min_w_0().truncate().child(row.inline_label.clone()))
        .when_some(row.detail.clone(), |line, detail| {
            let id = row.id.clone();
            line.child(div().debug_selector(move || format!("subagent-detail-{id}"))
                .flex_1().min_w_0().truncate().text_size(px(12.)).text_color(chat.muted).child(detail))
        })
        .into_any_element()
    }

    fn worker_reconnect(pane: &TerminalPane, cx: &mut Context<Self>) -> Option<Button> {
        use gpui_component::button::ButtonVariants as _;
        if pane.chat.shob_session_id.is_none() || pane.chat.bridge.as_ref().is_some_and(ModelBridge::worker_available)
            || pane.chat.selected_model.as_ref().is_some_and(agent_auth::AgentModel::is_acp)
        {
            return None;
        }
        let pane_id = pane.id;
        Some(Button::new(("subagent-connect", pane_id)).small().ghost()
            .label("Connect to Agent Hub")
            .debug_selector(|| "subagent-connect".into())
            .on_click(cx.listener(move |this, _, window, cx| {
                let Some(pane) = this.pane_ref(pane_id) else { return };
                if this.clear_data_running || pane.chat.running || pane.chat.shob_session_id.is_none()
                    || pane.chat.selected_model.as_ref().is_some_and(agent_auth::AgentModel::is_acp)
                { return; }
                let cwd = this.agent_working_directory(pane);
                if this.native_warmup.as_ref().is_some_and(|warm| warm.pane_id == pane_id) {
                    this.native_warmup = None;
                }
                let Some(pane) = this.pane_mut(pane_id) else { return };
                let restore = pane.chat.worker_view.as_ref().map(|view| (view.index, view.id.clone(), view.in_right_panel));
                if let Err(error) = pane.chat.ensure_agent(cwd, None) {
                    window.push_notification(Notification::new().title("Could not connect to Agent Hub")
                        .message(error), cx);
                    return;
                }
                if let Some((index, id, right)) = restore {
                    this.attach_worker_view(pane_id, index, &id, right, cx);
                }
                if let Some(pane) = this.pane_ref(pane_id) {
                    pane.chat.notify_worker_view(cx);
                }
                cx.notify();
            })))
    }

    fn watch_worker_hub(pane: &TerminalPane, cx: &mut Context<Self>) {
        let mut poll = pane.chat.worker_poll.borrow_mut();
        if poll.is_some() || !pane.chat.bridge.as_ref().is_some_and(ModelBridge::worker_available) {
            return;
        }
        let pane_id = pane.id;
        *poll = Some(cx.spawn(async move |this, cx| {
            use std::time::Duration;
            loop {
                let Ok(Some(query)) = this.update(cx, |this, _| {
                    let pane = this.pane_ref(pane_id)?;
                    let visible = this.active_session().is_some_and(|s| s.panes.iter().any(|p| p.id == pane_id))
                        && (pane.chat.has_inline_worker() || pane.subagents_tab_selected && !pane.tool_panel_hidden);
                    if !pane.chat.active || (!visible && !pane.chat.worker_hub.agents.values().any(|a| a.worker.is_active())
                        && pane.chat.worker_view.as_ref().is_none_or(|v| v.sending.is_none())) {
                        return None;
                    }
                    let bridge = pane.chat.bridge.as_ref().filter(|bridge| bridge.worker_available())?;
                    Some(bridge.session_id().map(|session| {
                        let reply = bridge.agent_query(serde_json::json!({
                            "type": "get_subagents", "rootSessionId": session,
                        }));
                        (session, reply)
                    }))
                }) else { break };
                if let Some((session, reply)) = query {
                    let result = match reply {
                        Ok(reply) => smol::future::race(
                            async { reply.recv().await.map_err(|_| "The agent disconnected.".to_owned())? },
                            async {
                                cx.background_executor().timer(Duration::from_secs(10)).await;
                                Err("Agent Hub did not respond.".to_owned())
                            },
                        ).await,
                        Err(error) => Err(error),
                    };
                    let result = result.and_then(|data| subagent_chat::Hub::parse(&data, &session)
                        .ok_or_else(|| "Agent Hub is unavailable for this session.".to_owned()));
                    let _ = this.update(cx, |this, cx| {
                        let Some(pane) = this.pane_mut(pane_id) else { return };
                        if pane.chat.bridge.as_ref().and_then(ModelBridge::session_id).as_ref() != Some(&session) {
                            return;
                        }
                        match result {
                            Ok(hub) => {
                                if pane.chat.worker_hub_error.take().is_none() && pane.chat.worker_hub == hub {
                                    return;
                                }
                                pane.chat.worker_hub = hub;
                            }
                            Err(error) => {
                                if pane.chat.worker_hub_error.as_deref() == Some(error.as_str()) {
                                    return;
                                }
                                pane.chat.worker_hub_error = Some(error.into());
                            }
                        }
                        pane.chat.notify_worker_view(cx);
                    });
                }
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
            let _ = this.update(cx, |this, _| {
                if let Some(pane) = this.pane_mut(pane_id) {
                    pane.chat.worker_poll.take();
                }
            });
        }));
    }

    fn worker_at<'a>(pane: &'a TerminalPane, index: usize, id: &str) -> Option<&'a subagent_chat::Worker> {
        if index == usize::MAX {
            return Some(&pane.chat.worker_hub.agents.get(id)?.worker);
        }
        pane.chat.visible_messages().get(index)?.tool.as_ref()?.workers.iter().find(|w| w.id == id)
    }

    fn hub_target(pane: &TerminalPane, index: usize, id: &str) -> Option<serde_json::Value> {
        let hub = &pane.chat.worker_hub;
        let agent = hub.lookup(Self::worker_at(pane, index, id)?)?;
        let bridge = pane.chat.bridge.as_ref()?;
        if !agent.can_message || pane.chat.worker_hub_error.is_some() || bridge.session_id()?.as_str() != hub.session {
            return None;
        }
        Some(serde_json::json!({
            "rootSessionId": hub.session,
            "sessionFile": agent.worker.transcript,
            "generation": agent.generation,
        }))
    }

    fn send_worker_message(
        &mut self,
        pane_id: usize,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_mut(pane_id) else { return };
        let Some(view) = pane.chat.worker_view.as_ref() else { return };
        let Some((current, _, generation)) = view.composer.get() else { return };
        if view.sending.is_some() || current != input
            || pane.chat.worker_hub.agents.get(&view.id).is_none_or(|a| a.generation != *generation)
        {
            return;
        }
        let text = input.read(cx).value();
        let message = text.trim();
        if message.is_empty() { return; }
        let Some(target) = Self::hub_target(pane, view.index, &view.id) else { return };
        let Some(bridge) = pane.chat.bridge.as_ref() else { return };
        let reply = bridge.agent_query(serde_json::json!({
            "type": "steer_subagent", "subagentId": view.id, "message": message, "target": target,
        }));
        let input = input.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = match reply {
                Ok(reply) => smol::future::race(
                    async { reply.recv().await.map_err(|_| "The agent disconnected.".to_owned())? },
                    async {
                        cx.background_executor().timer(std::time::Duration::from_secs(60)).await;
                        Err("No response. Check the transcript before sending again.".to_owned())
                    },
                ).await,
                Err(error) => Err(error),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(pane) = this.pane_mut(pane_id) else { return };
                let Some(view) = pane.chat.worker_view.as_mut() else { return };
                if view.composer.get().is_none_or(|(current, _, _)| current != &input) { return; }
                view.sending = None;
                view.delivery = Some(match result {
                    Ok(_) => {
                        // Keep this worker's bridge alive until the next authoritative
                        // snapshot, even when the operator immediately switches panes.
                        if let Some(agent) = pane.chat.worker_hub.agents.get_mut(&view.id) {
                            agent.worker.status = "running".into();
                        }
                        if input.read(cx).value() == text {
                            input.update(cx, |state, cx| state.set_value("", window, cx));
                        }
                        view.show_result = false;
                        view.list_state.follow_tail();
                        Ok("Message accepted".into())
                    }
                    Err(error) => Err(error.into()),
                });
                pane.chat.notify_worker_view(cx);
            });
        });
        let view = pane.chat.worker_view.as_mut().unwrap();
        view.sending = Some(task);
        view.delivery = None;
        pane.chat.notify_worker_view(cx);
    }

    fn worker_composer(
        pane: &TerminalPane,
        view: &WorkerView,
        row: &subagent_chat::Row<'_>,
        tokens: ThemeTokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        use gpui_component::button::ButtonVariants as _;
        let pane_id = pane.id;
        if let Some(connect) = Self::worker_reconnect(pane, cx) {
            return Some(div().p(px(8.)).child(connect));
        }
        if let Some(error) = &pane.chat.worker_hub_error {
            return Some(div().p(px(8.)).text_size(px(12.)).text_color(tokens.block_failure).child(error.clone()));
        }
        let agent = pane.chat.worker_hub.lookup(row.worker)?;
        let mut footer = div().w_full().flex().flex_col().gap(px(5.)).p(px(8.))
            .text_size(px(12.)).text_color(tokens.text_secondary);
        if let Some(model) = &agent.model {
            footer = footer.child(div().min_w_0().truncate().child(model.clone()));
        }
        if row.index != usize::MAX && let Some(usage) = &agent.worker.activity {
            footer = footer.child(usage.clone());
        }
        if agent.can_message && pane.chat.bridge.as_ref().is_some_and(ModelBridge::worker_available) {
            let (input, _, generation) = view.composer.get_or_init(|| {
                let input = cx.new(|cx| InputState::new(window, cx)
                    .placeholder("Message this subagent").max_bytes(65536));
                let sub = cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { secondary: false }) {
                        this.send_worker_message(pane_id, input, window, cx);
                    }
                });
                (input, sub, agent.generation)
            });
            if *generation != agent.generation {
                return Some(footer.child("Worker replaced. Reopen it to send a message."));
            }
            let submit = input.clone();
            let label = match agent.worker.status.as_str() {
                _ if view.sending.is_some() => "Sending…",
                "running" => "Steer",
                "parked" => "Revive & send",
                _ => "Send",
            };
            footer = footer.child(div().flex().items_center().gap(px(6.))
                .child(div().flex_1().min_w_0().child(Input::new(input).small()))
                .child(Button::new(("subagent-send", pane_id)).small().primary().label(label)
                    .debug_selector(|| "subagent-send".into())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.send_worker_message(pane_id, &submit, window, cx);
                    }))));
        }
        if let Some(delivery) = &view.delivery {
            footer = footer.child(match delivery {
                Ok(note) => div().text_color(tokens.text_muted).child(note.clone()),
                Err(error) => div().text_color(tokens.block_failure).child(error.clone()),
            });
        }
        Some(footer)
    }

    fn worker_cancel_selector<'a>(
        pane: &'a TerminalPane,
        index: usize,
        id: &str,
    ) -> Option<(&'a str, Option<&'a str>)> {
        let worker = Self::worker_at(pane, index, id)?;
        if let Some(agent) = pane.chat.worker_hub.lookup(worker) {
            return (agent.can_message && agent.worker.status == "running" && pane.chat.worker_hub_error.is_none())
                .then_some((worker.transcript.as_deref()?.to_str()?, None));
        }
        let tool = pane.chat.visible_messages().get(index)?.tool.as_ref()?;
        if worker.status != "running" || !is_agent_tool(&tool.name) {
            return None;
        }
        let file = worker.transcript.as_deref()?;
        let id = if worker.id.contains('.') { None } else { Some(tool.id.as_deref()?) };
        file.starts_with(crate::paths::shob_sessions_dir()).then_some((file.to_str()?, id))
    }

    fn confirm_worker_cancellation(
        &mut self,
        pane_id: usize,
        title: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_mut(pane_id) else { return };
        let Some(view) = pane.chat.worker_view.as_ref() else { return };
        if !matches!(view.cancellation, None | Some(WorkerCancellation::Failed(_))) {
            return;
        }
        let index = view.index;
        let id = view.id.clone();
        let Some((file, tool)) = Self::worker_cancel_selector(pane, index, &id) else { return };
        let Some(session) = pane.chat.bridge.as_ref().and_then(ModelBridge::session_id) else { return };
        let conversation = pane.chat.conversation_key.clone();
        let file = file.to_owned();
        let tool = tool.map(str::to_owned);
        let target = Self::hub_target(pane, index, &id);
        let detail = format!("Stop {title}? Any work already done will remain.");
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            "Stop this subagent?",
            Some(&detail),
            &[
                gpui::PromptButton::Cancel("Keep running".into()),
                gpui::PromptButton::Ok("Stop subagent".into()),
            ],
            cx,
        );
        let task = cx.spawn(async move |this, cx| {
            let confirmed = answer.await == Ok(1);
            let Ok(Some(reply)) = this.update(cx, |this, cx| {
                let pane = this.pane_mut(pane_id)?;
                let still_owned = pane.chat.conversation_key == conversation
                    && pane.chat.bridge.as_ref().and_then(ModelBridge::session_id).as_ref() == Some(&session)
                    && Self::hub_target(pane, index, &id) == target
                    && Self::worker_cancel_selector(pane, index, &id) == Some((file.as_str(), tool.as_deref()));
                let view = pane.chat.worker_view.as_mut()
                    .filter(|view| view.index == index && view.id == id)?;
                if !confirmed || !still_owned {
                    view.cancellation = None;
                    pane.chat.notify_worker_view(cx);
                    return None;
                }
                use serde_json::json;
                let mut request = json!({"type": "cancel_subagent", "subagentId": id, "sessionFile": file});
                if let Some(tool) = &tool {
                    request["parentToolCallId"] = json!(tool);
                }
                if let Some(target) = target {
                    request["target"] = target;
                }
                let reply = pane.chat.bridge.as_ref().unwrap().agent_query(request);
                view.cancellation = Some(WorkerCancellation::Sending);
                pane.chat.notify_worker_view(cx);
                Some(reply)
            }) else { return };
            let result = match reply {
                Ok(reply) => smol::future::race(
                    async { reply.recv().await.map_err(|_| "The agent disconnected.".to_owned())? },
                    async {
                        cx.background_executor().timer(std::time::Duration::from_secs(10)).await;
                        Err("No response from the agent. Check the subagent status before trying again.".to_owned())
                    },
                ).await,
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| {
                let Some(pane) = this.pane_mut(pane_id).filter(|pane| pane.chat.conversation_key == conversation) else { return };
                let Some(view) = pane.chat.worker_view.as_mut()
                    .filter(|view| view.index == index && view.id == id) else { return };
                view.cancellation = Some(match result {
                    Ok(value) if value["cancelled"] == true => WorkerCancellation::Requested,
                    Ok(_) => WorkerCancellation::Failed("That subagent is no longer running in this session.".into()),
                    Err(error) => WorkerCancellation::Failed(error.into()),
                });
                pane.chat.notify_worker_view(cx);
            });
        });
        let view = pane.chat.worker_view.as_mut().unwrap();
        view.cancellation = Some(WorkerCancellation::Confirming);
        view._cancel = Some(task);
        pane.chat.notify_worker_view(cx);
    }

    fn worker_controls(
        pane: &TerminalPane,
        view: &WorkerView,
        row: &subagent_chat::Row<'_>,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        use gpui_component::button::ButtonVariants as _;
        let pane_id = pane.id;
        let mut controls = div().flex().flex_wrap().items_center().gap(px(6.0));
        if !view.messages.is_empty() && Self::worker_result(view, row).is_some() {
            controls = controls.child(
                Button::new(("subagent-result-toggle", pane_id))
                    .debug_selector(|| "subagent-result-toggle".into())
                    .small()
                    .ghost()
                    .label(if view.show_result { "Transcript" } else { "Result" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(pane) = this.pane_mut(pane_id)
                            && let Some(view) = pane.chat.worker_view.as_mut()
                        {
                            view.show_result = !view.show_result;
                            pane.chat.notify_worker_view(cx);
                        }
                    })),
            );
        }
        if pane.chat.bridge.as_ref().is_some_and(ModelBridge::worker_available)
            && Self::worker_cancel_selector(pane, view.index, &view.id).is_some()
        {
            let title = row.worker.display_title();
            controls = match &view.cancellation {
                Some(WorkerCancellation::Confirming) => controls,
                Some(WorkerCancellation::Sending) => controls.child("Stopping…"),
                Some(WorkerCancellation::Requested) => controls.child("Stop requested"),
                failed => controls
                    .child(Button::new(("subagent-stop", pane_id))
                        .small()
                        .danger()
                        .label("Stop subagent")
                        .debug_selector(|| "subagent-stop".into())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.confirm_worker_cancellation(pane_id, &title, window, cx);
                        })))
                    .children(match failed {
                        Some(WorkerCancellation::Failed(error)) => Some(div()
                            .text_size(px(12.0)).text_color(tokens.block_failure).child(error.clone())),
                        _ => None,
                    }),
            };
        }
        controls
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
        let mut rows = subagent_chat::rows(pane.chat.visible_messages());
        if index == usize::MAX {
            pane.chat.worker_hub.supplement(&mut rows);
        }
        let Some(row) = rows
            .iter()
            .find(|row| row.index == index && row.worker.id == id)
        else {
            return false;
        };
        let avatar = row.avatar;
        let running = row.worker.is_active();
        let shob_session_root = crate::paths::shob_sessions_dir();
        let legacy_session_root = crate::paths::data_dir().join("provider/agent/sessions");
        let path = row.worker.transcript.clone().filter(|path| {
            path.starts_with(&shob_session_root) || path.starts_with(&legacy_session_root)
        });
        let tool = pane.chat.visible_messages().get(index).and_then(|message| message.tool.as_ref());
        if tool.is_some_and(|tool| tool.acp_child.is_some()) {
            pane.chat.park_worker_view();
            let mut view = WorkerView::new(index, id.to_owned(), in_right_panel, None);
            view.avatar = avatar;
            pane.chat.worker_view = Some(view);
            pane.chat.sync_worker_preview();
            return true;
        }
        let native = tool.is_some_and(|tool| tool.name == crate::agent_protocol::subagent_tool::NAME);
        let watch_transcript = index == usize::MAX || path.as_ref().is_some_and(|file| file.starts_with(&shob_session_root))
            || native;
        let tool_id = tool.and_then(|tool| tool.id.clone());
        pane.chat.park_worker_view();
        let id = id.to_owned();
        // A completed transcript may share a display id with a new launch.
        let cached = if running { pane.chat.worker_streams.get(&id) } else { None };
        let accepts_events = index != usize::MAX && running && cached.is_none_or(|stream| stream.bytes != usize::MAX);
        let stream = accepts_events.then(|| pane.chat.worker_streams.remove(&id)).flatten();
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
                let (running, streaming, need_result) = {
                    let Ok(Some(state)) = this.update(cx, |this, _| {
                        let pane = this.pane_ref(pane_id)?;
                        let view = pane.chat.worker_view.as_ref()?;
                        if view.id != load_id || view.index != index {
                            return None;
                        }
                        let worker = Self::worker_at(pane, index, &load_id)?;
                        // The launch receipt can precede creation of the child session.
                        if let Some(file) = worker.transcript.as_ref()
                            .filter(|file| file.starts_with(&shob_session_root) || file.starts_with(&legacy_session_root))
                            && path.as_ref() != Some(file)
                        {
                            path = Some(file.clone());
                            reader = subagent_chat::TranscriptReader::default();
                        }
                        let active = pane.chat.worker_hub.lookup(worker)
                            .map_or_else(|| worker.is_active(), |agent| agent.worker.is_active());
                        Some((active, view.live_events, worker.result.is_none() && view.saved_result.is_none()))
                    }) else {
                        break;
                    };
                    state
                };
                let file = path.as_ref().filter(|_| !(running && streaming));
                let Some(file) = file.cloned() else {
                    if !running {
                        break;
                    }
                    cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                    continue;
                };
                let (next, update, saved_result) = cx.background_executor().spawn(async move {
                    let update = reader.refresh(&file);
                    let saved_result = (!running && need_result)
                        .then(|| subagent_chat::TranscriptReader::report(&file)).flatten();
                    (reader, update, saved_result)
                }).await;
                reader = next;
                if (update.is_some() || saved_result.is_some())
                    && this
                        .update(cx, |this, cx| {
                            if let Some(pane) = this.pane_mut(pane_id)
                                && let Some(view) = pane
                                    .chat
                                    .worker_view
                                    .as_mut()
                                    .filter(|view| view.id == load_id && view.index == index && (!running || !view.live_events))
                            {
                                let in_right_panel = view.in_right_panel;
                                if saved_result.is_some() {
                                    view.saved_result = saved_result;
                                }
                                if let Some((from, messages)) = update {
                                    Self::sync_worker_messages(view, from, messages);
                                }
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
                // A later operator prompt can revive a settled session without another
                // parent task event. Keep the incremental reader while this view is open.
                if !running && !watch_transcript {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(if running { 250 } else { 1500 }))
                    .await;
            }
        });
        let mut view = WorkerView::new(index, id, in_right_panel, Some(load));
        view.accepts_events = accepts_events;
        if let Some(stream) = stream {
            view.live_events = true;
            view.live_bytes = stream.bytes;
            view.messages = stream.messages;
        }
        view.avatar = avatar;
        pane.chat.worker_view = Some(view);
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
        let in_right_panel = self.worker_uses_panel(pane_id, index);
        if self.attach_worker_view(pane_id, index, id, in_right_panel, cx)
            && let Some(pane) = self.pane_ref(pane_id)
        {
            pane.chat.notify_worker_view(cx);
        }
    }

    fn worker_uses_panel(&self, pane_id: usize, index: usize) -> bool {
        index == usize::MAX || self.pane_uses_agent_layout(pane_id)
            || self.pane_ref(pane_id).and_then(|pane| pane.chat.visible_messages().get(index))
                .and_then(|message| message.tool.as_ref()).is_some_and(|tool| tool.acp_child.is_some())
    }

    fn open_worker_view(
        &mut self,
        pane_id: usize,
        index: usize,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let in_right_panel = self.worker_uses_panel(pane_id, index);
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
            pane.chat.park_worker_view();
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
            pane.chat.park_worker_view();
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
        let live_preview = worker.activity.as_deref().and_then(worker_detail).or_else(|| {
            let tool = pane.chat.visible_messages().get(row.index)?.tool.as_deref()?;
            (worker.is_active() && is_agent_tool(&tool.name) && tool.workers.len() == 1)
                .then(|| worker_progress(tool)).flatten()
        });
        let terminal_notice = row
            .result
            .filter(|_| matches!(worker.status_label(), "Failed" | "Cancelled"))
            .and_then(|text| text.lines().next())
            .filter(|line| !line.is_empty())
            .map(|line| SharedString::from(&line[..line.floor_char_boundary(line.len().min(512))]));
        (live_preview, terminal_notice)
    }

    fn worker_result<'a>(view: &'a WorkerView, row: &subagent_chat::Row<'a>) -> Option<&'a str> {
        row.result.or(view.saved_result.as_deref()).filter(|report| !report.trim().is_empty())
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
        let running = row.worker.is_active();
        let report = Self::worker_result(view, row).filter(|_| view.show_result || view.messages.is_empty());
        if !view.messages.is_empty() && report.is_none() {
            return self.render_chat_transcript(
                pane_id,
                view.list_source(running),
                ("subagent-transcript", pane_id),
                "subagent-transcript",
                true,
                None,
                window,
                cx,
            );
        }
        let content = if let Some(report) = report {
            let markdown = gpui_component::text::AgentMarkdownContext {
                pane_id,
                base: Arc::from(self.agent_working_directory_ref(pane)),
            };
            chat_markdown(
                format!("subagent-report-{pane_id}-{}", view.conversation_key).into(),
                report.to_owned(),
                rems(1.0),
                tokens.chat().foreground,
                ChatRenderContext { tokens, window, cx, measurement_ready: None, markdown: Some(&markdown) },
            ).into_any_element()
        } else {
            let notice = if running {
                "Waiting for the subagent’s first message…"
            } else {
                "No transcript or report was saved for this subagent."
            };
            agent_appearance::content(div(), cx)
                .text_color(tokens.text_muted)
                .child(notice)
                .into_any_element()
        };
        div()
            .id(("subagent-transcript", pane_id))
            .debug_selector(|| "subagent-transcript".to_string())
            .size_full()
            .bg(tokens.chat().background)
            .overflow_y_scroll()
            .flex()
            .justify_center()
            .child(agent_appearance::column(cx).py(px(16.0)).child(content))
            .into_any_element()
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
        Self::watch_worker_hub(pane, cx);
        let hub = &pane.chat.worker_hub;
        let visible = pane.chat.visible_messages();
        let live = pane.chat.worker_view.as_ref().and_then(|view| view.live_row(visible));
        let mut rows = if live.is_none() { subagent_chat::rows(visible) } else { Vec::new() };
        if live.is_none() {
            hub.supplement(&mut rows);
        }
        if let Some(view) = &pane.chat.worker_view
            && let Some(row) = live.as_ref().or_else(|| rows.iter()
                .find(|row| row.index == view.index && row.worker.id == view.id))
        {
            let worker = row.worker;
            let (live_preview, terminal_notice) = Self::worker_preview_notice(pane, row);
            let status = hub.lookup(worker).map_or_else(|| worker.status_label(), |a| a.worker.status_label());
            let status_color = match status {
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
                                .child(Self::worker_avatar(row.avatar, 15., tokens.is_dark))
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
                                        .child(status),
                                ),
                        )
                        .child(Self::worker_controls(pane, view, row, tokens, cx))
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
                .children(Self::worker_composer(pane, view, row, tokens, window, cx))
                .into_any_element();
        }

        let host = UiHost::new(cx.weak_entity());
        if rows.is_empty() && hub.advisors.is_empty() {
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
                .children(Self::worker_reconnect(pane, cx))
                .children(pane.chat.worker_hub_error.clone())
                .into_any_element();
        }

        use subagent_chat::HubFilter;
        use gpui_component::button::ButtonVariants as _;
        let count = rows.len();
        let filter = pane.chat.worker_filter;
        let show_advisors = matches!(filter, HubFilter::All | HubFilter::Advisors);
        let (search, _) = pane.chat.worker_search.get_or_init(|| {
            let input = cx.new(|cx| InputState::new(window, cx)
                .placeholder("Search agents or models").max_bytes(256));
            let events = cx.subscribe(&input, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && let Some(pane) = this.pane_mut(pane_id) {
                    pane.chat.notify_worker_view(cx);
                }
            });
            (input, events)
        });
        let query = search.read(cx).value().trim().to_lowercase();
        let matches = |s: &str| query.is_empty() || s.to_lowercase().contains(&query);
        rows.retain(|row| {
            let agent = hub.lookup(row.worker);
            filter.includes(row.worker, agent) && (matches(&row.worker.title)
                || matches(&row.worker.id)
                || agent.and_then(|a| a.model.as_deref()).is_some_and(matches))
        });
        let advisors = hub.advisors.iter().filter(|s| show_advisors && matches(s));
        let advisor_count = advisors.clone().count();
        let tree = subagent_chat::tree(&rows);
        let mut snapshots = Self::worker_row_snapshots(&rows);
        for (snapshot, row) in snapshots.iter_mut().zip(&rows) {
            if let Some(agent) = hub.lookup(row.worker) {
                snapshot.status = worker_status_label(agent.worker.status_label());
                snapshot.inline_label = format!("{} {}", snapshot.title, snapshot.status).into();
                if let Some(detail) = &agent.worker.activity {
                    snapshot.detail = Some(detail.clone().into());
                }
            }
        }
        let mut filters = div().flex().flex_wrap().gap(px(4.));
        for (key, label) in [
            (HubFilter::All, "All"),
            (HubFilter::Running, "Active"),
            (HubFilter::Parked, "Parked"),
            (HubFilter::Failed, "Issues"),
            (HubFilter::Advisors, "Advisors"),
        ] {
            filters = filters.child(Button::new((label, pane_id)).small().compact()
                .when(filter != key, |button| button.ghost())
                .when(filter == key, |button| button.primary())
                .label(label)
                .debug_selector(move || format!("subagent-filter-{label}"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(pane) = this.pane_mut(pane_id) {
                        pane.chat.worker_filter = key;
                        pane.chat.notify_worker_view(cx);
                    }
                })));
        }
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
                agent_appearance::column(cx)
                    .py(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .pb(px(4.0))
                            .text_size(px(12.0))
                            .text_color(tokens.text_muted)
                            .child(format!("Agent Hub · {} of {}{}", snapshots.len() + advisor_count,
                                count + hub.advisors.len(), hub.spend.as_deref().unwrap_or_default())),
                    )
                    .children(Self::worker_reconnect(pane, cx))
                    .children(pane.chat.worker_hub_error.clone())
                    .child(Input::new(search).small())
                    .child(filters)
                    .children(advisors.map(|detail| {
                        div().text_size(px(12.)).text_color(tokens.text_secondary).child(detail.clone())
                    }))
                    .when(snapshots.is_empty() && advisor_count == 0, |column| column.child(
                        div().text_size(px(12.)).text_color(tokens.text_muted)
                            .child("No agents match this filter.")
                    ))
                    .children(tree.into_iter().map(|(slot, depth)| {
                        let row = &snapshots[slot];
                        Self::render_worker_row_card(
                            "subagent-panel",
                            "subagent-panel-row",
                            pane_id,
                            row,
                            depth,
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
        Self::watch_worker_hub(pane, cx);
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
                    pane.chat.park_worker_view();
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
                    agent_appearance::column(cx)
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
                                .child(Self::worker_avatar(row.avatar, 20., tokens.is_dark))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            agent_appearance::content(div(), cx)
                                                .truncate()
                                                .text_color(tokens.text_primary)
                                                .child(worker.display_title()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(tokens.text_muted)
                                                .child(format!(
                                                    "Subagent · {}",
                                                    pane.chat.worker_hub.lookup(worker)
                                                        .map_or_else(|| worker.status_label(), |a| a.worker.status_label())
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
                        )
                        .child(Self::worker_controls(pane, view, row, tokens, cx)),
                ),
            )
            .child(div().flex_1().min_h_0().w_full().child(body))
            .children(Self::worker_composer(pane, view, row, tokens, window, cx))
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
