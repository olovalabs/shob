#[derive(Clone, Copy, PartialEq, Eq)]
enum ContextTarget {
    Machine,
    Project,
}

pub(super) struct ContextSearch {
    target: ContextTarget,
    input: Entity<InputState>,
    _subscription: gpui::Subscription,
}

fn context_icon(path: &'static str, color: Hsla) -> impl IntoElement {
    svg()
        .path(path)
        .size(px(16.0))
        .flex_shrink_0()
        .text_color(color)
}

fn context_row(icon: &'static str, label: SharedString, tokens: &ThemeTokens) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(9.0))
        .h(px(31.0))
        .flex_shrink_0()
        .rounded(px(11.0))
        .child(context_icon(icon, tokens.text_secondary))
        .child(div().flex_1().min_w_0().truncate().child(label))
}

fn context_divider(tokens: &ThemeTokens) -> Div {
    div()
        .mx(px(8.0))
        .my(px(4.0))
        .h(px(1.0))
        .flex_shrink_0()
        .bg(tokens.border_subtle)
}

impl AppState {
    fn dismiss_context_search(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_workspace_popovers(pane_id, cx);
        if let Some(input) = self
            .pane_ref(pane_id)
            .and_then(|pane| pane.input_state.as_ref())
        {
            input.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    fn toggle_context_search(
        &mut self,
        pane_id: usize,
        target: ContextTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        if pane
            .context_search
            .as_ref()
            .is_some_and(|search| search.target == target)
        {
            self.dismiss_context_search(pane_id, window, cx);
            return;
        }
        let placeholder = match target {
            ContextTarget::Machine => "Work in",
            ContextTarget::Project => "Search projects",
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        input.update(cx, |state, cx| state.focus(window, cx));
        let subscription =
            cx.subscribe_in(
                &input,
                window,
                move |this, input, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => {
                        let query = input.read(cx).value().trim().to_lowercase();
                        match target {
                            ContextTarget::Machine if sidebar_matches(&query, "This PC") => {
                                this.dismiss_context_search(pane_id, window, cx)
                            }
                            ContextTarget::Project => {
                                if let Some(idx) = this.projects.iter().position(|p| {
                                    !p.projectless && sidebar_matches(&query, &p.name)
                                }) {
                                    this.switch_agent_project(idx, window, cx);
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                },
            );
        pane.workspace_menu_open = false;
        pane.branch_picker = None;
        pane.permission_menu_open = false;
        pane.plus_menu_open = false;
        pane.context_search = Some(ContextSearch {
            target,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn render_context_selector(
        &self,
        pane: &TerminalPane,
        target: ContextTarget,
        tokens: &ThemeTokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let pane_id = pane.id;
        let current = self
            .pane_index
            .get(&pane_id)
            .map_or(self.active_project_idx, |entry| entry.0);
        let project = self.projects.get(current);
        let (id, icon, label, bounds) = match target {
            ContextTarget::Machine => (
                "agent-machine-selector",
                "icons/monitor.svg",
                SharedString::from("This PC"),
                &pane.machine_toggle_bounds,
            ),
            ContextTarget::Project => (
                "agent-project-selector",
                "icons/composer-folder.svg",
                project.map_or_else(|| NO_PROJECT_LABEL.into(), |p| p.name.clone()),
                &pane.project_toggle_bounds,
            ),
        };
        let search = pane
            .context_search
            .as_ref()
            .filter(|search| search.target == target);
        let toggle = bounds.clone();
        let hover = tokens.pane_header_btn_hover;
        div()
            .relative()
            .id((id, pane_id))
            .debug_selector(move || id.into())
            .flex()
            .items_center()
            .min_w_0()
            .gap(px(7.0))
            .h(px(26.0))
            .px(px(10.0))
            .rounded_full()
            .when(target == ContextTarget::Machine, |pill| {
                pill.flex_shrink_0()
            })
            .cursor_pointer()
            .hover(move |pill| pill.bg(hover))
            .when(search.is_some(), |pill| pill.bg(hover))
            .child(
                canvas(move |rect, _, _| toggle.set(rect), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .child(context_icon(icon, tokens.text_primary))
            .child(div().min_w_0().max_w(px(180.0)).truncate().child(label))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.toggle_context_search(pane_id, target, window, cx);
                }),
            )
            .when_some(search, |pill, search| {
                let outside = bounds.clone();
                let query = search.input.read(cx).value().trim().to_lowercase();
                let menu_id = match target {
                    ContextTarget::Machine => "agent-machine-menu",
                    ContextTarget::Project => "agent-project-menu",
                };
                let menu = div()
                    .id((menu_id, pane_id))
                    .debug_selector(move || menu_id.into())
                    .w(px(288.0))
                    .max_w((window.viewport_size().width - px(24.0)).max(px(0.0)))
                    .flex()
                    .flex_col()
                    .p(px(8.0))
                    .rounded(px(19.0))
                    .bg(tokens.card_bg)
                    .shadow_lg()
                    .themed_shadow(cx)
                    .occlude()
                    .cursor_default()
                    .text_size(px(14.0))
                    .text_color(tokens.text_primary)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down_out(cx.listener(
                        move |this, event: &MouseDownEvent, window, cx| {
                            if !outside.get().contains(&event.position)
                                && this
                                    .pane_ref(pane_id)
                                    .and_then(|pane| pane.context_search.as_ref())
                                    .is_some_and(|search| search.target == target)
                            {
                                this.dismiss_context_search(pane_id, window, cx);
                            }
                        },
                    ))
                    .on_action(cx.listener(
                        move |this, _: &gpui_component::input::Escape, window, cx| {
                            cx.stop_propagation();
                            this.dismiss_context_search(pane_id, window, cx);
                        },
                    ))
                    .child(
                        div().h(px(31.0)).px(px(8.0)).flex().items_center().child(
                            Input::new(&search.input)
                                .w_full()
                                .text_size(px(14.0))
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .prefix(context_icon("ui_icons/search.svg", tokens.text_muted)),
                        ),
                    )
                    .child(context_divider(tokens));
                let menu = match target {
                    ContextTarget::Machine => menu
                        .when(sidebar_matches(&query, "This PC"), |menu| {
                            menu.child(
                                context_row(icon, "This PC".into(), tokens)
                                    .id(("machine-local", pane_id))
                                    .cursor_pointer()
                                    .hover(move |row| row.bg(hover))
                                    .child(context_icon(
                                        "icons/status-check.svg",
                                        tokens.text_primary,
                                    ))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.dismiss_context_search(pane_id, window, cx);
                                        }),
                                    ),
                            )
                        })
                        .when(sidebar_matches(&query, "Add remote machine"), |menu| {
                            menu.child(
                                context_row("icons/plus.svg", "Add remote machine".into(), tokens)
                                    .debug_selector(|| "machine-remote-coming-soon".into())
                                    .text_color(tokens.text_secondary)
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(tokens.text_muted)
                                            .child("Coming soon"),
                                    ),
                            )
                        }),
                    ContextTarget::Project => menu
                        .child(
                            div()
                                .id(("project-switcher-list", pane_id))
                                .min_h_0()
                                .max_h(
                                    (window.viewport_size().height - px(155.0))
                                        .clamp(px(0.0), px(217.0)),
                                )
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .children(
                                    self.projects
                                        .iter()
                                        .enumerate()
                                        .filter(|(_, p)| {
                                            !p.projectless && sidebar_matches(&query, &p.name)
                                        })
                                        .map(|(idx, p)| {
                                            context_row(icon, p.name.clone(), tokens)
                                                .id(("project-switcher-item", p.id))
                                                .debug_selector(move || {
                                                    format!("project-option-{idx}")
                                                })
                                                .cursor_pointer()
                                                .hover(move |row| row.bg(hover))
                                                .when(idx == current, |row| {
                                                    row.bg(hover).child(context_icon(
                                                        "icons/status-check.svg",
                                                        tokens.text_primary,
                                                    ))
                                                })
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, window, cx| {
                                                        cx.stop_propagation();
                                                        this.switch_agent_project(idx, window, cx);
                                                    }),
                                                )
                                        }),
                                ),
                        )
                        .child(context_divider(tokens))
                        .child(
                            context_row("icons/plus.svg", "New project".into(), tokens)
                                .id(("project-option-open-folder", pane_id))
                                .debug_selector(|| "project-option-open-folder".into())
                                .cursor_pointer()
                                .hover(move |row| row.bg(hover))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.open_project_folder_from_switcher(pane_id, window, cx);
                                    }),
                                ),
                        )
                        .child(
                            context_row("icons/x.svg", "Don't work in a project".into(), tokens)
                                .id(("project-option-no-project", pane_id))
                                .debug_selector(|| "project-option-no-project".into())
                                .cursor_pointer()
                                .hover(move |row| row.bg(hover))
                                .when(project.is_some_and(|p| p.projectless), |row| {
                                    row.child(context_icon(
                                        "icons/status-check.svg",
                                        tokens.text_primary,
                                    ))
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.close_workspace_popovers(pane_id, cx);
                                        this.choose_new_session_project(None, window, cx);
                                    }),
                                ),
                        ),
                };
                pill.child(deferred(
                    gpui::anchored()
                        .anchor(gpui::Anchor::BottomLeft)
                        .position(bounds.get().origin)
                        .offset(gpui::point(px(0.0), px(-4.0)))
                        .child(menu),
                ))
            })
            .into_any_element()
    }
}
