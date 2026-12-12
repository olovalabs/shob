//! Agent controls that share the space above the prompt input.

use super::*;
use crate::agent_interaction::{self, Draft, FieldDraft, Kind, Response};
use gpui_component::Disableable as _;
use gpui_component::button::ButtonVariants as _;

fn panel(tokens: &ThemeTokens) -> gpui::Div {
    div()
        .w_full()
        .min_w_0()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .px(px(11.0))
        .py(px(8.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(tokens.border_subtle)
        .bg(tokens.pane_bg)
        .text_color(tokens.text_primary)
        .text_size(px(13.0))
}

fn queue_icon_button(
    id: (&'static str, usize),
    icon: &'static str,
    label: &'static str,
    tokens: ThemeTokens,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(28.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .cursor_pointer()
        .text_color(tokens.text_secondary)
        .hover(move |style| style.bg(tokens.card_hover).text_color(tokens.text_primary))
        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(label).build(window, cx))
        .child(svg().path(icon).size(px(16.0)))
}

fn approval_text(
    element: gpui::Div,
    id: &'static str,
    text: &str,
    accessible: bool,
) -> gpui::Stateful<gpui::Div> {
    const MAX_ACCESSIBLE_BYTES: usize = 16 * 1024;

    let text: SharedString = text.to_owned().into();
    element
        .id(id)
        .when(accessible, |element| {
            let label = if text.len() <= MAX_ACCESSIBLE_BYTES {
                text.clone()
            } else {
                let end = text.floor_char_boundary(MAX_ACCESSIBLE_BYTES);
                format!(
                    "{}\nAdditional text is not exposed in the accessibility tree.",
                    &text[..end]
                )
                .into()
            };
            element.role(gpui::Role::Label).aria_label(label)
        })
        .child(text)
}

impl AppState {
    pub(super) fn render_agent_request(
        &self,
        pane: &TerminalPane,
        tokens: &ThemeTokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let (owner, request) = pane
            .chat
            .requests
            .front()
            .filter(|request| request.alive())
            .map(|request| (pane, request))
            .or_else(|| self.delegated_request(pane))?;
        let pane_id = pane.id;
        let owner_id = owner.id;
        let heading = if owner_id == pane_id {
            std::borrow::Cow::Borrowed(request.title.as_str())
        } else {
            std::borrow::Cow::Owned(format!(
                "{}: {}",
                owner.chat.conversation_title().unwrap_or(&owner.title),
                request.title
            ))
        };
        let id = request.id;
        let approval = request.approval;
        let accessible = approval && window.is_a11y_active();
        let panel_focus = window
            .use_keyed_state(("agent-request-focus", id), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let draft = window.use_keyed_state(("agent-request-draft", id), cx, |window, cx| {
            let fields = request
                .fields
                .iter()
                .map(|field| FieldDraft {
                    input: (field.custom && field.kind != Kind::Toggle
                        || matches!(field.kind, Kind::Text | Kind::Number))
                    .then(|| {
                        cx.new(|cx| {
                            let placeholder = if field.options.is_empty() {
                                "Type your answer"
                            } else {
                                "Or write your own response"
                            };
                            InputState::new(window, cx).placeholder(placeholder)
                        })
                    }),
                    choices: Vec::new(),
                })
                .collect();
            Draft {
                fields,
                error: None,
            }
        });
        let mut content = div().flex().flex_col().gap(px(9.0));
        if let Some(detail) = &request.detail {
            content = content.child(approval_text(
                div().text_color(tokens.text_secondary),
                "agent-request-detail",
                detail,
                accessible,
            ));
        }
        for (index, field) in request.fields.iter().enumerate() {
            let state = &draft.read(cx).fields[index];
            let mut row = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(field.label.clone());
            let labels = if field.kind == Kind::Toggle {
                vec![if state.choices.is_empty() {
                    "Off".into()
                } else {
                    "On".into()
                }]
            } else {
                field.options.clone()
            };
            if !labels.is_empty() {
                let choices = div().flex().flex_col().gap(px(2.0)).children(
                    labels.into_iter().enumerate().map(|(option, label)| {
                        let draft = draft.clone();
                        let kind = field.kind;
                        let selected = state.choices.contains(&option);
                        div()
                            .id(("agent-request-choice", index * 16 + option))
                            .debug_selector(move || {
                                format!("agent-request-choice-{index}-{option}")
                            })
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .px(px(4.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(if selected {
                                tokens.sidebar_item_active
                            } else {
                                gpui::transparent_black()
                            })
                            .hover(|style| style.bg(tokens.sidebar_item_hover))
                            .child(
                                div()
                                    .size(px(20.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(tokens.border)
                                    .text_color(if selected {
                                        tokens.text_primary
                                    } else {
                                        tokens.text_muted
                                    })
                                    .child(if selected {
                                        "✓".to_owned()
                                    } else {
                                        (option + 1).to_string()
                                    }),
                            )
                            .child(label)
                            .on_click(move |_, window, cx| {
                                draft.update(cx, |draft, cx| {
                                    let field = &mut draft.fields[index];
                                    if let Some(position) =
                                        field.choices.iter().position(|choice| *choice == option)
                                    {
                                        field.choices.remove(position);
                                    } else {
                                        if kind != Kind::Multiple {
                                            field.choices.clear();
                                            if let Some(input) = &field.input {
                                                input.update(cx, |input, cx| {
                                                    input.set_value("", window, cx)
                                                });
                                            }
                                        }
                                        field.choices.push(option);
                                    }
                                    draft.error = None;
                                    cx.notify();
                                });
                            })
                    }),
                );
                row = row.child(choices);
            }
            if let Some(input) = &state.input {
                row = row.child(
                    div()
                        .id(("agent-request-input", index))
                        .on_mouse_down(MouseButton::Left, {
                            let input = input.clone();
                            move |_, window, cx| {
                                input.update(cx, |input, cx| input.focus(window, cx));
                                cx.stop_propagation();
                            }
                        })
                        .debug_selector(|| "agent-request-input".into())
                        .child(
                            Input::new(input)
                                .small()
                                .appearance(false)
                                .prefix(div().text_color(tokens.text_muted).child("✎")),
                        ),
                );
            }
            content = content.child(row);
        }

        let action = |key: &'static str, title, accessible_title, response: Response| {
            let activate = || {
                let panel_focus = panel_focus.clone();
                let response = response.clone();
                cx.listener(move |this, _: &(), window, cx| {
                    this.answer_agent_request(
                        owner_id,
                        id,
                        response.clone(),
                        &panel_focus,
                        window,
                        cx,
                    );
                })
            };
            let click = activate();
            Button::new(key)
                .debug_selector(move || key.into())
                .small()
                .label(title)
                .when(approval, |button| {
                    button.role(gpui::Role::Button).aria_label(accessible_title)
                })
                .when(accessible, |button| {
                    let invoke = activate();
                    button.on_a11y_action(gpui::AccessibleAction::Click, move |_, window, cx| {
                        invoke(&(), window, cx);
                    })
                })
                .on_click(move |_, window, cx| click(&(), window, cx))
        };
        let mut actions = div().flex().flex_wrap().justify_end().gap(px(5.0)).child(
            action(
                "agent-request-dismiss",
                if request.approval { "Deny" } else { "Skip" },
                "Deny",
                Response::Deny,
            )
            .ghost(),
        );
        let submit = |draft: Entity<Draft>| {
            let panel_focus = panel_focus.clone();
            cx.listener(move |this, _, window, cx| {
                this.submit_agent_request(owner_id, id, &draft, &panel_focus, window, cx);
            })
        };
        if request.approval {
            if request.allow_session {
                actions = actions.child(
                    action(
                        "agent-request-session",
                        "Allow exact action for this session",
                        "Allow exact action for this session",
                        Response::AllowSession,
                    )
                    .outline(),
                );
            }
            actions = actions.child(
                action(
                    "agent-request-allow",
                    "Allow once",
                    "Allow once",
                    Response::AllowOnce,
                )
                .primary(),
            );
        } else {
            actions = actions.child(
                div()
                    .id("agent-request-submit-container")
                    .debug_selector(|| "agent-request-submit".into())
                    .child(
                        Button::new("agent-request-submit")
                            .small()
                            .primary()
                            .label("Send")
                            .on_click(submit(draft.clone())),
                    ),
            );
        }
        let close = action("agent-request-close", "×", "Close and deny", Response::Deny).ghost();

        let original_focus = window.focused(cx);
        if self.focused_pane_id == Some(pane_id)
            && !window.has_active_prompt()
            && !window.has_active_dialog(cx)
            && (original_focus.is_none()
                || pane
                    .input_state
                    .as_ref()
                    .is_some_and(|input| input.read(cx).focus_handle().is_focused(window))
                || pane.chat.transcript_focused(window, cx))
        {
            let focus_input =
                draft
                    .read(cx)
                    .fields
                    .iter()
                    .zip(&request.fields)
                    .find_map(|(state, field)| {
                        field
                            .options
                            .is_empty()
                            .then(|| state.input.clone())
                            .flatten()
                    });
            let focused = window.use_keyed_state(("agent-request-focused", id), cx, |_, _| false);
            if !*focused.read(cx) {
                focused.update(cx, |focused, _| *focused = true);
                let weak = cx.weak_entity();
                let panel_focus = panel_focus.clone();
                window.defer(cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        if window.focused(cx) == original_focus
                            && !window.has_active_prompt()
                            && !window.has_active_dialog(cx)
                            && this.focused_pane_id == Some(pane_id)
                            && this
                                .pane_ref(owner_id)
                                .and_then(|pane| pane.chat.requests.front())
                                .is_some_and(|request| request.id == id && request.alive())
                        {
                            if let Some(input) = focus_input {
                                input.update(cx, |input, cx| input.focus(window, cx));
                            } else {
                                panel_focus.focus(window, cx);
                            }
                        }
                    });
                });
            }
        }

        let key_draft = draft.clone();
        let escape_focus = panel_focus.clone();
        let cancel_focus = panel_focus.clone();
        let submit_focus = panel_focus.clone();
        Some(
            div().pb(px(8.0)).child(
                panel(tokens)
                    .px(px(16.0))
                    .py(px(14.0))
                    .gap(px(10.0))
                    .rounded(px(16.0))
                    .bg(tokens.card_bg)
                    .id(("agent-request", id))
                    .debug_selector(|| "agent-request-panel".into())
                    .when(approval, |panel| {
                        panel
                            .role(gpui::Role::Dialog)
                            .aria_label("Approval required")
                            .aria_description(
                                "Review the requested action before choosing a response.",
                            )
                    })
                    .track_focus(&panel_focus)
                    .tab_stop(false)
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            cx.stop_propagation();
                            this.answer_agent_request(
                                owner_id,
                                id,
                                Response::Deny,
                                &escape_focus,
                                window,
                                cx,
                            );
                        }
                    }))
                    .on_action(cx.listener(
                        move |this, _: &gpui_component::input::Escape, window, cx| {
                            cx.stop_propagation();
                            this.answer_agent_request(
                                owner_id,
                                id,
                                Response::Deny,
                                &cancel_focus,
                                window,
                                cx,
                            );
                        },
                    ))
                    .on_action(cx.listener(
                        move |this, _: &gpui_component::input::Enter, window, cx| {
                            if !approval {
                                cx.stop_propagation();
                                this.submit_agent_request(
                                    owner_id,
                                    id,
                                    &key_draft,
                                    &submit_focus,
                                    window,
                                    cx,
                                );
                            }
                        },
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_color(tokens.text_secondary)
                                    .child(
                                        div()
                                            .size(px(14.0))
                                            .rounded_full()
                                            .border_1()
                                            .border_color(tokens.text_muted)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(10.0))
                                            .child("?"),
                                    )
                                    .child(if approval { "Approval" } else { "Question" }),
                            )
                            .child(close),
                    )
                    .child(approval_text(
                        div().font_weight(gpui::FontWeight::MEDIUM),
                        "agent-request-title",
                        &heading,
                        accessible,
                    ))
                    .child(
                        div()
                            .id(("agent-request-scroll", id))
                            .max_h(px(220.0))
                            .overflow_y_scroll()
                            .child(content),
                    )
                    .children(draft.read(cx).error.as_ref().map(|error| {
                        div()
                            .id("agent-request-error")
                            .debug_selector(|| "agent-request-error".into())
                            .text_color(tokens.block_failure)
                            .child(error.clone())
                    }))
                    .child(
                        div()
                            .id("agent-request-actions")
                            .debug_selector(|| "agent-request-actions".into())
                            .child(actions),
                    ),
            ),
        )
    }

    fn submit_agent_request(
        &mut self,
        pane_id: usize,
        id: u64,
        draft: &Entity<Draft>,
        panel_focus: &gpui::FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = self
            .pane_ref(pane_id)
            .and_then(|pane| pane.chat.requests.front())
            .filter(|request| !request.approval && request.id == id)
        else {
            return;
        };
        let values = request
            .fields
            .iter()
            .zip(&draft.read(cx).fields)
            .map(|(field, state)| {
                let text = state
                    .input
                    .as_ref()
                    .map(|input| input.read(cx).value())
                    .unwrap_or_default();
                let value = agent_interaction::field_value(field, &text, &state.choices)?;
                Ok(serde_json::json!({"field":field.label,"value":value}))
            })
            .collect::<Result<Vec<_>, String>>();
        match values {
            Ok(values) => self.answer_agent_request(
                pane_id,
                id,
                Response::Submit(serde_json::Value::Array(values)),
                panel_focus,
                window,
                cx,
            ),
            Err(error) => draft.update(cx, |draft, cx| {
                draft.error = Some(error);
                cx.notify();
            }),
        }
    }

    fn answer_agent_request(
        &mut self,
        pane_id: usize,
        id: u64,
        response: Response,
        panel_focus: &gpui::FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let restore_focus = panel_focus.contains_focused(window, cx);
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        if !pane.chat.requests.front().is_some_and(|request| {
            request.id == id
                && request.alive()
                && (!matches!(response, Response::AllowSession) || request.allow_session)
        }) {
            return;
        }
        let request = pane.chat.requests.pop_front().unwrap();
        let _ = request.reply.try_send(response);
        if pane.chat.requests.is_empty() && pane.chat.running {
            pane.chat.status = SessionStatus::Working;
        }
        if restore_focus
            && let Some(input) = self
                .focused_pane_id
                .and_then(|id| self.pane_ref(id))
                .and_then(|pane| pane.input_state.clone())
        {
            input.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    pub(super) fn render_agent_follow_ups(
        &self,
        pane: &TerminalPane,
        tokens: &ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let jobs = pane
            .chat
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.jobs())
            .map(|jobs| jobs.labels())
            .unwrap_or_default();
        let workers = pane
            .chat
            .bridge
            .as_ref()
            .map(|b| b.worker_labels())
            .unwrap_or_default();
        if pane.chat.follow_ups.is_empty() && jobs.is_empty() && workers.is_empty() {
            return None;
        }
        let id = pane.id;
        let can_edit = pane.input_state.is_some() && pane.input_prompt_empty;
        let rows = pane
            .chat
            .follow_ups
            .iter()
            .enumerate()
            .map(|(index, prompt)| {
                let group: SharedString = format!("queue-row-{id}-{index}").into();
                let mut actions = div()
                    .absolute()
                    .right(px(8.0))
                    .top_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .rounded(px(6.0))
                    .bg(tokens.card_bg)
                    .invisible()
                    .group_hover(group.clone(), |style| style.visible());
                if pane.chat.follow_ups.len() > 1 {
                    if index > 0 {
                        actions = actions.child(
                            queue_icon_button(
                                ("agent-queue-up", index),
                                "icons/arrow-up.svg",
                                "Move up",
                                *tokens,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if let Some(pane) = this.pane_mut(id)
                                        && index < pane.chat.follow_ups.len()
                                    {
                                        pane.chat.follow_ups.swap(index, index - 1);
                                        this.schedule_workspace_save(cx);
                                        cx.notify();
                                    }
                                },
                            )),
                        );
                    }
                    if index + 1 < pane.chat.follow_ups.len() {
                        actions = actions.child(
                            queue_icon_button(
                                ("agent-queue-down", index),
                                "icons/arrow-down.svg",
                                "Move down",
                                *tokens,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if let Some(pane) = this.pane_mut(id)
                                        && index + 1 < pane.chat.follow_ups.len()
                                    {
                                        pane.chat.follow_ups.swap(index, index + 1);
                                        this.schedule_workspace_save(cx);
                                        cx.notify();
                                    }
                                },
                            )),
                        );
                    }
                }
                actions = actions.child(
                    queue_icon_button(
                        ("agent-queue-send", index),
                        "icons/queue-send.svg",
                        "Send now",
                        *tokens,
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.send_follow_up_now(id, index, cx)),
                    ),
                );
                if can_edit {
                    actions = actions.child(
                        queue_icon_button(
                            ("agent-queue-edit", index),
                            "icons/pencil.svg",
                            "Edit",
                            *tokens,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                let Some(pane) = this.pane_mut(id) else {
                                    return;
                                };
                                let Some(input) = pane.input_state.as_ref() else {
                                    return;
                                };
                                if !input.read(cx).value().trim().is_empty() {
                                    return;
                                }
                                if let Some(text) = pane.chat.follow_ups.remove(index) {
                                    input.update(cx, |input, cx| {
                                        input.set_value(text, window, cx);
                                        input.focus(window, cx);
                                    });
                                    this.schedule_workspace_save(cx);
                                    cx.notify();
                                }
                            },
                        )),
                    );
                }
                actions = actions.child(
                    queue_icon_button(
                        ("agent-queue-remove", index),
                        "icons/queue-trash.svg",
                        "Delete",
                        *tokens,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(pane) = this.pane_mut(id) {
                            pane.chat.follow_ups.remove(index);
                            this.schedule_workspace_save(cx);
                            cx.notify();
                        }
                    })),
                );
                div()
                    .group(group)
                    .relative()
                    .h(px(29.0))
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(tokens.text_primary)
                            .child(prompt.replace(['\n', '\r'], " ")),
                    )
                    .child(actions)
            })
            .collect::<Vec<_>>();
        Some(
            div()
                .mx(px(12.0))
                .relative()
                .id(("agent-follow-up-panel", id))
                .debug_selector(|| "agent-follow-up-panel".into())
                .rounded(px(12.0))
                .border_1()
                .border_color(tokens.border_subtle)
                .bg(tokens.card_bg)
                .child(
                    div()
                        .h(px(12.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().w(px(28.0)).h(px(1.0)).bg(tokens.text_muted)),
                )
                .child(
                    div().absolute().right(px(5.0)).top_0().child(
                        queue_icon_button(
                            ("agent-queue-collapse", id),
                            if pane.chat.follow_ups_collapsed {
                                "icons/chevron-up.svg"
                            } else {
                                "icons/chevron-down.svg"
                            },
                            if pane.chat.follow_ups_collapsed {
                                "Show queued messages"
                            } else {
                                "Collapse queued messages"
                            },
                            *tokens,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(pane) = this.pane_mut(id) {
                                pane.chat.follow_ups_collapsed = !pane.chat.follow_ups_collapsed;
                                cx.notify();
                            }
                        })),
                    ),
                )
                .when(
                    !workers.is_empty() && !pane.chat.follow_ups_collapsed,
                    |card| {
                        card.child(
                            div()
                                .px(px(12.0))
                                .text_size(px(11.0))
                                .text_color(tokens.text_secondary)
                                .child(format!("Active agents · {}", workers.len())),
                        )
                        .child(
                            div()
                                .px(px(12.0))
                                .truncate()
                                .text_size(px(12.0))
                                .text_color(tokens.text_primary)
                                .child(workers.join("   •   ")),
                        )
                    },
                )
                .when(
                    !jobs.is_empty() && !pane.chat.follow_ups_collapsed,
                    |card| {
                        card.child(
                            div()
                                .px(px(12.0))
                                .text_size(px(11.0))
                                .text_color(tokens.text_secondary)
                                .child("Background jobs"),
                        )
                        .children(jobs.iter().map(
                            |(job_id, label, running)| {
                                let job_id = *job_id;
                                div()
                                    .flex()
                                    .items_center()
                                    .px(px(12.0))
                                    .h(px(28.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.0))
                                            .text_color(tokens.text_primary)
                                            .child(label.clone()),
                                    )
                                    .when(*running, |row| {
                                        row.child(
                                            queue_icon_button(
                                                ("job-stop", job_id as usize),
                                                "icons/queue-trash.svg",
                                                "Stop background job",
                                                *tokens,
                                            )
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    if let Some(pane) = this.pane_mut(id)
                                                        && let Some(jobs) = pane
                                                            .chat
                                                            .bridge
                                                            .as_ref()
                                                            .and_then(|b| b.jobs())
                                                    {
                                                        let _ = jobs.cancel(job_id);
                                                        cx.notify();
                                                    }
                                                }),
                                            ),
                                        )
                                    })
                            },
                        ))
                    },
                )
                .when(pane.chat.follow_ups_collapsed, |card| {
                    card.h(px(36.0)).child(
                        div()
                            .px(px(12.0))
                            .text_size(px(11.0))
                            .text_color(tokens.text_muted)
                            .child(format!(
                                "{} queued · {} agents · {} running jobs",
                                pane.chat.follow_ups.len(),
                                workers.len(),
                                jobs.iter().filter(|row| row.2).count()
                            )),
                    )
                })
                .when(!pane.chat.follow_ups_collapsed, |card| {
                    card.children(pane.chat.follow_ups_paused.then(|| {
                        div()
                            .px(px(12.0))
                            .text_size(px(11.0))
                            .text_color(tokens.text_muted)
                            .child("Queue paused")
                    }))
                    .child(
                        div()
                            .id(("agent-follow-ups", id))
                            .max_h(px(87.0))
                            .overflow_y_scroll()
                            .children(rows),
                    )
                }),
        )
    }

    pub(super) fn render_agent_recovery(
        &self,
        pane: &TerminalPane,
        tokens: &ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if pane.chat.running || !pane.chat.requests.is_empty() {
            return None;
        }
        let error = pane
            .chat
            .recovery
            .as_ref()
            .or(pane.chat.startup_error.as_ref())?;
        let short = clip_tool_text(error, 240).0;
        let id = pane.id;
        let missing_folder = self
            .pane_path_sample(pane)
            .is_some_and(|sample| !sample.working_dir_exists);
        Some(
            div().pb(px(8.0)).child(
                panel(tokens).child(short).child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(5.0))
                        .child(
                            Button::new("agent-retry")
                                .small()
                                .outline()
                                .label("Retry")
                                .on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.retry_agent_turn(id, cx)
                                    }),
                                )
                                .disabled(pane.chat.retry_prompt.is_none() || missing_folder),
                        )
                        .when(missing_folder, |actions| {
                            actions.child(
                                Button::new("agent-recovery-folder")
                                    .small()
                                    .outline()
                                    .label("Choose folder")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.choose_agent_folder(id, cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new("agent-recovery-model")
                                .small()
                                .ghost()
                                .label("Choose model")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_agent_auth(id, AgentDialogPage::Models, window, cx)
                                })),
                        )
                        .child(
                            Button::new("agent-recovery-connect")
                                .small()
                                .ghost()
                                .label("Providers")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_agent_auth(id, AgentDialogPage::Auth, window, cx)
                                })),
                        )
                        .child(
                            Button::new("agent-recovery-dismiss")
                                .small()
                                .ghost()
                                .label("Dismiss")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(pane) = this.pane_mut(id) {
                                        pane.chat.recovery = None;
                                        pane.chat.startup_error = None;
                                        cx.notify();
                                    }
                                })),
                        ),
                ),
            ),
        )
    }
}

impl AppState {
    fn send_follow_up_now(&mut self, pane_id: usize, index: usize, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        if pane.chat.plan_mode {
            return;
        }
        if !pane.chat.running {
            let pane = self.pane_mut(pane_id).unwrap();
            if let Some(prompt) = pane.chat.follow_ups.remove(index) {
                pane.chat.follow_ups.push_front(prompt);
                self.send_queued_follow_up(pane_id, cx);
            }
            return;
        }
        let Some(prompt) = pane.chat.follow_ups.get(index) else {
            return;
        };
        let Some(bridge) = pane.chat.bridge.as_ref() else {
            return;
        };
        #[cfg(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        let result = if agent_bridge::has_browser_mention(prompt) && !bridge.has_browser_sender() {
            self.start_browser_access(pane_id, cx)
                .map_err(str::to_string)
                .and_then(|sender| {
                    bridge.set_browser_sender(Some(sender));
                    let result = bridge.steer(prompt, None);
                    if result.is_err() {
                        bridge.set_browser_sender(None);
                    }
                    result
                })
        } else {
            bridge.steer(prompt, None)
        };
        #[cfg(not(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )))]
        let result = bridge.steer(prompt, self.browser_install.path());
        let pane = self.pane_mut(pane_id).unwrap();
        match result {
            Ok(()) => {
                let text = pane.chat.follow_ups.remove(index).unwrap();
                Self::record_thread_steer(pane, &text, cx);
                self.clear_sidebar_thread_snooze_for_pane(pane_id);
            }
            Err(error) => pane.chat.recovery = Some(error),
        }
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn choose_agent_folder(&mut self, pane_id: usize, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let Some(folder) = rfd::AsyncFileDialog::new().pick_folder().await else {
                return;
            };
            let folder = folder.path().to_path_buf();
            let _ = this.update(cx, |this, cx| {
                this.apply_workspace_override(pane_id, Some(folder), cx);
            });
        })
        .detach();
    }

    fn retry_agent_turn(&mut self, pane_id: usize, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        if pane.chat.running {
            return;
        }
        let Some(prompt) = pane.chat.retry_prompt.clone() else {
            return;
        };
        let cwd = self.agent_working_directory(pane);
        self.start_agent_turn(pane_id, prompt, cwd, cx);
    }
}
