use super::*;
use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};

type ConversationAction = fn(&mut AppState, &mut Window, &mut Context<AppState>, usize, usize);

pub(super) struct TitleRequest {
    pub(super) session_id: usize,
    pane_id: usize,
    conversation: String,
    window: gpui::AnyWindowHandle,
    request: crate::agent_tasks::SessionTitleRequest,
}

impl AppState {
    pub(crate) fn conversation_header_directory(&self) -> Option<&Path> {
        let pane = self.focused_conversation_pane()?;
        pane.chat
            .workspace_override
            .as_deref()
            .or(pane.cwd.as_deref())
            .or_else(|| self.active_project().map(|project| project.path.as_path()))
    }

    pub(crate) fn focused_conversation_pane(&self) -> Option<&TerminalPane> {
        let session = self.active_session()?;
        if session.kind != SessionKind::Agent {
            return None;
        }
        let pane = self.one_mode_pane(session)?;
        (pane.chat.active && pane.diff_preview.is_none() && pane.markdown_preview.is_none())
            .then_some(pane)
    }

    fn named_conversation_header_title<'a>(&'a self, session: &'a Session) -> Option<&'a str> {
        let title = if self.sidebar_thread_state(&session.uid).title.is_some()
            || self.bots.contains_key(&session.uid)
            || session.kind != SessionKind::Agent
        {
            self.sidebar_thread_title(session).as_str()
        } else {
            self.one_mode_pane(session)?.chat.conversation_title()?
        };
        (!title.is_empty()).then_some(title)
    }

    pub(super) fn conversation_header_title(&self, session: &Session) -> SharedString {
        self.named_conversation_header_title(session)
            .unwrap_or("New code session")
            .into()
    }

    pub(crate) fn render_conversation_header(
        &self,
        pane_id: usize,
        wide: bool,
        info_visible: bool,
        tokens: ThemeTokens,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        div()
            .id("agent-conversation-header")
            .debug_selector(|| "agent-conversation-header".into())
            .w_full()
            .h(px(40.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.0))
            .pl(px(16.0))
            .pr(px(16.0))
            .border_b_1()
            .border_color(tokens.chat().border)
            .text_size(px(12.5))
            .text_color(tokens.text_muted)
            .child(self.render_conversation_breadcrumb(pane_id, tokens, cx))
            .child(div().flex_1().min_w_0())
            .when(
                self.pane_ref(pane_id)
                    .is_some_and(|pane| pane.chat.context_usage.has_usage()),
                |header| header.child(self.context_button(pane_id, tokens, cx)),
            )
            .child(self.conversation_info_button(pane_id, wide, info_visible, tokens, cx))
    }

    fn conversation_info_button(
        &self,
        pane_id: usize,
        wide: bool,
        info_visible: bool,
        tokens: ThemeTokens,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let toggle = move |this: &mut Self, cx: &mut Context<Self>| {
            this.editor_picker_open = None;
            if let Some(pane) = this.pane_mut(pane_id) {
                if wide {
                    pane.chat.info_open = Some(!info_visible);
                } else {
                    pane.chat.info_open_compact = !info_visible;
                }
                cx.notify();
            }
        };
        div()
            .id(("focused-agent-info-toggle", pane_id))
            .debug_selector(|| "focused-agent-info-toggle".into())
            .occlude()
            .size(px(32.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .tab_index(0)
            .role(gpui::Role::Button)
            .aria_label("Conversation information")
            .cursor_pointer()
            .hover(|style| style.bg(tokens.pane_header_btn_hover))
            .focus_visible(|style| style.bg(tokens.pane_header_btn_hover))
            .child(
                svg()
                    .path("icons/info.svg")
                    .size(px(16.0))
                    .text_color(tokens.text_secondary),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    toggle(this, cx);
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    toggle(this, cx);
                }
            }))
    }

    fn render_conversation_breadcrumb(
        &self,
        pane_id: usize,
        tokens: ThemeTokens,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let usage = self
            .pane_ref(pane_id)
            .and_then(|pane| pane.chat.usage_indicator(pane_id, &tokens))
            .map(|label| label.truncate().text_left());
        let row = div()
            .id("conversation-breadcrumb")
            .track_focus(&self.conversation_header_menu_focus)
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(8.0));
        if let Some(session) = self.active_session()
            && let Some(bot) = self.bots.get(&session.uid)
        {
            return row
                .child(bot_avatar::avatar(bot.avatar, px(24.0)))
                .child(
                    if let Some(input) = self.conversation_rename_input(session.id) {
                        Self::render_conversation_rename_input(input, tokens)
                    } else {
                        div()
                            .truncate()
                            .text_color(tokens.text_primary)
                            .child(self.sidebar_thread_title(session).clone())
                    },
                )
                .child(self.conversation_actions(pane_id, Some(session.id), tokens, cx))
                .children(usage);
        }
        let Some(project) = self.active_project() else {
            return row.child("Shob").children(usage);
        };
        let state = cx.weak_entity();
        let branch = self
            .conversation_header_branch
            .as_ref()
            .and_then(|(dir, branch)| {
                (self.conversation_header_directory() == Some(dir.as_path()))
                    .then_some(branch.clone())
            });
        row.child(project_favicon(project, tokens, px(16.0)))
            .child(
                div()
                    .min_w_0()
                    .max_w(px(140.0))
                    .truncate()
                    .child(project.name.clone()),
            )
            .when_some(self.active_session(), |row, session| {
                if let Some(input) = self.conversation_rename_input(session.id) {
                    return row
                        .child("/")
                        .child(Self::render_conversation_rename_input(input, tokens));
                }
                row.when_some(
                    self.named_conversation_header_title(session)
                        .map(SharedString::from),
                    |row, title| {
                        row.child("/").child(
                            div()
                                .id("conversation-session-switcher")
                                .debug_selector(|| "conversation-session-switcher".into())
                                .occlude()
                                .min_w_0()
                                .child(
                                    Button::new("conversation-switch-session")
                                        .tooltip("Switch conversation")
                                        .ghost()
                                        .compact()
                                        .h(px(24.0))
                                        .px(px(3.0))
                                        .cursor_pointer()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .min_w_0()
                                                .text_size(px(12.5))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(tokens.text_primary)
                                                .child(
                                                    div().max_w(px(172.0)).truncate().child(title),
                                                ),
                                        )
                                        .dropdown_menu(move |menu, _, cx| {
                                            let menu = menu.max_w(px(320.0)).scrollable(true);
                                            let Some(app) = state.upgrade() else {
                                                return menu;
                                            };
                                            let app = app.read(cx);
                                            let Some(project) = app.active_project() else {
                                                return menu;
                                            };
                                            project.sessions.iter().rev().fold(
                                                menu,
                                                |menu, session| {
                                                    let state = state.clone();
                                                    let id = session.id;
                                                    let title =
                                                        app.conversation_header_title(session);
                                                    menu.item(
                                                        PopupMenuItem::element(move |_, _| {
                                                            div()
                                                                .id(("conversation-session", id))
                                                                .debug_selector(move || {
                                                                    format!(
                                                                        "conversation-session-{id}"
                                                                    )
                                                                })
                                                                .min_w_0()
                                                                .truncate()
                                                                .child(title.clone())
                                                        })
                                                        .checked(
                                                            app.active_session()
                                                                .is_some_and(|s| s.id == id),
                                                        )
                                                        .on_click(move |_, window, cx| {
                                                            let _ = state.update(cx, |app, cx| {
                                                                if let Some(&(project, session)) =
                                                                    app.session_index.get(&id)
                                                                {
                                                                    app.select_session(
                                                                        project, session, window,
                                                                        cx,
                                                                    );
                                                                }
                                                            });
                                                        }),
                                                    )
                                                },
                                            )
                                        }),
                                ),
                        )
                    },
                )
                .child(self.conversation_actions(
                    pane_id,
                    Some(session.id),
                    tokens,
                    cx,
                ))
            })
            .children(usage)
            .when_some(branch, |row, branch| {
                row.child("·").child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .min_w_0()
                        .child(
                            svg()
                                .path("icons/git-branch.svg")
                                .size(px(13.0))
                                .flex_none()
                                .text_color(tokens.text_muted),
                        )
                        .child(div().max_w(px(140.0)).truncate().child(branch)),
                )
            })
    }

    fn conversation_rename_input(&self, session_id: usize) -> Option<&Entity<InputState>> {
        self.sidebar_thread_rename
            .as_ref()
            .filter(|rename| rename.in_header && rename.session_id == session_id)
            .map(|rename| &rename.input)
    }

    fn render_conversation_rename_input(input: &Entity<InputState>, tokens: ThemeTokens) -> Div {
        div().w(px(172.0)).min_w_0().child(
            sidebar_input(input, tokens)
                .appearance(false)
                .cleanable(false),
        )
    }

    pub(super) fn conversation_actions(
        &self,
        pane_id: usize,
        session_id: Option<usize>,
        tokens: ThemeTokens,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let state = cx.weak_entity();
        div()
            .id("conversation-actions")
            .debug_selector(|| "conversation-actions".into())
            .flex_none()
            .child(
                Button::new("conversation-more")
                    .ghost()
                    .compact()
                    .size(px(24.0))
                    .tooltip("Conversation actions")
                    .cursor_pointer()
                    .child(
                        svg()
                            .path("icons/ellipsis.svg")
                            .size(px(15.0))
                            .text_color(tokens.text_muted),
                    )
                    .dropdown_menu(move |menu, window, cx| {
                        let Some(app) = state.upgrade() else {
                            return menu;
                        };
                        let app = app.read(cx);
                        let collaboration = app.thread_collaboration_menu(pane_id);
                        let can_regenerate = session_id.is_some_and(|session_id| {
                            app.conversation_title_request.is_none()
                                && app.title_regeneration_input(session_id, pane_id).is_some()
                        });
                        let regenerating = app
                            .conversation_title_request
                            .as_ref()
                            .is_some_and(|request| request.pane_id == pane_id);
                        let menu = menu.min_w(px(144.0));
                        let menu = if let Some(collaboration) = collaboration {
                            collaboration.submenu(menu, state.clone(), window, cx)
                        } else {
                            menu
                        };
                        let Some(session_id) = session_id else {
                            let owner = state.clone();
                            return menu.item(PopupMenuItem::new("Agent tools").on_click(
                                move |_, window, cx| {
                                    let owner = owner.clone();
                                    window.defer(cx, move |window, cx| {
                                        agent_tools::open_split(owner, pane_id, window, cx);
                                    });
                                },
                            ));
                        };
                        let item =
                            |id: &'static str, label: &'static str, action: ConversationAction| {
                                let state = state.clone();
                                PopupMenuItem::element(move |_, _| {
                                    div().id(id).debug_selector(move || id.into()).child(label)
                                })
                                .on_click(move |_, window, cx| {
                                    let state = state.clone();
                                    window.defer(cx, move |window, cx| {
                                        let _ = state.update(cx, |app, cx| {
                                            action(app, window, cx, session_id, pane_id)
                                        });
                                    });
                                })
                            };
                        menu.separator()
                            .item(item(
                                "conversation-action-rename",
                                "Rename",
                                |app, window, cx, session, _| {
                                    app.start_thread_rename(session, true, window, cx);
                                },
                            ))
                            .item(
                                item(
                                    "conversation-action-regenerate",
                                    if regenerating {
                                        "Regenerating title…"
                                    } else {
                                        "Regenerate title"
                                    },
                                    |app, window, cx, session, pane| {
                                        app.regenerate_conversation_title(
                                            session, pane, window, cx,
                                        );
                                    },
                                )
                                .disabled(!can_regenerate),
                            )
                            .item(item(
                                "conversation-action-export",
                                "Export…",
                                |app, window, cx, _, pane| {
                                    app.export_context(pane, window, cx);
                                },
                            ))
                            .separator()
                            .item(item(
                                "conversation-action-delete",
                                "Delete…",
                                |app, window, cx, session, _| {
                                    app.confirm_thread_deletion(vec![session], window, cx);
                                },
                            ))
                    }),
            )
    }

    fn title_regeneration_input(
        &self,
        session_id: usize,
        pane_id: usize,
    ) -> Option<(&agent_auth::AgentModel, &str)> {
        let &(project, session) = self.session_index.get(&session_id)?;
        if self
            .bots
            .contains_key(&self.projects[project].sessions[session].uid)
        {
            return None;
        }
        let pane = self.pane_ref(pane_id)?;
        if pane.chat.running {
            return None;
        }
        let model = pane
            .chat
            .selected_model
            .as_ref()
            .filter(|model| !model.is_acp())?;
        let prompt = pane
            .chat
            .messages
            .iter()
            .take(64)
            .find(|message| message.role == ChatRole::User && !message.text.is_empty())?
            .text
            .as_str();
        Some((model, prompt))
    }

    pub(super) fn sidebar_title_regeneration_pane(&self, session_id: usize) -> Option<usize> {
        let &(project, session) = self.session_index.get(&session_id)?;
        self.projects[project].sessions[session]
            .panes
            .iter()
            .find(|pane| {
                pane.preview_owner.is_none()
                    && self.title_regeneration_input(session_id, pane.id).is_some()
            })
            .map(|pane| pane.id)
    }

    pub(super) fn regenerate_conversation_title(
        &mut self,
        session_id: usize,
        pane_id: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.conversation_title_request.is_some() {
            return;
        }
        let Some((model, prompt)) = self.title_regeneration_input(session_id, pane_id) else {
            return;
        };
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        let result = crate::agent_tasks::SessionTitleRequest::spawn(
            self.agent_working_directory_ref(pane),
            &agent_model_selector(model),
            prompt,
            crate::agent_tasks::TitleMode::Regenerate,
            agent_bridge::signal_wake,
        );
        let handle = window.window_handle();
        match result {
            Ok(request) => {
                self.conversation_title_request = Some(TitleRequest {
                    session_id,
                    pane_id,
                    conversation: pane.chat.conversation_key.clone(),
                    window: handle,
                    request,
                });
                self.pane_mut(pane_id).unwrap().chat.automatic_title = None;
                cx.notify();
            }
            Err(error) => Self::notify_title_error(handle, error, cx),
        }
    }

    pub(super) fn poll_conversation_title_request(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(mut pending) = self.conversation_title_request.take() else {
            return false;
        };
        if !self
            .pane_ref(pending.pane_id)
            .is_some_and(|pane| pane.chat.conversation_key == pending.conversation)
        {
            return true;
        }
        match pending.request.poll() {
            std::task::Poll::Pending => {
                self.conversation_title_request = Some(pending);
                false
            }
            std::task::Poll::Ready(result) => {
                if let Some(title) = result {
                    if let Some(pane) = self.pane_mut(pending.pane_id) {
                        pane.chat.set_agent_title(title.clone());
                    }
                    if let Some(&(project, session)) = self.session_index.get(&pending.session_id) {
                        let session = &mut self.projects[project].sessions[session];
                        session.title = title.into();
                        session.display_title = truncate_title(&session.title);
                        if let Some(thread) = self.sidebar_threads.get_mut(&session.uid) {
                            thread.title = None;
                        }
                    }
                    self.schedule_workspace_save(cx);
                } else {
                    Self::notify_title_error(
                        pending.window,
                        "Could not regenerate the title. The original title was kept.".into(),
                        cx,
                    );
                }
                true
            }
        }
    }

    fn notify_title_error(handle: gpui::AnyWindowHandle, error: String, cx: &mut Context<Self>) {
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                window.push_notification(
                    Notification::new()
                        .message(error)
                        .with_type(NotificationType::Error),
                    cx,
                );
            });
        });
    }
}
