impl AppState {
    fn render_branch_selector(
        &self,
        pane: &TerminalPane,
        active_dir: &Path,
        snapshot: Option<&git_workspace::GitWorkspaceSnapshot>,
        tokens: &ThemeTokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let branch_label = snapshot
            .and_then(|s| {
                s.current_branch
                    .as_deref()
                    .map(SharedString::from)
                    .or_else(|| {
                        s.head_sha
                            .as_ref()
                            .map(|sha| format!("HEAD ({sha})").into())
                    })
            })
            .or_else(|| self.pane_git_branch(pane))?;
        let worktree_root = snapshot
            .and_then(|snapshot| snapshot.repo_root.as_deref())
            .unwrap_or(active_dir);

        let pane_id = pane.id;
        let outside_bounds = pane.workspace_toggle_bounds.clone();
        let bounds = pane.workspace_toggle_bounds.get();

        let menu_bg = tokens.card_bg;
        let menu_border = tokens.card_border;
        let accent = tokens.ring;
        let hover_bg = tokens.pane_header_btn_hover;
        let Some(picker) = pane.branch_picker.as_ref() else {
            return Some(
                context_row("icons/git-branch.svg", "Branch".into(), tokens)
                    .id(("agent-branch-selector", pane_id))
                    .debug_selector(|| "agent-branch-selector".into())
                    .cursor_pointer()
                    .hover(move |row| row.bg(hover_bg))
                    .child(
                        div()
                            .max_w(px(158.0))
                            .truncate()
                            .text_color(tokens.text_secondary)
                            .child(branch_label),
                    )
                    .child(context_icon("icons/chevron-right.svg", tokens.text_muted))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_branch_picker(pane_id, window, cx);
                        }),
                    )
                    .into_any_element(),
            );
        };
        let items = picker.items.clone();
        let selected_idx = picker.selected;

        let menu = div()
            .id(("branch-popover", pane_id))
            .debug_selector(|| "agent-branch-menu".into())
            .w(px(288.0))
            .max_w((window.viewport_size().width - px(24.0)).max(px(0.0)))
            .p(px(5.0))
            .rounded(px(18.0))
            .border_1()
            .border_color(menu_border)
            .bg(menu_bg)
            .shadow_lg()
            .themed_shadow(cx)
            .occlude()
            .text_size(px(12.0))
            .text_color(tokens.text_primary)
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_down_out(
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if !outside_bounds.get().contains(&event.position) {
                        this.close_branch_picker(pane_id, window, cx);
                    }
                }),
            )
            .on_action(
                cx.listener(move |this, _: &gpui_component::input::Escape, window, cx| {
                    cx.stop_propagation();
                    this.close_branch_picker(pane_id, window, cx);
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        cx.stop_propagation();
                        this.close_branch_picker(pane_id, window, cx);
                    }
                    "up" => {
                        cx.stop_propagation();
                        this.move_branch_picker_selection(pane_id, -1, cx);
                    }
                    "down" => {
                        cx.stop_propagation();
                        this.move_branch_picker_selection(pane_id, 1, cx);
                    }
                    "enter" => {
                        cx.stop_propagation();
                        this.confirm_branch_picker_selection(pane_id, window, cx);
                    }
                    _ => {}
                }
            }))
            .child(
                div()
                    .id(("branch-search-box", pane_id))
                    .debug_selector(|| "agent-branch-search".into())
                    .px(px(6.0))
                    .py(px(4.0))
                    .mb(px(4.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .bg(tokens.pane_bg)
                    .cursor_text()
                    .on_mouse_down(MouseButton::Left, {
                        let input = picker.input.clone();
                        move |_, window, cx| {
                            if !input.read(cx).focus_handle().is_focused(window) {
                                input.update(cx, |state, cx| state.focus(window, cx));
                            }
                        }
                    })
                    .child(
                        Input::new(&picker.input)
                            .w_full()
                            .text_size(px(12.0))
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .prefix(
                                svg()
                                    .path("ui_icons/search.svg")
                                    .size(px(13.0))
                                    .text_color(tokens.text_muted),
                            ),
                    ),
            )
            .child(if items.is_empty() {
                div()
                    .px(px(8.0))
                    .py(px(10.0))
                    .text_size(px(11.5))
                    .text_color(tokens.text_muted)
                    .child("No matching branches")
                    .into_any_element()
            } else {
                let height = px(BRANCH_ROW_HEIGHT * items.len() as f32).min(px(220.0));
                let worktree_root = worktree_root.to_path_buf();
                let tokens = *tokens;
                v_virtual_list(
                    cx.entity(),
                    ("branch-picker-list", pane_id),
                    picker.sizes.clone(),
                    move |_, range, _, cx| {
                        range
                            .map(|idx| {
                                let item = &items[idx];
                                let is_highlighted = idx == selected_idx;
                                match item {
                                    BranchPickerItem::Existing(branch) => {
                                        let has_other_worktree = branch
                                            .worktree_path
                                            .as_ref()
                                            .is_some_and(|p| p != &worktree_root);
                                        let badge = if branch.is_current {
                                            Some("current")
                                        } else if has_other_worktree {
                                            Some("worktree")
                                        } else if branch.is_remote {
                                            Some("remote")
                                        } else if branch.is_default {
                                            Some("default")
                                        } else {
                                            None
                                        };
                                        div()
                                            .id(("branch-option", idx))
                                            .debug_selector(move || format!("branch-option-{idx}"))
                                            .px(px(8.0))
                                            .py(px(5.0))
                                            .h(px(BRANCH_ROW_HEIGHT))
                                            .rounded(px(6.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .cursor_pointer()
                                            .when(is_highlighted, |row| row.bg(hover_bg))
                                            .hover(move |s| s.bg(hover_bg))
                                            .child(
                                                svg()
                                                    .path(if has_other_worktree {
                                                        "icons/folder-git.svg"
                                                    } else {
                                                        "icons/git-branch.svg"
                                                    })
                                                    .size(px(13.0))
                                                    .flex_shrink_0()
                                                    .text_color(if branch.is_current {
                                                        accent
                                                    } else {
                                                        tokens.text_muted
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .font_family(MONO_FONT)
                                                    .text_size(px(11.5))
                                                    .text_color(if branch.is_current {
                                                        accent
                                                    } else {
                                                        tokens.text_primary
                                                    })
                                                    .child(branch.name.clone()),
                                            )
                                            .when_some(badge, |row, tag| {
                                                row.child(
                                                    div()
                                                        .px(px(5.0))
                                                        .py(px(1.0))
                                                        .rounded(px(4.0))
                                                        .bg(tokens.card_hover)
                                                        .text_size(px(10.0))
                                                        .text_color(tokens.text_muted)
                                                        .child(tag),
                                                )
                                            })
                                            .when(branch.is_current, |row| {
                                                row.child(
                                                    svg()
                                                        .path("icons/status-check.svg")
                                                        .size(px(12.0))
                                                        .flex_shrink_0()
                                                        .text_color(accent),
                                                )
                                            })
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.select_branch_item(
                                                        pane_id, idx, window, cx,
                                                    );
                                                }),
                                            )
                                    }
                                    BranchPickerItem::Create(name) => div()
                                        .id(("branch-option-create", idx))
                                        .debug_selector(|| "branch-option-create".into())
                                        .px(px(8.0))
                                        .py(px(5.0))
                                        .h(px(BRANCH_ROW_HEIGHT))
                                        .rounded(px(6.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .cursor_pointer()
                                        .when(is_highlighted, |row| row.bg(hover_bg))
                                        .hover(move |s| s.bg(hover_bg))
                                        .child(
                                            svg()
                                                .path("icons/plus.svg")
                                                .size(px(13.0))
                                                .flex_shrink_0()
                                                .text_color(accent),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(tokens.text_primary)
                                                .child(format!("Create branch \"{name}\"")),
                                        )
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.select_branch_item(pane_id, idx, window, cx);
                                            }),
                                        ),
                                }
                            })
                            .collect()
                    },
                )
                .h(height)
                .track_scroll(&picker.scroll)
                .into_any_element()
            });

        Some(
            deferred(
                gpui::anchored()
                    .anchor(gpui::Anchor::BottomRight)
                    .position(gpui::point(bounds.right(), bounds.top()))
                    .offset(gpui::point(px(0.0), px(-4.0)))
                    .child(menu),
            )
            .into_any_element(),
        )
    }
}
