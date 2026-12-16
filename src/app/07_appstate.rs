impl Render for AppState {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.stop_hidden_dictation(window);
        let announcement = self.drain_attention_alerts(window, cx);
        self.prepare_desktop_frame(window, cx);
        let layout = self.desktop_layout(window, cx);
        let diag_render = diagnostics::render_start();
        let content = if let Some(desktop) = &self.desktop {
            if desktop.failed {
                self.render_desktop_shell_error(cx)
            } else {
                let page = layout.page;
                desktop.update(layout);
                let surface = desktop.view.clone().cached(gpui::StyleRefinement::default().size_full());
                if page == crate::native_shell::Page::Workspace {
                    self.desktop_event_area(div().size_full().child(surface), window, cx)
                } else if page == crate::native_shell::Page::Settings {
                    div().size_full().track_focus(&self.settings_focus).tab_group().child(surface).into_any_element()
                } else {
                    surface.into_any_element()
                }
            }
        } else {
            #[cfg(test)]
            {
                self.test_only_desktop_layout(layout, window, cx)
            }
            #[cfg(not(test))]
            {
                unreachable!("NSH is mounted before the window renders");
            }
        };
        diagnostics::render_end(diag_render);
        #[cfg(test)]
        let toast = self.desktop.is_none().then(|| self.render_dictation_toast(window, cx)).flatten();
        let dialogs = Root::render_dialog_layer(window, cx);
        let accessible = window.is_a11y_active();
        div()
            .id("desktop-view")
            .when(accessible, |root| {
                root.role(gpui::Role::Group).a11y_synthetic_children(move |tree| {
                    let mut status = gpui::accesskit::Node::new(gpui::Role::Status);
                    status.set_live(gpui::accesskit::Live::Polite);
                    if let Some(message) = announcement {
                        status.set_label(message.to_string());
                    }
                    tree.push_child(tree.synthetic_node_id("attention-announcement"), status);
                })
            })
            .relative()
            .size_full()
            .child(content)
            .map(|root| {
                #[cfg(test)]
                let root = root.children(toast);
                root
            })
            .children(dialogs.map(|dialogs| gpui::deferred(dialogs).with_priority(1)))
            .into_any_element()
    }
}

impl AppState {
    fn drain_attention_alerts(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<SharedString> {
        if !self.startup_loaded {
            return None;
        }
        let alerts = std::mem::take(&mut self.pending_alerts);
        let announcement = if window.is_a11y_active() {
            use std::fmt::Write as _;

            let state = window.use_keyed_state("attention-announcement", cx, |_, _| {
                None::<(SharedString, gpui::Task<()>)>
            });
            if !alerts.is_empty() {
                let mut message = String::new();
                for (index, alert) in alerts.iter().take(3).enumerate() {
                    if index > 0 {
                        message.push(' ');
                    }
                    let status = match alert.kind {
                        attention::AlertKind::Blocked => "needs attention",
                        attention::AlertKind::Done => "finished",
                    };
                    let _ = write!(message, "{} {status}.", alert.place);
                }
                if alerts.len() > 3 {
                    let _ = write!(message, " Plus {} more alerts.", alerts.len() - 3);
                }
                let target = state.downgrade();
                let timer = cx.background_executor().timer(std::time::Duration::from_secs(2));
                let clear = cx.spawn(async move |this, cx| {
                    timer.await;
                    let _ = this.update(cx, |_, cx| {
                        let _ = target.update(cx, |announcement, _| {
                            if let Some((_, clear)) = announcement.take() {
                                clear.detach();
                            }
                        });
                        cx.notify();
                    });
                });
                state.update(cx, |announcement, _| *announcement = Some((message.into(), clear)));
            }
            state.read(cx).as_ref().map(|(message, _)| message.clone())
        } else {
            None
        };

        if !alerts.is_empty() {
            let weak = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                for alert in alerts {
                    crate::sound::play(alert.kind);
                    if alert.kind == attention::AlertKind::Blocked && alert.looking {
                        continue;
                    }
                    let (title, kind) = match alert.kind {
                        attention::AlertKind::Blocked => {
                            (format!("{} needs you", alert.name), NotificationType::Error)
                        }
                        attention::AlertKind::Done => {
                            (format!("{} finished", alert.name), NotificationType::Info)
                        }
                    };
                    let weak = weak.clone();
                    let pane_id = alert.pane_id;
                    let note = Notification::new()
                        .title(title)
                        .message(alert.place)
                        .with_type(kind)
                        .on_click(move |_, window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.reveal_tool_panel_chat(pane_id, cx);
                                this.focus_pane(pane_id, window, cx);
                            });
                        });
                    window.push_notification(note, cx);
                }
            });
        }
        announcement
    }

    fn render_desktop_shell_error(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let tokens = self.tokens(cx);
        let state = cx.weak_entity();
        div().size_full().flex().items_center().justify_center().bg(tokens.window_bg)
            .child(div().flex().flex_col().items_center().gap_3().text_color(tokens.text_primary)
                .child("Shob could not load its desktop interface.")
                .child(Button::new("reload-desktop-shell")
                    .debug_selector(|| "native-shell-reload".into())
                    .label("Reload interface")
                    .on_click(move |_, window, cx| {
                        let state = state.clone();
                        window.defer(cx, move |window, cx| {
                            if let Some(state) = state.upgrade() {
                                native_shell::mount(&state, window, cx);
                            }
                        });
                    })))
            .into_any_element()
    }

    fn prepare_desktop_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(test)]
        APP_ROOT_RENDERS.with(|count| count.set(count.get() + 1));
        static FIRST_RENDER: std::sync::Once = std::sync::Once::new();
        FIRST_RENDER.call_once(|| startup_mark("first root render started"));
        if !self.startup_loaded || self.desktop.as_ref().is_some_and(|shell| shell.failed) {
            self.mark_mounted_chats_hidden();
            #[cfg(embedded_browser)]
            self.sync_browser_visibility(window, cx);
            return;
        }
        let workspace = self.active_view == ActiveView::Workspace;
        if workspace
            && let Some(project) = self.projects.get_mut(self.active_project_idx)
            && let Some(session) = project.sessions.get_mut(project.active_session_idx)
        {
            let seen_at = std::time::Instant::now();
            for pane in &mut session.panes {
                pane.idle_resources_released = false;
                pane.lifecycle.mark_seen(seen_at);
            }
        }
        if let Some(id) = self.active_session().map(|session| session.id)
            && self.navigation_history.get(self.navigation_position) != Some(&id)
        {
            self.navigation_history
                .truncate(self.navigation_position.saturating_add(1));
            if self.navigation_history.len() == 100 {
                self.navigation_history.remove(0);
            }
            self.navigation_history.push(id);
            self.navigation_position = self.navigation_history.len() - 1;
        }
        // "Looking" needs an active window: a visible but backgrounded window
        // has not been seen, so a finish there must still become Done.
        let window_active = window.is_window_active();
        if self.window_active && !window_active {
            self.voice_dictation.desktop.shortcut_capture = None;
        }
        self.window_active = window_active;
        let compact = window.viewport_size().width < COMPACT_WINDOW_WIDTH;
        if !compact {
            self.compact_sidebar_open = false;
        }
        let sidebar_docked = self.docked_sidebar_width(window) > px(0.0);
        if workspace {
            if !sidebar_docked && !self.compact_sidebar_open {
                self.close_sidebar_search(window, cx);
                self.reset_sidebar_motion();
            }
            #[cfg(embedded_browser)]
            if let Some(id) = self.focused_browser_pane(window, cx) {
                self.focused_pane_id = Some(id);
            }
            self.ensure_panes_input_state(window, cx);
        }

        // Track which pane owns keyboard focus each frame; the poller uses
        // this for Active-state resolution and for clearing sticky Done/Error.
        let mut focused_pane = None;
        if workspace && let Some(session) = self.active_session() {
            for pane in &session.panes {
                let is_term_focused =
                    !pane.chat.active && pane.terminal.read(cx).focus_handle().is_focused(window);
                let is_input_focused = pane
                    .input_state
                    .as_ref()
                    .is_some_and(|input| input.read(cx).focus_handle().is_focused(window));
                if is_term_focused || is_input_focused || pane.chat.transcript_focused(window, cx) {
                    focused_pane = Some(pane.id);
                    break;
                }
            }
        }
        if let Some(focused_pane) = focused_pane {
            self.focused_pane_id = Some(focused_pane);
        } else if self.focused_pane_id.is_none() {
            self.focused_pane_id = self
                .active_session()
                .and_then(|s| s.panes.first())
                .map(|p| p.id);
        }
        #[cfg(embedded_browser)]
        self.sync_browser_visibility(window, cx);

        if let Some((owner, _)) = self.tool_panel_chat_drag
            && (!workspace
                || !self.focused_conversation_pane().is_some_and(|pane| {
                    pane.id == owner && self.tool_panel_is_open(pane)
                }))
        {
            self.finish_tool_panel_chat_resize(cx);
        }

        if !workspace {
            self.reset_sidebar_motion();
            self.reset_sidebar_tooltip();
            self.mark_mounted_chats_hidden();
        }
    }

    fn mark_mounted_chats_hidden(&self) {
        let mut mounted = self.mounted_chat_panes.borrow_mut();
        for id in mounted.drain(..) {
            if let Some(pane) = self.pane_ref(id) {
                pane.chat.view_visible.set(false);
            }
        }
    }

    fn docked_sidebar_width(&self, window: &Window) -> Pixels {
        let width = window.viewport_size().width;
        if !self.sidebar_resize_collapse && Self::sidebar_docked(self.sidebar_visible, width) {
            self.sidebar_width.min(Self::sidebar_max_width(width))
        } else {
            px(0.0)
        }
    }

    fn desktop_layout(&self, window: &Window, cx: &App) -> crate::native_shell::Layout {
        use crate::native_shell::{Layout, Page};
        let page = if !self.startup_loaded {
            Page::Splash
        } else if self.active_view == ActiveView::Workspace {
            Page::Workspace
        } else {
            Page::Settings
        };
        let tokens = self.tokens(cx);
        Layout {
            page,
            sidebar_width: f32::from(self.docked_sidebar_width(window)),
            drawer_width: f32::from(self.compact_sidebar_width(window)),
            scrim: tokens.scrim.opacity(128.0 / 255.0),
            title_inset: f32::from(window_chrome::titlebar_inset(window)),
            background: tokens.window_bg,
            title_background: tokens.titlebar_bg,
            sidebar: self.sidebar_presentation_layout(tokens),
            settings: (page == Page::Settings).then(|| crate::native_shell::settings::Snapshot::new(self, window, cx, tokens)),
            workspace: crate::native_shell::workspace::layout(self, window, cx),
            toast: crate::native_shell::Toast::new(self, window, tokens),
            overlays: crate::native_shell::Overlays::new(self, page),
            title: (page == Page::Workspace && self.focused_conversation_pane().is_none()).then(|| (
                self.active_project().map_or_else(|| "No project".into(), |p| p.name.clone()),
                self.active_session().map_or_else(|| "No session".into(), |s| s.title.clone()),
                tokens.titlebar_fg,
            )),
        }
    }

    fn compact_sidebar_width(&self, window: &Window) -> Pixels {
        let width = window.viewport_size().width;
        if width < COMPACT_WINDOW_WIDTH && self.compact_sidebar_open {
            (width - px(12.0)).max(px(0.0))
        } else {
            px(0.0)
        }
    }

    #[cfg(test)]
    fn render_collapsed_toolbar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let tokens = self.tokens(cx);
        div().h(SIDEBAR_CHROME_HEIGHT).pl(px(9.0)).flex().items_center().gap(px(4.0))
            .child(self.render_sidebar_toggle(false, tokens, cx))
            .child(self.render_new_thread_button("titlebar-new-thread", SidebarTooltipSide::Bottom, tokens, cx))
    }

    fn render_sidebar_drawer_dismiss(&self, cx: &mut Context<Self>) -> gpui::Div {
        div().size_full().on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.toggle_sidebar(window, cx);
            }),
        )
    }

    #[cfg(test)]
    fn render_docked_sidebar(&self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let tokens = self.tokens(cx);
        div()
            .size_full()
            .relative()
            .child(self.render_sidebar(tokens, window.is_a11y_active(), cx))
            .child(self.render_sidebar_resize_handle(tokens, cx))
            .into_any_element()
    }

    fn conversation_layout(
        &self,
        pane: &TerminalPane,
        window: &Window,
        cx: &App,
    ) -> ConversationLayout {
        let workspace_width = window.viewport_size().width - self.docked_sidebar_width(window);
        let width = (workspace_width - px(8.0)).max(px(1.0));
        let panel_open = self.tool_panel_is_open(pane);
        let wide = workspace_width >= px(1360.0) && !panel_open;
        let worker = pane.chat.has_inline_worker();
        let empty = pane.chat.visible_messages().is_empty() && !worker;
        let info_visible = if wide {
            pane.chat.info_open.unwrap_or(!empty)
        } else {
            pane.chat.info_open_compact
        };
        let ascii = empty && self.palette_scheme == PaletteScheme::MidnightGarden
            && self.tokens(cx).is_dark
            && !self.active_session().is_some_and(|session| self.bots.contains_key(&session.uid));
        let chat_width = if panel_open {
            let ratio = self.tool_panel_chat_ratio(pane);
            let (min, max) = Self::tool_panel_chat_width_range(width);
            if ratio == 0.0 { px(0.0) } else { (width * ratio).clamp(min, max) }
        } else {
            width
        };
        let surface = if !panel_open {
            None
        } else if pane.tool_panel_chooser.is_some() {
            Some(PanelSurface::Chooser)
        } else if pane.chat.plan_tab_selected {
            Some(PanelSurface::Plan)
        } else if let Some(tab) = self.active_tool_panel(pane) {
            Some(PanelSurface::Pane(tab.id))
        } else if pane.subagents_tab_open && (pane.subagents_tab_selected || !pane.context_tab_open) {
            Some(PanelSurface::Subagents)
        } else if pane.context_tab_open {
            Some(PanelSurface::Context)
        } else {
            Some(PanelSurface::Empty)
        };
        ConversationLayout {
            wide, info_visible, empty, worker, ascii, width, chat_width, surface,
        }
    }

    fn render_panel_tabs(
        &self,
        pane: &TerminalPane,
        surface: PanelSurface,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = if let PanelSurface::Pane(id) = surface { Some(id) } else { None };
        self.render_tool_panel_tabs(
            pane, active, surface == PanelSurface::Context, surface == PanelSurface::Subagents, cx,
        ).into_any_element()
    }

    fn render_conversation_surface(
        &self,
        pane: &TerminalPane,
        layout: ConversationLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        Some(match layout.surface? {
            PanelSurface::Chooser => self
                .render_tool_panel_chooser(pane, pane.tool_panel_chooser.as_ref()?, cx)
                .into_any_element(),
            PanelSurface::Plan => self.render_plan_surface(pane, window, cx),
            PanelSurface::Subagents => self.render_subagents_surface(pane, window, cx),
            PanelSurface::Context => self.render_context_surface(
                pane,
                self.conversation_header_title(self.active_session()?),
                layout.width - layout.chat_width >= px(512.0),
                window,
                cx,
            ),
            #[cfg(test)]
            PanelSurface::Pane(id) => self.render_tool_panel_surface(self.pane_ref(id)?, window, cx),
            #[cfg(not(test))]
            PanelSurface::Pane(_) => return None,
            PanelSurface::Empty => return None,
        })
    }

    fn focused_scrollbar(
        &self,
        pane: &TerminalPane,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = pane.chat.view.borrow();
        let transcript_view = view.as_ref()?.entity_id();
        let mut scrollbar = pane.chat.focused_scrollbar.borrow_mut();
        let scrollbar = scrollbar.get_or_insert_with(|| {
            cx.new(|_| FocusedChatScrollbar {
                pane_id: pane.id,
                transcript_view,
                list: pane.chat.list_state.clone(),
                height: Rc::new(std::cell::Cell::new(px(0.0))),
            })
        });
        Some(scrollbar.clone().cached(
            StyleRefinement::default().absolute().size_full(),
        ).into_any_element())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum PanelSurface {
    Chooser,
    Plan,
    Subagents,
    Context,
    Pane(usize),
    Empty,
}

#[derive(Clone, Copy, PartialEq)]
struct ConversationLayout {
    wide: bool,
    info_visible: bool,
    empty: bool,
    worker: bool,
    ascii: bool,
    width: Pixels,
    chat_width: Pixels,
    surface: Option<PanelSurface>,
}

impl AppState {
    #[cfg(test)]
    fn render_workspace_panes(&self, _window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        self.mark_mounted_chats_hidden();
        self.composer_drop_bounds.borrow_mut().clear();
        let tokens = self.tokens(cx);
        if let Some(session) = self.active_session() {
            // Each session is its own screen: its pane tree (and maximized
            // pane) is rendered exclusively; other sessions' panes keep
            // running in the background.
            if session.kind == SessionKind::Agent {
                if let Some(pane) = self.one_mode_pane(session) {
                    if pane.chat.active
                        && pane.diff_preview.is_none()
                        && pane.markdown_preview.is_none()
                    {
                        let layout = self.conversation_layout(pane, _window, cx);
                        let ConversationLayout {
                            wide, info_visible, empty: empty_chat, ascii: ascii_welcome,
                            width, chat_width, surface, worker,
                        } = layout;
                        let mut render_chat = |cx: &mut Context<Self>| div()
                            .relative()
                            .size_full()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .items_center()
                            .bg(tokens.chat().background)
                            .font_family(cx.theme().font_family.clone())
                            .child(self.render_conversation_header(pane.id, wide, info_visible, tokens, cx))
                            .when(ascii_welcome, |view| view.child(ascii_glow::render()))
                            .child(div().relative().flex().flex_col().flex_1().min_h_0().w_full()
                            .child(
                                div()
                                    .w_full()
                                    .min_h_0()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .when(empty_chat, |content| {
                                        content
                                            .mt_auto()
                                            .mb_auto()
                                            .gap(px(20.0))
                                            .child(self.render_agent_welcome(pane.id, cx).overflow_hidden())
                                    })
                                    .when(!empty_chat, |content| {
                                        content.flex_1().child(
                                            div()
                                                .w_full()
                                                .flex_1()
                                                .min_h_0()
                                                .child(self.render_agent_chat(pane, _window, cx)),
                                        )
                                    })
                                    .when(!pane.chat.has_inline_worker(), |content| {
                                        content.child(
                                            div()
                                                .w_full()
                                                .flex_shrink_0()
                                                .max_w(if ascii_welcome {
                                                    px(688.0)
                                                } else {
                                                    agent_appearance::COLUMN_WIDTH
                                                })
                                                .child(self.render_shob_input_bar(pane, empty_chat, _window, cx)),
                                        )
                                    }),
                            )
                            .when(info_visible, |view| {
                                view.child(self.render_focused_agent_info(pane, _window, cx))
                            }))
                            .children((!worker && !empty_chat).then(|| self.focused_scrollbar(pane, cx)).flatten())
                            .into_any_element();
                        if let Some(selected) = surface {
                            let chat = (chat_width > px(0.0)).then(|| render_chat(cx));
                            let surface = self.render_conversation_surface(pane, layout, _window, cx);
                            div()
                                .relative()
                                .size_full()
                                .flex()
                                .overflow_hidden()
                                .children(chat.map(|chat| {
                                    div().w(chat_width).h_full().flex_none().child(chat)
                                }))
                                .child(
                                    div()
                                        .h_full()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .overflow_hidden()
                                        .child(self.render_panel_tabs(pane, selected, cx))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_h_0()
                                                .overflow_hidden()
                                                .children(surface),
                                        ),
                                )
                                .child(self.render_tool_panel_chat_divider(
                                    pane.id, width, chat_width, tokens, cx,
                                ))
                                .into_any_element()
                        } else {
                            render_chat(cx)
                        }
                    } else {
                        self.render_terminal_pane(pane, true, _window, cx)
                            .into_any_element()
                    }
                } else {
                    div().into_any_element()
                }
            } else if !session
                .panes
                .iter()
                .any(|pane| !pane.one_mode && !pane.tool_panel)
            {
                self.render_empty_terminal(cx).into_any_element()
            } else if let Some(max_pane_id) = session.maximized_pane_id {
                if let Some(pane) = session
                    .panes
                    .iter()
                    .find(|p| p.id == max_pane_id && !p.tool_panel && !p.one_mode)
                {
                    self.render_regular_pane(pane, true, _window, cx)
                } else if let Some(tree) = &session.pane_tree {
                    self.render_pane_node(tree, session, false, _window, cx)
                } else {
                    div().into_any_element()
                }
            } else if let Some(tree) = &session.pane_tree {
                self.render_pane_node(tree, session, false, _window, cx)
            } else if let Some(pane) = session.panes.first() {
                self.render_regular_pane(pane, false, _window, cx)
            } else {
                div().into_any_element()
            }
        } else {
            self.render_empty_terminal(cx).into_any_element()
        }
    }

    fn render_workspace_titlebar(&self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let tokens = self.tokens(cx);
        let sidebar_docked = self.docked_sidebar_width(window) > px(0.0);
        let agent_pane = self.focused_conversation_pane();
        let panel_source = agent_pane
            .filter(|pane| !self.tool_panel_is_open(pane))
            .map(|pane| pane.id);

        self.desktop_titlebar(cx)
                    .h(px(38.0))
                    .bg(tokens.titlebar_bg)
                    .border_color(tokens.titlebar_border)
                    .when(cfg!(target_os = "macos"), |bar| bar.pl_3())
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .overflow_hidden()
                            .flex_1()
                            .items_center()
                            .gap_2()
                            .when(!sidebar_docked, |row| row.pl(px(112.0)))
                            .text_size(px(12.5))
                            .text_color(tokens.titlebar_fg)
                            .when(agent_pane.is_none(), |row| {
                                let project = self.active_project().map_or("No project", |p| p.name.as_str());
                                let session = self.active_session();
                                let title = session.map_or("No session", |s| s.title.as_str());
                                row.children(session.map(|s| {
                                    div()
                                        .size(px(16.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .flex_shrink_0()
                                        .child(session_logo_icon(s.logo.clone(), tokens.titlebar_fg))
                                }))
                                .child(if let Some(desktop) = &self.desktop {
                                    desktop.title_anchor()
                                } else {
                                    div().min_w_0().truncate().child(format!("{project} — {title}")).into_any_element()
                                })
                            }),
                    )
                    .children(self.render_titlebar_update(tokens, cx))
                    .when_some(panel_source, |bar, pane_id| {
                        bar.child(
                            div()
                                .id(("open-tool-panel", pane_id))
                                .debug_selector(|| "open-tool-panel".into())
                                .occlude()
                                .size(px(28.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .hover(|style| style.bg(tokens.titlebar_btn_hover))
                                .child(
                                    svg()
                                        .path("icons/panel-right.svg")
                                        .size(px(15.0))
                                        .text_color(tokens.titlebar_fg),
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.open_tool_panel(pane_id, window, cx);
                                    }),
                                ),
                        )
                    })
            .into_any_element()
    }

    /// A GPUI event ancestor for the native islands, plus app-owned overlays
    /// above the NSH surface. The layout beneath them belongs to NSH.
    fn desktop_event_area(
        &self,
        content: impl IntoElement,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let tokens = self.tokens(cx);
        let root = div()
            .id("app-root")
            .relative()
            .flex()
            .size_full()
            .bg(tokens.window_bg)
            .text_color(tokens.text_primary)
            .child(self.sidebar_resize_events(cx))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.shortcuts_ui.consumed {
                    return;
                }
                let keystroke = &event.keystroke;
                if this.bot_form.is_some() {
                    if keystroke.key == "escape" {
                        if let Some(pane_id) = this.open_agent_auth_pane() {
                            this.close_agent_auth(pane_id, window, cx);
                        } else {
                            this.close_bot_form(window, cx);
                        }
                        cx.stop_propagation();
                    }
                    return;
                }
                if this.sidebar_custom_snooze_key(keystroke.key.as_str(), window, cx) {
                    return;
                }
                if this.sidebar_thread_rename_handles_key(keystroke.key.as_str(), window, cx) {
                    return;
                }
                let undo_modifier = if cfg!(target_os = "macos") {
                    keystroke.modifiers.platform
                } else {
                    keystroke.modifiers.control
                };
                if keystroke.key == "z" && !keystroke.modifiers.shift && undo_modifier
                    && this.sidebar_snooze_undo.is_some()
                    && this.sidebar_contains_focus(window, cx)
                    && !this.sidebar_search_focused(window, cx)
                {
                    this.undo_sidebar_snooze(cx);
                    cx.stop_propagation();
                    return;
                }

                if keystroke.key == "escape" && this.system_monitor_open {
                    this.system_monitor_open = false;
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }

                if this.renaming_project.is_some() {
                    if keystroke.key == "escape" {
                        this.cancel_renaming_project(cx);
                        if let Some(picker) = this.sidebar_project_picker.as_ref() {
                            picker.input.update(cx, |state, cx| state.focus(window, cx));
                        }
                        cx.stop_propagation();
                    }
                    return;
                }

                if keystroke.key == "escape"
                    && let Some(menu) = this.sidebar_thread_menu.as_ref()
                {
                    if let Some(focus) = menu.previous_focus.clone() {
                        window.focus(&focus, cx);
                    }
                    this.close_sidebar_thread_menu(cx);
                    cx.stop_propagation();
                    return;
                }
                if keystroke.key == "escape"
                    && (this.sidebar_project_picker.is_some() || this.sidebar_folder_menu.is_some())
                {
                    this.close_sidebar_project_picker(window, cx);
                    this.close_sidebar_thread_menu(cx);
                    cx.stop_propagation();
                    return;
                }
                if keystroke.key == "escape" && this.sidebar_contains_focus(window, cx)
                    && !this.sidebar_selection.members.is_empty()
                {
                    this.sidebar_selection = SidebarSelection::default();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if let Some(mode) = this.sidebar_project_picker.as_ref().map(|picker| picker.mode) {
                    let query = this.sidebar_project_picker_query(cx);
                    let count = match mode {
                        SidebarProjectPickerMode::NewSession | SidebarProjectPickerMode::TerminalProject { .. } => {
                            this.project_picker_session_matches(mode, &query).count()
                        }
                        SidebarProjectPickerMode::Scope => {
                            this.scope_project_matches(&query).count()
                        }
                    };
                    match keystroke.key.as_str() {
                        "up" | "down" => {
                            if let Some(picker) = this.sidebar_project_picker.as_mut() {
                                let last = count.saturating_sub(1);
                                picker.selected = if keystroke.key == "down" {
                                    (picker.selected + 1).min(last)
                                } else {
                                    picker.selected.min(last).saturating_sub(1)
                                };
                                picker.scroll.scroll_to_item(picker.selected);
                            }
                            cx.stop_propagation();
                            cx.notify();
                            return;
                        }
                        "enter" if this.sidebar_project_picker_focused(window, cx) => {
                            let selected = this
                                .sidebar_project_picker
                                .as_ref()
                                .map(|picker| picker.selected)
                                .unwrap_or(0);
                            match mode {
                                SidebarProjectPickerMode::NewSession | SidebarProjectPickerMode::TerminalProject { .. } => {
                                    let target =
                                        this.project_picker_session_matches(mode, &query).nth(selected);
                                    if let Some(target) = target {
                                        this.choose_project_picker_session(mode, target, window, cx);
                                    }
                                }
                                SidebarProjectPickerMode::Scope => {
                                    let target = this.scope_project_matches(&query).nth(selected);
                                    if let Some(target) = target {
                                        this.choose_scope_target(
                                            target,
                                            keystroke.modifiers.shift,
                                            window,
                                            cx,
                                        );
                                    }
                                }
                            }
                            cx.stop_propagation();
                            return;
                        }
                        _ => return,
                    }
                }
                if this.sidebar_search_handles_key(&keystroke.key, window, cx) {
                    return;
                }

                if this.compact_sidebar_open && keystroke.key == "escape" {
                    this.toggle_sidebar(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if this.image_viewer.is_some() {
                    if keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.image_viewer = None;
                        cx.notify();
                    }
                    return;
                }
                if let Some(pane_id) = this.open_agent_auth_pane() {
                    if keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.close_agent_auth(pane_id, window, cx);
                    }
                    return;
                }

                if this.active_view != ActiveView::Workspace
                    || this.renaming_project.is_some()
                    || this.history_search.is_some()
                {
                    return;
                }

                // Handle paste shortcuts that weren't consumed by a bound action,
                // such as paste in the terminal grid.
                let key = keystroke.key.as_str();
                let is_paste = ((key == "v" || key == "V")
                    && (keystroke.modifiers.control || keystroke.modifiers.platform)
                    && !keystroke.modifiers.alt)
                    || (key == "insert" && keystroke.modifiers.shift);
                if !is_paste {
                    return;
                }

                #[cfg(embedded_browser)]
                if this.focused_browser_pane(window, cx).is_some() {
                    return;
                }

                let Some(pane_id) = this.focused_pane_id else {
                    return;
                };
                // Full-screen programs (vim, less, htop) own the keyboard;
                // don't turn their Ctrl+V into an attachment.
                if this
                    .pane_ref(pane_id)
                    .is_some_and(|pane| pane.terminal.read(cx).is_alt_screen()
                        || pane.terminal.read(cx).focus_handle().is_focused(window))
                {
                    return;
                }
                if this.attach_image_from_clipboard(pane_id, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(content)
            .when(self.workspace_accepts_drop(_window, cx), |root| {
                root.child(Self::desktop_file_drop_target(cx).absolute().inset_0())
            });
        #[cfg(test)]
        let root = if self.desktop.is_none() {
            root.children(crate::native_shell::Overlays::new(self, crate::native_shell::Page::Workspace)
                .visible().map(|slot| slot.render(self, _window, cx)))
        } else { root };
        self.sidebar_tooltip_area(root)
    }

    fn sidebar_resize_events(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let move_state = cx.weak_entity();
        let release_state = move_state.clone();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                // Native islands occlude the parent hitbox, so drag capture
                // must stay at window scope until the pointer is released.
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase.capture() && move_state.read_with(cx, |s, _| s.sidebar_resizing).unwrap_or(false) {
                        let _ = move_state.update(cx, |s, cx| s.on_sidebar_resize_move(event, window, cx));
                    }
                });
                window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, _, cx| {
                    if phase.capture() && event.button == MouseButton::Left
                        && release_state.read_with(cx, |s, _| s.sidebar_resizing).unwrap_or(false)
                    {
                        let _ = release_state.update(cx, |s, cx| s.finish_sidebar_resize(cx));
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }

    fn workspace_accepts_drop(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.active_view == ActiveView::Workspace
            && self.compact_sidebar_width(window) <= px(0.0)
            && self.sidebar_project_picker.is_none()
            && self.sidebar_custom_snooze.is_none()
            && self.bot_form.is_none()
            && self.terminal_context_menu.is_none()
            && self.history_search.is_none()
            && self.image_viewer.is_none()
            && self.open_agent_auth_pane().is_none()
            && !window.has_active_dialog(cx)
    }

    fn desktop_file_drop_target(cx: &Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id("shob-external-file-drop")
            .debug_selector(|| "shob-window-file-drop".into())
            .can_drop(|value, _, _| {
                value.downcast_ref::<ExternalPaths>()
                    .is_some_and(|paths| paths.paths().iter().any(|path| path.is_file()))
            })
            .on_drop::<ExternalPaths>(cx.listener(|this, paths, window, cx| {
                if !this.workspace_accepts_drop(window, cx) {
                    return;
                }
                let position = window.mouse_position();
                let pane = this.composer_drop_bounds.borrow().iter().rev()
                    .find_map(|(pane, bounds)| bounds.contains(&position).then_some(*pane));
                if let Some(pane) = pane {
                    this.drop_external_files_on_pane(pane, paths, window, cx);
                } else {
                    this.drop_external_files(paths, window, cx);
                }
            }))
    }

    // Widget tests use a synchronous harness; native_shell.rs tests the real host.
    #[cfg(test)]
    fn test_only_desktop_layout(
        &mut self,
        layout: crate::native_shell::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use crate::native_shell::Page;
        let content = match layout.page {
            Page::Splash => div().id("startup-splash").size_full().flex().items_center().justify_center()
                .bg(layout.background)
                .child(gpui::img("shob.png").w(px(96.0)).h(px(96.0))).into_any_element(),
            Page::Settings => self.render_settings_page(window, cx).into_any_element(),
            Page::Workspace => {
                let tokens = self.tokens(cx);
                let sidebar = (layout.sidebar_width > 0.0).then(|| div()
                    .w(px(layout.sidebar_width)).h_full().flex_shrink_0()
                    .child(self.render_docked_sidebar(window, cx)));
                let titlebar = self.render_workspace_titlebar(window, cx);
                let panes = self.render_workspace_panes(window, cx);
                let content = div().flex().size_full().children(sidebar).child(
                    div().flex().flex_col().flex_1().h_full().min_w_0().overflow_hidden()
                        .child(titlebar)
                        .child(div().flex().flex_col().flex_1().size_full().bg(layout.background)
                            .overflow_hidden().p(px(4.0))
                            .child(div().flex().flex_col().size_full().child(panes))),
                );
                let content = content
                    .relative()
                    .when(layout.sidebar_width <= 0.0 && layout.drawer_width <= 0.0, |root| {
                        root.child(self.render_collapsed_toolbar(cx).absolute().top_0().left_0())
                    })
                    .when(layout.drawer_width > 0.0, |root| {
                        root.child(div().absolute().inset_0().flex().bg(layout.scrim)
                            .child(div().h_full().w(px(layout.drawer_width)).flex_shrink_0()
                                .occlude().child(self.render_sidebar(tokens, window.is_a11y_active(), cx)))
                            .child(div().flex_1().h_full().child(self.render_sidebar_drawer_dismiss(cx))))
                    });
                self.desktop_event_area(content, window, cx)
            }
        };
        div().size_full().pt(px(layout.title_inset)).bg(layout.title_background)
            .child(content).into_any_element()
    }

}

/// How many non-empty screen lines `SHOB_STATUS_DEBUG` prints per terminal.
const DEBUG_SCREEN_LINES: usize = 14;

/// Sidebar form of a session title: full text up to 160 chars, then an ellipsis.
/// Uses `char_indices().nth(160)` so short titles cost one pass that stops at
/// the end — unlike `chars().count()`, which always scans the whole string —
/// and is cached on the session so rendering never recomputes it.
fn truncate_title(title: &SharedString) -> SharedString {
    match title.as_str().char_indices().nth(160) {
        Some((idx, _)) => SharedString::from(format!("{}...", &title.as_str()[..idx])),
        None => title.clone(),
    }
}

/// SVG icons follow the current theme; raster agent logos keep their own colors.
fn session_logo_icon(logo: SharedString, color: Hsla) -> gpui::AnyElement {
    if logo.ends_with(".svg") {
        svg()
            .path(logo)
            .size(px(14.0))
            .text_color(color)
            .into_any_element()
    } else {
        gpui::img(logo)
            .size(px(14.0))
            .rounded(px(2.0))
            .into_any_element()
    }
}

/// Cheap, stable fingerprint of what is on screen, used to tell whether the
/// user has already looked at a finished/failed terminal.
fn screen_fingerprint(lines: &[String], title: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    lines.hash(&mut hasher);
    title.hash(&mut hasher);
    hasher.finish()
}

/// How alerts and the Agents list name a pane: its agent app first, else a
/// meaningful title, else a neutral fallback.
fn pane_agent_name(pane: &TerminalPane) -> String {
    if let Some(app) = &pane.app {
        return app.to_string();
    }
    let title = pane.display_title.trim();
    if !title.is_empty() && !title.starts_with("terminal ") {
        return title.to_string();
    }
    "An agent".to_string()
}
