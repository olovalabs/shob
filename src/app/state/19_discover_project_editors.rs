#[derive(Clone)]
struct ToolPanelTabDrag {
    owner_id: usize,
    tab: workspace_state::ToolPanelTab,
    title: SharedString,
    tokens: ThemeTokens,
}

impl Render for ToolPanelTabDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(168.0))
            .h(px(28.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(self.tokens.border_subtle)
            .bg(self.tokens.pane_bg)
            .flex()
            .items_center()
            .text_size(px(13.0))
            .text_color(self.tokens.text_primary)
            .child(div().min_w_0().truncate().child(self.title.clone()))
    }
}

impl AppState {
    fn discover_project_editors() -> Vec<(String, PathBuf)> {
        let paths = std::env::var_os("PATH").unwrap_or_default();
        [
            ("Zed", "zed"),
            ("VS Code", "code"),
            ("VS Code Insiders", "code-insiders"),
            ("VSCodium", "codium"),
            ("Cursor", "cursor"),
            ("Trae", "trae"),
            ("Kiro", "kiro"),
            ("Antigravity", "antigravity-ide"),
            ("IntelliJ IDEA", "idea"),
            ("Aqua", "aqua"),
            ("CLion", "clion"),
            ("DataGrip", "datagrip"),
            ("DataSpell", "dataspell"),
            ("GoLand", "goland"),
            ("PhpStorm", "phpstorm"),
            ("PyCharm", "pycharm"),
            ("Rider", "rider"),
            ("RubyMine", "rubymine"),
            ("RustRover", "rustrover"),
            ("WebStorm", "webstorm"),
        ]
        .into_iter()
        .filter_map(|(name, command)| {
            std::env::split_paths(&paths)
                .map(|dir| {
                    dir.join(if cfg!(windows) {
                        format!("{command}.exe")
                    } else {
                        command.to_owned()
                    })
                })
                .find(|path| path.is_file())
                .map(|path| (name.to_owned(), path))
        })
        .collect()
    }

    fn render_project_editor(
        &self,
        pane: &TerminalPane,
        tokens: &ThemeTokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pane_id = pane.id;
        let preferred = Self::preferred_project_editor(
            &self.available_editors,
            self.settings.preferred_editor.as_deref(),
        )
        .map(|(name, _)| name.as_str());
        let open = self.editor_picker_open == Some(pane_id);
        let hover = tokens.pane_header_btn_hover;
        div()
            .child(
                div()
                    .flex()
                    .h(px(32.0))
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        div()
                            .id(("open-default-editor", pane_id))
                            .debug_selector(|| "open-default-editor".into())
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .px(px(6.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .cursor_pointer()
                            .hover(move |style| style.bg(hover))
                            .child(project_editor_icon(preferred, tokens.text_secondary))
                            .child({
                                let label = preferred.map_or_else(
                                    || "Open in editor".to_owned(),
                                    |name| format!("Open in {name}"),
                                );
                                div()
                                    .id("default-editor-label")
                                    .debug_selector({
                                        let label = label.clone();
                                        move || label.clone()
                                    })
                                    .truncate()
                                    .text_size(px(13.0))
                                    .child(label)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_project_editor(pane_id, None, window, cx)
                            })),
                    )
                    .child(
                        div()
                            .id(("open-editor-picker", pane_id))
                            .debug_selector(|| "open-editor-picker".into())
                            .size(px(30.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .hover(move |style| style.bg(hover))
                            .tooltip(|window, cx| {
                                gpui_component::tooltip::Tooltip::new("Choose editor")
                                    .build(window, cx)
                            })
                            .child(
                                svg()
                                    .path(if open {
                                        "ui_icons/chevron-up.svg"
                                    } else {
                                        "icons/chevron-down.svg"
                                    })
                                    .size(px(12.0))
                                    .text_color(tokens.text_secondary),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.editor_picker_open =
                                    (this.editor_picker_open != Some(pane_id)).then_some(pane_id);
                                if this.editor_picker_open.is_some() {
                                    this.refresh_project_editors(cx);
                                }
                                cx.notify();
                            })),
                    ),
            )
            .when(open, |menu| {
                menu.child(
                    div()
                        .mx(px(4.0))
                        .p(px(4.0))
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(tokens.border_subtle)
                        .bg(tokens.card_bg)
                        .when(self.available_editors.is_empty(), |rows| {
                            rows.child(
                                div()
                                    .p(px(6.0))
                                    .text_size(px(12.0))
                                    .text_color(tokens.text_muted)
                                    .child("No editors found on PATH"),
                            )
                        })
                        .children(self.available_editors.iter().enumerate().map(
                            |(index, (name, _))| {
                                let name = name.clone();
                                div()
                                    .id(("open-editor", index))
                                    .h(px(30.0))
                                    .px(px(6.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .cursor_pointer()
                                    .hover(move |style| style.bg(hover))
                                    .text_size(px(12.0))
                                    .child(project_editor_icon(Some(&name), tokens.text_secondary))
                                    .child(div().flex_1().child(name.clone()))
                                    .when(preferred == Some(name.as_str()), |row| {
                                        row.child(
                                            svg()
                                                .path("icons/status-check.svg")
                                                .size(px(12.0))
                                                .text_color(tokens.text_secondary),
                                        )
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_project_editor(
                                            pane_id,
                                            Some(name.clone()),
                                            window,
                                            cx,
                                        )
                                    }))
                            },
                        )),
                )
            })
    }

    fn should_close_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if crate::background_tray::keep_running(self.settings.close_to_background, window, cx) {
            return false;
        }
        self.save_all_sync(Some(window), cx);
        true
    }

    fn desktop_titlebar(&self, cx: &Context<Self>) -> TitleBar {
        let state = cx.weak_entity();
        TitleBar::new().on_close_window(move |_, window, cx| {
            if state
                .update(cx, |this, cx| this.should_close_workspace(window, cx))
                .unwrap_or(true)
            {
                window.remove_window();
            }
        })
    }

    fn render_focused_agent_info(
        &self,
        pane: &TerminalPane,
        has_usage: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let tokens = self.tokens(cx);
        let pane_id = pane.id;
        let active_dir = self.agent_working_directory_ref(pane);
        let git = self.git_snapshots.get(active_dir);
        let branch = git
            .and_then(|snapshot| snapshot.current_branch.as_deref().map(SharedString::from))
            .or_else(|| git.filter(|snapshot| snapshot.is_git_repo).map(|_| "Detached HEAD".into()))
            .or_else(|| pane.chat.workspace_override.is_none().then(|| self.pane_git_branch(pane)).flatten())
            .unwrap_or_else(|| "Not in a Git repository".into());
        let summary = self
            .project_change_counts
            .get(active_dir)
            .and_then(Option::as_ref)
            .filter(|summary| summary.files > 0);
        let owner = self
            .pane_index
            .get(&pane_id)
            .and_then(|&(project, _, _)| self.projects.get(project));
        let folder_backed = owner.is_some_and(|project| !project.projectless);
        let scripts = owner
            .filter(|project| !project.projectless)
            .and_then(|project| self.settings.project_scripts.get(&project.path));
        let project = owner
            .map(|project| project.name.clone())
            .unwrap_or_else(|| SharedString::from("Environment"));
        div()
            .id(("focused-agent-info", pane_id))
            .debug_selector(|| "focused-agent-info".into())
            .absolute()
            .top(if has_usage { px(70.0) } else { px(46.0) })
            .right(px(16.0))
            .w(px(280.0))
            .max_w(relative(0.9))
            .max_h(relative(0.75))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex_shrink_0()
                    .rounded(px(14.0))
                    .border_1()
                    .border_color(tokens.card_border)
                    .bg(tokens.card_hover)
                    .shadow_md()
                    .themed_shadow(cx)
                    .flex()
                    .flex_col()
                    .p(px(8.0))
                    .gap(px(2.0))
                    .child(
                        div()
                            .h(px(30.0))
                            .px(px(6.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                svg()
                                    .path("icons/monitor.svg")
                                    .size(px(15.0))
                                    .text_color(tokens.text_secondary),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(13.0))
                                    .text_color(tokens.text_secondary)
                                    .truncate()
                                    .child(project),
                            )
                            .child(
                                div()
                                    .id(("project-folder", pane_id))
                                    .cursor_pointer()
                                    .child(
                                        svg()
                                            .path("icons/folder.svg")
                                            .size(px(15.0))
                                            .text_color(tokens.text_secondary),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if let Some(path) = this.pane_session_dir(pane_id).cloned() {
                                                cx.background_executor()
                                                    .spawn(async move {
                                                        let _ = paths::open_in_file_manager(&path);
                                                    })
                                                    .detach();
                                            }
                                        }),
                                    ),
                            ),
                    )
                    .child(self.render_project_editor(pane, &tokens, cx))
                    .children(scripts.into_iter().flatten().take(32).enumerate().map(
                        |(index, script)| {
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .px(px(6.0))
                                .h(px(30.0))
                                .child(
                                    div()
                                        .id(("run-project-script", index))
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .cursor_pointer()
                                        .text_size(px(12.0))
                                        .child(format!("▶  {}", script.name))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.run_project_script(pane_id, index, window, cx);
                                            }),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(("remove-project-script", index))
                                        .cursor_pointer()
                                        .text_color(tokens.text_muted)
                                        .child("×")
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                if let Some(&(project, _, _)) =
                                                    this.pane_index.get(&pane_id)
                                                    && let Some(scripts) = this
                                                        .settings
                                                        .project_scripts
                                                        .get_mut(&this.projects[project].path)
                                                    && index < scripts.len()
                                                {
                                                    scripts.remove(index);
                                                }
                                                this.schedule_workspace_save(cx);
                                                cx.notify();
                                            }),
                                        ),
                                )
                        },
                    ))
                    .when(folder_backed, |panel| {
                        panel.child(
                            div()
                                .id(("add-project-script", pane_id))
                                .h(px(30.0))
                                .px(px(6.0))
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .cursor_pointer()
                                .text_color(tokens.text_secondary)
                                .text_size(px(12.0))
                                .child("+   Add project script")
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.open_project_script_form(pane_id, window, cx);
                                    }),
                                ),
                        )
                    })
                    .when_some(
                        self.project_script_form
                            .as_ref()
                            .filter(|(id, _, _)| *id == pane_id),
                        |view, (_, name, command)| {
                            view.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .py(px(6.0))
                                    .child(Input::new(name).appearance(true).bordered(true))
                                    .child(Input::new(command).appearance(true).bordered(true))
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(tokens.text_muted)
                                            .child("Runs in a new terminal tab in this project."),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .gap(px(12.0))
                                            .child(
                                                div()
                                                    .id(("save-project-script", pane_id))
                                                    .cursor_pointer()
                                                    .child("Save")
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.save_project_script(cx);
                                                        }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .id(("cancel-project-script", pane_id))
                                                    .cursor_pointer()
                                                    .child("Cancel")
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.project_script_form = None;
                                                            cx.notify();
                                                        }),
                                                    ),
                                            ),
                                    ),
                            )
                        },
                    )
                    .child(
                        div()
                            .mt(px(5.0))
                            .pt(px(5.0))
                            .border_t_1()
                            .border_color(tokens.border_subtle)
                            .child(
                                div()
                                    .id(("project-git-branch", pane_id))
                                    .h(px(30.0))
                                    .px(px(6.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .when(!pane.chat.running && git.is_some_and(|git| git.is_git_repo), |row| {
                                        row.cursor_pointer().role(gpui::Role::Button).aria_label("Switch branch")
                                            .hover(|row| row.bg(tokens.pane_header_btn_hover))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.open_branch_picker(pane_id, window, cx);
                                            }))
                                    })
                                    .child(
                                        svg()
                                            .path("icons/git-branch.svg")
                                            .size(px(14.0))
                                            .text_color(tokens.text_secondary),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_size(px(12.0))
                                            .text_color(tokens.text_primary)
                                            .truncate()
                                            .child(branch),
                                    )
                                    .when_some(git.and_then(|git| git.head_sha.as_ref()), |row, sha| {
                                        row.child(div().text_xs().text_color(tokens.text_muted).child(sha.clone()))
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id(("project-commit", pane_id))
                            .h(px(30.0))
                            .px(px(6.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .hover(|style| style.bg(tokens.pane_header_btn_hover))
                            .text_size(px(12.0))
                            .child(
                                svg()
                                    .path("icons/git-branch.svg")
                                    .size(px(14.0))
                                    .text_color(tokens.text_secondary),
                            )
                            .child(div().flex_1().child("Commit"))
                            .child(
                                svg()
                                    .path("icons/chevron-right.svg")
                                    .size(px(12.0))
                                    .text_color(tokens.text_secondary),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_git_surface(pane_id, window, cx);
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id(("agent-changes", pane_id))
                            .debug_selector(|| "agent-changes".into())
                            .h(px(30.0))
                            .px(px(6.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .cursor_pointer()
                            .hover(|style| style.bg(tokens.pane_header_btn_hover))
                            .child(
                                svg()
                                    .path("icons/status-check.svg")
                                    .size(px(14.0))
                                    .text_color(tokens.text_secondary),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(tokens.text_primary)
                                    .child("Changes"),
                            )
                            .child(div().flex_1())
                            .when_some(summary, |row, summary| {
                                row.child(
                                    div()
                                        .debug_selector(|| "agent-changes-added".into())
                                        .text_size(px(11.0))
                                        .text_color(tokens.block_success)
                                        .child(format!("+{}", summary.additions)),
                                )
                                .child(
                                    div()
                                        .debug_selector(|| "agent-changes-removed".into())
                                        .text_size(px(11.0))
                                        .text_color(tokens.block_failure)
                                        .child(format!("-{}", summary.deletions)),
                                )
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_project_diff(pane_id, window, cx);
                                }),
                            ),
                    )
                    .when(pane.chat.pull_request.as_ref().is_some_and(git_hosting::ChatPullRequest::is_assigned)
                        || git.is_some_and(|git| git.is_git_repo), |panel| {
                        panel.child(self.render_project_pull_request(pane, git, tokens, cx))
                    }),
            )
            .children(self.render_active_agents(pane, tokens, window, cx))
    }

    fn render_project_pull_request(
        &self,
        pane: &TerminalPane,
        git: Option<&git_workspace::GitWorkspaceSnapshot>,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use git_hosting::{ChatPullRequest, PullRequestLookup, PullRequestState};
        let pane_id = pane.id;
        let branch = git.and_then(|snapshot| snapshot.github.as_ref());
        let lookup = match &pane.chat.pull_request {
            Some(ChatPullRequest::Linked(key)) => Some(PullRequestLookup::Linked(key.clone())),
            Some(ChatPullRequest::Creating { branch, .. }) => Some(PullRequestLookup::Branch(branch.clone())),
            None | Some(ChatPullRequest::Unlinked | ChatPullRequest::Dismissed(_)) => branch.cloned().map(PullRequestLookup::Branch),
        };
        let cached = lookup.as_ref().and_then(|lookup| self.github_status.get(lookup));
        let pr = cached.and_then(|entry| entry.pr.as_ref());
        let error = cached.and_then(|entry| entry.error.as_ref());
        let mut panel = div().mt(px(5.0)).pt(px(5.0)).px(px(6.0))
            .border_t_1().border_color(tokens.border_subtle).flex().flex_col().gap(px(5.0))
            .text_size(px(12.0))
            .child(div().flex().items_center().justify_between()
                .child(div().text_color(tokens.text_secondary).child("Pull request"))
                .when_some(pane.chat.pull_request.as_ref().filter(|state| state.is_assigned()), |row, state| {
                    row.child(div().id(("clear-chat-pr", pane_id)).role(gpui::Role::Button)
                        .cursor_pointer().text_color(tokens.text_muted)
                        .child(if state.linked().is_some() { "Unlink" } else { "Cancel" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.clear_chat_pull_request(pane_id, cx);
                        })))
                }));
        match &pane.chat.pull_request {
            Some(ChatPullRequest::Linked(key)) => {
                let url = key.url();
                panel = panel.child(div().id(("open-project-pr", pane_id)).cursor_pointer()
                    .debug_selector(|| "open-project-pr".into()).role(gpui::Role::Link)
                    .text_color(pr.map_or(tokens.text_secondary, |pr| pr_badge_color(pr.state, tokens)))
                    .child(pr.map_or_else(|| format!("#{}", key.number), |pr| format!("#{} · {}", key.number, pr.state.label())))
                    .when_some(pr, |row, pr| row.child(div().truncate().text_color(tokens.text_primary).child(pr.title.clone())))
                    .on_click(move |_, _, cx| { cx.stop_propagation(); cx.open_url(url.as_str()); }));
            }
            Some(ChatPullRequest::Creating { .. }) => {
                panel = panel.child(div().text_color(tokens.text_muted).child("Waiting for the pull request on GitHub…"));
            }
            None | Some(ChatPullRequest::Unlinked | ChatPullRequest::Dismissed(_)) => {
                if let Some(branch) = branch {
                    if let Some(pr) = pr {
                        let number = pr.number;
                        let branch = branch.clone();
                        panel = panel.child(div().id(("link-branch-pr", pane_id)).role(gpui::Role::Button)
                            .cursor_pointer().text_color(tokens.text_secondary).child("Link branch PR to this chat")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.link_branch_pull_request(pane_id, &branch, number, cx);
                            })));
                    } else if lookup.as_ref().is_some_and(|lookup| !self.github_status.checked(lookup)) {
                        panel = panel.child(div().text_color(tokens.text_muted).child("Checking GitHub…"));
                    }
                    let base = git.and_then(|git| git.github_base_branch.as_deref());
                    if !pr.is_some_and(|pr| matches!(pr.state, PullRequestState::Open | PullRequestState::Draft))
                        && (branch.head != branch.base || base != Some(branch.name.as_str()))
                    {
                        let url = branch.compare_url(base);
                        let branch = branch.clone();
                        panel = panel.child(div().id(("create-project-pr", pane_id)).cursor_pointer()
                            .role(gpui::Role::Link).text_color(tokens.text_secondary)
                            .child("Create pull request on GitHub ↗")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.start_chat_pull_request(pane_id, branch.clone(), url.clone(), window, cx);
                            })));
                    }
                }
                panel = panel.child(div().id(("link-chat-pr", pane_id)).role(gpui::Role::Button)
                    .cursor_pointer().text_color(tokens.text_secondary).child("Link pull request…")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_link_pull_request_dialog(pane_id, window, cx);
                    })));
            }
        }
        if let Some(error) = error {
            panel = panel.child(div().text_xs().text_color(tokens.text_muted).child(error.clone()));
        }
        panel
    }

    fn render_active_agents(
        &self,
        pane: &TerminalPane,
        tokens: ThemeTokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let pane_id = pane.id;
        let rows = Self::build_chat_rows(&pane.chat, pane.chat.visible_running());
        let rows = rows.borrow();
        let active = rows.workers.iter().filter(|row| row.is_active());
        let count = active.clone().count();
        if count == 0 {
            return None;
        }
        Some(
            div()
                .id(("active-agents", pane_id))
                .debug_selector(|| "active-agents".into())
                .flex_shrink_0()
                .rounded(px(14.0))
                .border_1()
                .border_color(tokens.card_border)
                .bg(tokens.card_hover)
                .p(px(8.0))
                .child(
                    div()
                        .px(px(6.0))
                        .py(px(5.0))
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(tokens.text_secondary)
                        .child(if count == 1 {
                            "1 Active Agent".to_owned()
                        } else {
                            format!("{count} Active Agents")
                        }),
                )
                .children(active.map(|row| {
                    let index = row.index;
                    let worker = row.id.clone();
                    let loader = animated_agent_loader(
                        format!("drawer-loader-{pane_id}-{index}-{worker}"),
                        tokens.text_secondary,
                        window,
                        cx,
                    );
                    div()
                        .id(SharedString::from(format!("active-agent-{pane_id}-{index}-{worker}")))
                        .debug_selector({
                            let worker = worker.clone();
                            move || format!("active-agent-{worker}")
                        })
                        .h(px(30.0))
                        .px(px(6.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .text_size(px(12.0))
                        .cursor_pointer()
                        .hover(|row| row.bg(tokens.pane_header_btn_hover))
                        .child(
                            div()
                                .debug_selector(|| "active-agent-avatar".into())
                                .flex_shrink_0()
                                .child(Self::worker_avatar(row.avatar, 3.0)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(tokens.text_primary)
                                .child(row.title.clone()),
                        )
                        .child(
                            div()
                                .debug_selector(|| "active-agent-loader".into())
                                .size(px(16.0))
                                .flex_shrink_0()
                                .child(loader),
                        )
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_worker_view(pane_id, index, &worker, window, cx);
                        }))
                })),
        )
    }

    fn tool_panel_icon(path: Option<&'static str>, size: Pixels, color: Hsla) -> AnyElement {
        if let Some(path) = path {
            svg()
                .path(path)
                .size(size)
                .text_color(color)
                .flex_shrink_0()
                .into_any_element()
        } else {
            div()
                .flex_shrink_0()
                .child(
                    gpui_component::Icon::new(gpui_component::IconName::Globe)
                        .size(size)
                        .text_color(color),
                )
                .into_any_element()
        }
    }

    fn render_tool_panel_chooser(
        &self,
        owner: usize,
        focus: &gpui::FocusHandle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = self.tokens(cx);
        let choices = [
            (
                "tool-panel-choose-terminal",
                "Terminal",
                Some("icons/terminal.svg"),
                "T",
                Self::new_tool_panel_terminal
                    as fn(&mut Self, usize, &mut Window, &mut Context<Self>),
            ),
            (
                "tool-panel-choose-files",
                "Files",
                Some("ui_icons/file.svg"),
                "F",
                Self::open_files_surface,
            ),
            (
                "tool-panel-choose-diff",
                "Diff",
                Some("icons/git-branch.svg"),
                "D",
                Self::open_project_diff,
            ),
            (
                "tool-panel-choose-context",
                "Context",
                Some(session_context::CONTEXT_ICON),
                "C",
                Self::show_context_tab,
            ),
            (
                "tool-panel-choose-subagents",
                "Subagents",
                Some("icons/bot.svg"),
                "S",
                Self::show_subagents_tab,
            ),
            #[cfg(embedded_browser)]
            (
                "tool-panel-choose-canvas",
                "Canvas",
                Some("icons/sparkle.svg"),
                "A",
                Self::show_canvas,
            ),
            #[cfg(embedded_browser)]
            (
                "tool-panel-choose-browser",
                "Browser",
                None,
                "B",
                Self::open_tool_panel_browser,
            ),
        ];
        let click_focus = focus.clone();
        div()
            .id(("tool-panel-chooser", owner))
            .debug_selector(|| "tool-panel-chooser".into())
            .track_focus(focus)
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                click_focus.focus(window, cx)
            })
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers != gpui::Modifiers::none() {
                    return;
                }
                let key = event.keystroke.key.as_str();
                if key == "escape" {
                    cx.stop_propagation();
                    this.dismiss_tool_panel_chooser(owner, window, cx);
                } else if let Some((_, _, _, _, open)) = choices
                    .iter()
                    .find(|(_, _, _, shortcut, _)| key.eq_ignore_ascii_case(shortcut))
                {
                    cx.stop_propagation();
                    open(this, owner, window, cx);
                }
            }))
            .child(
                div()
                    .w(px(310.0))
                    .max_w_full()
                    .px(px(8.0))
                    .text_size(px(14.0))
                    .text_color(tokens.text_primary)
                    .child(div().pb(px(12.0)).text_center().child("Open a surface"))
                    .children(choices.map(|(selector, label, icon, key, open)| {
                        div()
                            .id(selector)
                            .debug_selector(move || selector.into())
                            .h(px(34.0))
                            .px(px(8.0))
                            .rounded(px(5.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .hover(|row| row.bg(tokens.card_hover))
                            .child(Self::tool_panel_icon(icon, px(14.0), tokens.text_secondary))
                            .child(div().flex_1().min_w_0().truncate().child(label))
                            .child(
                                div()
                                    .size(px(20.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.0))
                                    .bg(tokens.card_hover)
                                    .text_color(tokens.text_secondary)
                                    .text_size(px(11.0))
                                    .child(key),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    open(this, owner, window, cx);
                                }),
                            )
                    })),
            )
    }

    fn render_regular_tool_panel_tab(
        tab: gpui::Stateful<gpui::Div>,
        icon: impl IntoElement,
        title: SharedString,
        close: gpui::Stateful<gpui::Div>,
        selected: bool,
        tokens: ThemeTokens,
    ) -> gpui::Stateful<gpui::Div> {
        tab.h(px(28.0))
            .min_w(px(64.0))
            .max_w(px(168.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .gap(px(5.0))
            .pl(px(8.0))
            .pr(px(4.0))
            .cursor_pointer()
            .text_size(px(13.0))
            .text_color(if selected {
                tokens.text_primary
            } else {
                tokens.text_secondary
            })
            .when(selected, |tab| tab.bg(tokens.card_hover))
            .hover(|tab| tab.bg(tokens.card_hover))
            .child(icon)
            .child(div().min_w_0().truncate().child(title))
            .child(close.tooltip(|window, cx| {
                gpui_component::tooltip::Tooltip::new("Close tab").build(window, cx)
            }))
    }

    fn render_tool_panel_tabs(
        &self,
        owner: &TerminalPane,
        active: Option<usize>,
        context_selected: bool,
        subagents_selected: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use workspace_state::ToolPanelTab;

        let tokens = self.tokens(cx);
        let owner_id = owner.id;
        let plan_selected = owner.chat.plan_tab_selected && owner.tool_panel_chooser.is_none();
        let ordered_tabs = self.ordered_tool_panel_tabs(owner_id);
        let has_tabs = !ordered_tabs.is_empty();
        let tabs = div()
            .id(("tool-panel-tabs", owner_id))
            .debug_selector(|| "tool-panel-tabs".into())
            .flex()
            .min_w_0()
            .gap(px(4.0))
            .overflow_x_scroll()
            .when_some(owner.tool_panel_scroll.as_ref(), |row, handle| {
                row.track_scroll(handle)
            })
            .children(ordered_tabs.into_iter().filter_map(|tab| {
                let selected = match tab {
                    ToolPanelTab::Context => context_selected,
                    ToolPanelTab::Plan => plan_selected,
                    ToolPanelTab::Canvas => self.canvas_selected(owner) && owner.tool_panel_chooser.is_none(),
                    ToolPanelTab::Subagents => subagents_selected,
                    ToolPanelTab::Pane(id) => Some(id) == active,
                };
                let foreground = if selected {
                    tokens.text_primary
                } else {
                    tokens.text_secondary
                };
                let (drag_id, title, element) = match tab {
                    ToolPanelTab::Context => {
                        let title = SharedString::from("Context");
                        let close = sidebar_icon_button(
                            ("close-context-tab", owner_id),
                            "icons/x.svg",
                            11.0,
                            &tokens,
                            cx.listener(move |this, _, window, cx| {
                                this.close_context_tab(owner_id, window, cx);
                            }),
                        )
                        .debug_selector(|| "close-context-tab".into());
                        let element = Self::render_regular_tool_panel_tab(
                            div()
                                .id(("tool-panel-context-tab", owner_id))
                                .debug_selector(|| "tool-panel-context-tab".into()),
                            Self::context_ring(owner, foreground),
                            title.clone(),
                            close,
                            selected,
                            tokens,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.show_context_tab(owner_id, window, cx);
                            }),
                        );
                        (
                            ("drag-context-tab", owner_id),
                            title,
                            element.into_any_element(),
                        )
                    }
                    ToolPanelTab::Plan => (
                        ("drag-plan-tab", owner_id),
                        SharedString::from("Plan"),
                        self.render_plan_tab(owner, selected, tokens, cx)
                            .into_any_element(),
                    ),
                    ToolPanelTab::Canvas => {
                        let title = SharedString::from("Canvas");
                        let close = sidebar_icon_button(
                            ("close-canvas-tab", owner_id),
                            "icons/x.svg",
                            11.0,
                            &tokens,
                            cx.listener(move |this, _, window, cx| this.close_canvas(owner_id, window, cx)),
                        )
                        .debug_selector(|| "close-canvas-tab".into());
                        let element = Self::render_regular_tool_panel_tab(
                            div()
                                .id(("tool-panel-canvas-tab", owner_id))
                                .debug_selector(|| "tool-panel-canvas-tab".into()),
                            div(),
                            title.clone(),
                            close,
                            selected,
                            tokens,
                        )
                        .on_mouse_down(MouseButton::Left,
                            cx.listener(move |this, _, window, cx| this.show_canvas(owner_id, window, cx)))
                        .into_any_element();
                        (("drag-canvas-tab", owner_id), title, element)
                    }
                    ToolPanelTab::Subagents => {
                        let title = SharedString::from("Subagents");
                        let close = sidebar_icon_button(
                            ("close-subagents-tab", owner_id),
                            "icons/x.svg",
                            11.0,
                            &tokens,
                            cx.listener(move |this, _, window, cx| {
                                this.close_subagents_tab(owner_id, window, cx);
                            }),
                        )
                        .debug_selector(|| "close-subagents-tab".into());
                        let element = Self::render_regular_tool_panel_tab(
                            div()
                                .id(("tool-panel-subagents-tab", owner_id))
                                .debug_selector(|| "tool-panel-subagents-tab".into()),
                            Self::tool_panel_icon(Some("icons/bot.svg"), px(13.0), foreground),
                            title.clone(),
                            close,
                            selected,
                            tokens,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.show_subagents_tab(owner_id, window, cx);
                            }),
                        )
                        .into_any_element();
                        (("drag-subagents-tab", owner_id), title, element)
                    }
                    ToolPanelTab::Pane(id) => {
                        let pane = self.pane_ref(id)?;
                        let browser = pane.is_browser();
                        let icon = if browser {
                            None
                        } else if pane.files_active
                            || pane.diff_preview.is_some()
                            || pane.markdown_preview.is_some()
                        {
                            Some("ui_icons/file.svg")
                        } else {
                            Some("icons/terminal.svg")
                        };
                        let close = sidebar_icon_button(
                            ("close-tool-panel-tab", id),
                            "icons/x.svg",
                            11.0,
                            &tokens,
                            cx.listener(move |this, _, window, cx| {
                                this.close_pane(id, window, cx);
                            }),
                        );
                        let element = Self::render_regular_tool_panel_tab(
                            div().id(("tool-panel-tab", id)).when(browser, |tab| {
                                tab.debug_selector(|| "tool-panel-browser-tab".into())
                            }),
                            Self::tool_panel_icon(icon, px(13.0), foreground),
                            pane.display_title.clone(),
                            close,
                            selected,
                            tokens,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.select_tool_panel_tab(owner_id, id, window, cx);
                            }),
                        );
                        (
                            ("drag-pane-tab", id),
                            pane.display_title.clone(),
                            element.into_any_element(),
                        )
                    }
                };
                Some(
                    div()
                        .id(drag_id)
                        .flex_none()
                        .cursor_pointer()
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .child(element)
                        .on_drag(
                            ToolPanelTabDrag {
                                owner_id,
                                tab,
                                title,
                                tokens,
                            },
                            |drag, _, _, cx| cx.new(|_| drag.clone()),
                        )
                        .drag_over::<ToolPanelTabDrag>(move |style, drag, _, _| {
                            if drag.owner_id == owner_id && drag.tab != tab {
                                style.border_color(tokens.ring)
                            } else {
                                style
                            }
                        })
                        .on_drop::<ToolPanelTabDrag>(cx.listener(
                            move |this, drag: &ToolPanelTabDrag, _, cx| {
                                if drag.owner_id == owner_id && drag.tab != tab {
                                    this.move_tool_panel_tab(owner_id, drag.tab, tab, cx);
                                }
                            },
                        )),
                )
            }));

        div()
            .h(px(36.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(7.0))
            .when(has_tabs, |bar| {
                bar.border_b_1().border_color(tokens.border_subtle)
            })
            .bg(tokens.pane_bg)
            .child(tabs)
            .when(has_tabs, |row| {
                row.child(
                    sidebar_icon_button(
                        ("add-tool-panel-surface", owner_id),
                        "icons/plus.svg",
                        13.0,
                        &tokens,
                        cx.listener(move |this, _, window, cx| {
                            this.show_tool_panel_chooser(owner_id, window, cx)
                        }),
                    )
                    .debug_selector(|| "add-tool-panel-surface".into())
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new("Open a surface").build(window, cx)
                    }),
                )
            })
            .child(div().flex_1())
            .child(
                sidebar_icon_button(
                    ("hide-tool-panel", owner_id),
                    "icons/panel-right.svg",
                    14.0,
                    &tokens,
                    cx.listener(move |this, _, window, cx| {
                        this.hide_tool_panel(owner_id, window, cx)
                    }),
                )
                .debug_selector(|| "hide-tool-panel".into())
                .tooltip(|window, cx| {
                    gpui_component::tooltip::Tooltip::new("Hide right panel").build(window, cx)
                }),
            )
    }

    fn render_tool_panel_surface(
        &self,
        pane: &TerminalPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        #[cfg(embedded_browser)]
        if let Some(browser) = pane.mounted_browser() {
            return div()
                .id(("tool-panel-browser", pane.id))
                .debug_selector(|| "tool-panel-browser".into())
                .track_focus(&browser.focus)
                .size_full()
                .child(browser.view.clone())
                .into_any_element();
        }
        self.render_terminal_pane(pane, false, window, cx)
            .into_any_element()
    }
}
