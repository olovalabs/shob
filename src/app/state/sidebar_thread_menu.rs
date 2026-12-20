use gpui::Focusable as _;
use gpui_component::{
    Icon as MenuIcon,
    menu::{PopupMenu as SidebarPopup, PopupMenuItem as SidebarMenuItem},
};

struct SidebarThreadMenuState {
    session_id: usize,
    kind: SidebarThreadMenuKind,
    position: Point<Pixels>,
    anchor: Anchor,
    menu: Entity<SidebarPopup>,
    previous_focus: Option<gpui::FocusHandle>,
    _dismiss: gpui::Subscription,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarThreadMenuKind {
    Actions,
    Snooze,
}

fn sidebar_menu_action(
    state: &gpui::WeakEntity<AppState>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    icon: Option<&'static str>,
    detail: Option<String>,
    action: impl Fn(&mut AppState, &mut Window, &mut Context<AppState>) + 'static,
) -> SidebarMenuItem {
    let state = state.clone();
    let action = Rc::new(action);
    let id = id.into();
    let label = label.into();
    SidebarMenuItem::element(move |_, cx| {
        let debug_id = id.clone();
        div()
            .id(id.clone())
            .debug_selector(move || debug_id.to_string())
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .when(id.as_str() == "session-close", |row| {
                row.text_color(crate::theme::active_tokens(cx).block_failure)
            })
            .child(div().truncate().child(label.clone()))
            .when_some(detail.as_ref(), |row, detail| {
                row.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(detail.clone()),
                )
            })
    })
    .when_some(icon, |item, path| item.icon(MenuIcon::default().path(path)))
    .on_click(move |_, window, cx| {
        let state = state.clone();
        let action = action.clone();
        window.defer(cx, move |window, cx| {
            let _ = state.update(cx, |this, cx| action(this, window, cx));
        });
    })
}

struct ThreadCollaborationMenu {
    source: usize,
    native: bool,
    related: Rc<Vec<(usize, SharedString, bool)>>,
    targets: Rc<Vec<(usize, SharedString)>>,
}

impl ThreadCollaborationMenu {
    fn submenu(
        self,
        menu: SidebarPopup,
        state: gpui::WeakEntity<AppState>,
        window: &mut Window,
        cx: &mut Context<SidebarPopup>,
    ) -> SidebarPopup {
        menu.submenu_with_icon(
            Some(MenuIcon::default().path("icons/git-branch.svg")),
            "Collaborate",
            window,
            cx,
            move |menu, window, cx| self.build(menu, &state, window, cx),
        )
    }

    fn build(
        &self,
        mut menu: SidebarPopup,
        state: &gpui::WeakEntity<AppState>,
        window: &mut Window,
        cx: &mut Context<SidebarPopup>,
    ) -> SidebarPopup {
        let source = self.source;
        menu = menu
            .min_w(px(204.))
            .max_w(px(290.))
            .item(sidebar_menu_action(
                state,
                "thread-copy-reference",
                "Copy @thread reference",
                Some("icons/copy.svg"),
                None,
                move |this, _, cx| {
                    if let Some(pane) = this.pane_ref(source) {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(format!(
                            "@thread:{}",
                            pane.uid
                        )));
                    }
                },
            ));
        if self.native {
            for (id, label, icon, relation) in [
                (
                    "thread-fork-chat",
                    "Fork chat",
                    "icons/git-branch.svg",
                    ThreadRelation::Fork,
                ),
                (
                    "thread-start-side-chat",
                    "Start side chat",
                    "icons/plus.svg",
                    ThreadRelation::SideChat,
                ),
            ] {
                menu = menu.item(sidebar_menu_action(
                    state,
                    id,
                    label,
                    Some(icon),
                    None,
                    move |this, window, cx| match this.create_related_thread(source, relation, cx) {
                        Ok(pane_id) => this.open_thread_pane(pane_id, window, cx),
                        Err(error) => Self::notify_error(label, error, window, cx),
                    },
                ));
            }
        }
        if !self.related.is_empty() {
            let state = state.clone();
            let related = self.related.clone();
            let label = if related.iter().any(|(_, _, blocked)| *blocked) {
                "Related threads · Blocked"
            } else {
                "Related threads"
            };
            menu = menu.submenu_with_icon(
                Some(MenuIcon::default().path("icons/git-branch.svg")),
                label,
                window,
                cx,
                move |menu, _, _| {
                    related.iter().fold(
                        menu.min_w(px(222.)).max_w(px(314.)).scrollable(true),
                        |menu, (pane_id, label, blocked)| {
                            let pane_id = *pane_id;
                            menu.item(sidebar_menu_action(
                                &state,
                                format!("thread-open-relation-{pane_id}"),
                                label.clone(),
                                None,
                                blocked.then(|| "Blocked".to_owned()),
                                move |this, window, cx| this.open_thread_pane(pane_id, window, cx),
                            ))
                        },
                    )
                },
            );
        }
        if !self.targets.is_empty() {
            let state = state.clone();
            let targets = self.targets.clone();
            menu = menu.submenu_with_icon(
                Some(MenuIcon::default().path("icons/arrow-up.svg")),
                "Share latest result to…",
                window,
                cx,
                move |menu, _, _| {
                    targets.iter().fold(
                        menu.min_w(px(222.)).max_w(px(314.)).scrollable(true),
                        |menu, (pane_id, label)| {
                            let pane_id = *pane_id;
                            menu.item(sidebar_menu_action(
                                &state,
                                format!("thread-handoff-target-{pane_id}"),
                                label.clone(),
                                None,
                                None,
                                move |this, window, cx| {
                                    if let Err(error) =
                                        this.handoff_to_thread(source, pane_id, window, cx)
                                    {
                                        Self::notify_error(
                                            "Could not share latest result",
                                            error,
                                            window,
                                            cx,
                                        );
                                    }
                                },
                            ))
                        },
                    )
                },
            );
        }
        if self.native {
            menu = menu.separator().item(sidebar_menu_action(
                state,
                "thread-new-linked",
                "New linked thread",
                Some("icons/plus.svg"),
                None,
                move |this, window, cx| {
                    match this.create_related_thread(source, ThreadRelation::Started, cx) {
                        Ok(id) => this.open_thread_pane(id, window, cx),
                        Err(error) => Self::notify_error("Could not create a linked thread", error, window, cx),
                    }
                },
            ));
        }
        menu
    }

    fn notify_error(title: &str, error: String, window: &mut Window, cx: &mut Context<AppState>) {
        window.push_notification(
            Notification::new()
                .title(title.to_owned())
                .message(error)
                .with_type(NotificationType::Error),
            cx,
        );
    }
}

fn collaboration_chat_pane(pane: &TerminalPane) -> bool {
    AppState::thread_pane_is_chat(pane) && !pane.chat.has_inline_worker()
}

fn sidebar_snooze_menu(
    menu: SidebarPopup,
    state: &gpui::WeakEntity<AppState>,
    session_id: usize,
) -> SidebarPopup {
    let mut menu = menu.min_w(px(205.)).max_w(px(240.));
    for preset in sidebar_snooze_presets(Local::now()) {
        let (id, detail) = if preset.detail.is_empty() {
            ("sidebar-snooze-indefinitely", None)
        } else {
            ("sidebar-snooze-preset", Some(preset.detail))
        };
        let deadline = preset.deadline;
        menu = menu.item(sidebar_menu_action(
            state,
            id,
            preset.label,
            None,
            detail,
            move |this, window, cx| {
                this.sidebar_apply_snooze(session_id, deadline, window, cx);
            },
        ));
    }
    menu.separator().item(sidebar_menu_action(
        state,
        "sidebar-custom-snooze",
        "Custom…",
        None,
        None,
        move |this, window, cx| {
            this.open_sidebar_custom_snooze(session_id, window, cx);
        },
    ))
}

impl AppState {
    fn thread_collaboration_menu(&self, source: usize) -> Option<ThreadCollaborationMenu> {
        let pane = self.pane_ref(source)?;
        let native = collaboration_chat_pane(pane) && self.thread_is_open(source);
        let mut related: Vec<_> = self
            .thread_lineage(source)
            .into_iter()
            .filter_map(|(pane_id, label)| {
                let pane = self.pane_ref(pane_id)?;
                let blocked = pane.status == SessionStatus::Blocked
                    || Self::native_chat_is_blocked(pane)
                    || pane
                        .chat
                        .requests
                        .iter()
                        .any(agent_interaction::Request::alive);
                Some((pane_id, label, blocked))
            })
            .collect();
        related.sort_by_key(|(_, _, blocked)| !blocked);
        let mut targets = Vec::new();
        if native && Self::thread_latest_answer(pane).is_some() {
            for pane in self
                .thread_targets(source)
                .filter(|pane| pane.id != source && !pane.chat.has_inline_worker())
            {
                let (project, session, _) = self.pane_index[&pane.id];
                let session = &self.projects[project].sessions[session];
                let title = self.sidebar_thread_title(session);
                let label = if session
                    .panes
                    .iter()
                    .filter(|pane| collaboration_chat_pane(pane))
                    .nth(1)
                    .is_some()
                {
                    let pane_title = pane
                        .chat
                        .conversation_title()
                        .unwrap_or(pane.display_title.as_str());
                    format!("{title} · {pane_title}").into()
                } else {
                    title.clone()
                };
                targets.push((pane.id, label));
            }
        }
        Some(ThreadCollaborationMenu {
            source,
            native,
            related: Rc::new(related),
            targets: Rc::new(targets),
        })
    }

    fn open_sidebar_thread_menu(
        &mut self,
        row: SidebarThreadRef,
        position: Point<Pixels>,
        anchor: Anchor,
        kind: SidebarThreadMenuKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session_id = self.sidebar_thread_id(row);
        self.close_sidebar_thread_menu(cx);
        let previous_focus = window.focused(cx);
        let state = cx.weak_entity();
        let menu = SidebarPopup::build(window, cx, |menu, window, cx| {
            let menu = menu.when_some(previous_focus.clone(), |menu, focus| {
                menu.action_context(focus)
            });
            match kind {
                SidebarThreadMenuKind::Actions => {
                    self.build_sidebar_thread_menu(menu, row, &state, window, cx)
                }
                SidebarThreadMenuKind::Snooze => sidebar_snooze_menu(menu, &state, session_id),
            }
        });
        let dismiss = window.subscribe(&menu, cx, move |menu, _: &gpui::DismissEvent, _, cx| {
            let _ = state.update(cx, |this, cx| {
                if this
                    .sidebar_thread_menu
                    .as_ref()
                    .is_some_and(|current| current.menu == menu)
                {
                    this.sidebar_thread_menu = None;
                    cx.notify();
                }
            });
        });
        window.focus(&menu.focus_handle(cx), cx);
        self.sidebar_thread_menu = Some(SidebarThreadMenuState {
            session_id,
            kind,
            position,
            anchor,
            menu,
            previous_focus,
            _dismiss: dismiss,
        });
        cx.notify();
    }

    fn render_sidebar_thread_menu_overlay(
        &self,
        _: ThemeTokens,
        _: &mut Context<Self>,
    ) -> AnyElement {
        self.sidebar_thread_menu
            .as_ref()
            .map_or_else(|| div().into_any_element(), Self::render_thread_popup)
    }

    fn render_thread_popup(menu: &SidebarThreadMenuState) -> AnyElement {
        gpui::anchored()
            .position(menu.position)
            .anchor(menu.anchor)
            .snap_to_window_with_margin(px(8.))
            .child(
                div()
                    .id("sidebar-thread-menu-popover")
                    .debug_selector(|| "sidebar-thread-menu-popover".into())
                    .occlude()
                    .child(menu.menu.clone()),
            )
            .into_any_element()
    }

    fn build_sidebar_thread_menu(
        &self,
        menu: SidebarPopup,
        row: SidebarThreadRef,
        state: &gpui::WeakEntity<Self>,
        window: &mut Window,
        cx: &mut Context<SidebarPopup>,
    ) -> SidebarPopup {
        let SidebarThreadRef {
            project_idx,
            session_idx,
            section,
            pinned,
            ..
        } = row;
        let project = &self.projects[project_idx];
        let session = &project.sessions[session_idx];
        let session_id = session.id;
        let bot = self.bots.get(&session.uid);
        let bulk = self
            .sidebar_action_selection(session_id, &self.sidebar_selection.members)
            .len()
            > 1;
        let action = |id, label, icon, handler: fn(&mut Self, usize, usize, &mut Context<Self>)| {
            sidebar_menu_action(state, id, label, Some(icon), None, move |this, _, cx| {
                this.sidebar_bulk_action(session_id, cx, handler);
            })
        };
        let settled = section == SidebarSection::Settled;
        let mut menu = menu
            .min_w(px(204.))
            .max_w(px(252.))
            .item(sidebar_menu_action(
                state,
                "sidebar-thread-pin",
                match (bulk, pinned) {
                    (true, true) => "Unpin selected threads",
                    (true, false) => "Pin selected threads",
                    (false, true) => "Unpin thread",
                    (false, false) => "Pin thread",
                },
                Some("ui_icons/pin.svg"),
                None,
                move |this, _, cx| {
                    this.sidebar_bulk_action(session_id, cx, |this, p, s, cx| {
                        if this
                            .sidebar_thread_state(&this.projects[p].sessions[s].uid)
                            .pinned
                            == pinned
                        {
                            this.toggle_sidebar_thread_pin(p, s, cx);
                        }
                    });
                },
            ))
            .item(action(
                "sidebar-thread-settle",
                match (bulk, settled) {
                    (true, true) => "Un-settle selected threads",
                    (true, false) => "Settle selected threads",
                    (false, true) => "Un-settle thread",
                    (false, false) => "Settle thread",
                },
                "icons/status-check.svg",
                if settled {
                    Self::unsettle_sidebar_thread
                } else {
                    Self::settle_sidebar_thread
                },
            ));
        if section == SidebarSection::Snoozed {
            menu = menu.item(action(
                "sidebar-thread-wake",
                if bulk {
                    "Wake selected threads"
                } else {
                    "Wake thread"
                },
                "icons/clock.svg",
                Self::wake_sidebar_thread,
            ));
        } else if self.can_snooze_sidebar_thread(project_idx, session_idx) {
            let state = state.clone();
            menu = menu.submenu_with_icon(
                Some(MenuIcon::default().path("icons/clock.svg")),
                "Snooze",
                window,
                cx,
                move |menu, _, _| sidebar_snooze_menu(menu, &state, session_id),
            );
        } else {
            menu = menu.item(
                SidebarMenuItem::new("Snooze")
                    .icon(MenuIcon::default().path("icons/clock.svg"))
                    .disabled(true),
            );
        }
        if !bulk {
            if pinned {
                for (id, label, icon, delta) in [
                    (
                        "sidebar-thread-move-up",
                        "Move up",
                        "icons/arrow-up.svg",
                        -1,
                    ),
                    (
                        "sidebar-thread-move-down",
                        "Move down",
                        "icons/arrow-down.svg",
                        1,
                    ),
                ] {
                    menu = menu.item(sidebar_menu_action(
                        state,
                        id,
                        label,
                        Some(icon),
                        None,
                        move |this, _, cx| {
                            if let Some(&(p, s)) = this.session_index.get(&session_id) {
                                this.move_sidebar_thread(p, s, delta, cx);
                            }
                        },
                    ));
                }
            }
            menu = menu.separator().item(sidebar_menu_action(
                state,
                "sidebar-thread-rename",
                "Rename thread",
                Some("icons/pencil.svg"),
                None,
                move |this, window, cx| this.start_sidebar_thread_rename(session_id, window, cx),
            ));
            if let Some(bot) = bot {
                let id = bot.id.clone();
                menu = menu.item(sidebar_menu_action(
                    state,
                    "custom-bot-edit",
                    "Edit bot",
                    Some("icons/bot.svg"),
                    None,
                    move |this, window, cx| this.open_bot_form(Some(&id), window, cx),
                ));
            } else {
                if let Some(pane_id) = self.sidebar_title_regeneration_pane(session_id) {
                    menu = menu.item(sidebar_menu_action(
                        state,
                        "sidebar-regenerate-title",
                        "Regenerate title",
                        Some("ui_icons/refresh.svg"),
                        None,
                        move |this, window, cx| {
                            this.regenerate_conversation_title(session_id, pane_id, window, cx)
                        },
                    ));
                }
                let chats = || {
                    session.panes.iter().filter(|pane| {
                        pane.preview_owner.is_none()
                            && (pane.one_mode || pane.legacy_chat || pane.chat.active)
                    })
                };
                if let Some(pane) = chats()
                    .find(|pane| {
                        pane.chat
                            .pull_request
                            .as_ref()
                            .is_some_and(git_hosting::ChatPullRequest::is_assigned)
                    })
                    .or_else(|| chats().next())
                {
                    let pane_id = pane.id;
                    let (label, assigned) = match pane.chat.pull_request.as_ref() {
                        Some(git_hosting::ChatPullRequest::Linked(_)) => {
                            ("Unlink pull request", true)
                        }
                        Some(git_hosting::ChatPullRequest::Creating { .. }) => {
                            ("Cancel pull request tracking", true)
                        }
                        _ => ("Link pull request…", false),
                    };
                    menu = menu.item(sidebar_menu_action(
                        state,
                        "sidebar-thread-pr",
                        label,
                        Some("icons/git-branch.svg"),
                        None,
                        move |this, window, cx| {
                            if assigned {
                                this.clear_chat_pull_request(pane_id, cx);
                            } else {
                                this.open_link_pull_request_dialog(pane_id, window, cx);
                            }
                        },
                    ));
                }
            }
            if !project.projectless && self.settings.sidebar.layout != settings::SidebarLayout::ProjectRail {
                let scoped = self.sidebar_scope_indices() == [project_idx];
                let label = if scoped {
                    "Show all projects".into()
                } else {
                    format!("Filter by {}", project.name)
                };
                menu = menu.item(sidebar_menu_action(
                    state,
                    "sidebar-filter-thread-project",
                    label,
                    Some("icons/folder.svg"),
                    None,
                    move |this, window, cx| {
                        if let Some(&(p, _)) = this.session_index.get(&session_id) {
                            this.set_sidebar_project_scope((!scoped).then_some(p), window, cx);
                        }
                    },
                ));
            }
            let primary = self.one_mode_pane(session);
            if let Some(collaboration) = primary
                .filter(|pane| collaboration_chat_pane(pane))
                .or_else(|| session.panes.iter().find(|pane| collaboration_chat_pane(pane)))
                .or(primary)
                .and_then(|pane| self.thread_collaboration_menu(pane.id))
            {
                menu = collaboration.submenu(menu.separator(), state.clone(), window, cx);
            }
            let workspace = session
                .panes
                .first()
                .and_then(|pane| pane.chat.workspace_override.as_ref().or(pane.cwd.as_ref()))
                .unwrap_or_else(|| project.session_dir(session));
            let branch = self
                .sidebar_session_git(project, session)
                .and_then(|git| git.current_branch.clone());
            let path = workspace.to_string_lossy().into_owned();
            let uid = session.uid.clone();
            let state = state.clone();
            menu = menu.separator().submenu_with_icon(
                Some(MenuIcon::default().path("icons/copy.svg")),
                "Copy",
                window,
                cx,
                move |mut menu, _, _| {
                    for (id, label, icon, value) in [
                        (
                            "sidebar-copy-path",
                            "Path",
                            "icons/folder.svg",
                            Some(path.clone()),
                        ),
                        (
                            "sidebar-copy-branch",
                            "Branch",
                            "icons/git-branch.svg",
                            branch.clone(),
                        ),
                        (
                            "sidebar-copy-thread-id",
                            "Tab ID",
                            "icons/copy.svg",
                            Some(uid.clone()),
                        ),
                    ] {
                        if let Some(value) = value {
                            menu = menu.item(sidebar_menu_action(
                                &state,
                                id,
                                label,
                                Some(icon),
                                None,
                                move |_, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        value.clone(),
                                    ))
                                },
                            ));
                        }
                    }
                    menu
                },
            );
        }
        menu.separator()
            .item(
                action(
                    "sidebar-thread-archive",
                    if bulk {
                        "Archive selected threads"
                    } else {
                        "Archive thread"
                    },
                    "icons/archive.svg",
                    Self::archive_sidebar_thread,
                )
                .disabled(session.status == SessionStatus::Working),
            )
            .item(sidebar_menu_action(
                state,
                "session-close",
                if bulk {
                    "Delete selected threads"
                } else if bot.is_some() {
                    "Delete bot"
                } else {
                    "Delete"
                },
                Some("icons/queue-trash.svg"),
                None,
                move |this, window, cx| {
                    let ids =
                        this.sidebar_action_selection(session_id, &this.sidebar_selection.members);
                    this.confirm_thread_deletion(ids, window, cx);
                },
            ))
    }
}
