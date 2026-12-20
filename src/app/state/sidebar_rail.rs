impl AppState {
    fn render_project_rail(&self, tokens: ThemeTokens, cx: &mut Context<Self>) -> Div {
        let mut icons = div()
            .id("sidebar-project-rail-scroll")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.0))
            .py(px(8.0));
        for index in self.sidebar_folder_order() {
            let project = &self.projects[index];
            let id = project.id;
            let active = index == self.active_project_idx;
            let dot = project
                .sessions
                .iter()
                .map(|session| session.status)
                .max_by_key(|status| status.rank())
                .and_then(|status| {
                    let color = match status {
                        SessionStatus::Blocked | SessionStatus::Error => tokens.block_failure,
                        SessionStatus::Done => tokens.block_success,
                        SessionStatus::Working => tokens.pane_border_focused,
                        _ => return None,
                    };
                    Some((status.label(), color))
                });
            let button = div()
                .id(("sidebar-rail-project", id))
                .debug_selector(move || format!("sidebar-rail-project-{id}"))
                .role(gpui::Role::Button)
                .aria_label(project.name.clone())
                .aria_selected(active)
                .tab_index(0)
                .relative()
                .size(px(36.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(10.0))
                .border_1()
                .border_color(rgba(0))
                .when(active, |button| {
                    button.bg(tokens.sidebar_item_active).border_color(tokens.pane_border_focused)
                })
                .focus_visible(move |button| button.border_color(tokens.ring))
                .hover(move |button| button.bg(tokens.sidebar_item_hover))
                .cursor_pointer()
                .child(project_favicon(project, tokens, px(26.0)))
                .when_some(dot, |button, (label, color)| {
                    button.aria_description(label).child(
                        div()
                            .debug_selector(move || format!("sidebar-rail-status-{id}"))
                            .absolute()
                            .top_0()
                            .right_0()
                            .size(px(9.0))
                            .rounded_full()
                            .border_1()
                            .border_color(tokens.sidebar_bg)
                            .bg(color),
                    )
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_rail_project(index, window, cx);
                }));
            icons = icons.child(self.sidebar_tooltip(
                button,
                ("sidebar-rail-project", id),
                project.name.clone(),
                SidebarTooltipSide::Right,
                tokens,
                cx,
            ));
        }
        let add = sidebar_icon_action("sidebar-rail-add", "icons/plus.svg", "Add project", false, tokens)
            .size(px(36.0))
            .flex_none()
            .rounded(px(10.0))
            .on_click(cx.listener(|this, _, window, cx| {
                this.select_folder_and_add_project(window, cx);
            }));
        div()
            .debug_selector(|| "sidebar-project-rail".into())
            .w(px(48.0))
            .h_full()
            .min_h_0()
            .flex_none()
            .border_r_1()
            .border_color(tokens.sidebar_border)
            .child(icons.child(self.sidebar_tooltip(
                add,
                "sidebar-rail-add",
                "Add project",
                SidebarTooltipSide::Right,
                tokens,
                cx,
            )))
    }

    fn render_rail_header(&self, tokens: ThemeTokens, cx: &mut Context<Self>) -> Div {
        let header = div()
            .debug_selector(|| "sidebar-rail-header".into())
            .w_full()
            .min_w_0()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .px(px(10.0))
            .py(px(8.0))
            .text_color(tokens.sidebar_fg);
        let Some(project) = self.projects.get(self.active_project_idx) else {
            return header;
        };
        let id = project.id;
        let renaming = self.renaming_project.as_ref().filter(|rename| rename.project_id == id);
        let mut details = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .truncate()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(if let Some(rename) = renaming {
                        sidebar_input(&rename.input, tokens).appearance(false).into_any_element()
                    } else {
                        project.name.clone().into_any_element()
                    }),
            );
        if !project.projectless {
            let path = SharedString::from(Self::format_path_display(&project.path));
            let subtitle = div()
                .id("sidebar-rail-path")
                .w_full()
                .truncate()
                .text_xs()
                .text_color(tokens.sidebar_muted)
                .child(path.clone());
            details = details.child(self.sidebar_tooltip(
                subtitle,
                "sidebar-rail-path",
                path,
                SidebarTooltipSide::Bottom,
                tokens,
                cx,
            ));
        }
        let expanded = self.sidebar_folder_menu.is_some_and(|(project_id, _)| project_id == id);
        let menu = sidebar_icon_action("sidebar-rail-menu", "icons/ellipsis.svg", "Project actions", expanded, tokens)
            .aria_expanded(expanded)
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                let mut position = event.position();
                position.y += px(12.0);
                this.open_sidebar_folder_menu(id, position, window, cx);
            }));
        header
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(details)
                    .child(self.sidebar_tooltip(
                        menu,
                        "sidebar-rail-menu",
                        "Project actions",
                        SidebarTooltipSide::Bottom,
                        tokens,
                        cx,
                    )),
            )
            .child(
                div()
                    .id("sidebar-rail-new-session")
                    .debug_selector(|| "sidebar-rail-new-session".into())
                    .role(gpui::Role::Button)
                    .aria_label("New session")
                    .tab_index(0)
                    .w_full()
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .rounded(px(7.0))
                    .border_1()
                    .border_color(tokens.sidebar_border)
                    .bg(tokens.sidebar_fg.opacity(0.04))
                    .text_color(tokens.sidebar_fg)
                    .text_size(px(12.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .cursor_pointer()
                    .hover(move |button| button.bg(tokens.sidebar_item_hover))
                    .focus_visible(move |button| button.border_color(tokens.ring))
                    .child(svg().path("icons/square-pen.svg").size(px(14.0)).text_color(tokens.sidebar_icon))
                    .child(div().min_w_0().truncate().child("New session"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_new_session_picker(Some(this.active_project_idx), window, cx);
                    })),
            )
    }
}
