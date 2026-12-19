
impl AppState {
    fn plan_icon(color: Hsla) -> impl IntoElement {
        svg()
            .path("icons/lightbulb.svg")
            .size(px(15.0))
            .text_color(color)
    }

    fn toggle_plan_mode(&mut self, pane_id: usize, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_mut(pane_id).filter(|pane| {
            pane.chat.active && !pane.chat.running && !pane.chat.plan_transition && !pane.chat.has_inline_worker()
        }) else {
            return;
        };
        let enabled = !pane.chat.plan_mode;
        if let Some(result) = pane.chat.bridge.as_ref().and_then(|bridge| bridge.set_native_plan(enabled)) {
            match result {
                Ok(()) => {
                    pane.chat.plan_transition = true;
                    if enabled && !pane.chat.follow_ups.is_empty() {
                        pane.chat.follow_ups_paused = true;
                    }
                }
                Err(error) => pane.chat.startup_error = Some(error),
            }
            cx.notify();
            return;
        }
        pane.chat.plan_mode = enabled;
        pane.chat.pending_plan = None;
        if pane.chat.plan_mode && !pane.chat.follow_ups.is_empty() {
            pane.chat.follow_ups_paused = true;
        }
        Self::update_plan_placeholder(pane, cx);
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn plan_placeholder(pane: &TerminalPane) -> &'static str {
        if !pane.chat.plan_mode {
            "Work with Shob"
        } else if pane.chat.pending_plan.is_some() {
            agent_plan::REVISION_PLACEHOLDER
        } else {
            agent_plan::PLACEHOLDER
        }
    }

    fn update_plan_placeholder(pane: &TerminalPane, cx: &mut App) {
        if pane.chat.active
            && let Some(input) = &pane.input_state
        {
            input.update(cx, |input, cx| {
                input.set_placeholder_text(Self::plan_placeholder(pane), cx)
            });
        }
    }

    fn decide_plan(
        &mut self,
        pane_id: usize,
        revision: &str,
        implement: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self
            .pane_ref(pane_id)
            .filter(|pane| Self::pending_plan_decision(pane) == Some(revision))
        else {
            return;
        };
        let native = agent_plan::native_revision(revision);
        if implement {
            let Some(message) = pane
                .chat
                .latest_turn_plan()
                .filter(|message| message.plan_id.as_deref() == Some(revision))
            else {
                return;
            };
            let proposal = agent_plan::Proposal {
                id: revision.into(),
                markdown: message.text.clone(),
            };
            let cwd = self.agent_working_directory(pane);
            if pane
                .chat
                .pending_plan
                .as_ref()
                .is_none_or(|pending| pending.cwd != cwd)
            {
                self.pane_mut(pane_id).unwrap().chat.startup_error = Some("The working directory changed. Revise the plan for this checkout before implementing it.".into());
                cx.notify();
                return;
            }
            if !self.start_agent_turn_in_mode(
                    pane_id,
                    if native { "Implement the approved plan.".into() } else { proposal.implementation_prompt() },
                    cwd,
                    agent_bridge::TurnMode::ImplementPlan,
                    cx,
                )
            {
                return;
            }
        }
        if let Some(pane) = self.pane_mut(pane_id) {
            if !(implement && native) {
                pane.chat.pending_plan = None;
                if implement {
                    pane.chat.plan_mode = false;
                }
            }
            Self::update_plan_placeholder(pane, cx);
        }
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn pending_plan_decision(pane: &TerminalPane) -> Option<&str> {
        pane.chat
            .pending_plan
            .as_ref()
            .filter(|_| {
                pane.chat.active
                    && pane.chat.plan_mode
                    && !pane.chat.plan_transition
                    && !pane.chat.visible_running()
                    && !pane.chat.has_inline_worker()
                    && pane.chat.requests.is_empty()
                    && pane.chat.auth.is_none()
                    && !pane.input_submitting
            })
            .map(|pending| pending.id.as_str())
    }

    fn validate_plan_draft(
        &self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pane) = self.pane_ref(pane_id) else {
            return true;
        };
        let Some(input) = &pane.input_state else {
            return true;
        };
        let text = input.read(cx).text();
        if !text
            .chars()
            .skip_while(|ch| ch.is_whitespace())
            .take(agent_plan::REVIEW_PREFIX.len())
            .eq(agent_plan::REVIEW_PREFIX.chars())
        {
            return true;
        }
        let result = (|| {
            let revision = Self::pending_plan_decision(pane).ok_or(agent_plan::STALE_REVIEW)?;
            let proposal = pane
                .chat
                .latest_turn_plan()
                .filter(|message| message.plan_id.as_deref() == Some(revision))
                .ok_or(agent_plan::STALE_REVIEW)?;
            if pane.chat.pending_plan.as_ref().is_some_and(|pending| {
                pending.cwd != self.agent_working_directory(pane)
            }) {
                return Err("The working directory changed. Remove the revision header to plan for this checkout.");
            }
            if text.len() > agent_plan::MAX_REVIEW_BYTES {
                return Err("Keep plan feedback below 64 KiB.");
            }
            agent_plan::validate_review(&text.to_string(), revision, &proposal.text)
        })();
        if let Err(error) = result {
            window.push_notification(Notification::warning(error), cx);
            return false;
        }
        true
    }

    fn sync_plan_comments(&mut self, pane_id: usize, draft: &str, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        let revision = pane.chat.plan_tab.as_ref()
            .and_then(|(_, message)| message.plan_id.as_deref());
        if let (Some(revision), Some(review)) = (revision, pane.chat.plan_view.review.as_mut())
            && review.sync(draft, revision)
        {
            cx.notify();
        }
    }

    fn edit_plan_comment(
        &mut self,
        pane_id: usize,
        proposal: &Arc<ChatMessage>,
        target: usize,
        remove: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_ref(pane_id).filter(|pane| {
            Self::reviewing_plan(pane, proposal)
        }) else {
            return;
        };
        let (Some(input), Some(revision)) = (pane.input_state.clone(), proposal.plan_id.as_deref())
        else {
            return;
        };
        let draft = input.read(cx).value();
        match agent_plan::edit_comment(&draft, revision, target, remove) {
            Ok((text, cursor)) => {
                self.focus_pane_input(pane_id, window, cx);
                input.update(cx, |state, cx| {
                    if text.as_str() != draft.as_ref() {
                        state.set_value(text, window, cx);
                    }
                    let position = state.text().offset_to_position(cursor);
                    state.set_cursor_position(position, window, cx);
                });
                self.schedule_workspace_save(cx);
            }
            Err(error) => {
                window.push_notification(Notification::warning(error), cx);
            }
        }
    }

    fn reviewing_plan(pane: &TerminalPane, proposal: &Arc<ChatMessage>) -> bool {
        proposal.plan_id.as_deref().is_some_and(|revision| {
            Self::pending_plan_decision(pane) == Some(revision)
                && pane.chat.plan_tab_selected
                && !pane.tool_panel_hidden
                && pane.chat.plan_tab.as_ref().is_some_and(|(_, visible)| Arc::ptr_eq(visible, proposal))
        })
    }

    fn render_plan_decision(
        &self,
        id: usize,
        revision: &str,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let accept = revision.to_owned();
        let close = revision.to_owned();
        div()
            .flex()
            .flex_col()
            .gap(px(7.0))
            .pb(px(4.0))
            .text_size(px(13.0))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child("Implement this plan?")
                    .child(sidebar_icon_button(
                        ("dismiss-plan-decision", id),
                        "icons/x.svg",
                        12.0,
                        &tokens,
                        cx.listener(move |this, _, _, cx| this.decide_plan(id, &close, false, cx)),
                    )),
            )
            .child(
                div()
                    .id(("implement-plan", id))
                    .debug_selector(|| "implement-plan".into())
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .h(px(32.0))
                    .px(px(8.0))
                    .rounded(px(8.0))
                    .bg(tokens.card_hover)
                    .hover(|button| button.bg(tokens.sidebar_item_hover))
                    .cursor_pointer()
                    .child(
                        svg()
                            .path("icons/status-check.svg")
                            .size(px(15.0))
                            .text_color(tokens.text_secondary),
                    )
                    .child("Yes, implement this plan")
                    .child(div().flex_1())
                    .child(
                        svg()
                            .path("icons/arrow-right.svg")
                            .size(px(14.0))
                            .text_color(tokens.text_secondary),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.decide_plan(id, &accept, true, cx);
                        }),
                    ),
            )
    }

    fn render_plan_feedback(
        &self,
        id: usize,
        revision: &str,
        input: impl IntoElement,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let skip = revision.to_owned();
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(4.0))
            .text_size(px(13.0))
            .text_color(tokens.text_secondary)
            .child(
                svg()
                    .path("icons/pencil.svg")
                    .size(px(14.0))
                    .text_color(tokens.text_secondary)
                    .flex_none(),
            )
            .child(div().flex_1().min_w_0().child(input))
            .child(
                sidebar_icon_button(
                    ("submit-plan-feedback", id),
                    "icons/arrow-up.svg",
                    14.0,
                    &tokens,
                    cx.listener(move |this, _, window, cx| {
                        this.submit_agent_prompt(id, window, cx)
                    }),
                )
                .tooltip(|window, cx| {
                    gpui_component::tooltip::Tooltip::new("Request a revision").build(window, cx)
                }),
            )
            .child(
                div()
                    .id(("skip-plan", id))
                    .debug_selector(|| "skip-plan".into())
                    .rounded_full()
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .px(px(9.0))
                    .py(px(3.0))
                    .cursor_pointer()
                    .hover(|button| button.bg(tokens.card_hover))
                    .child("Skip")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.decide_plan(id, &skip, false, cx);
                        }),
                    ),
            )
    }

    fn set_plan_tab_revision(pane: &mut TerminalPane, row: usize, cx: &mut App) -> bool {
        let Some(message) = pane.chat.messages.get(row)
            .filter(|message| message.role == ChatRole::Plan)
            .cloned()
        else {
            return false;
        };
        let mut number = 0;
        let mut total = 0;
        let mut previous = None;
        let mut next = None;
        for (index, item) in pane.chat.messages.iter().enumerate() {
            if item.role != ChatRole::Plan {
                continue;
            }
            total += 1;
            if index < row {
                previous = Some(index);
            } else if index == row {
                number = total;
            } else if next.is_none() {
                next = Some(index);
            }
        }
        let view = &mut pane.chat.plan_view;
        view.number = number;
        view.total = total;
        view.previous = previous;
        view.next = next;
        if pane.chat.plan_tab.as_ref().is_some_and(|(index, shown)| {
            *index == row && Arc::ptr_eq(shown, &message)
        }) {
            return true;
        }
        let mut review = agent_plan::Review::new(
            &message.text,
            previous.map(|index| pane.chat.messages[index].text.as_str()),
        );
        if let (Some(input), Some(revision)) = (&pane.input_state, message.plan_id.as_deref()) {
            review.sync(&input.read(cx).value(), revision);
        }
        view.review = Some(review);
        if let Some((previous, _)) = pane.chat.plan_tab.replace((row, message)) {
            pane.chat.invalidate_message_row(previous);
        }
        pane.chat.invalidate_message_row(row);
        pane.chat.notify_content(cx);
        true
    }

    fn refresh_plan_tab(pane: &mut TerminalPane, cx: &mut App) {
        let Some((shown, _)) = &pane.chat.plan_tab else {
            return;
        };
        let Some(latest) = pane.chat.messages.iter().rposition(|message| {
            message.role == ChatRole::Plan
                && message.plan_id.as_ref().is_some_and(|revision| {
                    pane.chat.pending_plan.as_ref().is_some_and(|pending| &pending.id == revision)
                })
        }) else {
            return;
        };
        let row = if pane.chat.plan_view.next.is_none() { latest } else { *shown };
        Self::set_plan_tab_revision(pane, row, cx);
    }

    fn show_plan_tab(
        &mut self,
        pane_id: usize,
        row: usize,
        conversation: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut tabs = self.ordered_tool_panel_tabs(pane_id);
        let Some(pane) = self.pane_mut(pane_id).filter(|pane| {
            pane.chat.conversation_key == conversation && !pane.chat.has_inline_worker()
        }) else {
            return;
        };
        if !Self::set_plan_tab_revision(pane, row, cx) {
            return;
        }
        use workspace_state::ToolPanelTab;
        if !tabs.contains(&ToolPanelTab::Plan) {
            tabs.push(ToolPanelTab::Plan);
        }
        pane.tool_panel_order = tabs;
        self.select_plan_tab(pane_id, window, cx);
    }

    fn set_plan_tab_selected(pane: &mut TerminalPane, selected: bool, cx: &mut App) {
        pane.chat.plan_tab_selected = selected;
        if let Some((row, _)) = &pane.chat.plan_tab {
            pane.chat.invalidate_message_row(*row);
            pane.chat.notify_content(cx);
        }
    }

    fn select_plan_tab(&mut self, pane_id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let position = self.ordered_tool_panel_tabs(pane_id).iter()
            .position(|tab| *tab == workspace_state::ToolPanelTab::Plan);
        if let Some(pane) = self
            .pane_mut(pane_id)
            .filter(|pane| pane.chat.plan_tab.is_some())
        {
            pane.context_tab_selected = false;
            pane.subagents_tab_selected = false;
            pane.tool_panel_hidden = false;
            pane.tool_panel_chooser = None;
            if let Some(position) = position {
                pane.tool_panel_scroll
                    .get_or_insert_with(gpui::ScrollHandle::new)
                    .scroll_to_item(position);
            }
            Self::set_plan_tab_selected(pane, true, cx);
            self.focus_pane(pane_id, window, cx);
            cx.notify();
        }
    }

    fn close_plan_tab(&mut self, pane_id: usize, cx: &mut Context<Self>) {
        if let Some(pane) = self.pane_mut(pane_id) {
            Self::set_plan_tab_selected(pane, false, cx);
            pane.chat.plan_tab = None;
            pane.chat.plan_view = agent_plan::View::default();
            pane.tool_panel_order.retain(|tab| *tab != workspace_state::ToolPanelTab::Plan);
            cx.notify();
        }
    }

    fn render_plan_card(
        message: &ChatMessage,
        pane_id: usize,
        conversation: &str,
        index: usize,
        host: &UiHost,
        render: ChatRenderContext<'_>,
    ) -> AnyElement {
        let tokens = render.tokens;
        let collapsed = host.app.upgrade().is_some_and(|app| {
            app.read(render.cx).pane_ref(pane_id).is_some_and(|pane| {
                pane.chat.plan_tab_selected
                    && !pane.tool_panel_hidden
                    && pane.tool_panel_chooser.is_none()
                    && pane
                        .chat
                        .plan_tab
                        .as_ref()
                        .is_some_and(|(row, _)| *row == index)
            })
        });
        let conversation = conversation.to_owned();
        div()
            .id(("proposed-plan", index))
            .debug_selector(|| "proposed-plan".into())
            .w_full()
            .rounded(px(10.0))
            .border_1()
            .border_color(tokens.border_subtle)
            .bg(tokens.card_bg)
            .cursor_pointer()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .h(px(40.0))
                    .px(px(12.0))
                    .text_size(px(13.0))
                    .text_color(tokens.text_secondary)
                    .child(Self::plan_icon(tokens.text_secondary))
                    .child("Plan")
                    .child(div().flex_1())
                    .when(!collapsed, |head| {
                        head.child(
                            sidebar_icon_button(
                                ("save-plan-card", index),
                                "icons/download.svg",
                                13.0,
                                &tokens,
                                host.listener(move |this, _, window, cx| {
                                    this.save_plan(pane_id, index, window, cx)
                                }),
                            )
                            .tooltip(|window, cx| {
                                gpui_component::tooltip::Tooltip::new("Save as Markdown")
                                    .build(window, cx)
                            }),
                        )
                        .child(sidebar_icon_button(
                            ("copy-plan-card", index),
                            "icons/copy.svg",
                            13.0,
                            &tokens,
                            host.listener(move |this, _, _, cx| this.copy_plan(pane_id, index, cx)),
                        ))
                    })
                    .child(
                        svg()
                            .path(if collapsed {
                                "icons/pane-restore.svg"
                            } else {
                                "icons/pane-maximize.svg"
                            })
                            .size(px(13.0))
                            .text_color(tokens.text_secondary),
                    ),
            )
            .when(!collapsed, |card| {
                card.child(
                    div()
                        .relative()
                        .px(px(15.0))
                        .pt(px(8.0))
                        .pb(px(8.0))
                        .max_h(px(158.0))
                        .overflow_hidden()
                        .child(
                            chat_markdown(
                                format!("plan-preview-{pane_id}-{index}").into(),
                                message.markdown(),
                                rems(0.75),
                                tokens.text_primary,
                                render,
                            )
                            .selectable(false),
                        )
                        .when(message.text.len() > 480, |preview| {
                            preview.child(
                                div()
                                    .absolute()
                                    .bottom_0()
                                    .left_0()
                                    .right_0()
                                    .h(px(18.0))
                                    .bg(gpui::linear_gradient(
                                        180.0,
                                        gpui::linear_color_stop(tokens.card_bg.opacity(0.0), 0.0),
                                        gpui::linear_color_stop(tokens.card_bg, 1.0),
                                    )),
                            )
                        }),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                host.listener(move |this, _, window, cx| {
                    this.show_plan_tab(pane_id, index, &conversation, window, cx);
                }),
            )
            .into_any_element()
    }

    fn copy_plan(&self, pane_id: usize, index: usize, cx: &mut App) {
        if let Some(message) = self
            .pane_ref(pane_id)
            .and_then(|pane| pane.chat.messages.get(index))
            .filter(|message| message.role == ChatRole::Plan)
        {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(message.text.clone()));
        }
    }

    fn save_plan(&self, pane_id: usize, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(message) = self
            .pane_ref(pane_id)
            .and_then(|pane| pane.chat.messages.get(index))
            .filter(|message| message.role == ChatRole::Plan)
            .cloned()
        else {
            return;
        };
        cx.spawn_in(window, async move |_, cx| {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_file_name("plan.md")
                .add_filter("Markdown", &["md"])
                .save_file()
                .await
            else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { std::fs::write(file.path(), message.text.as_bytes()) })
                .await;
            if let Err(error) = result {
                let _ = cx.update(|window, cx| {
                    window.push_notification(
                        Notification::new()
                            .message(format!("Could not save plan: {error}"))
                            .with_type(NotificationType::Error),
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    fn render_plan_tab(
        &self,
        pane: &TerminalPane,
        selected: bool,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = pane.id;
        div()
            .id(("plan-tab", id))
            .debug_selector(|| "plan-tab".into())
            .h(px(28.0))
            .w(px(152.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.0))
            .rounded(px(6.0))
            .pl(px(8.0))
            .pr(px(4.0))
            .text_size(px(13.0))
            .cursor_pointer()
            .text_color(if selected {
                tokens.text_primary
            } else {
                tokens.text_secondary
            })
            .when(selected, |tab| {
                tab.bg(tokens.card_hover)
                    .border_1()
                    .border_color(tokens.border_subtle)
            })
            .hover(|tab| tab.bg(tokens.card_hover))
            .child(Self::plan_icon(if selected {
                tokens.text_primary
            } else {
                tokens.text_secondary
            }))
            .child("Plan")
            .child(div().flex_1())
            .child(
                sidebar_icon_button(
                    ("close-plan-tab", id),
                    "icons/x.svg",
                    11.0,
                    &tokens,
                    cx.listener(move |this, _, _, cx| this.close_plan_tab(id, cx)),
                )
                .debug_selector(|| "close-plan-tab".into()),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.select_plan_tab(id, window, cx);
                }),
            )
    }

    fn render_regular_pane(
        &self,
        pane: &TerminalPane,
        maximized: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = div()
            .size_full()
            .p(px(4.0))
            .child(self.render_terminal_pane(pane, maximized, window, cx));
        if !pane.chat.active || !pane.chat.plan_tab_selected || pane.tool_panel_hidden {
            return view.into_any_element();
        }
        let tokens = self.tokens(cx);
        h_resizable(("split-pane-plan", pane.id))
            .child(resizable_panel().child(view))
            .child(
                resizable_panel().child(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .h(px(36.0))
                                .flex()
                                .items_center()
                                .px(px(7.0))
                                .border_b_1()
                                .border_color(tokens.border_subtle)
                                .child(self.render_plan_tab(pane, true, tokens, cx)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .child(self.render_plan_surface(pane, window, cx)),
                        ),
                ),
            )
            .into_any_element()
    }

    fn render_plan_surface(
        &self,
        pane: &TerminalPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some((index, message)) = &pane.chat.plan_tab else {
            return div().into_any_element();
        };
        let (id, index) = (pane.id, *index);
        let view = &pane.chat.plan_view;
        let tokens = self.tokens(cx);
        let reviewing = Self::reviewing_plan(pane, message);
        let header = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_1()
            .p_2()
            .border_b_1()
            .border_color(tokens.border_subtle);
        let mut navigation = div().flex().items_center().gap_1();
        for (key, icon, label, destination) in [
            ("plan-previous", "icons/arrow-left.svg", "Previous revision", view.previous),
            ("plan-next", "icons/arrow-right.svg", "Next revision", view.next),
        ] {
            let shown = message.clone();
            navigation = navigation.child(
                Button::new(key)
                    .small()
                    .ghost()
                    .icon(gpui_component::Icon::default().path(icon))
                    .tooltip(label)
                    .disabled(destination.is_none())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(row) = destination
                            && let Some(pane) = this.pane_mut(id)
                            && pane.chat.plan_tab.as_ref().is_some_and(|(_, current)| {
                                Arc::ptr_eq(current, &shown)
                            })
                        {
                            Self::set_plan_tab_revision(pane, row, cx);
                            cx.notify();
                        }
                    })),
            );
        }
        let header = header.child(
            navigation
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(tokens.text_secondary)
                        .child(format!("Revision {} of {}", view.number, view.total)),
                )
                .child(
                    sidebar_icon_button(
                        ("save-plan-tab", id),
                        "icons/download.svg",
                        14.0,
                        &tokens,
                        cx.listener(move |this, _, window, cx| this.save_plan(id, index, window, cx)),
                    )
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new("Save as Markdown").build(window, cx)
                    }),
                )
                .child(
                    sidebar_icon_button(
                        ("copy-plan-tab", id),
                        "icons/copy.svg",
                        14.0,
                        &tokens,
                        cx.listener(move |this, _, _, cx| this.copy_plan(id, index, cx)),
                    )
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new("Copy Markdown").build(window, cx)
                    }),
                ),
        );
        let shown = message.clone();
        let header = header.child(
            div()
                .flex()
                .gap_2()
                .items_center()
                .child(
                    Button::new("plan-view-mode")
                        .small()
                        .outline()
                        .label(if view.show_lines { "Preview" } else if view.previous.is_some() { "Review changes" } else { "Review lines" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(pane) = this.pane_mut(id)
                                && pane.chat.plan_tab.as_ref().is_some_and(|(_, current)| {
                                    Arc::ptr_eq(current, &shown)
                                })
                            {
                                pane.chat.plan_view.show_lines = !pane.chat.plan_view.show_lines;
                                cx.notify();
                            }
                        })),
                )
                .when(view.show_lines, |row| {
                    row.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(tokens.text_secondary)
                            .child(if reviewing {
                                "Comment on a line to add feedback to your draft."
                            } else if view.previous.is_some() {
                                "Changes from the previous revision"
                            } else {
                                "This revision is read-only."
                            }),
                    )
                }),
        );

        let body = match view.review.as_ref().filter(|_| view.show_lines) {
            Some(review) => Self::render_plan_lines(id, message, review, reviewing, tokens, cx),
            None => div()
                .id(("plan-preview", index))
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .px(px(16.0))
                .py(px(12.0))
                .child(chat_markdown(
                    format!("plan-full-{id}-{index}").into(),
                    message.markdown(),
                    rems(1.0),
                    tokens.text_primary,
                    ChatRenderContext {
                        tokens,
                        window,
                        cx,
                        measurement_ready: None,
                        markdown: None,
                    },
                ))
                .into_any_element(),
        };
        div()
            .id(("plan-surface", id))
            .debug_selector(|| "plan-surface".into())
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .when(reviewing, |surface| {
                surface.child(self.render_plan_review_actions(pane, message, tokens, cx))
            })
            .into_any_element()
    }

    fn render_plan_lines(
        id: usize,
        message: &Arc<ChatMessage>,
        review: &agent_plan::Review,
        reviewing: bool,
        tokens: ThemeTokens,
        cx: &Context<Self>,
    ) -> AnyElement {
        use agent_plan::Change;
        let app = cx.weak_entity();
        let message = message.clone();
        let rows = review.rows.clone();
        let comments = review.comments.clone();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                gpui::list(review.list.clone(), move |index, _, _| {
                    let row = &rows[index];
                    let target = row.number;
                    let removed = row.change == Change::Removed;
                    let (marker, color) = match row.change {
                        Change::Same => (" ", tokens.text_muted),
                        Change::Added => ("+", tokens.block_success),
                        Change::Removed => ("−", tokens.block_failure),
                    };
                    let comment = (!removed).then(|| comments.get(&target)).flatten();
                    let action = |remove| {
                        let app = app.clone();
                        let message = message.clone();
                        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                            let _ = app.update(cx, |this, cx| {
                                this.edit_plan_comment(id, &message, target, remove, window, cx);
                            });
                        }
                    };
                    div()
                        .id(("plan-line", index))
                        .w_full()
                        .px_2()
                        .pr(px(14.0))
                        .py_1()
                        .border_b_1()
                        .border_color(tokens.border_subtle)
                        .when(row.change != Change::Same, |line| line.bg(color.opacity(0.10)))
                        .child(
                            div()
                                .flex()
                                .items_start()
                                .gap_1()
                                .font_family(MONO_FONT)
                                .text_size(px(12.0))
                                .child(
                                    div()
                                        .w(px(58.0))
                                        .flex_none()
                                        .text_color(color)
                                        .child(format!("{marker} {target}")),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .whitespace_normal()
                                        .text_color(if removed { tokens.text_secondary } else { tokens.text_primary })
                                        .child(row.text.clone()),
                                )
                                .when(reviewing && !removed, |line| {
                                    let (icon, label) = if comment.is_some() {
                                        ("icons/pencil.svg", "Edit line comment")
                                    } else {
                                        ("icons/plus.svg", "Add line comment")
                                    };
                                    line.child(
                                        Button::new(("comment-plan-line", index))
                                            .ghost()
                                            .xsmall()
                                            .icon(gpui_component::Icon::default().path(icon))
                                            .tooltip(label)
                                            .on_click(action(false)),
                                    )
                                }),
                        )
                        .when_some(comment, |line, comment| {
                            line.child(
                                div()
                                    .ml(px(62.0))
                                    .mt_1()
                                    .p_1()
                                    .flex()
                                    .items_start()
                                    .rounded(px(4.0))
                                    .bg(tokens.card_hover)
                                    .text_size(px(12.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .whitespace_normal()
                                            .child(if comment.is_empty() {
                                                SharedString::from("Enter this comment in the composer.")
                                            } else {
                                                comment.clone()
                                            }),
                                    )
                                    .when(reviewing, |line| {
                                        line.child(
                                            Button::new(("remove-plan-comment", index))
                                                .ghost()
                                                .xsmall()
                                                .icon(gpui_component::Icon::default().path("icons/x.svg"))
                                                .tooltip("Remove draft comment")
                                                .on_click(action(true)),
                                        )
                                    }),
                            )
                        })
                        .into_any_element()
                })
                .size_full(),
            )
            .child(
                gpui_component::scroll::Scrollbar::vertical(&review.list)
                    .id(("plan-lines-scroll", id)),
            )
            .into_any_element()
    }

    fn render_plan_review_actions(
        &self,
        pane: &TerminalPane,
        message: &Arc<ChatMessage>,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = pane.id;
        let has_draft = pane.input_state.as_ref().is_some_and(|input| {
            input.read(cx).text().chars().any(|ch| !ch.is_whitespace())
        });
        let approve = message.clone();
        let skip = message.clone();
        let revise = message.clone();
        div()
            .flex()
            .flex_wrap()
            .flex_none()
            .items_center()
            .gap_2()
            .p_2()
            .border_t_1()
            .border_color(tokens.border_subtle)
            .child(
                Button::new("plan-surface-approve")
                    .small()
                    .primary()
                    .label("Implement this plan")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.pane_ref(id).is_some_and(|pane| Self::reviewing_plan(pane, &approve))
                            && let Some(revision) = approve.plan_id.as_deref()
                        {
                            this.decide_plan(id, revision, true, cx);
                        }
                    })),
            )
            .child(
                Button::new("plan-surface-revise")
                    .small()
                    .outline()
                    .label(if has_draft { "Request revision" } else { "Add feedback" })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.pane_ref(id).is_some_and(|pane| Self::reviewing_plan(pane, &revise)) {
                            this.focus_pane_input(id, window, cx);
                            if has_draft {
                                this.submit_agent_prompt(id, window, cx);
                            }
                        }
                    })),
            )
            .child(
                Button::new("plan-surface-skip")
                    .small()
                    .ghost()
                    .label("Skip")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.pane_ref(id).is_some_and(|pane| Self::reviewing_plan(pane, &skip))
                            && let Some(revision) = skip.plan_id.as_deref()
                        {
                            this.decide_plan(id, revision, false, cx);
                        }
                    })),
            )
    }
}
