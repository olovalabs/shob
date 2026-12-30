#[derive(Clone, Copy)]
enum ComposerTarget {
    Parent(usize),
    Worker { pane: usize, key: usize },
}

impl ComposerTarget {
    fn submit(self, app: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) {
        match self {
            Self::Parent(id) => app.submit_agent_prompt(id, window, cx),
            Self::Worker { pane, key } => app.send_worker_message(pane, key, window, cx),
        }
    }

    fn frame(self, chat: bool, tokens: ThemeTokens) -> gpui::Stateful<Div> {
        let (name, id) = match self {
            Self::Parent(id) => ("shob-input-bar", id),
            Self::Worker { key, .. } => ("subagent-composer", key),
        };
        div().id((name, id)).debug_selector(move || name.into())
            .relative().w_full().flex().flex_col()
            .when(chat, |bar| bar.rounded(px(20.)).border_1().px(px(7.)).pt(px(12.)).pb(px(7.)))
            .when(!chat, |bar| bar.border_t_1().px(px(12.)).pt(px(11.)).pb(px(10.)))
            .border_color(tokens.editor_bar_border).bg(tokens.editor_bar_bg)
    }

    fn editor(
        self,
        input: &Entity<InputState>,
        chat: bool,
        prefix: Option<Div>,
        cx: &App,
    ) -> gpui_component::scroll::Scrollable<gpui::Stateful<Div>> {
        let (name, selector, id) = match self {
            Self::Parent(id) => ("shob-input-wrapper", "agent-composer-input", id),
            Self::Worker { key, .. } => ("subagent-composer-input", "subagent-composer-input", key),
        };
        div().id((name, id)).debug_selector(move || selector.into())
            .w_full().min_h(px(30.)).max_h(px(220.)).overflow_y_scrollbar()
            .flex().items_start()
            .when(!chat, |wrapper| wrapper.font_family(MONO_FONT).text_size(px(14.)))
            .child(div().flex_1().min_w_0().flex().items_center().child(
                Input::new(input).appearance(false).bordered(false).focus_bordered(false)
                    .cleanable(false).when(chat, |input| agent_appearance::content(input, cx))
                    .px_0().py_0().when_some(prefix, |input, prefix| input.prefix(prefix)),
            ))
    }

    fn prompt(input: AnyElement, chat: bool) -> Div {
        div().w_full()
            .when(chat, |input| input.px(px(4.)).mb(px(17.)))
            .when(!chat, |input| input.mt(px(12.)))
            .child(input)
    }

    fn toolbar(chat: bool) -> Div {
        div().flex().items_center().gap(px(if chat { 6. } else { 8. }))
            .when(chat, |row| row.flex_wrap())
    }

    fn send_button(self, enabled: bool, label: &'static str, tokens: ThemeTokens, cx: &mut Context<AppState>) -> gpui::Stateful<Div> {
        let (name, id) = match self {
            Self::Parent(id) => ("agent-send", id),
            Self::Worker { key, .. } => ("subagent-send", key),
        };
        div().id((name, id)).debug_selector(move || name.into())
            .size(px(28.)).flex_shrink_0().rounded_full().flex().items_center().justify_center()
            .role(gpui::Role::Button).aria_label(label)
            .bg(if enabled { tokens.primary_btn_bg } else { tokens.card_hover })
            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(label).build(window, cx))
            .when(enabled, |button| button.tab_index(0).cursor_pointer()
                .hover(|button| button.bg(tokens.primary_btn_hover))
                .focus_visible(|button| button.bg(tokens.primary_btn_hover))
                .on_key_down(cx.listener(move |app, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        self.submit(app, window, cx);
                    }
                }))
                .on_mouse_down(MouseButton::Left, cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    self.submit(app, window, cx);
                })))
            .child(svg().path("icons/arrow-up.svg").size(px(17.))
                .text_color(if enabled { tokens.primary_btn_fg } else { tokens.text_muted }))
    }
}

impl AppState {
    fn render_shob_input_bar(
        &self,
        pane: &TerminalPane,
        show_welcome_context: bool,
        tokens: ThemeTokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let pane_id = pane.id;
        let target = ComposerTarget::Parent(pane_id);
        let focused_composer = pane.chat.active;
        let has_prompt = !pane.input_prompt_empty || !pane.attachments.is_empty();
        let show_voice_call = !has_prompt
            && pane.chat.auth.is_none()
            && crate::voice_dictation::supported_platform();
        let plan_decision = Self::pending_plan_decision(pane);
        let cwd = if pane.chat.active {
            Some(self.agent_working_directory_ref(pane))
        } else {
            self.pane_cwd_ref(pane)
        };
        let cwd_display = cwd.map_or_else(|| "~".into(), Self::format_path_display);
        let git_branch = if pane.chat.active {
            None
        } else {
            self.pane_git_branch(pane)
        };
        let selected_model = pane.chat.selected_model.as_ref();
        let model_pill = selected_model.map_or_else(|| "Select model".to_owned(), |model| model_label(model, &self.agent_catalog.acp_model_names).to_owned());
        let model_effort = selected_model.filter(|_| focused_composer).and_then(|model| {
            if model.is_acp() {
                let effort = pane.chat.acp_effort(&self.agent_catalog, cwd)?;
                if effort.choices.len() < 2 { return None; }
                let choice = effort.selected(pane.chat.preferred_acp_effort()).or_else(|| effort.choices.first())?;
                Some(acp_effort_label(choice).to_owned())
            } else {
                (!pane.chat.native_thinking_levels(model).is_empty())
                    .then(|| picker_effort_label(pane.chat.mode_thinking_level()).to_owned())
            }
        });

        let bar_bg = tokens.editor_bar_bg;
        let badge_border = tokens.card_border;
        let badge_bg = tokens.card_hover;
        let input_element = if let Some(input_state) = &pane.input_state {
            let browser_mentioned = pane.chat.active && pane.input_browser_mentioned;
            let skill_mentioned = pane.chat.active && pane.input_skill_mentioned;
            let prefix = if browser_mentioned {
                Some(div().debug_selector(|| "agent-browser-icon".into())
                    .self_start().h(rems(1.25)).flex().items_center()
                    .child(img("icons/browser-color.png").size(px(16.))))
            } else if skill_mentioned {
                Some(div().self_start().h(rems(1.25)).flex().items_center()
                    .child(svg().path("icons/sparkle.svg").size(px(15.)).text_color(tokens.ring)))
            } else {
                None
            };
            target.editor(input_state, focused_composer, prefix, cx)
                .capture_action(cx.listener(
                    move |this, _: &gpui_component::input::Paste, _, cx| {
                        if this.paste_composer_image(pane_id, cx) {
                            cx.stop_propagation();
                        }
                    },
                ))
                .on_action(cx.listener(
                    move |this, _: &gpui_component::input::Escape, window, cx| {
                        if this
                            .pane_ref(pane_id)
                            .is_some_and(|p| p.chat.auth.is_some())
                        {
                            cx.stop_propagation();
                            this.close_agent_auth(pane_id, window, cx);
                        } else if let Some(pane) = this.pane_mut(pane_id)
                            && (pane.chat.info_open == Some(true)
                                || pane.chat.info_open_compact
                                || pane.workspace_menu_open
                                || pane.context_search.is_some()
                                || pane.branch_picker.is_some())
                        {
                            cx.stop_propagation();
                            pane.chat.info_open = Some(false);
                            pane.chat.info_open_compact = false;
                            pane.workspace_menu_open = false;
                            pane.context_search = None;
                            pane.branch_picker = None;
                            cx.notify();
                        }
                    },
                ))
                .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, _, _| {
                    let key = &event.keystroke;
                    if !key.modifiers.control && !key.modifiers.alt && !key.modifiers.platform
                        && (key.key_char.is_some() || matches!(key.key.as_str(), "backspace" | "delete"))
                        && let Some(pane) = this.pane_mut(pane_id)
                    {
                        pane.history_index = None;
                    }
                }))
                .into_any_element()
        } else {
            div()
                .id(("shob-input-wrapper-empty", pane_id))
                .w_full()
                .min_h(px(30.0))
                .into_any_element()
        };

        let completion_menu = self.render_completion_menu(pane, &tokens, cx);

        let plus_menu = if pane.plus_menu_open {
            Some(
                div()
                    .id(("shob-plus-menu", pane_id))
                    .absolute()
                    .bottom(px(100.0))
                    .left(px(12.0))
                    .w(px(220.0))
                    .p(px(6.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(tokens.card_border)
                    .bg(tokens.card_bg)
                    .shadow_lg()
                    .themed_shadow(cx)
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(4.0))
                            .text_size(px(10.5))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(tokens.text_muted)
                            .child("QUICK ACTIONS"),
                    )
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(3.0))
                            .border_b_1()
                            .border_color(tokens.card_border)
                            .text_size(px(11.0))
                            .text_color(tokens.text_secondary)
                            .child(format!("📁 {}", cwd_display))
                            .id(("terminal-quick-action-project", pane_id))
                            .when(!pane.chat.active, |row| row
                                .role(gpui::Role::Button)
                                .aria_label("Switch terminal project")
                                .tab_index(0)
                                .cursor_pointer()
                                .hover(|row| row.bg(tokens.sidebar_item_hover))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_terminal_project_switcher(pane_id, window, cx);
                                }))
                                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                        cx.stop_propagation();
                                        this.open_terminal_project_switcher(pane_id, window, cx);
                                    }
                                }))),
                    )
                    .child(Self::render_quick_action_item(
                        "Clear Terminal",
                        "clear",
                        "icons/x.svg",
                        pane_id,
                        &tokens,
                        cx,
                    ))
                    .child(Self::render_quick_action_item(
                        "List Files",
                        "ls -la",
                        "icons/folder.svg",
                        pane_id,
                        &tokens,
                        cx,
                    ))
                    .child(Self::render_quick_action_item(
                        "Git Status",
                        "git status",
                        "icons/status-check.svg",
                        pane_id,
                        &tokens,
                        cx,
                    ))
                    .child(Self::render_quick_action_item(
                        "Working Directory",
                        "pwd",
                        "icons/monitor.svg",
                        pane_id,
                        &tokens,
                        cx,
                    )),
            )
        } else {
            None
        };

        let model_selector = pane.chat.active.then(|| {
            let bounds = pane.model_picker_bounds.clone();
            div()
                .id(("select-agent-model", pane_id))
                .debug_selector(|| "select-agent-model-pill".to_string())
                .relative()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(4.0))
                .h(px(31.0))
                .px(px(10.0))
                .rounded_full()
                .bg(tokens.pill_inactive_bg)
                .tab_index(0)
                .role(gpui::Role::Button)
                .aria_label("Select model and effort")
                .focus_visible(move |view| view.border_1().border_color(tokens.model_picker_accent))
                .text_size(px(14.0))
                .text_color(tokens.pill_inactive_fg)
                .cursor_pointer()
                .hover(move |view| view.bg(tokens.pill_inactive_bg.blend(tokens.text_primary.opacity(0.06))))
                .child(div().min_w_0().max_w(px(166.0)).truncate().child(model_pill))
                .when_some(model_effort, |pill, effort| {
                    pill.child(div().max_w(px(110.0)).truncate().child(effort))
                })
                .child(
                    canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {})
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_agent_auth(pane_id, AgentDialogPage::Models, window, cx);
                    }),
                )
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        this.open_agent_auth(pane_id, AgentDialogPage::Models, window, cx);
                    }
                }))
        });
        let (model_selector, plan_model_selector) = if plan_decision.is_some() {
            (None, model_selector)
        } else {
            (model_selector, None)
        };
        let attachment_strip = self.render_attachment_strip(pane, &tokens, cx);
        let drop_hover_bg = bar_bg.blend(tokens.ring.opacity(0.08));
        let stack = if focused_composer {
            agent_appearance::column(cx).mx_auto()
        } else {
            div().w_full()
        };
        stack
            .id(("shob-composer-stack", pane_id))
            .when(pane.chat.active, |stack| stack.capture_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                this.worker_tree_shortcut(pane_id, event, cx);
            })))
            .when(pane.chat.active, |stack| stack.font_family(cx.theme().font_family.clone()).text_color(tokens.chat().foreground)
                .pb(px(if show_welcome_context { 8.0 } else { 12.0 })))
            .flex()
            .flex_col()
            .when_some(pane.chat.native_follow_up.as_ref().filter(|_| pane.chat.active), |bar, prompt| {
                bar.child(
                    div()
                        .debug_selector(|| "agent-native-follow-up".into())
                        .px_2()
                        .truncate()
                        .text_xs()
                        .text_color(tokens.text_muted)
                        .child(format!("Queued with Shob · {}", clip_tool_text(first_line(prompt), 160).0)),
                )
            })
            .children(pane.chat.active.then(|| self.render_agent_follow_ups(pane, &tokens, cx)).flatten())
            .children(pane.chat.active.then(|| self.render_agent_recovery(pane, &tokens, cx)).flatten())
            .children(
                self.render_agent_task_list(pane, &tokens, cx)
                    .map(|list| div().pb(px(8.0)).child(list)),
            )
            .children(pane.chat.active.then(|| self.render_agent_request(pane, &tokens, window, cx)).flatten())
            .when(focused_composer, |stack| stack
                .children(pane.chat.extensions.render(pane_id, false, &tokens))
                .when_some(pane.chat.extensions.draft.as_deref().filter(|_| plan_decision.is_none()), |stack, text| {
                    use gpui_component::button::{Button, ButtonVariants as _};
                    stack.child(div().flex().items_center().gap_2().px_2().py_1()
                        .child(div().flex_1().truncate().text_xs().text_color(tokens.text_muted)
                            .child(format!("Extension draft · {}", clip_tool_text(first_line(text), 120).0)))
                        .child(Button::new(("extension-insert", pane_id)).ghost().small().label("Insert")
                            .debug_selector(|| "extension-insert".into())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(pane) = this.pane_mut(pane_id)
                                    && pane.chat.active && !pane.input_submitting
                                    && let Some(input) = &pane.input_state
                                    && let Some(text) = pane.chat.extensions.draft.take()
                                {
                                    input.update(cx, |state, cx| state.insert(text, window, cx));
                                    this.schedule_workspace_save(cx);
                                    cx.notify();
                                }
                            })))
                        .child(Button::new(("extension-dismiss", pane_id)).ghost().small().label("Dismiss")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(pane) = this.pane_mut(pane_id) {
                                    pane.chat.extensions.draft = None;
                                    cx.notify();
                                }
                            }))))
                }))
            .when(show_welcome_context, |stack| {
                stack.child(self.render_composer_context_strip(pane, &tokens, window, cx))
            })
            .child(
        target.frame(focused_composer, tokens)
            .can_drop(|value, _, _| {
                value.downcast_ref::<ExternalPaths>().is_some_and(|paths| {
                    paths
                        .paths()
                        .iter()
                        .any(|path| path.is_file())
                })
            })
            .on_drop::<ExternalPaths>(cx.listener(
                move |this, paths: &ExternalPaths, window, cx| {
                    this.drop_external_files_on_pane(pane_id, paths, window, cx);
                },
            ))
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.bg(drop_hover_bg).border_color(tokens.ring)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    if this.pane_ref(pane_id).is_some_and(|p| {
                        p.chat.auth.is_some() || p.chat.active && !p.chat.requests.is_empty()
                    }) {
                        return;
                    }
                    this.focus_pane_input(pane_id, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_terminal_context_menu(pane_id, event.position, window, cx);
                }),
            )
            .children(plus_menu)
            .children(plan_decision.map(|revision| self.render_plan_decision(pane_id, revision, tokens, cx)))
            .child(
                div().relative().w_full().h(px(0.0)).children(completion_menu.map(|menu| {
                    div().absolute().bottom(px(6.0)).left_0().w_full().child(menu)
                })),
            )
            // Keep the same controls in both layouts, with the prompt first in agent layout.
            .child(
                div().flex().flex_col()
                    .when(pane.chat.active, |row| row.flex_col_reverse())
                    .children(plan_decision.is_none().then(||
                ComposerTarget::toolbar(focused_composer)
                    .when(pane.chat.active, |row| row.child(
                        div().id(("agent-attach-file", pane_id))
                            .debug_selector(|| "agent-attach-file".into())
                            .size(px(28.0)).flex_shrink_0()
                            .flex().items_center().justify_center()
                            .rounded_full().cursor_pointer()
                            .hover(|style| style.bg(tokens.pane_header_btn_hover))
                            .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new("Add attachments").build(window, cx))
                            .tab_index(0).role(gpui::Role::Button).aria_label("Add attachments")
                            .focus_visible(|style| style.bg(tokens.pane_header_btn_hover))
                            .child(svg().path("icons/plus.svg").size(px(17.0)).text_color(tokens.chat().foreground))
                            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                    cx.stop_propagation();
                                    this.choose_attachments(pane_id, cx);
                                }
                            }))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.choose_attachments(pane_id, cx);
                            }))
                    ))
                    .when(pane.chat.active, |row| {
                        row.child(self.render_agent_permission(pane, false, window, cx))
                    })
                    .when(pane.chat.active && pane.chat.redo.is_some(), |row| row.child(
                        div().id(("travel-redo", pane_id)).debug_selector(|| "travel-redo".into())
                            .px(px(6.)).rounded(px(4.)).text_size(px(13.)).text_color(tokens.text_secondary)
                            .cursor_pointer().tab_index(0).role(gpui::Role::Button).aria_label("Redo")
                            .hover(|style| style.bg(tokens.pane_header_btn_hover))
                            .child("Redo")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.time_travel(pane_id, time_travel::Action::Redo, window, cx);
                            }))
                    ))
                    .when(pane.chat.active && pane.chat.plan_mode, |row| row.child(
                        div().id(("plan-mode-chip", pane_id)).debug_selector(|| "plan-mode-chip".into())
                            .flex().items_center().gap(px(4.0)).border_l_1().border_color(tokens.border_subtle)
                            .pl(px(8.0)).text_size(px(13.0)).text_color(tokens.text_secondary)
                            .cursor_pointer().child(Self::plan_icon(tokens.text_secondary))
                            .child("Plan").tooltip(|window, cx| gpui_component::tooltip::Tooltip::new("Exit Plan Mode").build(window, cx))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_plan_mode(pane_id, cx);
                            }))
                    ))
                    .when(pane.chat.active, |row| row.child(div().flex_1().min_w_0()))
                    .children(model_selector)
                    .when(pane.chat.active, |row| row.child(div().ml_auto().flex().flex_shrink_0().items_center().gap(px(6.0))
                    .when(pane.chat.auth.as_ref().is_none_or(|auth| auth.page == AgentDialogPage::Models), |actions| {
                        actions.children(self.render_dictation_button(pane_id, tokens, cx))
                    })
                    .when(pane.chat.visible_running(), |row| row.child(
                        div().id(("agent-stop", pane_id)).debug_selector(|| "agent-stop".into())
                            .size(px(28.0)).flex_shrink_0().rounded_full()
                            .flex().items_center().justify_center()
                            .tab_index(0).role(gpui::Role::Button).aria_label("Stop")
                            .bg(tokens.text_primary)
                            .hover(|button| button.bg(tokens.text_secondary))
                            .focus_visible(|button| button.bg(tokens.text_secondary))
                            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                    cx.stop_propagation();
                                    this.handle_pane_ctrl_c(pane_id, window, cx);
                                }
                            }))
                            .cursor(CursorStyle::PointingHand)
                            .tooltip(|window, cx| {
                                gpui_component::tooltip::Tooltip::new("Stop").build(window, cx)
                            })
                            .child(div().size(px(9.0)).flex_shrink_0().rounded(px(1.0)).bg(bar_bg))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.handle_pane_ctrl_c(pane_id, window, cx);
                            })),
                    ))
                    .when(!pane.chat.visible_running() && show_voice_call, |row| {
                        row.child(self.render_voice_call_button(pane_id, tokens, cx))
                    })
                    .when(!pane.chat.visible_running() && !show_voice_call, |row| row.child(
                        target.send_button(has_prompt, "Send message", tokens, cx),
                    ))
                    ))
                    // Agent metadata lives in the right-side info drawer.
                    .when(!pane.chat.active, |row| row.child(
                        div()
                            .id(("shob-badge-cwd", pane_id))
                            .debug_selector(|| "terminal-project-switcher".into())
                            .role(gpui::Role::Button)
                            .aria_label("Switch terminal project")
                            .tab_index(0)
                            .cursor_pointer()
                            .hover(|badge| badge.bg(tokens.sidebar_item_hover))
                            .focus_visible(|badge| badge.bg(tokens.sidebar_item_hover))
                            .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new("Switch terminal project").build(window, cx))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_terminal_project_switcher(pane_id, window, cx);
                            }))
                            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                    cx.stop_propagation();
                                    this.open_terminal_project_switcher(pane_id, window, cx);
                                }
                            }))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .h(px(22.0))
                            .px(px(7.0))
                            .rounded(px(5.0))
                            .border_1()
                            .border_color(badge_border)
                            .bg(badge_bg)
                            .child(
                                svg()
                                    .path("icons/folder.svg")
                                    .size(px(12.0))
                                    .text_color(tokens.text_secondary),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .min_w_0()
                                    .max_w(px(210.0))
                                    .truncate()
                                    .text_size(px(12.0))
                                    .text_color(tokens.text_primary)
                                    .child(cwd_display),
                            )
                            .child(svg().path("icons/chevron-down.svg").size(px(10.0)).text_color(tokens.text_secondary)),
                    ))
                    .when_some(git_branch, |this, branch| {
                        this.child(
                            div()
                                .id(("shob-badge-git", pane_id))
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .h(px(22.0))
                                .px(px(7.0))
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(badge_border)
                                .bg(badge_bg)
                                .child(
                                    svg()
                                        .path("icons/git-branch.svg")
                                        .size(px(12.0))
                                        .text_color(tokens.block_success),
                                )
                                .child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_size(px(12.0))
                                        .text_color(tokens.block_success)
                                        .child(branch),
                                ),
                        )
                    })
            ))
            .children(attachment_strip)
            .child(if let Some(revision) = plan_decision {
                self.render_plan_feedback(pane_id, revision, input_element, tokens, cx)
            } else {
                ComposerTarget::prompt(input_element, focused_composer)
            }))
            .when(!pane.chat.active, |bar| {
                bar.child(
                    div()
                        .w_full()
                        .mt(px(7.0))
                        .h(px(12.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(10.0))
                        .text_color(tokens.text_muted)
                        .child(
                            "Drop or paste images · Customize prompt keys in Settings → Keyboard shortcuts",
                        ),
                )
            }))
            .children(plan_model_selector.map(|model| div().pt(px(4.0)).pl(px(8.0)).flex().child(model)))
            .when(focused_composer, |stack| stack.children(pane.chat.extensions.render(pane_id, true, &tokens)))
    }

    /// Shob-style completion popup, anchored above the input bar.
    fn render_completion_menu(
        &self,
        pane: &TerminalPane,
        tokens: &ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let pane_id = pane.id;
        let menu = pane.completion_menu.as_ref()?;
        if menu.items.is_empty() {
            return None;
        }

        let bg = tokens.card_bg;
        let border = tokens.card_border;
        let row_selected_bg = tokens.sidebar_item_active;
        let row_hover_bg = tokens.card_hover;

        const VISIBLE_ROWS: usize = 9;
        let first = menu.selected.saturating_sub(VISIBLE_ROWS - 1);
        let rows: Vec<gpui::AnyElement> = menu
            .items
            .iter()
            .enumerate()
            .skip(first)
            .take(VISIBLE_ROWS)
            .map(|(index, item)| {
                let selected = index == menu.selected;
                let kind_color: Hsla = match item.kind {
                    completion::CompletionKind::Directory | completion::CompletionKind::Skill => tokens.ring,
                    completion::CompletionKind::Branch => tokens.block_success,
                    _ => tokens.text_secondary,
                };
                div()
                    .id(("completion-item", pane_id * 1000 + index))
                    .flex()
                    .items_center()
                    .when(!pane.chat.active, |this| this.justify_between())
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(if pane.chat.active { px(14.0) } else { px(4.0) })
                    .cursor(CursorStyle::PointingHand)
                    .when(selected, |this| this.bg(row_selected_bg))
                    .hover(|this| this.bg(row_hover_bg))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .min_w_0()
                            .when(pane.chat.active, |this| {
                                let icon = match item.value.as_str() {
                                    "/plan" => "icons/lightbulb.svg",
                                    "/help" => "icons/info.svg",
                                    "/diff" => "icons/git-branch.svg",
                                    "/new" => "icons/plus.svg",
                                    "/copy" => "icons/copy.svg",
                                    "/version" => "icons/terminal.svg",
                                    "/auth" => "icons/settings.svg",
                                    "/model" => "icons/command.svg",
                                    "/fast" => "icons/sparkle.svg",
                                    _ if item.kind == completion::CompletionKind::Skill => "icons/sparkle.svg",
                                    _ => "icons/settings.svg",
                                };
                                if item.value == "@browser" {
                                    this.child(img("icons/browser-color.png").size(px(16.0)))
                                } else {
                                    this.child(
                                        svg()
                                            .path(icon)
                                            .size(px(14.0))
                                            .text_color(tokens.text_secondary),
                                    )
                                }
                            })
                            .when(!pane.chat.active, |this| {
                                this.child(
                                    div()
                                        .w(px(14.0))
                                        .text_size(px(10.0))
                                        .text_color(kind_color)
                                        .child(if item.is_dir { "▸" } else { "·" }),
                                )
                            })
                            .child(
                                div()
                                    .when(!pane.chat.active, |this| this.font_family(MONO_FONT))
                                    .text_size(px(12.5))
                                    .text_color(tokens.text_primary)
                                    .truncate()
                                    .child(item.display.clone()),
                            ),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(if pane.chat.active { px(12.0) } else { px(10.0) })
                            .text_color(tokens.text_muted)
                            .truncate()
                            .child(item.detail.clone()),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.accept_completion_at(pane_id, index, window, cx);
                        }),
                    )
                    .into_any_element()
            })
            .collect();

        Some(
            div()
                .id(("completion-menu", pane_id))
                .debug_selector(|| "completion-menu".to_string())
                .occlude()
                .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                    this.close_completion_menu(pane_id, cx);
                }))
                .w_full()
                .when(!pane.chat.active, |menu| menu.max_w(px(440.0)))
                .max_h(if pane.chat.active {
                    px(320.0)
                } else {
                    px(240.0)
                })
                .overflow_y_scrollbar()
                .p(px(5.0))
                .rounded(if pane.chat.active { px(20.0) } else { px(8.0) })
                .border_1()
                .border_color(border)
                .bg(bg)
                .shadow_lg()
                .themed_shadow(cx)
                .flex()
                .flex_col()
                .gap(px(1.0))
                .children(rows)
                .into_any_element(),
        )
    }

    /// The pane whose provider/model dialog is open, if any.
    fn open_agent_auth_pane(&self) -> Option<usize> {
        self.projects
            .iter()
            .flat_map(|project| project.sessions.iter())
            .flat_map(|session| session.panes.iter())
            .find(|pane| pane.chat.auth.is_some())
            .map(|pane| pane.id)
    }
}
