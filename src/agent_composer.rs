//! Agent controls that share the space above the prompt input.

use super::*;
use crate::agent_interaction::{self, Draft, FieldDraft, Kind, Response};
use gpui_component::Disableable as _;
use gpui_component::button::ButtonVariants as _;

#[cfg(test)]
#[test]
fn agent_form_preserves_prechecked_boxes_and_ignores_disabled_clicks() {
    use crate::resize_tests::{DrawFrame, TestAppContext, open_app};
    use gpui::{Modifiers, VisualContext};

    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let (request, reply) = agent_interaction::Request::form(
        "<form><input type=checkbox name=os value=linux checked>\
         <input type=checkbox name=os value=mac>\
         <input type=checkbox name=os value=win disabled></form>",
    )
    .unwrap();
    cx.update_window_entity(&state, |app, _, cx| {
        let chat = &mut app.projects[0].sessions[0].panes[0].chat;
        chat.active = true;
        chat.running = true;
        chat.requests.push_back(request);
        cx.notify();
    });
    for selector in [
        "agent-request-choice-0-1",
        "agent-request-choice-0-2",
        "agent-request-submit",
    ] {
        cx.draw_frame().unwrap();
        let point = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(point, Modifiers::none());
    }
    let Ok(Response::Submit(data)) = reply.try_recv() else {
        panic!("form was not submitted");
    };
    assert_eq!(data, serde_json::json!({"os":["linux", "mac"]}));
}

#[cfg(test)]
#[test]
fn runtime_approval_requires_a_choice_and_explicit_confirmation() {
    use crate::resize_tests::{DrawFrame, TestAppContext, open_app};
    use gpui::{Modifiers, VisualContext};

    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let (mut request, reply) = agent_interaction::request(
        "Allow write?".into(),
        Some("file.txt".into()),
        vec![agent_interaction::Field {
            label: "Choose one".into(),
            kind: Kind::Single,
            options: vec![
                "Approve this file".into(),
                "Approve once".into(),
                "Deny".into(),
            ],
            required: true,
            custom: false,
        }],
        true,
    );
    request.allow_session = false;
    request.agent_id = Some("Writer".into());
    request.task_tool_call_id = Some("launch".into());
    request.tool_call_id = Some("inner".into());
    request.parent_tool_call_id = Some("outer".into());
    cx.update_window_entity(&state, |app, _, cx| {
        let chat = &mut app.projects[0].sessions[0].panes[0].chat;
        chat.active = true;
        chat.running = true;
        chat.requests.push_back(request);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-request-worker").is_some());
    assert!(cx.debug_bounds("agent-request-task-call").is_some());
    assert!(cx.debug_bounds("agent-request-call").is_some());
    assert!(cx.debug_bounds("agent-request-parent-call").is_some());
    assert!(cx.debug_bounds("agent-request-allow").is_none());
    assert!(cx.debug_bounds("agent-request-session").is_none());
    for selector in ["agent-request-submit", "agent-request-choice-0-0"] {
        let point = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(point, Modifiers::none());
        cx.draw_frame().unwrap();
        assert!(reply.is_empty());
    }
    let point = cx.debug_bounds("agent-request-submit").unwrap().center();
    cx.simulate_click(point, Modifiers::none());
    let Ok(Response::Submit(data)) = reply.try_recv() else {
        panic!("approval choice was not submitted");
    };
    assert_eq!(data[0]["value"], "Approve this file");
}

#[cfg(test)]
#[test]
fn agent_approval_diff_review_never_answers_until_an_explicit_decision() {
    use crate::resize_tests::{DrawFrame, TestAppContext, open_app};
    use gpui::{Modifiers, VisualContext};

    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let args = serde_json::json!({"path": "src/f.rs", "oldText": "before", "newText": "after"});
    let (mut request, reply) =
        agent_interaction::request("Allow edit?".into(), Some(args.to_string()), vec![], true);
    request.diff = crate::chat_diff::Preview::input("edit", &args).map(Arc::new);
    cx.update_window_entity(&state, |app, _, cx| {
        let chat = &mut app.projects[0].sessions[0].panes[0].chat;
        chat.active = true;
        chat.running = true;
        chat.requests.push_back(request);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let mode = cx.debug_bounds("diff-mode-approval-0").unwrap().center();
    cx.simulate_click(mode, Modifiers::none());
    cx.draw_frame().unwrap();
    let before = cx.debug_bounds("diff-before-approval-0").unwrap();
    let after = cx.debug_bounds("diff-after-approval-0").unwrap();
    assert!(before.right() <= after.origin.x);
    assert_eq!(before.origin.y, after.origin.y);
    for visible in [false, true] {
        let switch = cx
            .debug_bounds("agent-request-toggle-diff")
            .unwrap()
            .center();
        cx.simulate_click(switch, Modifiers::none());
        cx.draw_frame().unwrap();
        assert_eq!(cx.debug_bounds("agent-request-diff").is_some(), visible);
        assert!(reply.is_empty());
    }
    let deny = cx.debug_bounds("agent-request-dismiss").unwrap().center();
    cx.simulate_click(deny, Modifiers::none());
    assert!(matches!(reply.try_recv(), Ok(Response::Deny)));
}

#[cfg(test)]
#[test]
fn agent_inline_worker_approvals_survive_cancellation_and_replacement() {
    use crate::resize_tests::{DrawFrame, TestAppContext, open_app};
    use agent_bridge::AgentEvent;
    use gpui::{Modifiers, VisualContext};

    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let approval = |title: &str| agent_interaction::request(title.into(), None, vec![], true);
    let (first, cancelled) = approval("Allow edit?");
    let (second, deny) = approval("Allow bash?");
    let (third, allow) = approval("Allow write?");
    cx.update_window_entity(&state, |app, _, cx| {
        let chat = &mut app.projects[0].sessions[0].panes[0].chat;
        chat.active = true;
        chat.running = true;
        chat.status = SessionStatus::Blocked;
        push_chat_event(
            &mut chat.messages,
            AgentEvent::Subagents {
                tool_id: "task-1".into(),
                workers: vec![subagent_chat::Worker {
                    id: "Reviewer".into(),
                    title: "Reviewer".into(),
                    status: "running".into(),
                    detached: false,
                    activity: None,
                    transcript: None,
                    result: None,
                }],
            },
        );
        chat.worker_view = Some(WorkerView::new(
            0,
            "Reviewer".into(),
            false,
            gpui::Task::ready(()),
        ));
        chat.requests.extend([first, second]);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("subagent-transcript").is_some());
    assert!(cx.debug_bounds("agent-composer-input").is_none());
    assert!(cx.debug_bounds("agent-request-panel").is_some());
    drop(cancelled);
    cx.update_window_entity(&state, |app, _, cx| {
        let chat = &mut app.projects[0].sessions[0].panes[0].chat;
        assert!(agent_interaction::update_requests(
            &mut chat.requests,
            vec![third]
        ));
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let button = cx.debug_bounds("agent-request-dismiss").unwrap().center();
    cx.simulate_click(button, Modifiers::none());
    assert!(matches!(deny.try_recv(), Ok(Response::Deny)));
    assert!(allow.is_empty());
    cx.draw_frame().unwrap();
    let button = cx.debug_bounds("agent-request-allow").unwrap().center();
    cx.simulate_click(button, Modifiers::none());
    assert!(matches!(allow.try_recv(), Ok(Response::AllowOnce)));
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-request-panel").is_none());
    assert!(cx.debug_bounds("subagent-transcript").is_some());
}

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

#[derive(Clone, Copy)]
enum QueueAction {
    MoveUp,
    MoveDown,
    Send,
    Edit,
    Remove,
}

fn queue_icon_button(
    id: (&'static str, usize),
    icon: &'static str,
    label: &'static str,
    tokens: ThemeTokens,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || format!("{}-{}", id.0, id.1))
        .role(gpui::Role::Button)
        .aria_label(label)
        .tab_index(0)
        .focus_visible(move |style| style.bg(tokens.card_hover))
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
    text: SharedString,
    accessible: bool,
) -> gpui::Stateful<gpui::Div> {
    const MAX_ACCESSIBLE_BYTES: usize = 16 * 1024;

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
                    input: (field.custom
                        || matches!(
                            field.kind,
                            Kind::Text | Kind::Secret | Kind::Editor(_) | Kind::FormText(_)
                        ))
                    .then(|| {
                        cx.new(|cx| {
                            let input = InputState::new(window, cx);
                            match &field.kind {
                                Kind::Editor(prefill) => input
                                    .multi_line(true)
                                    .auto_grow(2, 8)
                                    .default_value(prefill.clone()),
                                Kind::Single => input.placeholder("Or write your own response"),
                                Kind::Text => input.placeholder("Type your answer"),
                                Kind::Secret => input.masked(true).placeholder("Type your answer"),
                                Kind::FormText(text) => {
                                    let input = input
                                        .masked(text.input_type == "password")
                                        .default_value(text.initial.clone())
                                        .placeholder(text.placeholder.clone());
                                    if text.input_type == "textarea" {
                                        input.multi_line(true).rows(text.rows)
                                    } else {
                                        input
                                    }
                                }
                                Kind::FormChoice(_) => input.placeholder("Other"),
                                Kind::Card(_) => unreachable!("cards have no text input"),
                            }
                        })
                    }),
                    choices: match &field.kind {
                        Kind::FormChoice(choice) => choice.initial(),
                        _ => Vec::new(),
                    },
                })
                .collect();
            Draft {
                fields,
                error: None,
            }
        });
        let mut content = div().w_full().min_w_0().flex().flex_col().gap(px(9.0));
        for (key, label, value) in [
            ("agent-request-worker", "Worker", &request.agent_id),
            (
                "agent-request-task-call",
                "Task call",
                &request.task_tool_call_id,
            ),
            (
                "agent-request-parent-call",
                "Parent call",
                &request.parent_tool_call_id,
            ),
            ("agent-request-call", "Tool call", &request.tool_call_id),
        ] {
            if let Some(value) = value {
                content = content.child(
                    approval_text(
                        div().text_color(tokens.text_secondary),
                        key,
                        format!("{label}: {value}").into(),
                        accessible,
                    )
                    .debug_selector(move || key.into()),
                );
            }
        }
        let mut switch = None;
        let mut preview = request.diff.as_ref();
        if preview.is_some() && request.detail.is_some() {
            let raw = window.use_keyed_state(("agent-request-raw", id), cx, |_, _| accessible);
            let label = if *raw.read(cx) {
                preview = None;
                "Show diff"
            } else {
                "Show request"
            };
            let toggle = move |cx: &mut App| {
                raw.update(cx, |raw, cx| {
                    *raw = !*raw;
                    cx.notify();
                });
            };
            switch = Some(
                Button::new("agent-request-toggle-diff")
                    .debug_selector(|| "agent-request-toggle-diff".into())
                    .small()
                    .ghost()
                    .label(label)
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .when(accessible, |button| {
                        let toggle = toggle.clone();
                        button.on_a11y_action(gpui::AccessibleAction::Click, move |_, _, cx| {
                            toggle(cx)
                        })
                    })
                    .on_click(move |_, _, cx| toggle(cx)),
            );
        }
        if let Some(diff) = preview {
            content = content.child(crate::chat_diff_card::approval(diff, *tokens));
        } else if let Some(detail) = &request.detail {
            content = content.child(approval_text(
                div().text_color(tokens.text_secondary),
                "agent-request-detail",
                detail.clone(),
                accessible,
            ));
        }
        for (index, field) in request.fields.iter().enumerate() {
            let state = &draft.read(cx).fields[index];
            let multiple = matches!(&field.kind, Kind::FormChoice(choice) if choice.multiple);
            let mut row = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(field.label.clone())
                .when(request.is_form() && (field.required || multiple), |row| {
                    row.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(tokens.text_secondary)
                            .child(if field.required && multiple {
                                "Select at least one"
                            } else if multiple {
                                "Select any"
                            } else {
                                "Required"
                            }),
                    )
                });
            let labels = &field.options;
            if !labels.is_empty() {
                let custom = !multiple
                    && state.input.as_ref().is_some_and(|input| {
                        input.read(cx).text().chars().any(|ch| !ch.is_whitespace())
                    });
                let choices = div().flex().flex_col().gap(px(2.0)).children(
                    labels.iter().cloned().enumerate().map(|(option, label)| {
                        let draft = draft.clone();
                        let selected = !custom && state.choices.contains(&option);
                        let disabled = matches!(&field.kind, Kind::FormChoice(choice) if choice.disabled(option));
                        let choose = move |window: &mut Window, cx: &mut App| {
                            draft.update(cx, |draft, cx| {
                                let field = &mut draft.fields[index];
                                if multiple {
                                    if let Some(at) = field.choices.iter().position(|&i| i == option) {
                                        field.choices.remove(at);
                                    } else {
                                        field.choices.push(option);
                                    }
                                } else {
                                    field.choices.clear();
                                    if let Some(input) = &field.input {
                                        input.update(cx, |input, cx| input.set_value("", window, cx));
                                    }
                                    if !selected {
                                        field.choices.push(option);
                                    }
                                }
                                draft.error = None;
                                cx.notify();
                            });
                        };
                        div()
                            .id(("agent-request-choice", (index << 16) | option))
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
                            .when(disabled, |row| row.opacity(0.5))
                            .when(!disabled, |row| {
                                row.cursor_pointer().hover(|style| style.bg(tokens.sidebar_item_hover))
                            })
                            .bg(if selected {
                                tokens.sidebar_item_active
                            } else {
                                gpui::transparent_black()
                            })
                            .child(
                                div()
                                    .size(px(20.0))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(if multiple { 4.0 } else { 10.0 }))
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
                            .when(accessible && !disabled, |row| {
                                let choose = choose.clone();
                                row.role(gpui::Role::RadioButton)
                                    .aria_label(label.clone())
                                    .aria_selected(selected)
                                    .on_a11y_action(gpui::AccessibleAction::Click, move |_, window, cx| {
                                        choose(window, cx);
                                    })
                            })
                            .child(label)
                            .when(!disabled, |row| row.on_click(move |_, window, cx| choose(window, cx)))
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
                if request.approval {
                    "Deny"
                } else if request.is_form() {
                    "Cancel"
                } else {
                    "Skip"
                },
                "Deny",
                Response::Deny,
            )
            .ghost(),
        );
        let submit = |draft: Entity<Draft>| {
            let panel_focus = panel_focus.clone();
            cx.listener(move |this, _: &(), window, cx| {
                this.submit_agent_request(owner_id, id, &draft, &panel_focus, window, cx);
            })
        };
        if request.binary_approval() {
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
            let title = if approval { "Confirm choice" } else { "Send" };
            actions = actions.child(
                div()
                    .id("agent-request-submit-container")
                    .debug_selector(|| "agent-request-submit".into())
                    .child(
                        Button::new("agent-request-submit")
                            .small()
                            .primary()
                            .label(title)
                            .when(accessible, |button| {
                                let invoke = submit(draft.clone());
                                button
                                    .role(gpui::Role::Button)
                                    .aria_label(title)
                                    .on_a11y_action(
                                        gpui::AccessibleAction::Click,
                                        move |_, window, cx| invoke(&(), window, cx),
                                    )
                            })
                            .on_click({
                                let invoke = submit(draft.clone());
                                move |_, window, cx| invoke(&(), window, cx)
                            }),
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
                                    .child(if approval {
                                        "Approval"
                                    } else if request.is_form() {
                                        "Form"
                                    } else {
                                        "Question"
                                    })
                                    .children(switch),
                            )
                            .child(close),
                    )
                    .child(approval_text(
                        div().font_weight(gpui::FontWeight::MEDIUM),
                        "agent-request-title",
                        heading.into_owned().into(),
                        accessible,
                    ))
                    .child(
                        div()
                            .id((
                                if preview.is_some() {
                                    "agent-request-diff-scroll"
                                } else {
                                    "agent-request-scroll"
                                },
                                id,
                            ))
                            .min_w_0()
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
            .filter(|request| !request.binary_approval() && request.id == id && request.alive())
        else {
            return;
        };
        let response = request.submission(|index, field| {
            let state = &draft.read(cx).fields[index];
            let text = state
                .input
                .as_ref()
                .map(|input| input.read(cx).value())
                .unwrap_or_default();
            agent_interaction::field_value(field, &text, &state.choices)
        });
        match response {
            Ok(response) => {
                self.answer_agent_request(pane_id, id, response, panel_focus, window, cx)
            }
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
                && match &response {
                    Response::AllowOnce => request.binary_approval(),
                    Response::AllowSession => request.binary_approval() && request.allow_session,
                    Response::Submit(_) => !request.binary_approval(),
                    Response::Deny => true,
                }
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
                .filter(|pane| !pane.chat.has_inline_worker())
                .and_then(|pane| pane.input_state.clone())
        {
            input.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    pub(super) fn can_edit_follow_ups(&self, pane: &TerminalPane) -> bool {
        !pane.chat.follow_ups.is_empty()
            && pane.chat.active
            && !pane.chat.has_inline_worker()
            && !pane.chat.plan_mode
            && pane.chat.auth.is_none()
            && pane.chat.requests.is_empty()
            && pane.input_state.is_some()
            && !pane.input_submitting
            && !pane.clipboard_image_pending
            && self.delegated_request(pane).is_none()
    }

    fn can_send_follow_up_now(pane: &TerminalPane) -> bool {
        pane.chat.native_follow_up.is_none()
            && pane.chat.deferred_delegation.is_none()
            && (!pane.chat.running || !pane.chat.turn_cancelled && pane.chat.bridge.is_some())
            && !pane
                .chat
                .bridge
                .as_ref()
                .is_some_and(ModelBridge::model_switch_in_progress)
    }

    pub(super) fn restore_last_follow_up(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(index) = self
            .pane_ref(id)
            .and_then(|pane| pane.chat.follow_ups.len().checked_sub(1))
        else {
            return false;
        };
        self.apply_queue_action(id, index, QueueAction::Edit, window, cx)
    }

    fn apply_queue_action(
        &mut self,
        id: usize,
        index: usize,
        action: QueueAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pane) = self
            .pane_ref(id)
            .filter(|pane| self.can_edit_follow_ups(pane))
        else {
            return false;
        };
        if matches!(action, QueueAction::Send) {
            if !Self::can_send_follow_up_now(pane) {
                return false;
            }
            self.send_follow_up_now(id, index, cx);
            return true;
        }
        let pane = self.pane_mut(id).unwrap();
        let queue = &mut pane.chat.follow_ups;
        match action {
            QueueAction::MoveUp if index > 0 => queue.swap(index, index - 1),
            QueueAction::MoveDown if index + 1 < queue.len() => queue.swap(index, index + 1),
            QueueAction::Remove => {
                queue.remove(index);
            }
            QueueAction::Edit => {
                // Only locally held prompts can be withdrawn. Leave the running turn,
                // runtime-owned follow-up and any attachments in the composer alone.
                let text = &mut queue[index];
                let end = text.len();
                let input = pane.input_state.as_ref().unwrap();
                let inserted = input.update(cx, |input, cx| {
                    let draft_len = input.text().len();
                    if draft_len > 0 {
                        text.push_str("\n\n");
                    }
                    gpui::EntityInputHandler::replace_text_in_range(
                        input,
                        Some(0..0),
                        text,
                        window,
                        cx,
                    );
                    if input.text().len() == draft_len {
                        return false;
                    }
                    if draft_len > 0 {
                        let position = input.text().offset_to_position(end);
                        input.set_cursor_position(position, window, cx);
                    }
                    true
                });
                if !inserted {
                    text.truncate(end);
                    return false;
                }
                queue.remove(index);
                self.focus_pane_input(id, window, cx);
            }
            _ => return false,
        }
        self.schedule_workspace_save(cx);
        cx.notify();
        true
    }

    pub(super) fn render_agent_follow_ups(
        &self,
        pane: &TerminalPane,
        tokens: &ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let count = pane.chat.follow_ups.len();
        if count == 0 || pane.chat.has_inline_worker() {
            return None;
        }
        let id = pane.id;
        let editable = self.can_edit_follow_ups(pane);
        let collapsed = pane.chat.follow_ups_collapsed;
        let paused = pane.chat.follow_ups_paused;
        let header = div()
            .h(px(30.0))
            .pl(px(12.0))
            .pr(px(5.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(11.0))
            .text_color(tokens.text_muted)
            .child(div().flex_none().child(if paused {
                format!("{count} queued · paused")
            } else {
                format!("{count} queued")
            }))
            .when(editable, |header| {
                let binding = self.shortcut_map.display(Shortcut::Dequeue);
                header
                    .child(
                        Button::new(("agent-queue-edit-last", id))
                            .ghost()
                            .small()
                            .label("Edit last")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.restore_last_follow_up(id, window, cx);
                            })),
                    )
                    .child(div().min_w_0().truncate().child(binding))
            })
            .child(div().flex_1())
            .child(
                queue_icon_button(
                    ("agent-queue-collapse", id),
                    if collapsed {
                        "icons/chevron-up.svg"
                    } else {
                        "icons/chevron-down.svg"
                    },
                    if collapsed {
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
            );
        let can_send = editable && !collapsed && Self::can_send_follow_up_now(pane);
        let queue = pane.chat.follow_ups.iter().enumerate();
        let rows = queue.map(|(index, prompt)| {
            let prompt: SharedString = prompt.clone().into();
            let button = |name, icon, label, action| {
                let expected = prompt.clone();
                queue_icon_button((name, index), icon, label, *tokens).on_click(cx.listener(
                    move |this, _, window, cx| {
                        // The head can be dispatched between painting and handling this click.
                        if this
                            .pane_ref(id)
                            .and_then(|pane| pane.chat.follow_ups.get(index))
                            .is_some_and(|current| current.as_str() == expected.as_ref())
                        {
                            this.apply_queue_action(id, index, action, window, cx);
                        }
                    },
                ))
            };
            let preview = if prompt.contains(['\n', '\r']) {
                prompt.replace(['\n', '\r'], " ").into()
            } else {
                prompt.clone()
            };
            div()
                .h(px(29.0))
                .pl(px(12.0))
                .pr(px(5.0))
                .flex()
                .items_center()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(tokens.text_primary)
                        .child(preview),
                )
                .when(editable, |row| {
                    row.when(index > 0, |row| {
                        row.child(button(
                            "agent-queue-up",
                            "icons/arrow-up.svg",
                            "Move up",
                            QueueAction::MoveUp,
                        ))
                    })
                    .when(index + 1 < count, |row| {
                        row.child(button(
                            "agent-queue-down",
                            "icons/arrow-down.svg",
                            "Move down",
                            QueueAction::MoveDown,
                        ))
                    })
                    .when(can_send, |row| {
                        row.child(button(
                            "agent-queue-send",
                            "icons/queue-send.svg",
                            "Send now",
                            QueueAction::Send,
                        ))
                    })
                    .child(button(
                        "agent-queue-edit",
                        "icons/pencil.svg",
                        if pane.input_prompt_empty {
                            "Edit in composer"
                        } else {
                            "Edit before the current draft"
                        },
                        QueueAction::Edit,
                    ))
                    .child(button(
                        "agent-queue-remove",
                        "icons/queue-trash.svg",
                        "Delete queued message",
                        QueueAction::Remove,
                    ))
                })
        });
        Some(
            div()
                .mx(px(12.0))
                .id(("agent-follow-up-panel", id))
                .debug_selector(|| "agent-follow-up-panel".into())
                .rounded(px(12.0))
                .border_1()
                .border_color(tokens.border_subtle)
                .bg(tokens.card_bg)
                .child(header)
                .when(!collapsed, |card| {
                    card.child(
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
        let prompts = &pane.chat.recovery_prompts;
        let error = pane
            .chat
            .recovery
            .as_deref()
            .or(pane.chat.startup_error.as_deref());
        if error.is_none() && prompts.is_empty() {
            return None;
        }
        let id = pane.id;
        let missing_folder = self
            .pane_path_sample(pane)
            .is_some_and(|sample| !sample.working_dir_exists);
        let restore_button = |follow_up, id_str: &'static str, label: &'static str| {
            div()
                .id((id_str, id))
                .debug_selector(|| id_str.to_owned())
                .child(
                    Button::new(id_str)
                        .small()
                        .outline()
                        .label(label)
                        .disabled(!Self::can_restore_interrupted_prompt(pane, follow_up))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.restore_interrupted_prompt(id, follow_up, window, cx);
                        })),
                )
        };
        let actions = div()
            .flex()
            .flex_wrap()
            .gap(px(5.0))
            .when(prompts.turn.is_some(), |actions| {
                actions.child(restore_button(
                    false,
                    "agent-recover-prompt",
                    "Restore prompt as draft",
                ))
            })
            .when(prompts.follow_up.is_some(), |actions| {
                actions.child(restore_button(
                    true,
                    "agent-recover-follow-up",
                    "Restore follow-up as draft",
                ))
            })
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
                        let save_history = this.settings.restore.agent_history;
                        if let Some(pane) = this.pane_mut(id)
                            && !pane.chat.running
                            && pane.chat.native_follow_up.is_none()
                        {
                            let had_prompts = !pane.chat.recovery_prompts.is_empty();
                            pane.chat.recovery_prompts = Default::default();
                            pane.chat.recovery = None;
                            pane.chat.startup_error = None;
                            if had_prompts {
                                pane.chat.checkpoint_turn_recovery(save_history);
                            }
                            cx.notify();
                        }
                    })),
            );
        Some(
            div().pb(px(8.0)).child(
                panel(tokens)
                    .when_some(error, |card, error| {
                        card.child(clip_tool_text(error, 240).0)
                    })
                    .when(!prompts.is_empty(), |card| {
                        card.child(
                            "The request may have run. Review any changes before sending it again.",
                        )
                    })
                    .child(actions),
            ),
        )
    }
}

impl AppState {
    fn send_follow_up_now(&mut self, pane_id: usize, index: usize, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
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

    pub(super) fn choose_agent_folder(&mut self, pane_id: usize, cx: &mut Context<Self>) {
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

    pub(super) fn can_restore_interrupted_prompt(pane: &TerminalPane, follow_up: bool) -> bool {
        let prompts = &pane.chat.recovery_prompts;
        !pane.chat.running
            && pane.chat.active
            && pane.chat.native_follow_up.is_none()
            && pane.chat.requests.is_empty()
            && !pane.chat.has_inline_worker()
            && !pane.input_submitting
            && pane.chat.auth.is_none()
            && pane.input_state.is_some()
            && if follow_up {
                prompts.follow_up.is_some()
            } else {
                prompts.turn.is_some()
            }
    }

    pub(super) fn restore_interrupted_prompt(
        &mut self,
        pane_id: usize,
        follow_up: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pane) = self
            .pane_mut(pane_id)
            .filter(|pane| Self::can_restore_interrupted_prompt(pane, follow_up))
        else {
            return false;
        };
        let prompts = &mut pane.chat.recovery_prompts;
        let source = if follow_up {
            &mut prompts.follow_up
        } else {
            &mut prompts.turn
        };
        let mut text = source.take().unwrap();
        let end = text.len();
        let input = pane.input_state.as_ref().unwrap();
        let inserted = input.update(cx, |input, cx| {
            let draft_len = input.text().len();
            if draft_len != 0 {
                text.push_str("\n\n");
            }
            gpui::EntityInputHandler::replace_text_in_range(input, Some(0..0), &text, window, cx);
            if input.text().len() == draft_len {
                return false;
            }
            let position = input.text().offset_to_position(end);
            input.set_cursor_position(position, window, cx);
            true
        });
        if !inserted {
            text.truncate(end);
            *source = Some(text);
            return false;
        }
        // Keep the on-disk copy until the next checkpoint: the workspace draft saves asynchronously.
        if pane.chat.recovery_prompts.is_empty() {
            pane.chat.recovery = None;
            pane.chat.startup_error = None;
        }
        self.focus_pane_input(pane_id, window, cx);
        self.schedule_workspace_save(cx);
        cx.notify();
        true
    }
}
