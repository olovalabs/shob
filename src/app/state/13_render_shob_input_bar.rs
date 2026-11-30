impl AppState {
    fn render_shob_input_bar(
        &self,
        pane: &TerminalPane,
        show_welcome_context: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let pane_id = pane.id;
        let focused_composer = pane.chat.active;
        let has_prompt = !pane.attachments.is_empty()
            || pane
                .input_state
                .as_ref()
                .is_some_and(|input| input.read(cx).text().bytes().next().is_some());
        let plan_decision = Self::pending_plan_decision(pane);
        let tokens = self.tokens(cx);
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
        let model_pill = selected_model.map_or_else(|| "Select model".to_owned(), |model| model.id.clone());
        let model_effort = selected_model.and_then(|model| {
            let levels = model.thinking_levels();
            (!levels.is_empty()).then(|| {
                let level = PaneChat::resolve_thinking_level(pane.chat.mode_thinking_level(), &levels);
                let font = gpui::font(cx.theme().font_family.clone());
                let width = levels.iter().map(String::as_str).chain(["auto", "inherit"])
                    .map(|level| {
                        let label = picker_effort_label(level);
                        window.text_system().layout_line(SharedString::from(label.to_owned()), px(13.0), &[gpui::TextRun {
                            len: label.len(),
                            font: font.clone(),
                            color: tokens.model_picker_accent,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        }], None).width.ceil()
                    })
                    .fold(px(0.0), Pixels::max);
                (picker_effort_label(level).to_owned(), width)
            })
        });

        let themed_chrome = self.palette_scheme.is_imported()
            || self.palette_scheme == PaletteScheme::MidnightGarden && tokens.is_dark;
        let bar_border: Hsla = if themed_chrome {
            tokens.editor_bar_border
        } else if tokens.is_dark {
            rgba(0x1d1d1dff).into()
        } else {
            tokens.pane_border
        };
        let bar_bg: Hsla = if themed_chrome {
            tokens.editor_bar_bg
        } else if tokens.is_dark {
            rgba(0x050505ff).into()
        } else {
            tokens.pane_header_bg
        };
        let focused_bar_bg = tokens.chat().composer;
        let focused_bar_border = if self.focused_pane_id == Some(pane_id) && has_prompt {
            tokens.ring.opacity(0.45)
        } else {
            tokens.editor_bar_border
        };
        let badge_border: Hsla = if themed_chrome {
            tokens.card_border
        } else if tokens.is_dark {
            rgba(0x282828ff).into()
        } else {
            rgba(0x00000018).into()
        };
        let badge_bg: Hsla = if themed_chrome {
            tokens.card_hover
        } else if tokens.is_dark {
            rgba(0x111111ff).into()
        } else {
            rgba(0x0000000a).into()
        };
        let dir_icon_color: Hsla = if themed_chrome {
            tokens.text_secondary
        } else if tokens.is_dark {
            rgba(0xb2b2c3ff).into()
        } else {
            tokens.text_secondary
        };
        let dir_text_color: Hsla = if themed_chrome {
            tokens.text_primary
        } else if tokens.is_dark {
            rgba(0xe5e6fcff).into()
        } else {
            tokens.text_primary
        };
        let git_icon_color: Hsla = if self.palette_scheme.is_imported() {
            tokens.block_success
        } else if tokens.is_dark {
            rgba(0xadc993ff).into()
        } else {
            rgba(0x2d7a2dff).into()
        };
        let git_text_color: Hsla = if self.palette_scheme.is_imported() {
            tokens.block_success
        } else if tokens.is_dark {
            rgba(0xd9fcb8ff).into()
        } else {
            rgba(0x236823ff).into()
        };
        let input_element = if let Some(input_state) = &pane.input_state {
            let browser_mentioned = pane.chat.active && pane.input_browser_mentioned;
            let skill_mentioned = pane.chat.active && pane.input_skill_mentioned;
            div()
                .id(("shob-input-wrapper", pane_id))
                .debug_selector(|| "agent-composer-input".to_string())
                .w_full()
                .min_h(px(30.0))
                .max_h(px(220.0))
                .overflow_y_scrollbar()
                .flex()
                .items_start()
                .font_family(if pane.chat.active {
                    cx.theme().font_family.clone()
                } else {
                    MONO_FONT.into()
                })
                .text_size(px(14.0))
                .key_context(SHOB_INPUT_CONTEXT)
                .capture_action(cx.listener(
                    move |this, _: &gpui_component::input::Paste, _, cx| {
                        if this.paste_composer_image(pane_id, cx) {
                            cx.stop_propagation();
                        }
                    },
                ))
                .on_action(cx.listener(move |this, _: &CompleteCommand, window, cx| {
                    cx.stop_propagation();
                    if !this.pane_ref(pane_id).is_some_and(|pane| pane.chat.active) {
                        this.start_completion(pane_id, window, cx);
                    }
                }))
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
                                || pane.project_menu_open
                                || pane.branch_picker.is_some())
                        {
                            cx.stop_propagation();
                            pane.chat.info_open = Some(false);
                            pane.chat.info_open_compact = false;
                            pane.workspace_menu_open = false;
                            pane.project_menu_open = false;
                            pane.branch_picker = None;
                            cx.notify();
                        }
                    },
                ))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    this.handle_pane_input_key(pane_id, event, window, cx);
                }))
                .child(
                    div().flex_1().flex().items_center().child(
                        Input::new(input_state)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .cleanable(false)
                            .when(focused_composer, |input| input.text_size(agent_appearance::FONT_SIZE).font_family(cx.theme().font_family.clone()))
                            .px_0()
                            .py_0()
                            .when(browser_mentioned, |input| {
                                input.prefix(
                                    div()
                                        .debug_selector(|| "agent-browser-icon".to_string())
                                        .self_start()
                                        .h(rems(1.25))
                                        .flex()
                                        .items_center()
                                        .child(img("icons/browser-color.png").size(px(16.0))),
                                )
                            })
                            .when(skill_mentioned && !browser_mentioned, |input| {
                                input.prefix(
                                    div().self_start().h(rems(1.25)).flex().items_center()
                                        .child(svg().path("icons/sparkle.svg").size(px(15.0)).text_color(tokens.ring)),
                                )
                            }),
                    ),
                )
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
                    .bg(if pane.chat.active || themed_chrome {
                        tokens.card_bg
                    } else if tokens.is_dark {
                        rgba(0x1e1f22ff).into()
                    } else {
                        rgba(0xffffffff).into()
                    })
                    .shadow_lg()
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
                            .child(format!("📁 {}", cwd_display)),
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
                .gap(px(6.0))
                .h(px(26.0))
                .px(px(7.0))
                .rounded(px(6.0))
                .tab_index(0)
                .role(gpui::Role::Button)
                .aria_label("Select model and effort")
                .focus_visible(|view| view.bg(tokens.sidebar_item_hover))
                .text_size(px(13.0))
                .text_color(tokens.text_primary)
                .cursor_pointer()
                .hover(|view| view.bg(tokens.sidebar_item_hover))
                .when_some(selected_model, |pill, model| {
                    pill.child(Self::render_picker_provider_icon(
                        &model.provider,
                        picker_provider_icon(&model.provider, is_custom_provider(&model.provider)),
                        px(14.0),
                        tokens.text_primary,
                    ))
                })
                .child(div().min_w_0().max_w(px(166.0)).truncate().child(model_pill))
                .when_some(model_effort, |pill, (effort, width)| {
                    // Changing effort must not move this right-aligned popup anchor.
                    pill.child(div().w(width).flex_shrink_0()
                        .text_color(tokens.model_picker_accent).child(effort))
                })
                .child(svg().path("icons/chevron-down.svg").size(px(12.0)).flex_shrink_0().text_color(tokens.text_secondary))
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
        let drop_hover_border: Hsla = tokens.ring;
        let drop_hover_bg: Hsla = if pane.chat.active {
            tokens.ring.opacity(0.08)
        } else if tokens.is_dark {
            rgba(0x11251cff).into()
        } else {
            rgba(0x2d7a2d12).into()
        };
        div()
            .id(("shob-composer-stack", pane_id))
            .w_full()
            .when(pane.chat.active, |stack| stack.font_family(cx.theme().font_family.clone()).text_color(tokens.chat().foreground).max_w(agent_appearance::COLUMN_WIDTH).mx_auto().px(agent_appearance::GUTTER).pb(px(8.0)))
            .flex()
            .flex_col()
            .children(pane.chat.active.then(|| self.render_agent_follow_ups(pane, &tokens, cx)).flatten())
            .children(pane.chat.active.then(|| self.render_agent_recovery(pane, &tokens, cx)).flatten())
            .children(
                self.render_agent_task_list(pane, &tokens, cx)
                    .map(|list| div().pb(px(8.0)).child(list)),
            )
            .children(pane.chat.active.then(|| self.render_agent_request(pane, &tokens, window, cx)).flatten())
            .when(show_welcome_context, |stack| {
                stack.child(self.render_composer_context_strip(pane, &tokens, false, window, cx))
            })
            .child(
        div()
            .id(("shob-input-bar", pane_id))
            .debug_selector(|| "shob-input-bar".to_string())
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .px(px(12.0))
            .pt(px(11.0))
            .pb(px(10.0))
            .when(pane.chat.active, |bar| {
                bar.rounded(px(22.0)).border_1().bg(focused_bar_bg)
            })
            .when(!pane.chat.active, |bar| bar.border_t_1().bg(bar_bg))
            .border_color(if pane.chat.active { focused_bar_border } else { bar_border })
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
                style.bg(drop_hover_bg).border_color(drop_hover_border)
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
                div()
                    .flex()
                    .items_center()
                    .gap(px(if pane.chat.active { 6.0 } else { 8.0 }))
                    .when(pane.chat.active, |row| row.flex_wrap().child(
                        div().id(("agent-attach-file", pane_id))
                            .debug_selector(|| "agent-attach-file".into())
                            .size(px(26.0)).flex_shrink_0()
                            .flex().items_center().justify_center()
                            .rounded_full().cursor_pointer()
                            .hover(|style| style.bg(tokens.pane_header_btn_hover))
                            .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new("Add attachments").build(window, cx))
                            .tab_index(0).role(gpui::Role::Button).aria_label("Add attachments")
                            .focus_visible(|style| style.bg(tokens.pane_header_btn_hover))
                            .child(svg().path("icons/plus.svg").size(px(16.0)).text_color(tokens.text_muted))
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
                    .when(pane.chat.active && pane.chat.visible_running(), |row| row.child(
                        div().id(("agent-stop", pane_id))
                            .size(px(30.0)).flex_shrink_0().rounded_full()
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
                            .child(div().size(px(9.0)).flex_shrink_0().rounded(px(1.0)).bg(focused_bar_bg))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.handle_pane_ctrl_c(pane_id, window, cx);
                            })),
                    ))
                    .when(pane.chat.active && !pane.chat.visible_running(), |row| row.child(
                        div().id(("agent-send", pane_id)).debug_selector(|| "agent-send".into())
                            .size(px(30.0)).flex_shrink_0().rounded_full()
                            .flex().items_center().justify_center()
                            .role(gpui::Role::Button).aria_label("Send message")
                            .bg(if has_prompt { tokens.text_primary } else { tokens.card_hover })
                            .when(has_prompt, |button| button.tab_index(0).cursor_pointer()
                                .hover(|button| button.bg(tokens.text_secondary))
                                .focus_visible(|button| button.bg(tokens.text_secondary)))
                            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                    cx.stop_propagation();
                                    this.submit_agent_prompt(pane_id, window, cx);
                                }
                            }))
                            .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new("Send message").build(window, cx))
                            .child(svg().path("icons/arrow-up.svg").size(px(17.0))
                                .text_color(if has_prompt { focused_bar_bg } else { tokens.text_muted }))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.submit_agent_prompt(pane_id, window, cx);
                            })),
                    ))
                    // Agent metadata lives in the right-side info drawer.
                    .when(!pane.chat.active, |row| row.child(
                        div()
                            .id(("shob-badge-cwd", pane_id))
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
                                    .text_color(dir_icon_color),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(12.0))
                                    .text_color(dir_text_color)
                                    .child(cwd_display),
                            ),
                    ))
                    // Badge 2: Git branch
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
                                        .text_color(git_icon_color),
                                )
                                .child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_size(px(12.0))
                                        .text_color(git_text_color)
                                        .child(branch),
                                ),
                        )
                    })
            ))
            // Row 2: Staged image attachments
            .children(attachment_strip)
            // Row 3: Input Row
            .child(if let Some(revision) = plan_decision {
                self.render_plan_feedback(pane_id, revision, input_element, tokens, cx)
            } else {
                div()
                    .w_full()
                    .when(pane.chat.active, |input| input.px(px(3.0)).mb(px(8.0)))
                    .when(!pane.chat.active, |input| input.mt(px(12.0)))
                    .child(input_element)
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
                            "Tab complete · ↑↓ history · Ctrl+R search · Shift+Enter newline · Drop or paste images",
                        ),
                )
            }))
            .children(plan_model_selector.map(|model| div().pt(px(4.0)).pl(px(8.0)).flex().child(model)))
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

        let themed_chrome = pane.chat.active || self.palette_scheme.is_imported();
        let bg: Hsla = if themed_chrome {
            tokens.card_bg
        } else if tokens.is_dark {
            rgba(0x16171eff).into()
        } else {
            rgba(0xffffffff).into()
        };
        let border: Hsla = if themed_chrome {
            tokens.card_border
        } else if tokens.is_dark {
            rgba(0x2d2e3dff).into()
        } else {
            tokens.card_border
        };
        let row_selected_bg: Hsla = if themed_chrome {
            tokens.sidebar_item_active
        } else if tokens.is_dark {
            rgba(0x262838ff).into()
        } else {
            rgba(0x0000000f).into()
        };
        let row_hover_bg: Hsla = if themed_chrome {
            tokens.sidebar_item_hover
        } else if tokens.is_dark {
            rgba(0x1f2130ff).into()
        } else {
            rgba(0x0000000a).into()
        };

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
                    completion::CompletionKind::Directory => rgba(0x54aeffff).into(),
                    completion::CompletionKind::File => tokens.text_secondary,
                    completion::CompletionKind::Branch => rgba(0x9ecb7bff).into(),
                    completion::CompletionKind::History => rgba(0xd7ba7dff).into(),
                    completion::CompletionKind::Command => rgba(0xc5a3ffff).into(),
                    completion::CompletionKind::Skill => tokens.ring,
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
