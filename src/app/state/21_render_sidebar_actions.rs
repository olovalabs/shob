fn sidebar_input(state: &Entity<InputState>, tokens: ThemeTokens) -> Input {
    Input::new(state).colors(gpui_component::input::InputColors {
        foreground: tokens.sidebar_fg,
        placeholder: tokens.sidebar_muted,
        caret: tokens.ring,
        selection: tokens.ring.opacity(0.25),
    })
}

fn sidebar_reveal_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    showing_all: bool,
    tokens: ThemeTokens,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .role(gpui::Role::Button)
        .tab_index(0)
        .h(px(36.0))
        .flex_none()
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .px(px(10.0))
        .rounded(px(6.0))
        .text_sm()
        .text_color(tokens.sidebar_muted)
        .cursor_pointer()
        .hover(move |row| row.bg(tokens.sidebar_item_hover).text_color(tokens.sidebar_fg))
        .focus_visible(move |row| row.bg(tokens.sidebar_item_hover).text_color(tokens.sidebar_fg))
        .child(
            div()
                .debug_selector(|| "sidebar-reveal-content".into())
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(svg()
                    .path(if showing_all {
                        "ui_icons/chevron-up.svg"
                    } else {
                        "icons/chevron-down.svg"
                    })
                    .size(px(16.0))
                    .flex_shrink_0()
                    .text_color(tokens.sidebar_icon))
                .child(label.into()),
        )
}

impl AppState {
    fn render_sidebar_toggle(
        &self,
        open: bool,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = if open { "sidebar-toggle-btn" } else { "terminal-sidebar-toggle-btn" };
        let label = "Toggle main sidebar";
        let button = sidebar_icon_action(id, "icons/panel-left.svg", "Toggle main sidebar", false, tokens)
            .aria_expanded(open)
            .on_click(cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx)));
        self.sidebar_tooltip(button, id, label, SidebarTooltipSide::Bottom, tokens, cx)
    }

    fn navigation_target(&self, backwards: bool) -> Option<(usize, usize, usize)> {
        let len = self.navigation_history.len();
        let mut positions = (0..len).filter_map(|offset| {
            if backwards {
                self.navigation_position.checked_sub(offset + 1)
            } else {
                self.navigation_position
                    .checked_add(offset + 1)
                    .filter(|&position| position < len)
            }
        });
        positions.find_map(|position| {
            let id = self.navigation_history[position];
            self.projects
                .iter()
                .enumerate()
                .find_map(|(project_idx, project)| {
                    project
                        .sessions
                        .iter()
                        .position(|session| session.id == id)
                        .map(|session_idx| (position, project_idx, session_idx))
                })
        })
    }

    fn render_navigation_buttons(&self, tokens: ThemeTokens, cx: &mut Context<Self>) -> gpui::Div {
        let mut buttons = div().flex().items_center();
        for (backwards, id, icon, title) in [
            (true, "navigation-back", "icons/arrow-left.svg", "Go back"),
            (
                false,
                "navigation-forward",
                "icons/arrow-right.svg",
                "Go forward",
            ),
        ] {
            let target = self.navigation_target(backwards);
            let mut button = sidebar_icon_action(id, icon, title, false, tokens)
                .when(target.is_none(), |button| button.opacity(0.45));
            if let Some((position, project_idx, session_idx)) = target {
                button = button.on_click(cx.listener(move |this, _, window, cx| {
                    this.navigation_position = position;
                    this.select_session(project_idx, session_idx, window, cx);
                }));
            }
            buttons = buttons.child(self.sidebar_tooltip(button, id, title, SidebarTooltipSide::Bottom, tokens, cx));
        }
        buttons
    }

    fn render_new_thread_button(
        &self,
        id: &'static str,
        tooltip_side: SidebarTooltipSide,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = sidebar_icon_action(id, "icons/square-pen.svg", "New thread", false, tokens)
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
                this.handle_sidebar_new_session(event.modifiers().shift, window, cx);
            }));
        let tooltip = if self.projects.len() > 1 {
            "New thread\nNew thread in current project: Shift+click"
        } else {
            "New thread"
        };
        self.sidebar_tooltip(button, id, tooltip, tooltip_side, tokens, cx)
    }

    fn render_sidebar_actions(
        &self,
        tokens: ThemeTokens,
        accessible: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let picker_mode = self
            .sidebar_project_picker
            .as_ref()
            .map(|picker| picker.mode);
        let scoped = self.sidebar_scope_indices();
        let search_query = self.sidebar_search_query(cx);
        self.sidebar_navigation_begin(!search_query.is_empty(), accessible);
        if !search_query.is_empty() {
            self.reset_sidebar_motion();
        }
        let scope_open = picker_mode == Some(SidebarProjectPickerMode::Scope);
        let mut controls = div().flex().flex_shrink_0().items_center();
        if !self.projects.is_empty() {
            let label: SharedString = if scoped.is_empty() {
                "Projects".into()
            } else {
                format!(
                    "Projects: {}",
                    scoped
                        .iter()
                        .map(|&index| self.projects[index].name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
                .into()
            };
            let button = sidebar_icon_action(
                "sidebar-project-filter",
                "icons/folder-plus.svg",
                "Projects",
                scope_open,
                tokens,
            )
            .group("sidebar-project-filter")
            .when(!scoped.is_empty(), |button| {
                let icon_size = px(if scoped.len() == 1 { 16.0 } else { 14.0 });
                button.relative().child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(5.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(if scope_open { tokens.sidebar_item_active } else { tokens.sidebar_bg })
                        .group_hover("sidebar-project-filter", move |style| style.bg(tokens.sidebar_icon_btn_hover))
                        .children(scoped.iter().take(2).enumerate().map(|(slot, &index)| {
                            div()
                                .when(slot > 0, |icon| icon.ml(px(-4.0)))
                                .child(project_favicon(&self.projects[index], tokens, icon_size))
                        })),
                )
            })
            .aria_label(label.clone())
            .aria_expanded(scope_open)
            .on_click(cx.listener(|this, _, window, cx| {
                if this.sidebar_project_picker.as_ref().is_some_and(|picker| {
                    picker.mode == SidebarProjectPickerMode::Scope
                }) {
                    this.close_sidebar_project_picker(window, cx);
                } else {
                    this.open_sidebar_project_picker(SidebarProjectPickerMode::Scope, window, cx);
                }
            }));
            controls = controls.child(self.sidebar_tooltip(
                button, "sidebar-project-filter", label, SidebarTooltipSide::Top, tokens, cx,
            ));
        }
        controls = controls.child(self.render_new_thread_button(
            "sidebar-new-thread",
            SidebarTooltipSide::Top,
            tokens,
            cx,
        ));
        let mut sidebar = div()
            .id("sidebar-actions")
            .debug_selector(|| "sidebar-actions".into())
            .relative()
            .flex()
            .flex_col()
            .h_full()
            .w_full()
            .flex_shrink_0()
            .child(
                div()
                    .h(SIDEBAR_CHROME_HEIGHT)
                    .w_full()
                    .flex()
                    .items_center()
                    .pl(px(9.0))
                    .pr(px(12.0))
                    .gap(px(4.0))
                    .child(self.render_sidebar_toggle(true, tokens, cx))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child("Shob"),
                    )
                    .child(self.render_navigation_buttons(tokens, cx)),
            )
            .child(
                div()
                    .id("sidebar-header")
                    .debug_selector(|| "sidebar-header".into())
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(8.0))
                    .py(px(8.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("sidebar-search")
                            .role(gpui::Role::Group)
                            .aria_label("Search threads")
                            .debug_selector(|| "sidebar-search".into())
                            .flex_1()
                            .h(px(32.0))
                            .min_w_0()
                            .gap(px(8.0))
                            .flex()
                            .items_center()
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .hover(move |style| style.bg(tokens.sidebar_item_hover))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .cursor(CursorStyle::IBeam)
                                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                                        this.open_sidebar_search(window, cx);
                                    }))
                                    .child(
                                        svg()
                                            .path("ui_icons/search.svg")
                                            .size(px(16.0))
                                            .text_color(tokens.sidebar_icon),
                                    ),
                            )
                            .child(
                                div()
                                    .id("sidebar-search-field")
                                    .debug_selector(|| "sidebar-search-field".into())
                                    .flex_1()
                                    .min_w_0()
                                    .when_some(self.sidebar_search.as_ref(), |parent, search| {
                                        parent.child(
                                            sidebar_input(&search.input, tokens)
                                                .appearance(false)
                                                .px(px(0.0))
                                                .text_sm()
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .cleanable(true),
                                        )
                                    }),
                            ),
                    )
                    .child(controls),
            );

        sidebar = sidebar.child(
            div()
                .id("sidebar-thread-list")
                .debug_selector(|| "sidebar-thread-list".into())
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .px(px(8.0))
                .when(search_query.is_empty(), |list| {
                    list.overflow_y_scroll().track_scroll(&self.sidebar_inbox_scroll)
                        .child(self.render_sidebar_inbox(tokens, cx))
                })
                .when(!search_query.is_empty(), |list| {
                    list.child(self.render_sidebar_search_results(&search_query, tokens, cx))
                }),
        );
        sidebar = sidebar.child(self.render_sidebar_footer(tokens, cx));
        if self.system_monitor_open {
            sidebar = sidebar.child(deferred(self.render_system_monitor(cx)).priority(101));
        }
        sidebar = sidebar.when(self.sidebar_thread_menu.is_some(), |this| {
            this.child(deferred(self.render_sidebar_thread_menu_overlay(tokens, cx)).priority(100))
        });
        sidebar = sidebar.when(self.sidebar_folder_menu.is_some(), |this| {
            this.child(deferred(self.render_sidebar_folder_menu(tokens, cx)).priority(100))
        });
        self.sidebar_navigation_finish();
        sidebar
    }

    fn render_project_picker_modal(
        &self,
        picker: &SidebarProjectPicker,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let tokens = self.tokens(cx);
        let top = (window.viewport_size().height * 0.08).clamp(px(16.0), px(64.0));
        let query = self.sidebar_project_picker_query(cx);
        let (modal_id, search_id, close_id, hints_id, section_title, list, hints) =
            match picker.mode {
                SidebarProjectPickerMode::NewSession => (
                    "new-session-project-modal",
                    "new-session-project-search",
                    "new-session-project-close",
                    "new-session-project-hints",
                    "Projects and actions",
                    self.render_new_session_project_list(picker, &query, tokens, cx),
                    vec![
                        (&["↑", "↓"][..], "Navigate"),
                        (&["Enter"][..], "Select"),
                        (&["Esc"][..], "Close"),
                    ],
                ),
                SidebarProjectPickerMode::TerminalProject { reuse_existing } => (
                    "terminal-project-modal",
                    "terminal-project-search",
                    "terminal-project-close",
                    "terminal-project-hints",
                    if reuse_existing { "Switch terminal project" } else { "Open terminal in" },
                    self.render_new_session_project_list(picker, &query, tokens, cx),
                    vec![
                        (&["↑", "↓"][..], "Navigate"),
                        (&["Enter"][..], "Select"),
                        (&["Esc"][..], "Close"),
                    ],
                ),
                SidebarProjectPickerMode::Scope => (
                    "sidebar-project-picker",
                    "sidebar-project-picker-search",
                    "sidebar-project-picker-close",
                    "sidebar-project-picker-hints",
                    "Filter sidebar to",
                    self.render_scope_project_list(picker, &query, tokens, cx),
                    vec![
                        (&["↑", "↓"][..], "Navigate"),
                        (&["Enter"][..], "Select"),
                        (&["Shift", "Click"][..], "Multi-select"),
                        (&["Esc"][..], "Close"),
                    ],
                ),
            };
        let hint_elements = hints.into_iter().map(|(keys, label)| {
            div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(
                    div()
                        .flex()
                        .gap(px(3.0))
                        .children(keys.iter().map(|&key| {
                            div()
                                .min_w(px(18.0))
                                .px(px(4.0))
                                .rounded(px(4.0))
                                .bg(tokens.text_primary.opacity(0.08))
                                .text_color(tokens.text_primary)
                                .text_center()
                                .child(key)
                        })),
                )
                .child(label)
        });
        div()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_start()
            .pt(top)
            .pb(px(12.0))
            .bg(tokens.window_bg.opacity(0.64))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_sidebar_project_picker(window, cx)),
            )
            .child(
                div()
                    .id(modal_id)
                    .debug_selector(move || modal_id.into())
                    .w(px(560.0))
                    .max_w(relative(0.94))
                    .max_h(relative(1.0))
                    .occlude()
                    .rounded(px(14.0))
                    .border_1()
                    .border_color(tokens.border)
                    .bg(tokens.card_bg)
                    .shadow_lg()
                    .themed_shadow(cx)
                    .flex()
                    .flex_col()
                    .tab_group()
                    .child(
                        div()
                            .debug_selector(move || search_id.into())
                            .flex()
                            .flex_none()
                            .items_center()
                            .h(px(46.0))
                            .pr(px(12.0))
                            .border_b_1()
                            .border_color(tokens.border_subtle)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        Input::new(&picker.input)
                                            .w_full()
                                            .px(px(15.0))
                                            .appearance(false)
                                            .prefix(
                                                svg()
                                                    .path("ui_icons/search.svg")
                                                    .size(px(14.0))
                                                    .flex_none()
                                                    .text_color(tokens.text_secondary),
                                            ),
                                    ),
                            )
                            .child(
                                sidebar_icon_button(
                                    close_id,
                                    "icons/x.svg",
                                    13.0,
                                    &tokens,
                                    cx.listener(|this, _, window, cx| {
                                        this.close_sidebar_project_picker(window, cx);
                                    }),
                                )
                                .debug_selector(move || close_id.into())
                                .tooltip(|window, cx| {
                                    gpui_component::tooltip::Tooltip::new("Close project picker")
                                        .build(window, cx)
                                }),
                            ),
                    )
                    .child(
                        div()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .px(px(8.0))
                            .py(px(6.0))
                            .child(
                                div()
                                    .flex_none()
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(tokens.text_secondary)
                                    .child(section_title),
                            )
                            .child(list),
                    )
                    .child(
                        div()
                            .debug_selector(move || hints_id.into())
                            .flex()
                            .flex_none()
                            .flex_wrap()
                            .items_center()
                            .gap(px(12.0))
                            .px(px(16.0))
                            .py(px(9.0))
                            .border_t_1()
                            .border_color(tokens.border_subtle)
                            .text_xs()
                            .line_height(px(18.0))
                            .text_color(tokens.text_secondary)
                            .children(hint_elements),
                    ),
            )
    }

    fn render_new_session_project_list(
        &self,
        picker: &SidebarProjectPicker,
        query: &str,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let mode = picker.mode;
        let terminal_picker = matches!(mode, SidebarProjectPickerMode::TerminalProject { .. });
        let matching: Vec<_> = self.project_picker_session_matches(mode, query).collect();
        let selected = picker.selected.min(matching.len().saturating_sub(1));
        let mut list = div()
            .id("new-session-project-list")
            .min_h_0()
            .w_full()
            .max_h(px(320.0))
            .overflow_y_scroll()
            .track_scroll(&picker.scroll)
            .flex()
            .flex_col()
            .gap(px(2.0));
        for (index, &target) in matching.iter().enumerate() {
            let (project, label, icon) = match target {
                NewSessionTarget::Project(index) => {
                    let project = &self.projects[index];
                    (
                        Some(project),
                        project.name.clone(),
                        project_favicon(project, tokens, px(18.0)).into_any_element(),
                    )
                }
                NewSessionTarget::NoProject => (
                    None,
                    if terminal_picker { "Scratch terminal".into() } else { NO_PROJECT_LABEL.into() },
                    no_project_icon(px(18.0), tokens.text_secondary).into_any_element(),
                ),
                NewSessionTarget::CreateBot => (
                    None,
                    CREATE_BOT_LABEL.into(),
                    svg()
                        .path("icons/bot.svg")
                        .size(px(18.0))
                        .text_color(tokens.text_secondary)
                        .into_any_element(),
                ),
                NewSessionTarget::Terminal => (
                    None,
                    NEW_SESSION_TERMINAL_LABEL.into(),
                    svg()
                        .path("icons/terminal.svg")
                        .size(px(18.0))
                        .text_color(tokens.text_secondary)
                        .into_any_element(),
                ),
            };
            let highlighted = index == selected;
            list = list.child(
                div()
                    .id(match target {
                        NewSessionTarget::Project(index) => {
                            ElementId::from(("new-session-project", index + 1))
                        }
                        NewSessionTarget::NoProject => "new-session-no-project".into(),
                        NewSessionTarget::CreateBot => "new-session-create-bot".into(),
                        NewSessionTarget::Terminal => "new-session-terminal".into(),
                    })
                    .role(gpui::Role::Button)
                    .aria_label(label.clone())
                    .aria_selected(highlighted)
                    .when(target == NewSessionTarget::NoProject, |row| {
                        row.debug_selector(move || {
                            if terminal_picker { "new-scratch-terminal" } else { "new-session-no-project" }.into()
                        })
                    })
                    .when(terminal_picker && matches!(target, NewSessionTarget::Project(_)), |row| {
                        row.debug_selector(move || format!("terminal-project-choice-{index}"))
                    })
                    .when(target == NewSessionTarget::CreateBot, |row| {
                        row.debug_selector(|| "new-session-create-bot".into())
                    })
                    .when(target == NewSessionTarget::Terminal, |row| {
                        row.debug_selector(|| "new-session-terminal".into())
                    })
                    .w_full()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.0))
                    .when(highlighted, |row| row.bg(tokens.sidebar_item_active))
                    .when(!highlighted, |row| row.hover(|row| row.bg(tokens.sidebar_item_hover)))
                    .cursor(CursorStyle::PointingHand)
                    .child(icon)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_sm()
                                    .line_height(px(18.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .truncate()
                                    .child(label),
                            )
                            .when_some(project, |column, project| {
                                column.child(
                                    div()
                                        .text_xs()
                                        .line_height(px(16.0))
                                        .text_color(tokens.text_secondary)
                                        .truncate()
                                        .child(project.path.to_string_lossy().into_owned()),
                                )
                            }),
                    )
                    .when(target == NewSessionTarget::Project(self.active_project_idx), |row| {
                        row.child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(tokens.text_secondary)
                                .child("Current"),
                        )
                    })
                    .when(!terminal_picker && target == NewSessionTarget::NoProject, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(tokens.text_secondary)
                                .child(NO_PROJECT_SHORTCUT),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_project_picker_session(mode, target, window, cx);
                    })),
            );
        }
        if matching.is_empty() {
            list = list.child(
                div()
                    .debug_selector(|| "new-session-project-empty".into())
                    .p(px(12.0))
                    .text_sm()
                    .text_color(tokens.text_secondary)
                    .child(if terminal_picker { "No matching projects" } else { "No matching projects or actions" }),
            );
        }
        list
    }

    fn render_scope_project_list(
        &self,
        picker: &SidebarProjectPicker,
        query: &str,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let scoped = self.sidebar_scope_indices();
        let matching: Vec<_> = self.scope_project_matches(query).collect();
        let selected = picker.selected.min(matching.len().saturating_sub(1));
        let mut list = div()
            .id("sidebar-project-picker-list")
            .min_h_0()
            .w_full()
            .max_h(px(320.0))
            .overflow_y_scroll()
            .track_scroll(&picker.scroll)
            .flex()
            .flex_col()
            .gap(px(2.0));
        for (index, &target) in matching.iter().enumerate() {
            let highlighted = index == selected;
            let row = match target {
                ScopePickerTarget::AllProjects => {
                    let active = scoped.is_empty();
                    self.scope_modal_row(
                        "sidebar-project-picker-all".into(),
                        "sidebar-project-picker-row",
                        "All projects",
                        None,
                        svg()
                            .path("icons/list-filter.svg")
                            .size(px(18.0))
                            .flex_none()
                            .text_color(tokens.text_secondary)
                            .into_any_element(),
                        highlighted,
                        active,
                        None,
                        gpui::Role::Button,
                        None,
                        tokens,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_scope_target(target, false, window, cx);
                    }))
                }
                ScopePickerTarget::Project(project_idx) => {
                    let project = &self.projects[project_idx];
                    let project_id = (!project.projectless).then_some(project.id);
                    let active = scoped.contains(&project_idx);
                    let subtitle = (!project.projectless)
                        .then(|| project.path.to_string_lossy().into_owned());
                    let row = self.scope_modal_row(
                        ElementId::from(("sidebar-project-picker-project", project.id)),
                        "sidebar-project-picker-row",
                        project.name.clone(),
                        subtitle,
                        project_favicon(project, tokens, px(18.0)).into_any_element(),
                        highlighted,
                        active,
                        project_id,
                        gpui::Role::Button,
                        None,
                        tokens,
                        cx,
                    );
                    let is_renaming = project_id.is_some_and(|id| {
                        self.renaming_project
                            .as_ref()
                            .is_some_and(|rename| rename.project_id == id)
                    });
                    if is_renaming {
                        row
                    } else {
                        row.on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                            this.choose_scope_target(target, event.modifiers().shift, window, cx);
                        }))
                    }
                }
                ScopePickerTarget::AddProject => self
                    .scope_modal_row(
                        "sidebar-add-project".into(),
                        "sidebar-add-project",
                        "Add project",
                        None,
                        svg()
                            .path("icons/folder-plus.svg")
                            .size(px(18.0))
                            .flex_none()
                            .text_color(tokens.text_secondary)
                            .into_any_element(),
                        highlighted,
                        false,
                        None,
                        gpui::Role::Button,
                        None,
                        tokens,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_scope_target(target, false, window, cx);
                    })),
                ScopePickerTarget::ProjectFolders | ScopePickerTarget::MultilineFolderRows => {
                    let (id, label, active) = match target {
                        ScopePickerTarget::ProjectFolders => (
                            "sidebar-project-folders-option",
                            "Project folders",
                            self.settings.sidebar.project_folders,
                        ),
                        ScopePickerTarget::MultilineFolderRows => (
                            "sidebar-project-multiline-option",
                            "Multi-line folder rows",
                            self.settings.sidebar.multiline_folder_rows,
                        ),
                        _ => unreachable!(),
                    };
                    self.scope_modal_row(
                        id.into(),
                        id,
                        label,
                        None,
                        div()
                            .size(px(18.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(active, |slot| {
                                slot.child(
                                    svg()
                                        .path("icons/status-check.svg")
                                        .size(px(14.0))
                                        .text_color(tokens.text_secondary),
                                )
                            })
                            .into_any_element(),
                        highlighted,
                        false,
                        None,
                        gpui::Role::CheckBox,
                        Some(if active {
                            gpui::Toggled::True
                        } else {
                            gpui::Toggled::False
                        }),
                        tokens,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_scope_target(target, false, window, cx);
                    }))
                }
            };
            list = list.child(row);
        }
        if matching.is_empty() {
            list = list.child(
                div()
                    .debug_selector(|| "sidebar-project-picker-empty".into())
                    .p(px(12.0))
                    .text_sm()
                    .text_color(tokens.text_secondary)
                    .child("No matching projects"),
            );
        }
        list
    }

    #[allow(clippy::too_many_arguments)]
    fn scope_modal_row(
        &self,
        id: ElementId,
        debug_id: &'static str,
        label: impl Into<SharedString>,
        subtitle: Option<String>,
        icon: AnyElement,
        highlighted: bool,
        active: bool,
        project_id: Option<usize>,
        role: gpui::Role,
        toggled: Option<gpui::Toggled>,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let label = label.into();
        let renaming = project_id.and_then(|id| {
            self.renaming_project
                .as_ref()
                .filter(|rename| rename.project_id == id)
        });
        let mut row = div()
            .id(id)
            .debug_selector(move || debug_id.into())
            .role(role)
            .aria_label(label.clone())
            .aria_selected(highlighted)
            .when_some(toggled, |row, toggled| row.aria_toggled(toggled))
            .w_full()
            .px(px(8.0))
            .py(px(6.0))
            .rounded(px(6.0))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.0))
            .when(highlighted, |row| row.bg(tokens.sidebar_item_active))
            .when(!highlighted, |row| row.hover(|row| row.bg(tokens.sidebar_item_hover)))
            .cursor(CursorStyle::PointingHand)
            .child(icon);
        if let Some(rename) = renaming {
            let input = rename.input.clone();
            let id = rename.project_id;
            row = row
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&input).appearance(false).cleanable(false)),
                )
                .child(sidebar_icon_button(
                    ("project-rename-save", id),
                    "icons/status-check.svg",
                    12.0,
                    &tokens,
                    cx.listener(move |this, _, window, cx| {
                        let name = input.read(cx).value();
                        this.finish_renaming_project(id, name, cx);
                        if let Some(picker) = this.sidebar_project_picker.as_ref() {
                            picker.input.update(cx, |state, cx| state.focus(window, cx));
                        }
                    }),
                ))
                .child(sidebar_icon_button(
                    ("project-rename-cancel", id),
                    "icons/x.svg",
                    12.0,
                    &tokens,
                    cx.listener(|this, _, window, cx| {
                        this.cancel_renaming_project(cx);
                        if let Some(picker) = this.sidebar_project_picker.as_ref() {
                            picker.input.update(cx, |state, cx| state.focus(window, cx));
                        }
                    }),
                ));
        } else {
            row = row
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_sm()
                                .line_height(px(18.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .truncate()
                                .child(label),
                        )
                        .when_some(subtitle, |column, subtitle| {
                            column.child(
                                div()
                                    .text_xs()
                                    .line_height(px(16.0))
                                    .text_color(tokens.text_secondary)
                                    .truncate()
                                    .child(subtitle),
                            )
                        }),
                )
                .when(active, |row| {
                    row.child(
                        svg()
                            .path("icons/status-check.svg")
                            .size(px(14.0))
                            .flex_none()
                            .text_color(tokens.text_secondary),
                    )
                });
            if let Some(id) = project_id {
                row = row
                    .child(
                        sidebar_icon_button(
                            ("project-rename", id),
                            "icons/square-pen.svg",
                            12.0,
                            &tokens,
                            cx.listener(move |this, _, window, cx| {
                                this.start_renaming_project(id, window, cx)
                            }),
                        )
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new("Rename project")
                                .build(window, cx)
                        }),
                    )
                    .child(
                        sidebar_icon_button(
                            ("project-remove", id),
                            "icons/x.svg",
                            12.0,
                            &tokens,
                            cx.listener(move |this, _, window, cx| {
                                if let Some(index) =
                                    this.projects.iter().position(|project| project.id == id)
                                {
                                    this.close_project(index, window, cx);
                                }
                            }),
                        )
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new("Remove project")
                                .build(window, cx)
                        }),
                    );
            }
        }
        row
    }

    fn render_sidebar_inbox(&self, tokens: ThemeTokens, cx: &mut Context<Self>) -> AnyElement {
        let groups = self.sidebar_thread_groups();
        let active_key = self.sidebar_active_thread_key();
        let now_ms = sidebar_now_ms();
        let folders = self.settings.sidebar.project_folders;
        let mut list = div()
            .w_full()
            .min_h(gpui::relative(1.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .pb(px(8.0))
            .gap(px(1.0));
        let dragging = cx.has_active_drag();
        if dragging {
            list = list.child(self.sidebar_drop_boundary("Pinned", SidebarSection::Pinned, tokens, cx));
        }
        for row in groups.pinned.iter().copied() {
            let item = self.render_sidebar_thread_card(row, active_key, now_ms, tokens, cx);
            list = list.child(self.sidebar_motion_row(item, self.sidebar_thread_id(row)));
        }
        if dragging {
            list = list.child(self.sidebar_drop_boundary("Active", SidebarSection::Active, tokens, cx));
        }
        if folders {
            let items = self.render_sidebar_project_folders(&groups.active, active_key, now_ms, tokens, cx);
            list = list.children(items);
        } else {
            for row in groups.active.iter().copied() {
                let item = self.render_sidebar_thread_card(row, active_key, now_ms, tokens, cx);
                list = list.child(self.sidebar_motion_row(item, self.sidebar_thread_id(row)));
            }
        }
        let all_active = self.projects.first()
            .is_some_and(|project| project.visible_session_count == usize::MAX);
        if !folders && (groups.hidden_active > 0 || all_active && groups.active.len() > SIDEBAR_ACTIVE_INITIAL_COUNT) {
            let label = if all_active {
                "Show less".into()
            } else {
                format!("Show {} more", groups.hidden_active)
            };
            let button = sidebar_reveal_row("sidebar-active-show-more", label, all_active, tokens)
                .debug_selector(|| "sidebar-active-show-more".into())
                .on_click(cx.listener(move |this, _, _, cx| {
                    let limit = if all_active { SIDEBAR_ACTIVE_INITIAL_COUNT } else { usize::MAX };
                    this.set_sidebar_active_visible_count(limit, cx);
                }));
            list = list.child(self.sidebar_nav_row(button, SidebarNavKey::More(None), None, cx));
        }
        if (!folders || self.projects.is_empty()) && groups.working_count == 0 && groups.pinned.is_empty() && groups.active.is_empty()
            && groups.snoozed.is_empty()
            && (groups.settled.is_empty() || !self.sidebar_scope_indices().is_empty())
        {
            list = list.child(self.render_sidebar_empty(!groups.settled.is_empty(), tokens, cx));
        }
        list = list.child(div().flex_1().min_h(px(8.0)));
        let mut shelves = u8::from(folders) << 6;
        if !folders && groups.working_count > 0 {
            let expanded = self.settings.sidebar.working_expanded;
            shelves |= 1 | (u8::from(expanded) << 1);
            let header = self.sidebar_shelf_header("sidebar-working-toggle", "Working", groups.working_count, expanded, tokens)
                .debug_selector(|| "sidebar-working-toggle".into())
                .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar_working(cx)));
            list = list.child(self.sidebar_nav_row(header, SidebarNavKey::Shelf("Working"), None, cx));
            for row in groups.working.iter().copied().filter(|row| expanded || row.revealed_active) {
                let item = self.render_sidebar_thread_card(row, active_key, now_ms, tokens, cx);
                list = list.child(self.sidebar_motion_row(item, self.sidebar_thread_id(row)));
            }
        }
        let has_threads = (folders && !self.projects.is_empty()) || groups.working_count > 0
            || !groups.pinned.is_empty() || !groups.active.is_empty() || !groups.snoozed.is_empty();
        for (shelf, rows, expanded) in [
            (SidebarShelf::Snoozed, groups.snoozed.as_slice(), self.settings.sidebar.snoozed_expanded),
            (SidebarShelf::Settled, groups.settled.as_slice(), self.settings.sidebar.settled_expanded),
        ] {
            if !rows.is_empty() || dragging || (shelf == SidebarShelf::Settled && has_threads) {
                let offset = if shelf == SidebarShelf::Snoozed { 2 } else { 4 };
                shelves |= (1 | (u8::from(expanded) << 1)) << offset;
                list = list.child(self.render_sidebar_shelf(
                    (shelf, expanded),
                    rows,
                    if shelf == SidebarShelf::Settled { groups.hidden_settled } else { 0 },
                    (active_key, now_ms),
                    tokens,
                    cx,
                ));
            }
        }
        self.sidebar_motion_list(list, !dragging, shelves, tokens, cx)
    }

    fn sidebar_drop_boundary(
        &self,
        label: &'static str,
        section: SidebarSection,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        div()
            .id(label)
            .h(px(24.0))
            .flex_none()
            .flex()
            .items_center()
            .rounded(px(6.0))
            .px(px(10.0))
            .text_xs()
            .text_color(tokens.sidebar_muted)
            .child(label)
            .drag_over::<SidebarThreadDrag>(move |row, _, _, _| row.bg(tokens.sidebar_item_active))
            .on_drop::<SidebarThreadDrag>(cx.listener(move |this, drag: &SidebarThreadDrag, _, cx| {
                cx.stop_propagation();
                this.drop_sidebar_threads(drag, section, None, cx);
            }))
    }

    fn render_sidebar_empty(
        &self,
        has_settled: bool,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let scoped = self.sidebar_scope_indices();
        let has_projects = !self.projects.is_empty();
        let label = if !has_projects {
            "No projects yet".into()
        } else if scoped.len() > 1 {
            if has_settled {
                "No active threads in these projects".into()
            } else {
                "No threads in these projects yet".into()
            }
        } else if let Some(&idx) = scoped.first() {
            if has_settled {
                format!("No active threads in {}", self.projects[idx].name)
            } else {
                format!("No threads in {} yet", self.projects[idx].name)
            }
        } else {
            "No threads yet".into()
        };
        div()
            .id("sidebar-search-empty")
            .debug_selector(|| "sidebar-search-empty".into())
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .py(px(24.0))
            .px(px(8.0))
            .text_xs()
            .text_center()
            .text_color(tokens.sidebar_muted)
            .child(label)
            .when(!has_projects || !scoped.is_empty(), |empty| {
                empty.child(
                    div()
                        .id("sidebar-empty-action")
                        .role(gpui::Role::Button)
                        .tab_index(0)
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(tokens.sidebar_border)
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(tokens.sidebar_muted)
                        .focus_visible(move |row| row.border_color(tokens.ring))
                        .hover(move |row| row.bg(tokens.sidebar_item_hover).text_color(tokens.sidebar_fg))
                        .cursor_pointer()
                        .when(!has_projects, |button| {
                            button.child(
                                svg()
                                    .path("icons/plus.svg")
                                    .size(px(12.0))
                                    .text_color(tokens.sidebar_icon),
                            )
                        })
                        .child(if has_projects { "Show all projects" } else { "Add project" })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if has_projects {
                                this.set_sidebar_project_scope(None, window, cx);
                            } else {
                                this.select_folder_and_add_project(window, cx);
                            }
                        })),
                )
            })
    }

    fn sidebar_shelf_header(
        &self,
        id: &'static str,
        title: &'static str,
        count: usize,
        expanded: bool,
        tokens: ThemeTokens,
    ) -> gpui::Stateful<Div> {
        div()
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(title)
            .aria_expanded(expanded)
            .tab_index(0)
            .h(px(32.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.0))
            .mx(px(2.0))
            .px(px(7.0))
            .rounded(px(6.0))
            .text_xs()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(tokens.sidebar_section_header)
            .border_1()
            .border_color(rgba(0))
            .focus_visible(move |row| row.border_color(tokens.ring))
            .cursor_pointer()
            .child(div().min_w_0().truncate().child(title))
            .child(div().flex_1().min_w(px(8.0)))
            .child(div().font_weight(gpui::FontWeight::NORMAL).child(count.to_string()))
            .child(
                svg()
                    .path(if expanded {
                        "icons/chevron-down.svg"
                    } else {
                        "icons/chevron-right.svg"
                    })
                    .size(px(12.0))
                    .text_color(tokens.sidebar_icon)
                    .flex_shrink_0(),
            )
    }

    fn render_sidebar_shelf(
        &self,
        (shelf, expanded): (SidebarShelf, bool),
        rows: &[SidebarThreadRef],
        hidden_settled: usize,
        (active_key, now_ms): (Option<(usize, usize)>, u64),
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (title, section) = match shelf {
            SidebarShelf::Snoozed => ("Snoozed", SidebarSection::Snoozed),
            SidebarShelf::Settled => ("Settled", SidebarSection::Settled),
        };
        let mut container = div()
            .id(match shelf {
                SidebarShelf::Snoozed => "sidebar-snoozed-shelf",
                SidebarShelf::Settled => "sidebar-settled-shelf",
            })
            .debug_selector(|| "sidebar-shelf".into())
            .w_full()
            .flex()
            .flex_col()
            .gap(px(1.0));
        let header = self.sidebar_shelf_header("sidebar-shelf-toggle", title, rows.len() + hidden_settled, expanded, tokens)
                    .drag_over::<SidebarThreadDrag>(move |row, _, _, _| row.bg(tokens.sidebar_item_active))
                    .on_drop::<SidebarThreadDrag>(cx.listener(move |this, drag: &SidebarThreadDrag, _, cx| {
                        cx.stop_propagation();
                        this.drop_sidebar_threads(drag, section, None, cx);
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_sidebar_shelf(shelf, cx)));
        container = container.child(self.sidebar_nav_row(header, SidebarNavKey::Shelf(title), None, cx));
        for row in rows.iter().copied().filter(|row| expanded || row.revealed_active) {
            let item = self.render_sidebar_thread_slim(row, active_key, now_ms, tokens, cx);
            container = container.child(self.sidebar_motion_row(item, self.sidebar_thread_id(row)));
        }
        if expanded && hidden_settled > 0 {
            let button = sidebar_reveal_row(
                "sidebar-settled-show-more",
                format!("Show {} more", hidden_settled.min(SIDEBAR_SETTLED_PAGE_COUNT)),
                false,
                tokens,
            )
            .debug_selector(|| "project-show-more".into())
            .on_click(cx.listener(move |this, _, _, cx| this.show_more_settled_threads(cx)));
            container = container.child(button);
        }
        container
    }
}
