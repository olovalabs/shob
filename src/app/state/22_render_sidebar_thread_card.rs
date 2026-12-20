const SIDEBAR_THREAD_ICON_SIZE: Pixels = px(16.0);
// The SVG viewBox leaves room around the body for motion.
const SIDEBAR_BOT_ART_SIZE: Pixels = px(21.0);

fn sidebar_bot_icon(avatar: impl IntoElement) -> Div {
    div()
        .size(SIDEBAR_THREAD_ICON_SIZE)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(avatar)
}

const SIDEBAR_THREAD_SLIM_GROUP: &str = "sidebar-thread-slim";

fn settled_icon(monochrome: impl IntoElement, color: impl IntoElement) -> Div {
    div()
        .relative()
        .flex_none()
        .child(div().group_hover(SIDEBAR_THREAD_SLIM_GROUP, |icon| icon.invisible()).child(monochrome))
        .child(
            div().absolute().top_0().left_0().invisible()
                .group_hover(SIDEBAR_THREAD_SLIM_GROUP, |icon| icon.visible())
                .child(color),
        )
}

fn pr_badge_color(state: git_hosting::PullRequestState, tokens: ThemeTokens) -> Hsla {
    use git_hosting::PullRequestState::*;
    match state {
        Open => tokens.block_success,
        Merged => tokens.model_picker_accent,
        Closed => tokens.block_failure,
        Draft => tokens.sidebar_muted,
    }
}

fn sidebar_thread_detail(icon: impl IntoElement, label: SharedString, color: Hsla) -> Div {
    div()
        .flex()
        .min_w_0()
        .items_center()
        .gap(px(7.0))
        .child(icon)
        .child(div().min_w_0().truncate().text_color(color).child(label))
}

impl AppState {
    fn start_sidebar_thread_rename(
        &mut self,
        session_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_thread_rename(session_id, false, window, cx);
    }

    fn start_thread_rename(
        &mut self,
        session_id: usize,
        in_header: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(&(project, session_index)) = self.session_index.get(&session_id) else {
            return;
        };
        let session = &self.projects[project].sessions[session_index];
        let title = if in_header {
            self.conversation_header_title(session)
        } else {
            self.sidebar_thread_title(session).clone()
        };
        if self.conversation_title_request.as_ref().is_some_and(|request| request.session_id == session_id) {
            self.conversation_title_request = None;
        }
        for pane in &mut self.projects[project].sessions[session_index].panes {
            pane.chat.automatic_title = None;
        }
        let previous_focus = window.focused(cx);
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
        let focus = input.read(cx).focus_handle().clone();
        let blur = cx.on_blur(&focus, window, |this, window, cx| {
            this.finish_sidebar_thread_rename(true, window, cx);
        });
        let submit = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.finish_sidebar_thread_rename(true, window, cx);
            }
        });
        self.sidebar_thread_rename = Some(SidebarThreadRename {
            session_id,
            in_header,
            input: input.clone(),
            previous_focus,
            _blur: blur,
            _submit: submit,
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all_text(cx);
        });
        cx.notify();
    }

    fn finish_sidebar_thread_rename(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rename) = self.sidebar_thread_rename.take() else {
            return;
        };
        let input = rename.input.read(cx);
        let focused = input.focus_handle().is_focused(window);
        if commit
            && let Some(&(project, session)) = self.session_index.get(&rename.session_id)
        {
            let session = &self.projects[project].sessions[session];
            let shown = if rename.in_header {
                self.conversation_header_title(session)
            } else {
                self.sidebar_thread_title(session).clone()
            };
            let value = input.value();
            let title = value.trim();
            if !title.is_empty() && title != shown.as_str() {
                let uid = session.uid.clone();
                let title = (title != self.sidebar_default_thread_title(session).as_str())
                    .then(|| SharedString::from(title));
                self.sidebar_threads.entry(uid).or_default().title = title;
                self.schedule_workspace_save(cx);
            }
        }
        if focused && let Some(previous) = rename.previous_focus {
            window.focus(&previous, cx);
        }
        cx.notify();
    }

    fn confirm_thread_deletion(
        &mut self,
        ids: Vec<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(&(project, session)) = ids.first().and_then(|id| self.session_index.get(id)) else {
            return;
        };
        let (title, detail) = if ids.len() > 1 {
            (
                "Delete selected threads?",
                "Selected threads and their panes will be permanently deleted, along with any associated bots.",
            )
        } else if self.bots.contains_key(&self.projects[project].sessions[session].uid) {
            ("Delete bot?", "This permanently deletes the bot and its dedicated chat.")
        } else {
            ("Delete thread?", "This permanently deletes the thread and its panes.")
        };
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            title,
            Some(detail),
            &[
                gpui::PromptButton::Cancel("Cancel".into()),
                gpui::PromptButton::Ok("Delete".into()),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(1) {
                let _ = this.update_in(cx, |this, window, cx| {
                    for id in ids {
                        if let Some(&(project, session)) = this.session_index.get(&id) {
                            this.close_session(project, session, window, cx);
                        }
                    }
                });
            }
        }).detach();
    }

    fn sidebar_thread_rename_focused(&self, window: &Window, cx: &App) -> bool {
        self.sidebar_thread_rename
            .as_ref()
            .is_some_and(|rename| rename.input.read(cx).focus_handle().is_focused(window))
    }

    fn sidebar_thread_rename_handles_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.sidebar_thread_rename_focused(window, cx) {
            return false;
        }
        if key == "escape" {
            cx.stop_propagation();
            self.finish_sidebar_thread_rename(false, window, cx);
        }
        true
    }

    fn render_sidebar_thread_title(&self, session: &Session, tokens: ThemeTokens) -> Div {
        let title = self.sidebar_thread_title(session);
        let title_element = div().flex_1().min_w_0().text_sm().line_height(px(20.0));
        if let Some(rename) = self.sidebar_thread_rename.as_ref().filter(|r| !r.in_header && r.session_id == session.id) {
            title_element.child(
                sidebar_input(&rename.input, tokens).appearance(false).cleanable(false),
            )
        } else {
            title_element.truncate().font_weight(gpui::FontWeight::MEDIUM).child(title.clone())
        }
    }

    fn sidebar_row_interactions(
        &self,
        element: gpui::Stateful<Div>,
        row: SidebarThreadRef,
        session: &Session,
        tokens: ThemeTokens,
        snippet: Option<(&str, &str)>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let session_id = session.id;
        let key = SidebarNavKey::Thread(session_id);
        let (in_search, accessible) = {
            let navigation = self.sidebar_navigation.borrow();
            (navigation.search, navigation.accessible)
        };
        let parent = if in_search {
            None
        } else if self.settings.sidebar.layout == settings::SidebarLayout::Inbox && session.status == SessionStatus::Working
            && row.section == SidebarSection::Active {
            Some(SidebarNavKey::Shelf("Working"))
        } else {
            match row.section {
                SidebarSection::Active if self.settings.sidebar.layout == settings::SidebarLayout::ProjectFolders =>
                    Some(SidebarNavKey::Folder(self.projects[row.project_idx].id)),
                SidebarSection::Snoozed => Some(SidebarNavKey::Shelf("Snoozed")),
                SidebarSection::Settled => Some(SidebarNavKey::Shelf("Settled")),
                _ => None,
            }
        };
        let selected = self.sidebar_selection.members.contains(&session_id);
        let element = self.sidebar_nav_row(element, key, parent, cx);
        let renaming = self.sidebar_thread_rename.as_ref().is_some_and(|r| r.session_id == session_id);
        element
            .role(gpui::Role::Button)
            .aria_label(self.sidebar_thread_title(session).clone())
            .when(accessible, |element| {
                element.aria_description(self.sidebar_thread_accessible_description(row, session.status, in_search, snippet))
            })
            .aria_selected(row.revealed_active || selected)
            .when(selected, |row| row.bg(tokens.sidebar_item_active).text_color(tokens.sidebar_item_active_fg))
            .border_1()
            .border_color(rgba(0))
            .when(row.revealed_active && !tokens.is_dark, |row| row.border_color(tokens.sidebar_border))
            .focus_visible(move |row| row.border_color(tokens.ring))
            .when(!renaming, |element| {
                element
                    .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                        this.sidebar_thread_tooltip_hover(session_id, *hovered, window, cx);
                        let next = if *hovered {
                            Some(session_id)
                        } else if this.sidebar_hovered_session == Some(session_id) {
                            None
                        } else {
                            return;
                        };
                        if this.sidebar_hovered_session != next {
                            this.sidebar_hovered_session = next;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        if this.select_sidebar_thread(session_id, event.modifiers(), cx) {
                            return;
                        }
                        if event.click_count() == 2 && !event.modifiers().modified() {
                            this.start_sidebar_thread_rename(session_id, window, cx);
                        } else {
                            this.select_session(row.project_idx, row.session_idx, window, cx);
                        }
                    }))
                    .when(accessible, |element| {
                        let activate = cx.listener(move |this, _: &(), window, cx| {
                            if !this.sidebar_thread_rename.as_ref().is_some_and(|r| r.session_id == session_id)
                                && let Some(&(project, session)) = this.session_index.get(&session_id)
                            {
                                this.select_session(project, session, window, cx);
                            }
                        });
                        let focus = cx.listener(move |this, _: &(), window, cx| {
                            this.focus_sidebar_row(key, window, cx);
                        });
                        element
                            .on_a11y_action(gpui::AccessibleAction::Click, move |_, window, cx| activate(&(), window, cx))
                            .on_a11y_action(gpui::AccessibleAction::Focus, move |_, window, cx| focus(&(), window, cx))
                    })
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_sidebar_thread_menu(row, event.position, Anchor::TopLeft, SidebarThreadMenuKind::Actions, window, cx);
                    }))
                    .on_key_down(|event: &KeyDownEvent, _, cx| {
                        if sidebar_context_key(&event.keystroke) {
                            cx.stop_propagation();
                        }
                    })
                    .on_key_up(cx.listener(move |this, event: &gpui::KeyUpEvent, window, cx| {
                        if sidebar_context_key(&event.keystroke) {
                            let position = this.sidebar_row_bounds(key).map(|bounds| bounds.center())
                                .unwrap_or_else(|| window.mouse_position());
                            this.open_sidebar_thread_menu(row, position, Anchor::TopLeft, SidebarThreadMenuKind::Actions, window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .on_drag(
                        SidebarThreadDrag {
                            session_id,
                            title: self.sidebar_thread_title(session).clone(),
                            members: self.sidebar_selection.members.clone(),
                        },
                        |drag, _, _, cx| {
                            cx.new(|_| SidebarThreadDrag {
                                session_id: drag.session_id,
                                title: drag.title.clone(),
                                members: drag.members.clone(),
                            })
                        },
                    )
                    .drag_over::<SidebarThreadDrag>(move |style, drag, _, _| {
                        if drag.session_id == session_id || drag.members.contains(&drag.session_id) && drag.members.contains(&session_id) {
                            style
                        } else {
                            style.border_color(tokens.ring)
                        }
                    })
                    .on_drop::<SidebarThreadDrag>(cx.listener(move |this, drag: &SidebarThreadDrag, window, cx| {
                        cx.stop_propagation();
                        let before = this.sidebar_row_bounds(key).is_some_and(|bounds| window.mouse_position().y < bounds.center().y);
                        this.drop_sidebar_threads(drag, row.section, Some((row, before)), cx);
                    }))
            })
    }

    fn render_sidebar_thread_card(
        &self,
        row: SidebarThreadRef,
        active_key: Option<(usize, usize)>,
        now_ms: u64,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let Some(session) = self
            .projects
            .get(row.project_idx)
            .and_then(|project| project.sessions.get(row.session_idx))
        else {
            return div().id(("missing-sidebar-card", row.session_idx));
        };
        if self.settings.sidebar.layout == settings::SidebarLayout::ProjectRail || self.bots.contains_key(&session.uid) {
            return self.render_sidebar_compact_row(row, active_key, now_ms, tokens, false, cx);
        }
        let project = &self.projects[row.project_idx];
        let active = row.revealed_active
            || self.sidebar_thread_is(row, active_key.unwrap_or((usize::MAX, usize::MAX)));
        let status = self.sidebar_thread_status(session, now_ms, tokens);
        let git = self.sidebar_session_git(project, session);
        let branch = git.and_then(|snapshot| snapshot.current_branch.as_deref());
        let pr_badge = self.sidebar_pr_badge(session, tokens);
        let draft = self.sidebar_has_unsent_draft(session, cx);
        let row_id = format!("session-row-{}", session.id);
        let element = div()
            .id(ElementId::Name(row_id.clone().into()))
            .debug_selector(move || row_id.clone())
            .group("sidebar-thread-card")
            .relative()
            .h(if branch.is_some() || draft || pr_badge.is_some() { SIDEBAR_THREAD_CARD_HEIGHT } else { px(56.0) })
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .justify_center()
            .px(px(9.0))
            .rounded(px(6.0))
            .when(active, |style| {
                style
                    .bg(tokens.sidebar_item_active)
                    .text_color(tokens.sidebar_item_active_fg)
            })
            .when(!active, |row| row.hover(move |style| style.bg(tokens.sidebar_item_hover)))
            .cursor(CursorStyle::PointingHand)
            .child(
                div()
                    .flex()
                    .h(px(20.0))
                    .items_center()
                    .gap(px(6.0))
                    .text_xs()
                    .text_color(tokens.sidebar_muted)
                    .child(project_favicon(project, tokens, SIDEBAR_THREAD_ICON_SIZE))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(project.name.clone()),
                    )
                    .when(row.pinned, |parent| {
                        parent.child(
                            svg()
                                .path("ui_icons/pin.svg")
                                .size(px(12.0))
                                .text_color(tokens.sidebar_icon),
                        )
                    })
                    .child(self.sidebar_thread_status_menu(
                        row,
                        status,
                        now_ms,
                        tokens,
                        cx,
                    )),
            )
            .child(
                div().w_full().flex().items_center().mt(px(3.0)).child(
                    self.render_sidebar_thread_title(session, tokens),
                ),
            )
            .when(branch.is_some() || draft || pr_badge.is_some(), |card| {
                card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .mt(px(2.0))
                        .text_xs()
                        .text_color(tokens.sidebar_muted)
                        .child(div().flex_1().min_w_0().truncate().child(
                            branch.map(SharedString::from).unwrap_or_default(),
                        ))
                        .children(pr_badge)
                        .when(draft, |parent| parent.child("Draft"))
                        .child(session_logo_icon(session.logo.clone(), tokens.sidebar_icon)),
                )
            });
        self.sidebar_row_interactions(element, row, session, tokens, None, cx)
    }

    fn render_sidebar_thread_slim(
        &self,
        row: SidebarThreadRef,
        active_key: Option<(usize, usize)>,
        now_ms: u64,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        self.render_sidebar_compact_row(row, active_key, now_ms, tokens, false, cx)
    }

    fn render_sidebar_folder_thread(
        &self,
        row: SidebarThreadRef,
        active_key: Option<(usize, usize)>,
        now_ms: u64,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        self.render_sidebar_compact_row(row, active_key, now_ms, tokens, true, cx)
    }

    fn render_sidebar_compact_row(
        &self,
        row: SidebarThreadRef,
        active_key: Option<(usize, usize)>,
        now_ms: u64,
        tokens: ThemeTokens,
        folder: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let Some(session) = self
            .projects
            .get(row.project_idx)
            .and_then(|project| project.sessions.get(row.session_idx))
        else {
            return div().id(("missing-sidebar-slim", row.session_idx));
        };
        let active = row.revealed_active
            || self.sidebar_thread_is(row, active_key.unwrap_or((usize::MAX, usize::MAX)));
        let status = self.sidebar_thread_status(session, now_ms, tokens);
        let bot = self.bots.get(&session.uid);
        let settled = row.section == SidebarSection::Settled;
        let row_id = format!("session-row-{}", session.id);
        let project_idx = row.project_idx;
        let git = self.sidebar_session_git(&self.projects[project_idx], session);
        let branch = (bot.is_none() && folder && self.settings.sidebar.multiline_folder_rows)
            .then(|| git.and_then(|snapshot| snapshot.current_branch.as_deref()))
            .flatten();
        let pr_badge = bot.is_none().then(|| self.sidebar_pr_badge(session, tokens)).flatten();
        let element = div()
            .id(ElementId::Name(row_id.clone().into()))
            .debug_selector(move || row_id.clone())
            .group(SIDEBAR_THREAD_SLIM_GROUP)
            .relative()
            .h(if branch.is_some() { px(54.) } else { SIDEBAR_THREAD_SLIM_HEIGHT })
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(9.0))
            .when(folder, |row| row.pl(px(36.)))
            .rounded(px(6.0))
            .when(active, |style| {
                style
                    .bg(tokens.sidebar_item_active)
                    .text_color(tokens.sidebar_item_active_fg)
            })
            .when(!active, |row| row.hover(move |style| style.bg(tokens.sidebar_item_hover)))
            .cursor(CursorStyle::PointingHand)
            .when(!folder && bot.is_none() && self.settings.sidebar.layout != settings::SidebarLayout::ProjectRail, |row| {
                let icon = || project_favicon(&self.projects[project_idx], tokens, SIDEBAR_THREAD_ICON_SIZE);
                if settled {
                    row.child(settled_icon(ProjectFavicon { grayscale: true, ..icon() }, icon()))
                } else {
                    row.child(icon())
                }
            })
            .when_some(bot, |row, bot| {
                let color = sidebar_bot_icon(bot_avatar::sidebar_avatar("avatar", bot.avatar, SIDEBAR_BOT_ART_SIZE));
                row.debug_selector(|| "custom-bot-row".into()).child(if settled {
                    settled_icon(sidebar_bot_icon(bot_avatar::grayscale_avatar(bot.avatar, SIDEBAR_BOT_ART_SIZE)), color)
                } else {
                    color
                })
            })
            .child(div().flex_1().min_w_0().flex().flex_col()
                .child(self.render_sidebar_thread_title(session, tokens))
                .when_some(branch, |title, branch| {
                    title.child(div().text_xs().truncate().text_color(tokens.sidebar_muted).child(branch.to_owned()))
                }))
            .children(pr_badge)
            .when(bot.is_none(), |row| {
                let color = session_logo_icon(session.logo.clone(), tokens.sidebar_icon);
                let logo = if settled && !session.logo.ends_with(".svg") {
                    settled_icon(
                        img(session.logo.clone()).size(px(14.0)).rounded(px(2.0)).grayscale(true),
                        color,
                    )
                } else {
                    div().flex_none().flex().items_center().child(color)
                };
                row.child(
                    logo.debug_selector(|| "sidebar-thread-logo".into()),
                )
            })
            .child(self.sidebar_thread_status_menu(
                row,
                status,
                now_ms,
                tokens,
                cx,
            ));
        self.sidebar_row_interactions(element, row, session, tokens, None, cx)
    }

    fn render_sidebar_thread_tooltip(&self, id: usize, tokens: ThemeTokens) -> Option<Div> {
        let &(project_idx, session_idx) = self.session_index.get(&id)?;
        let project = self.projects.get(project_idx)?;
        let session = project.sessions.get(session_idx)?;
        let panes = || session.panes.iter().filter(|pane| pane.preview_owner.is_none());
        let primary = panes().find(|pane| !pane.tool_panel && pane.chat.active)
            .or_else(|| panes().find(|pane| !pane.tool_panel));
        let branch = self.sidebar_session_git(project, session);
        let model = primary
            .filter(|pane| pane.chat.active || session.kind == SessionKind::Agent)
            .and_then(|pane| pane.chat.selected_model.as_ref());
        let linked_pr = panes().find_map(|pane| pane.chat.pull_request.as_ref()?.linked());
        let commands = panes().filter(|pane| pane.command_running).count();
        let thread = self.sidebar_thread_state(&session.uid);
        let now = sidebar_now_ms();
        let row = |icon, label| {
            sidebar_thread_detail(svg().path(icon).size(px(13.)).flex_shrink_0().text_color(tokens.sidebar_icon), label, tokens.sidebar_fg)
        };
        let mut details = div().flex().flex_col().min_w_0().gap(px(6.))
            .child(div().truncate().font_weight(gpui::FontWeight::MEDIUM).child(self.sidebar_thread_title(session).clone()))
            .child(sidebar_thread_detail(
                project_favicon(project, tokens, px(13.)),
                project.name.clone(),
                tokens.sidebar_fg,
            ));
        if let Some(git) = branch {
            if let Some(branch) = git.current_branch.as_ref() {
                details = details.child(row("icons/git-branch.svg", branch.clone().into())
                    .debug_selector(|| "sidebar-thread-tooltip-branch".into()));
            }
            if git.is_worktree && let Some(path) = git.repo_root.as_ref() {
                details = details.child(row("icons/folder-git-2.svg", path.to_string_lossy().into_owned().into()));
            }
        }
        if let Some(model) = model {
            details = details.child(sidebar_thread_detail(
                session_logo_icon(provider_icon_path(&model.provider), tokens.sidebar_icon),
                model_label(model, &self.agent_catalog.acp_model_names).to_owned().into(),
                tokens.sidebar_fg,
            ).debug_selector(|| "sidebar-thread-tooltip-model".into()));
        }
        if commands > 0 || session.kind == SessionKind::Terminal {
            let label = match commands {
                0 => "Terminal".into(),
                1 => "1 terminal command running".into(),
                n => format!("{n} terminal commands running").into(),
            };
            details = details.child(row("icons/terminal.svg", label));
        }
        if let Some(until) = thread.snoozed_until_ms.filter(|until| *until > now) {
            details = details.child(row("icons/clock.svg", format!("Snoozed · {}", sidebar_snooze_wake_label(until, now)).into()));
        } else if matches!(session.status, SessionStatus::Working | SessionStatus::Blocked | SessionStatus::Done | SessionStatus::Error) {
            let (status, color) = self.sidebar_thread_status(session, now, tokens);
            details = details.child(sidebar_thread_detail(
                div().mx(px(3.)).flex_none().size(px(7.)).rounded_full().bg(color),
                status.into(),
                color,
            ));
        }
        if let Some(key) = linked_pr {
            let pr = self.github_status.get(&git_hosting::PullRequestLookup::Linked(key.clone()))
                .and_then(|entry| entry.pr.as_ref());
            let label = match pr {
                Some(pr) => format!("PR #{} · {}", key.number, pr.state.label()),
                None => format!("PR #{}", key.number),
            };
            details = details.child(row("icons/git-branch.svg", label.into())
                .pt(px(6.)).border_t_1().border_color(tokens.sidebar_border));
        }
        Some(details)
    }

    fn sidebar_session_git(&self, project: &Project, session: &Session) -> Option<&git_workspace::GitWorkspaceSnapshot> {
        let directory = session.panes.iter().find(|pane| pane.chat.active && pane.preview_owner.is_none())
            .or_else(|| session.panes.iter().find(|pane| pane.preview_owner.is_none()))
            .map_or_else(|| project.session_dir(session).as_path(), |pane| self.agent_working_directory_ref(pane));
        self.git_snapshots.get(directory)
    }

    fn sidebar_pr_badge(
        &self,
        session: &Session,
        tokens: ThemeTokens,
    ) -> Option<impl IntoElement> {
        let key = session.panes.iter().filter(|pane| pane.preview_owner.is_none())
            .find_map(|pane| pane.chat.pull_request.as_ref()?.linked())?;
        let pr = self.github_status.get(&git_hosting::PullRequestLookup::Linked(key.clone()))
            .and_then(|entry| entry.pr.as_ref());
        let key = key.clone();
        let id = session.id;
        Some(div().id(("sidebar-pull-request", id)).role(gpui::Role::Link)
            .debug_selector(move || format!("sidebar-pull-request-{id}"))
            .flex_shrink_0().px(px(4.0)).rounded(px(4.0)).text_xs().cursor_pointer()
            .text_color(pr.map_or(tokens.sidebar_muted, |pr| pr_badge_color(pr.state, tokens)))
            .hover(|badge| badge.bg(tokens.sidebar_item_hover))
            .child(pr.map_or_else(|| format!("#{}", key.number), |pr| format!("#{} {}", key.number, pr.state.label())))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| { cx.stop_propagation(); cx.open_url(key.url().as_str()); }))
    }

    fn sidebar_thread_status_menu(
        &self,
        row: SidebarThreadRef,
        (status, status_color): (String, Hsla),
        now_ms: u64,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let session = &self.projects[row.project_idx].sessions[row.session_idx];
        let bot = self.bots.contains_key(&session.uid);
        let menu_kind = self.sidebar_thread_menu.as_ref()
            .filter(|menu| menu.session_id == session.id)
            .map(|menu| menu.kind);
        let container = div().flex_none().min_w(px(24.)).h(px(24.)).flex().items_center().justify_end();
        if menu_kind.is_none() && self.sidebar_hovered_session != Some(session.id) {
            let snoozed = row.section == SidebarSection::Snoozed;
            let color = if snoozed { tokens.pane_border_focused } else { status_color };
            let label = if snoozed {
                self.sidebar_thread_state(&session.uid).snoozed_until_ms
                    .map_or(status, |until| sidebar_snooze_wake_label(until, now_ms))
            } else {
                status
            };
            return container.child(
                div().debug_selector(|| "sidebar-thread-status".into())
                    .flex().items_center().gap(px(4.)).text_xs()
                    .text_color(color)
                    .when(snoozed, |status| status.child(svg().path("icons/clock.svg").size(px(12.)).text_color(color)))
                    .child(label),
            );
        }
        let session_id = session.id;
        let mut actions = div().flex().items_center();
        if !bot && (row.section == SidebarSection::Snoozed || self.can_snooze_sidebar_thread(row.project_idx, row.session_idx)) {
            let snoozed = row.section == SidebarSection::Snoozed;
            let label = if snoozed { "Wake thread now" } else { "Snooze thread" };
            let (id, icon) = if snoozed { ("sidebar-quick-wake", "icons/alarm-clock-off.svg") } else { ("sidebar-quick-snooze", "icons/clock.svg") };
            let button = self.sidebar_thread_action_button(id, session_id, label, icon, tokens)
                .when(!snoozed, |button| button.aria_expanded(menu_kind == Some(SidebarThreadMenuKind::Snooze)))
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if snoozed {
                        this.sidebar_bulk_action(session_id, cx, Self::wake_sidebar_thread);
                    } else {
                        let mut position = event.position();
                        position.y += px(12.);
                        this.open_sidebar_thread_menu(row, position, Anchor::TopRight, SidebarThreadMenuKind::Snooze, window, cx);
                    }
                }));
            actions = actions.child(self.sidebar_tooltip(button, (id, session_id), label, SidebarTooltipSide::Right, tokens, cx));
        }
        if !bot && row.section != SidebarSection::Snoozed {
            let settled = row.section == SidebarSection::Settled;
            let label = if settled { "Un-settle thread" } else { "Settle thread" };
            let icon = if settled { "icons/undo-2.svg" } else { "icons/status-check.svg" };
            let button = self.sidebar_thread_action_button("sidebar-quick-settle", session_id, label, icon, tokens)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if settled {
                        this.unsettle_sidebar_thread(row.project_idx, row.session_idx, cx);
                    } else {
                        this.settle_sidebar_thread(row.project_idx, row.session_idx, cx);
                    }
                }));
            actions = actions.child(self.sidebar_tooltip(button, ("sidebar-settle-tooltip", session_id), label, SidebarTooltipSide::Right, tokens, cx));
        }
        let label = if bot { "Bot actions" } else { "Thread actions" };
        let id = if bot { "custom-bot-actions" } else { "sidebar-thread-menu" };
        let button = self.sidebar_thread_action_button(id, session_id, label, "icons/ellipsis.svg", tokens)
            .aria_expanded(menu_kind == Some(SidebarThreadMenuKind::Actions))
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                let mut position = event.position();
                position.y += px(12.);
                this.open_sidebar_thread_menu(row, position, Anchor::TopRight, SidebarThreadMenuKind::Actions, window, cx);
            }));
        container.child(actions.child(self.sidebar_tooltip(button, ("sidebar-thread-actions-tooltip", session_id), label, SidebarTooltipSide::Right, tokens, cx)))
    }

    fn sidebar_thread_action_button(
        &self,
        id: &'static str,
        session_id: usize,
        label: &'static str,
        icon: &'static str,
        tokens: ThemeTokens,
    ) -> gpui::Stateful<Div> {
        div().id((id, session_id)).debug_selector(move || id.into())
            .size(px(24.)).flex_none().flex().items_center().justify_center().rounded(px(6.))
            .role(gpui::Role::Button).aria_label(label).cursor_pointer()
            .hover(|button| button.bg(tokens.sidebar_item_active))
            .child(svg().path(icon).size(px(13.)).text_color(tokens.sidebar_icon))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    fn sidebar_thread_menu_row(
        &self,
        id: &'static str,
        label: &'static str,
        icon: &'static str,
        tokens: ThemeTokens,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .debug_selector(move || id.to_string())
            .tab_index(0)
            .role(gpui::Role::MenuItem)
            .aria_label(label)
            .focus_visible(move |style| style.bg(tokens.sidebar_item_hover))
            .h(px(30.0))
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .text_xs()
            .text_color(tokens.sidebar_fg)
            .hover(|style| style.bg(tokens.sidebar_item_hover))
            .cursor(CursorStyle::PointingHand)
            .child(
                svg()
                    .path(icon)
                    .size(px(13.0))
                    .text_color(tokens.sidebar_muted),
            )
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.close_sidebar_thread_menu(cx);
                action(this, window, cx);
            }))
    }

    fn sidebar_context_panel(
        &self,
        id: &'static str,
        label: &'static str,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        div().id(id).debug_selector(move || id.into())
            .role(gpui::Role::Menu).aria_label(label).tab_group()
            .w(px(218.)).p(px(6.)).rounded(px(8.)).bg(tokens.card_bg)
            .border_1().border_color(tokens.border).shadow_md().themed_shadow(cx)
            .max_h(px(340.)).overflow_y_scroll()
            .flex().flex_col().gap(px(2.)).occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.close_sidebar_thread_menu(cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "up" => window.focus_prev(cx),
                    "down" => window.focus_next(cx),
                    "home" => window.focus(&this.sidebar_menu_focus, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
    }

    #[cfg(target_os = "linux")]
    fn volume_slider(volume: u8, cx: &mut Context<Self>) -> Entity<gpui_component::slider::SliderState> {
        use gpui_component::slider::{SliderEvent, SliderState};
        let slider = cx.new(|_| SliderState::new().default_value(f32::from(volume)));
        cx.subscribe(&slider, |this, _, event, cx| {
            let SliderEvent::Change(value) = event;
            this.set_app_volume(value.end() as u8, cx);
        }).detach();
        slider
    }

    #[cfg(target_os = "linux")]
    fn set_app_volume(&mut self, volume: u8, cx: &mut Context<Self>) {
        if self.settings.app_volume != volume {
            self.settings.app_volume = volume;
            sound::set_volume(volume);
            self.schedule_workspace_save(cx);
            cx.notify();
        }
    }

    #[cfg(target_os = "linux")]
    fn render_volume_controls(&self, tokens: ThemeTokens, cx: &mut Context<Self>) -> Div {
        let step = |id: &'static str, label: &'static str, symbol: &'static str, delta: i8| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(gpui::Role::Button)
                .aria_label(label)
                .size(px(24.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .text_color(tokens.text_primary)
                .text_size(px(16.0))
                .cursor_pointer()
                .hover(move |button| button.bg(tokens.sidebar_item_hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let volume = this.settings.app_volume.saturating_add_signed(delta).min(100);
                    this.volume_slider.update(cx, |slider, cx| {
                        slider.set_value(f32::from(volume), window, cx);
                    });
                    this.set_app_volume(volume, cx);
                }))
                .child(symbol)
        };
        div()
            .flex()
            .items_center()
            .w_full()
            .gap(px(8.0))
            .child(step("volume-down", "Decrease Shob volume", "−", -5))
            .child(gpui_component::slider::Slider::new(&self.volume_slider)
                .dimensions(px(4.0), px(12.0))
                .bg(tokens.primary_btn_bg)
                .text_color(tokens.control_thumb))
            .child(step("volume-up", "Increase Shob volume", "+", 5))
    }

    fn render_system_monitor(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let tokens = self.tokens(cx);
        let stats = self.system_snapshot;
        let percent = |value: Option<u8>| {
            value
                .map(|value| format!("{value}%"))
                .unwrap_or_else(|| "Unavailable".into())
        };
        let memory = if stats.memory_total == 0 {
            "Unavailable".to_string()
        } else {
            format!(
                "{:.1} / {:.1} GiB",
                stats.memory_used as f64 / 1_073_741_824.0,
                stats.memory_total as f64 / 1_073_741_824.0
            )
        };
        let row = |label: &'static str, value: String, detail: Option<String>| {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.0))
                                .text_color(tokens.text_secondary)
                                .child(label),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(tokens.text_primary)
                                .child(value),
                        ),
                )
                .when_some(detail, |this, detail| {
                    this.child(
                        div()
                            .text_size(px(10.0))
                            .text_color(tokens.text_muted)
                            .child(detail),
                    )
                })
        };
        let panel = div()
            .id("system-monitor-panel")
            .debug_selector(|| "system-monitor-panel".into())
            .absolute()
            .bottom(px(46.0))
            .right(px(8.0))
            .w(px(230.0))
            .max_w(relative(0.95))
            .p(px(14.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(tokens.border)
            .bg(tokens.card_bg)
            .shadow_md()
            .themed_shadow(cx)
            .flex()
            .flex_col()
            .gap(px(12.0))
            .occlude()
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(tokens.text_primary)
                            .child("System monitor"),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(tokens.text_muted)
                            .child("LIVE"),
                    ),
            )
            .child(row("CPU", percent(stats.cpu), None))
            .child(row(
                "Memory",
                memory,
                stats.memory.map(|value| format!("{value}% in use")),
            ))
            .child(row(
                "GPU",
                percent(stats.gpu),
                stats
                    .gpu
                    .is_none()
                    .then(|| "Utilization is not exposed by this driver".into()),
            ));
        #[cfg(target_os = "linux")]
        let panel = panel.child(
            div().w_full().flex().flex_col().gap(px(4.0))
                .border_t_1().border_color(tokens.border).pt(px(10.0))
                .child(row("Shob volume", percent(Some(self.settings.app_volume)), None))
                .child(self.render_volume_controls(tokens, cx)),
        );
        panel
    }

    fn render_sidebar_footer(&self, tokens: ThemeTokens, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id("sidebar-footer")
            .debug_selector(|| "sidebar-footer".into())
            .h(px(44.0))
            .w_full()
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(8.0))
            .child(
                self.sidebar_tooltip(
                sidebar_icon_action(
                    "sidebar-settings",
                    "icons/settings.svg",
                    "Settings",
                    self.update_state.needs_attention(),
                    tokens,
                )
                .debug_selector(|| "sidebar-settings-entry".into())
                .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
                    "sidebar-settings", "Settings", SidebarTooltipSide::Top, tokens, cx,
                ),
            )
            .child(div().flex_1())
            .when_some(self.sidebar_snooze_undo.as_ref(), |footer, undo| {
                footer.child(self.render_sidebar_snooze_undo(undo, tokens, cx))
            })
            .child(
                self.sidebar_tooltip(
                sidebar_icon_action(
                    "system-monitor",
                    "icons/monitor.svg",
                    "System monitor",
                    self.system_monitor_open,
                    tokens,
                )
                .debug_selector(|| "system-monitor".into())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.system_monitor_open = !this.system_monitor_open;
                    cx.notify();
                })),
                    "system-monitor", "System monitor", SidebarTooltipSide::Top, tokens, cx,
                ),
            )
    }

    fn render_sidebar(&self, tokens: ThemeTokens, accessible: bool, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id("sidebar-root")
            .track_focus(&self.sidebar_focus)
            .tab_stop(false)
            .role(gpui::Role::Navigation)
            .aria_label("Threads")
            .debug_selector(|| "sidebar".into())
            .relative()
            .h_full()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(tokens.sidebar_bg)
            .text_color(tokens.sidebar_fg)
            .border_r_1()
            .border_color(tokens.sidebar_border)
            .child(self.render_sidebar_actions(tokens, accessible, cx))
            .when(self.integration_panel_visible, |this| {
                this.child(self.render_integrations_panel(cx))
            })
    }

}
