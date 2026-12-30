impl AppState {
    fn render_chat_message(
        message: &Arc<ChatMessage>,
        options: ChatMessageOptions<'_>,
        host: &UiHost,
        render: ChatRenderContext<'_>,
    ) -> AnyElement {
        let ChatMessageOptions {
            native,
            latest_prompt,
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
                use gpui_component::menu::{ContextMenuExt as _, PopupMenuItem};
                let rewind_label = if latest_prompt { "Undo" } else { "Revert to here" };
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
                let prompt_action = |button: gpui::Stateful<Div>, label: &'static str, icon: &'static str| {
                    button
                        .role(gpui::Role::Button)
                        .flex_shrink_0()
                        .size(px(26.))
                        .flex().items_center().justify_center()
                        .rounded(px(7.))
                        .hover(move |s| s.bg(tokens.pane_header_btn_hover))
                        .focus_visible(move |s| s.bg(tokens.pane_header_btn_hover).text_color(tokens.chat().foreground))
                        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(label).build(window, cx))
                        .child(svg().path(icon).size(px(15.)).text_color(tokens.chat().muted))
                };
                let row = div()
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
                            .mt(px(4.))
                            .mr(px(3.))
                            .gap(px(2.))
                            .child({
                                let copy = text.clone();
                                prompt_action(tool_path_link(
                                    format!("{prefix}chat-copy-user-{pane_id}-{index}").into(),
                                    "Copy prompt".into(), host,
                                    move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.to_string())),
                                ), "Copy prompt", "icons/chat-copy.svg")
                            })
                            .when(!is_worker, |actions| {
                                let edit = text.clone();
                                let annotate = message.clone();
                                actions
                                    .child(prompt_action(tool_path_link(
                                        format!("chat-edit-user-{pane_id}-{index}").into(),
                                        "Edit in empty composer".into(), host,
                                        move |app, window, cx| {
                                            if let Some(input) = app.pane_ref(pane_id).and_then(|p| p.input_state.clone())
                                                && input.read(cx).value().trim().is_empty()
                                            {
                                                input.update(cx, |input, cx| {
                                                    input.set_value(edit.clone(), window, cx);
                                                    input.focus(window, cx);
                                                });
                                            }
                                        },
                                    ), "Edit in empty composer", "icons/pencil.svg"))
                                    .child(prompt_action(tool_path_link(
                                        format!("chat-annotate-user-{pane_id}-{index}").into(),
                                        "Annotate a line".into(), host,
                                        move |app, window, cx| app.annotate_message(pane_id, annotate.clone(), window, cx),
                                    ), "Annotate a line", "icons/annotate.svg"))
                                    .when(native, |actions| {
                                        let target = Arc::downgrade(message);
                                        let fork = target.clone();
                                        let rewind_id = if latest_prompt { "undo" } else { "revert" };
                                        actions
                                            .child(div().mx(px(3.)).w(px(1.)).h(px(13.)).bg(tokens.border_subtle))
                                            .child(prompt_action(tool_path_link(
                                                format!("chat-fork-user-{pane_id}-{index}").into(),
                                                "Fork from here".into(), host,
                                                move |app, window, cx| app.time_travel(
                                                    pane_id, time_travel::Action::Fork(fork.clone()), window, cx,
                                                ),
                                            ), "Fork from here", "icons/git-branch.svg"))
                                            .child(prompt_action(tool_path_link(
                                                format!("chat-{rewind_id}-user-{pane_id}-{index}").into(),
                                                rewind_label.into(), host,
                                                move |app, window, cx| app.time_travel(
                                                    pane_id, time_travel::Action::Revert(target.clone()), window, cx,
                                                ),
                                            ), rewind_label, "icons/undo-2.svg"))
                                    })
                            }),
                    );
                if native && !is_worker {
                    let owner = host.app.clone();
                    let target = Arc::downgrade(message);
                    row.context_menu(move |menu, _, _| {
                        let host = UiHost::new(owner.clone());
                        let copy = text.clone();
                        let fork = target.clone();
                        let rewind = target.clone();
                        menu.item(PopupMenuItem::new("Copy message").on_click(move |_, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.to_string()));
                        }))
                        .item(PopupMenuItem::new("Fork from here").on_click(host.listener(move |app, _, window, cx| {
                            app.time_travel(pane_id, time_travel::Action::Fork(fork.clone()), window, cx);
                        })))
                        .separator()
                        .item(PopupMenuItem::new(rewind_label).on_click(host.listener(move |app, _, window, cx| {
                            app.time_travel(pane_id, time_travel::Action::Revert(rewind.clone()), window, cx);
                        })))
                    }).into_any_element()
                } else {
                    row.into_any_element()
                }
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
        pane_id: usize,
        row: &WorkerRowSnapshot,
        host: &UiHost,
    ) -> gpui::Stateful<Div> {
        let index = row.index;
        let id = row.id.clone();
        element
            .id(SharedString::from(format!(
                "live-worker-{pane_id}-{index}-{id}"
            )))
            .debug_selector({
                let id = id.clone();
                move || format!("live-worker-{id}")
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

    fn can_resume_worker_hub(&self, pane: &TerminalPane) -> bool {
        let chat = &pane.chat;
        !self.clear_data_running && chat.active && chat.worker_selected && !pane.tool_panel_hidden
            && !chat.running && chat.bridge.is_none() && chat.shob_session_id.is_some()
            && !chat.selected_model.as_ref().is_some_and(agent_auth::AgentModel::is_acp)
    }

    fn resume_worker_hub(&mut self, pane_id: usize, cx: &mut Context<Self>) {
        let Some(pane) = self.active_session().and_then(|session| session.panes.iter().find(|p| p.id == pane_id))
            .filter(|pane| self.can_resume_worker_hub(pane)) else { return };
        let cwd = self.agent_working_directory(pane);
        // A parked prewarm only activates on a parent prompt, not a worker query.
        if self.native_warmup.as_ref().is_some_and(|warm| warm.pane_id == pane_id) {
            self.native_warmup = None;
        }
        let Some(pane) = self.pane_mut(pane_id) else { return };
        match pane.chat.ensure_agent(cwd, None) {
            Ok(()) => Self::watch_worker_hub(pane, cx),
            Err(error) => pane.chat.worker_hub_error = Some(error.into()),
        }
        pane.chat.notify_worker_view(cx);
        cx.notify();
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
                        && pane.chat.worker_selected && !pane.tool_panel_hidden;
                    if !pane.chat.active || (!visible && !pane.chat.worker_hub.agents.values().any(|a| a.worker.is_active())
                        && !pane.chat.worker_tabs.iter().any(|tab| tab.composer.sending.is_some())) {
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
        key: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_mut(pane_id) else { return };
        if pane.chat.selected_worker_key() != Some(key)
            || pane.chat.selected_model.as_ref().is_some_and(agent_auth::AgentModel::is_acp)
        {
            return;
        }
        let Some(slot) = pane.chat.worker_tabs.iter().position(|tab| tab.key == key) else { return };
        let tab = &pane.chat.worker_tabs[slot];
        let Some((input, _)) = tab.composer.editor.get() else { return };
        let Some(&generation) = tab.composer.generation.get() else { return };
        if tab.composer.sending.is_some()
            || pane.chat.worker_hub.agents.get(&tab.id).is_none_or(|a| a.generation != generation)
        {
            return;
        }
        let Some(bridge) = pane.chat.bridge.as_ref().filter(|bridge| bridge.worker_available()) else { return };
        let Some(target) = Self::hub_target(pane, tab.index, &tab.id) else { return };
        let text = input.read(cx).value();
        let message = text.trim();
        if message.is_empty() { return; }
        let revision = tab.composer.revision;
        let reply = bridge.agent_query(serde_json::json!({
            "type": "steer_subagent", "subagentId": tab.id, "message": message, "target": target,
        }));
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
                let Some(tab) = pane.chat.worker_tabs.iter_mut().find(|tab| tab.key == key) else { return };
                tab.composer.sending = None;
                tab.composer.delivery = Some(match result {
                    Ok(_) => {
                        if tab.composer.revision == revision
                            && let Some((input, _)) = tab.composer.editor.get()
                        {
                            input.update(cx, |state, cx| state.set_value("", window, cx));
                        }
                        if let Some(agent) = pane.chat.worker_hub.agents.get_mut(&tab.id)
                            && agent.generation == generation
                        {
                            agent.worker.status = "running".into();
                            if let Some(view) = pane.chat.worker_view.as_mut()
                                && view.index == tab.index && view.id == tab.id
                            {
                                view.show_result = false;
                                view.list_state.follow_tail();
                            }
                        }
                        Ok("Message accepted".into())
                    }
                    Err(error) => Err(error.into()),
                });
                pane.chat.notify_worker_view(cx);
            });
        });
        let composer = &mut pane.chat.worker_tabs[slot].composer;
        composer.sending = Some(task);
        composer.delivery = None;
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
        let pane_id = pane.id;
        let key = pane.chat.selected_worker_key()?;
        let tab = pane.chat.worker_tabs.iter().find(|tab| tab.key == key
            && tab.index == view.index && tab.id == view.id)?;
        let composer = &tab.composer;
        let agent = pane.chat.worker_hub.lookup(row.worker);
        let worker = agent.map_or(row.worker, |agent| &agent.worker);
        let mut footer = agent_appearance::column(cx).mx_auto().flex_shrink_0().flex().flex_col().gap(px(5.)).pb(px(12.));
        if let Some(usage) = &worker.activity && worker.activity != row.worker.activity {
            footer = footer.child(usage.clone());
        }

        let reason = if pane.chat.selected_model.as_ref().is_some_and(agent_auth::AgentModel::is_acp) {
            Some("ACP subagents are read-only.")
        } else if agent.is_some_and(|agent| agent.advisor) {
            Some("Advisors are read-only.")
        } else if pane.chat.worker_hub_error.is_some() {
            Some("Connection unavailable")
        } else if pane.chat.worker_hub.session.is_empty()
            && (pane.chat.shob_session_id.is_some() || pane.chat.bridge.is_some())
        {
            Some("Connecting…")
        } else if !pane.chat.bridge.as_ref().is_some_and(|bridge| bridge.worker_available()
            && bridge.session_id().as_deref() == Some(pane.chat.worker_hub.session.as_str()))
            || agent.is_none()
        {
            Some("Draft only")
        } else if let Some(agent) = agent && !agent.can_message {
            Some("This worker is read-only.")
        } else if let Some(agent) = agent
            && *composer.generation.get_or_init(|| agent.generation) != agent.generation
        {
            Some("Worker replaced. Copy your draft and reopen the tab to send.")
        } else {
            None
        };
        let (input, _) = composer.editor.get_or_init(|| {
            let input = cx.new(|cx| InputState::new(window, cx)
                .placeholder("Message this subagent").auto_grow(1, 8).max_bytes(65536));
            let draft = composer.restored.take();
            if !draft.is_empty() {
                input.update(cx, |state, cx| state.set_value(draft, window, cx));
            }
            let subscription = cx.subscribe(&input, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(pane) = this.pane_mut(pane_id)
                    && let Some(tab) = pane.chat.worker_tabs.iter_mut().find(|tab| tab.key == key)
                {
                    tab.composer.revision += 1;
                    pane.chat.notify_worker_view(cx);
                    this.schedule_workspace_save(cx);
                }
            });
            (input, subscription)
        });
        if tab.focus_pending.replace(false) {
            let focus = input.read(cx).focus_handle().clone();
            window.defer(cx, move |window, cx| focus.focus(window, cx));
        }
        let label = match worker.status.as_str() {
            _ if composer.sending.is_some() => "Sending…",
            "running" => "Steer",
            "parked" => "Revive & send",
            _ => "Send",
        };
        let enabled = reason.is_none() && composer.sending.is_none()
            && input.read(cx).text().chars().any(|ch| !ch.is_whitespace());
        let target = ComposerTarget::Worker { pane: pane_id, key };
        let editor = target.editor(input, true, None, cx)
            .key_context("WorkerComposer")
            .on_action(|_: &gpui_component::input::Enter, _, cx| cx.stop_propagation());
        let error = pane.chat.worker_hub_error.as_ref();
        let info = div().id(("worker-connection", key)).flex_1().min_w_0().truncate()
            .when_some(error, |info, error| {
                let error = error.clone();
                info.text_color(tokens.block_failure)
                    .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(error.clone()).build(window, cx))
            })
            .children(reason.map(SharedString::from).or_else(|| agent.and_then(|a| a.model.clone()).map(SharedString::from)));
        footer = footer.child(target.frame(true, tokens)
            .child(ComposerTarget::prompt(editor.into_any_element(), true))
            .child(ComposerTarget::toolbar(true).pl(px(5.)).text_size(px(12.)).text_color(tokens.text_secondary)
                .child(info)
                .when(error.is_some() && pane.chat.bridge.is_none(), |bar| {
                    use gpui_component::button::ButtonVariants as _;
                    bar.child(Button::new(("worker-retry", key)).small().ghost().label("Retry")
                        .debug_selector(|| "worker-retry".into())
                        .on_click(cx.listener(move |this, _, _, cx| this.resume_worker_hub(pane_id, cx))))
                })
                .when(reason.is_none(), |bar| bar.child(label))
                .child(target.send_button(enabled, label, tokens, cx))));
        if let Some(delivery) = &composer.delivery {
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
        let mut controls = div().flex().flex_wrap().justify_end().items_center().gap(px(6.0));
        if !view.messages.is_empty() && Self::worker_result(view, row).is_some() {
            controls = controls.child(
                Button::new(("subagent-result-toggle", pane_id))
                    .debug_selector(|| "subagent-result-toggle".into())
                    .small()
                    .outline()
                    .rounded(px(14.))
                    .px(px(12.))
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
        if !pane.chat.worker_tabs.iter().any(|tab| tab.index == index && tab.id == id) {
            let title = row.worker.display_title().into();
            let key = pane.chat.next_worker_key;
            pane.chat.next_worker_key += 1;
            pane.chat.worker_tabs.push(WorkerTab {
                key, index, id: id.to_owned(), avatar, title,
                composer: WorkerComposer::default(), focus_pending: Default::default(),
            });
        }
        pane.chat.worker_selected = true;
        pane.chat.info_open_compact = false;
        let tool = pane.chat.visible_messages().get(index).and_then(|message| message.tool.as_ref());
        if tool.is_some_and(|tool| tool.acp_child.is_some()) {
            pane.chat.park_worker_view();
            let mut view = WorkerView::new(index, id.to_owned(), None);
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
                                if saved_result.is_some() {
                                    view.saved_result = saved_result;
                                }
                                if let Some((from, messages)) = update {
                                    Self::sync_worker_messages(view, from, messages);
                                }
                                pane.chat.sync_worker_preview();
                                pane.chat.notify_worker_view(cx);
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
        let mut view = WorkerView::new(index, id, Some(load));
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

    fn restore_worker_tabs(&mut self, pane_id: usize, saved: workspace_state::SavedWorkerView, cx: &mut Context<Self>) {
        if saved.tabs.is_empty() {
            if let (Some(index), Some(id)) = (saved.worker_index, saved.worker_id) {
                self.attach_worker_view(pane_id, index, &id, cx);
            }
            return;
        }
        let Some(pane) = self.pane_mut(pane_id) else { return };
        let rows = subagent_chat::rows(&pane.chat.messages);
        let mut selected = None;
        for tab in saved.tabs.into_iter().take(WorkerStream::MAX_WORKERS) {
            let Some(row) = rows.iter().find(|row| row.index == tab.index && row.worker.id == tab.id) else { continue };
            if tab.key >= usize::MAX - WorkerStream::MAX_WORKERS || pane.chat.worker_tabs.iter().any(|old| {
                old.key == tab.key || old.index == tab.index && old.id == tab.id
            }) { continue; }
            if saved.selected_tab == Some(tab.key) {
                selected = Some((tab.index, tab.id.clone()));
            }
            pane.chat.next_worker_key = pane.chat.next_worker_key.max(tab.key + 1);
            pane.chat.worker_tabs.push(WorkerTab {
                key: tab.key, index: tab.index, id: tab.id, avatar: row.avatar,
                title: row.worker.display_title().into(),
                composer: WorkerComposer::from_draft(tab.draft), focus_pending: Default::default(),
            });
        }
        if let Some((index, id)) = selected {
            self.attach_worker_view(pane_id, index, &id, cx);
        }
    }

    fn open_worker_view(&mut self, pane_id: usize, index: usize, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_ref(pane_id) else { return };
        if let Some(tab) = pane.chat.worker_tabs.iter().find(|tab| tab.index == index && tab.id == id) {
            self.select_worker_tab(pane_id, tab.key, cx);
            return;
        }
        if pane.chat.worker_tabs.len() >= WorkerStream::MAX_WORKERS {
            window.push_notification(Notification::new().message("Close a subagent tab before opening another."), cx);
            return;
        }
        if self.attach_worker_view(pane_id, index, id, cx) {
            self.activate_worker_tab(pane_id, cx);
        }
    }

    fn select_worker_tab(&mut self, pane_id: usize, key: usize, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_ref(pane_id) else { return };
        let Some(tab) = pane.chat.worker_tabs.iter().find(|tab| tab.key == key) else { return };
        if !pane.chat.worker_view.as_ref().is_some_and(|view| view.index == tab.index && view.id == tab.id)
            && !self.attach_worker_view(pane_id, tab.index, &tab.id.clone(), cx)
        {
            return;
        }
        self.activate_worker_tab(pane_id, cx);
    }

    fn activate_worker_tab(&mut self, pane_id: usize, cx: &mut Context<Self>) {
        let order = self.ordered_tool_panel_tabs(pane_id);
        let Some(pane) = self.pane_mut(pane_id) else { return };
        pane.chat.worker_selected = true;
        let Some(key) = pane.chat.selected_worker_key() else { return };
        Self::set_plan_tab_selected(pane, false, cx);
        pane.context_tab_selected = false;
        pane.tool_panel_chooser = None;
        pane.tool_panel_hidden = false;
        pane.tool_panel_order = order;
        if let Some(position) = pane.tool_panel_order.iter().position(|tab| *tab == workspace_state::ToolPanelTab::Worker(key)) {
            pane.tool_panel_scroll.get_or_insert_with(gpui::ScrollHandle::new).scroll_to_item(position);
        }
        if let Some(tab) = pane.chat.worker_tabs.iter().find(|tab| tab.key == key) {
            tab.focus_pending.set(true);
        }
        pane.chat.notify_worker_view(cx);
        self.focused_pane_id = Some(pane_id);
        self.reveal_tool_panel_chat(pane_id, cx);
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn close_worker_tab(&mut self, pane_id: usize, key: usize, window: &mut Window, cx: &mut Context<Self>) {
        use workspace_state::ToolPanelTab;
        let Some(pane) = self.pane_mut(pane_id) else { return };
        let Some(index) = pane.chat.worker_tabs.iter().position(|tab| tab.key == key) else { return };
        let tab = pane.chat.worker_tabs.remove(index);
        pane.tool_panel_order.retain(|item| *item != ToolPanelTab::Worker(key));
        if pane.chat.worker_view.as_ref().is_some_and(|view| view.index == tab.index && view.id == tab.id) {
            pane.chat.park_worker_view();
            if std::mem::take(&mut pane.chat.worker_selected) {
                if let Some(next) = pane.chat.worker_tabs.get(index).or_else(|| pane.chat.worker_tabs.last()).map(|tab| tab.key) {
                    self.select_worker_tab(pane_id, next, cx);
                } else if !self.select_remaining_tool_panel(pane_id, window, cx) {
                    self.focus_pane_input(pane_id, window, cx);
                }
            }
        }
        self.schedule_workspace_save(cx);
        cx.notify();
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
        let review = report.and_then(|_| {
            let cache = pane.chat.row_cache.borrow();
            cache.workers.iter().find(|worker| worker.index == row.index && worker.id == row.worker.id)
                .and_then(|worker| worker.review.clone())
        });
        let content = if let Some(review) = review {
            review.render(pane_id, &row.worker.id, tokens, &UiHost::new(cx.weak_entity())).into_any_element()
        } else if let Some(report) = report {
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
        let status = pane.chat.worker_hub.lookup(worker)
            .map_or_else(|| worker.status_label(), |agent| agent.worker.status_label());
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
                        .py(px(10.))
                        .border_b_1()
                        .border_color(tokens.chat().border)
                        .flex().items_center().gap(px(10.))
                        .child(Self::worker_avatar(row.avatar, 22., tokens.is_dark))
                        .child(
                            div().flex_1().min_w_0().flex().flex_col().gap(px(2.))
                                .child(agent_appearance::content(div(), cx)
                                    .truncate().font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(tokens.text_primary)
                                    .child(worker.display_title()))
                                .child(div().flex().items_center().gap(px(6.)).min_w_0()
                                    .text_size(px(12.)).text_color(tokens.text_muted)
                                    .child(div().flex_shrink_0().child(status))
                                    .when_some(live_preview.or(terminal_notice), |line, text| {
                                        line.child("·").child(div()
                                            .id(("subagent-progress", pane_id))
                                            .debug_selector(|| "subagent-progress".into())
                                            .min_w_0().truncate().child(text))
                                    })),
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
        self.render_parent_chat(pane, cx)
    }

    fn render_worker_panel(&self, pane: &TerminalPane, cx: &mut Context<Self>) -> AnyElement {
        let Some(worker) = pane.chat.worker_view.as_ref() else {
            return div().into_any_element();
        };
        let pane_id = pane.id;
        if pane.chat.worker_hub_error.is_none() && self.can_resume_worker_hub(pane) {
            let app = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = app.update(cx, |this, cx| this.resume_worker_hub(pane_id, cx));
            });
        } else {
            Self::watch_worker_hub(pane, cx);
        }
        let panel = pane.chat.worker_panel.get_or_init(|| {
            let app = cx.weak_entity();
            cx.new(|cx| WorkerPanel { app, pane_id, focus: cx.focus_handle().tab_stop(true) })
        });
        div()
            .id(("subagent-panel", pane_id))
            .debug_selector(|| "subagent-panel".into())
            .size_full()
            .overflow_hidden()
            .track_focus(&panel.read(cx).focus)
            .aria_label("Subagent details")
            .on_key_down(Self::transcript_scroll_keys(worker.list_state.clone(), panel.entity_id()))
            .child(panel.clone().cached(StyleRefinement::default().size_full()))
            .into_any_element()
    }

    fn transcript_scroll_keys(
        list: TranscriptListState,
        transcript: gpui::EntityId,
    ) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) {
        move |event, _, cx| {
            if event.keystroke.modifiers.modified() {
                return;
            }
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
            cx.notify(transcript);
        }
    }

    fn render_parent_chat(&self, pane: &TerminalPane, cx: &mut Context<Self>) -> AnyElement {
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
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                this.worker_tree_shortcut(pane_id, event, cx);
            }))
            .on_key_down(Self::transcript_scroll_keys(pane.chat.list_state.clone(), transcript))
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
