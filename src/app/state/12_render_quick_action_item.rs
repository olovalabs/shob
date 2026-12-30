#[derive(PartialEq, Eq)]
struct PanePathProbe {
    project: PathBuf,
    cwd: Option<PathBuf>,
    workspace_override: Option<PathBuf>,
    pid: Option<u32>,
    chat: bool,
}

#[derive(PartialEq, Eq)]
struct PanePathSample {
    source: PanePathProbe,
    shell_dir: PathBuf,
    branch: Option<SharedString>,
    working_dir_exists: bool,
    override_is_distinct: bool,
}

impl PanePathProbe {
    fn matches(&self, pane: &TerminalPane, project: &Path) -> bool {
        self.project == project
            && self.cwd == pane.cwd
            && self.workspace_override == pane.chat.workspace_override
            && self.pid == pane.pid
            && self.chat == pane.chat.active
    }

    fn sample(self) -> PanePathSample {
        #[cfg(not(target_os = "linux"))]
        let shell_dir = None;
        #[cfg(target_os = "linux")]
        let shell_dir = self.pid
            .and_then(|pid| std::fs::read_link(format!("/proc/{pid}/cwd")).ok());
        let shell_dir = shell_dir
            .or_else(|| self.cwd.as_ref().filter(|path| path.is_dir()).cloned())
            .unwrap_or_else(|| self.project.clone());
        let working_dir = if self.chat {
            self.workspace_override.as_deref().unwrap_or(&shell_dir)
        } else {
            &shell_dir
        };
        let branch = git_workspace::detect_git_branch(working_dir).map(SharedString::from);
        let working_dir_exists = working_dir.is_dir();
        let override_is_distinct = self.workspace_override.as_deref()
            .is_some_and(|path| !git_workspace::paths_equal(path, &self.project));
        PanePathSample { source: self, shell_dir, branch, working_dir_exists, override_is_distinct }
    }
}

impl AppState {
    fn render_quick_action_item(
        label: &'static str,
        cmd: &'static str,
        icon: &'static str,
        pane_id: usize,
        tokens: &ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(SharedString::from(format!("quick-action-{pane_id}-{cmd}")))
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(4.0))
            .cursor(CursorStyle::PointingHand)
            .hover(|s| s.bg(tokens.pane_header_btn_hover))
            .child(
                svg()
                    .path(icon)
                    .size(px(13.0))
                    .text_color(tokens.text_muted),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(tokens.text_primary)
                    .child(label),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .font_family(MONO_FONT)
                    .text_color(tokens.text_muted)
                    .ml_auto()
                    .child(cmd),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.run_quick_action(pane_id, cmd, window, cx);
                }),
            )
    }

    fn agent_working_directory(&self, pane: &TerminalPane) -> PathBuf {
        self.agent_working_directory_ref(pane).to_path_buf()
    }

    fn agent_working_directory_ref<'a>(&'a self, pane: &'a TerminalPane) -> &'a Path {
        pane.chat.workspace_override.as_deref()
            .or_else(|| self.pane_cwd_ref(pane))
            .unwrap_or_else(|| Path::new("."))
    }

    fn pane_project_path(&self, pane: &TerminalPane) -> Option<&Path> {
        self.pane_session_dir(pane.id).map(PathBuf::as_path)
    }

    fn pane_session_dir(&self, pane_id: usize) -> Option<&PathBuf> {
        let &(project, session, _) = self.pane_index.get(&pane_id)?;
        let project = self.projects.get(project)?;
        Some(project.session_dir(project.sessions.get(session)?))
    }

    fn pane_path_sample<'a>(&self, pane: &'a TerminalPane) -> Option<&'a PanePathSample> {
        let project = self.pane_project_path(pane)?;
        pane.path_sample.as_ref().filter(|sample| sample.source.matches(pane, project))
    }

    fn pane_cwd_ref<'a>(&'a self, pane: &'a TerminalPane) -> Option<&'a Path> {
        self.pane_path_sample(pane).map(|sample| sample.shell_dir.as_path())
            .or(pane.cwd.as_deref())
            .or_else(|| self.pane_project_path(pane))
    }

    fn pane_cwd_path(&self, pane: &TerminalPane) -> Option<PathBuf> {
        self.pane_cwd_ref(pane).map(Path::to_path_buf)
    }

    fn pane_git_branch(&self, pane: &TerminalPane) -> Option<SharedString> {
        self.pane_path_sample(pane)?.branch.clone()
    }

    fn active_path_requests(&self) -> Vec<(usize, PanePathProbe)> {
        if self.active_view != ActiveView::Workspace {
            return Vec::new();
        }
        let Some(project) = self.active_project() else { return Vec::new() };
        let Some(session) = self.active_session() else { return Vec::new() };
        session.panes.iter()
            .filter(|pane| !pane.is_browser())
            .map(|pane| (pane.id, PanePathProbe {
                project: project.session_dir(session).clone(),
                cwd: pane.cwd.clone(),
                workspace_override: pane.chat.workspace_override.clone(),
                pid: pane.pid,
                chat: pane.chat.active,
            }))
            .collect()
    }

    fn apply_path_samples(&mut self, samples: Vec<(usize, PanePathSample)>, cx: &mut Context<Self>) {
        let mut changed = false;
        for (id, sample) in samples {
            let Some(pane) = self.pane_ref(id) else { continue };
            if !self.pane_project_path(pane).is_some_and(|project| sample.source.matches(pane, project))
                || pane.path_sample.as_ref() == Some(&sample)
            {
                continue;
            }
            if sample.source.chat && sample.source.workspace_override.is_some()
                && !sample.working_dir_exists && !pane.chat.running
            {
                self.apply_workspace_override(id, None, cx);
            } else if let Some(pane) = self.pane_mut(id) {
                pane.path_sample = Some(sample);
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn format_path_display(path: &std::path::Path) -> String {
        static HOME_DIR: std::sync::LazyLock<Option<PathBuf>> = std::sync::LazyLock::new(|| {
            let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
            std::env::var_os(name).map(PathBuf::from)
        });
        let home = HOME_DIR.as_ref();
        if let Some(rel) = home.and_then(|h| path.strip_prefix(h).ok()) {
            if rel.as_os_str().is_empty() {
                return "~".to_string();
            } else {
                return format!("~/{}", rel.display());
            }
        }
        path.display().to_string()
    }

    /// Thumbnails of images staged for the next prompt, shown between the
    /// badges row and the text editor.
    fn render_attachment_strip(
        &self,
        pane: &TerminalPane,
        tokens: &ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if pane.attachments.is_empty() {
            return None;
        }

        let pane_id = pane.id;
        let border = tokens.card_border;
        let hover_border: Hsla = tokens.ring;
        let remove_hover = tokens.scrim.opacity(224.0 / 255.0);

        let thumbnails = pane
            .attachments
            .iter()
            .enumerate()
            .map(|(index, attachment)| {
                let image_path = attachment.path.clone();
                let preview = attachment.is_image && index < attachments::preview::MAX_THUMBNAILS;
                let name = attachment.name.clone();
                let icon = file_icons::icon_for_path(&image_path.to_string_lossy());
                let attachment = attachment.clone();

                div()
                    .id(SharedString::from(format!(
                        "attachment-thumb-{pane_id}-{index}"
                    )))
                    .relative()
                    .size(px(52.0))
                    .rounded(px(7.0))
                    .overflow_hidden()
                    .border_1()
                    .border_color(border)
                    .bg(tokens.scrim.opacity(34.0 / 255.0))
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |style| style.border_color(hover_border))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if attachment.is_image {
                                this.open_image_viewer(&attachment, cx);
                            }
                        }),
                    )
                    .when(preview, |this| {
                        this.child(attachments::preview::Preview::thumbnail(image_path))
                    })
                    .when(!preview, |this| {
                        this.flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(2.0))
                            .child(svg().path(icon).size(px(22.0)))
                            .child(
                                div()
                                    .w_full()
                                    .px(px(2.0))
                                    .text_size(px(9.0))
                                    .overflow_hidden()
                                    .child(name),
                            )
                    })
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "attachment-remove-{pane_id}-{index}"
                            )))
                            .absolute()
                            .top(px(2.0))
                            .right(px(2.0))
                            .size(px(15.0))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(tokens.scrim.opacity(184.0 / 255.0))
                            .cursor(CursorStyle::PointingHand)
                            .hover(move |style| style.bg(remove_hover))
                            .child(
                                svg()
                                    .path("icons/x.svg")
                                    .size(px(9.0))
                                    .text_color(tokens.on_scrim),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.remove_attachment(pane_id, index, cx);
                                }),
                            ),
                    )
                    .into_any_element()
            });

        Some(
            div()
                .id(("attachment-strip", pane_id))
                .w_full()
                .mt(px(10.0))
                .flex()
                .flex_wrap()
                .gap(px(8.0))
                .children(thumbnails)
                .when(pane.chat.active
                    && pane.chat.selected_model.as_ref().is_some_and(|model| !model.is_acp())
                    && pane.attachments.iter().any(|file| file.rpc_mime.is_some()), |strip| {
                    strip.child(div().text_size(px(10.0)).text_color(tokens.text_muted)
                        .child(if pane.input_submitting { "Preparing images…" } else { "PNG/JPEG images are sent to the model." }))
                })
                .into_any_element(),
        )
    }

    /// Full-window lightbox opened by clicking a thumbnail.
    fn close_image_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ImageViewerState {
            source: ImageViewerSource::Tool { previous_focus: Some(focus), .. }, ..
        }) = self.image_viewer.take() {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn render_image_viewer_layer(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(viewer) = self.image_viewer.as_ref() else {
            return div().into_any_element();
        };
        let tokens = self.tokens(cx);
        let focus = match &viewer.source {
            ImageViewerSource::Tool { focus, .. } => Some(focus),
            ImageViewerSource::File(_) => None,
        };
        let full_window = focus.is_some();
        let preview = match &viewer.source {
            ImageViewerSource::File(path) => attachments::preview::Preview::viewer(path.clone()).into_any_element(),
            ImageViewerSource::Tool { data, .. } => attachments::preview::ToolImage::viewer(data.clone()).into_any_element(),
        };
        let name = viewer.name.clone();
        let subtitle = viewer
            .dimensions
            .map(|(width, height)| format!("{width} × {height}"))
            .unwrap_or_default();

        let panel_bg = tokens.card_bg;
        let panel_border = tokens.card_border;
        let image_bg = tokens.pane_bg;

        deferred(
            div()
                .id("image-viewer-layer")
                .when_some(focus, |layer, focus| layer.track_focus(focus))
                .size_full()
                .absolute()
                .top_0()
                .left_0()
                .child(
                    div()
                        .id("image-viewer-backdrop")
                        .size_full()
                        .absolute()
                        .top_0()
                        .left_0()
                        .bg(tokens.scrim.opacity(184.0 / 255.0))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.close_image_viewer(window, cx);
                            }),
                        ),
                )
                .child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(!full_window, |layer| layer.p(px(52.0)))
                        .child(
                            div()
                                .id("image-viewer-panel")
                                .relative()
                                .occlude()
                                .w_full()
                                .h_full()
                                .debug_selector(|| "image-viewer-panel".into())
                                .when(!full_window, |panel| panel.max_w(px(1100.0)).max_h(px(860.0)).rounded(px(12.0)))
                                .border_1()
                                .border_color(panel_border)
                                .bg(panel_bg)
                                .shadow_lg()
                                .themed_shadow(cx)
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(12.0))
                                        .flex_shrink_0()
                                        .h(px(46.0))
                                        .px(px(14.0))
                                        .border_b_1()
                                        .border_color(panel_border)
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap(px(1.0))
                                                .min_w(px(0.0))
                                                .child(
                                                    div()
                                                        .text_size(px(12.5))
                                                        .font_weight(gpui::FontWeight::BOLD)
                                                        .text_color(tokens.text_primary)
                                                        .child(name),
                                                )
                                                .when(!subtitle.is_empty(), |this| {
                                                    this.child(
                                                        div()
                                                            .text_size(px(10.0))
                                                            .text_color(tokens.text_muted)
                                                            .child(subtitle),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(10.0))
                                                .child(
                                                    div()
                                                        .text_size(px(10.0))
                                                        .text_color(tokens.text_muted)
                                                        .child(if full_window { "Esc to close" } else { "Esc or click outside to close" }),
                                                )
                                                .child(
                                                    div()
                                                        .id("image-viewer-close")
                                                        .size(px(26.0))
                                                        .rounded(px(6.0))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .cursor(CursorStyle::PointingHand)
                                                        .hover(|style| {
                                                            style.bg(tokens.pane_header_btn_hover)
                                                        })
                                                        .child(
                                                            svg()
                                                                .path("icons/x.svg")
                                                                .size(px(12.0))
                                                                .text_color(tokens.text_muted),
                                                        )
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            cx.listener(|this, _, window, cx| {
                                                                cx.stop_propagation();
                                                                this.close_image_viewer(window, cx);
                                                            }),
                                                        ),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_h(px(0.0))
                                        .bg(image_bg)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(preview),
                                ),
                        ),
                ),
        )
        .into_any_element()
    }

    fn apply_task_list(
        pane: &mut TerminalPane,
        list: crate::agent_protocol::task_list::TaskList,
        cx: &mut Context<Self>,
    ) -> bool {
        let checklist = &mut pane.chat.checklist;
        if checklist.list.as_ref() == Some(&list) {
            return false;
        }
        let was_completed = checklist.list.as_ref().is_some_and(task_list_completed);
        let completed = task_list_completed(&list);
        let active = active_task_index(&list);
        if !checklist.browsing
            && let Some(index) = active
            && checklist.list.as_ref().and_then(active_task_index) != active
        {
            checklist.scroll.scroll_to_item(index);
        }
        checklist.list = Some(list);

        if !completed {
            checklist.dismissal = None;
        } else if !was_completed {
            let pane_id = pane.id;
            let timer = cx.background_executor().timer(TASK_LIST_COMPLETION_DELAY);
            checklist.dismissal = Some(cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(pane) = this.pane_mut(pane_id) {
                        pane.chat.checklist.dismissal = None;
                        cx.notify();
                    }
                });
            }));
        }
        true
    }

    fn render_agent_task_list(
        &self,
        pane: &TerminalPane,
        tokens: &ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        use crate::agent_protocol::task_list::TaskStatus;
        use gpui_component::{Icon, IconName, spinner::Spinner};

        if !pane.chat.active {
            return None;
        }
        let checklist = &pane.chat.checklist;
        let list = checklist.list.as_ref()?;
        let pane_id = pane.id;
        let total = list.tasks.len();
        let completed = list.tasks
            .iter()
            .filter(|task| task.status == TaskStatus::Completed)
            .count();
        if total == 0 || (completed == total && checklist.dismissal.is_none()) {
            return None;
        }

        // A phase heading belongs to its first row so scroll indices stay task-based.
        let mut phases = list.phases.iter().peekable();
        let rows = list.tasks.iter().enumerate().map(|(index, task)| {
            let heading = phases.next_if(|phase| phase.start == index);
            let last = index + 1 == total || phases.peek().is_some_and(|p| p.start == index + 1);
            let status = match task.status {
                TaskStatus::InProgress if !pane.chat.running => TaskStatus::Pending,
                status => status,
            };
            let marker = match status {
                TaskStatus::Completed => Icon::new(IconName::Check)
                    .with_size(px(13.0))
                    .text_color(tokens.text_muted)
                    .into_any_element(),
                TaskStatus::InProgress => Spinner::new()
                    .icon(Icon::new(IconName::LoaderCircle))
                    .with_size(px(13.0))
                    .color(tokens.link)
                    .into_any_element(),
                TaskStatus::Pending => div()
                    .size(px(9.0))
                    .rounded_full()
                    .border_1()
                    .border_color(tokens.text_muted)
                    .into_any_element(),
            };
            div()
                .id(("agent-task", index))
                .flex()
                .flex_col()
                .flex_none()
                .when_some(heading, |row, phase| {
                    row.child(
                        div()
                            .pt(px(3.0))
                            .text_color(tokens.text_primary)
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(phase.name.clone()),
                    )
                })
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(4.0))
                        .rounded(px(4.0))
                        .text_color(match status {
                            TaskStatus::Completed => tokens.text_muted,
                            TaskStatus::Pending => tokens.text_secondary,
                            TaskStatus::InProgress => tokens.link,
                        })
                        .when(status == TaskStatus::InProgress, |row| {
                            row.bg(tokens.link.opacity(0.09))
                                .font_weight(gpui::FontWeight::MEDIUM)
                        })
                        .child(
                            div()
                                .flex_none()
                                .text_color(tokens.text_muted)
                                .child(if last { "└─" } else { "├─" }),
                        )
                        .child(
                            div()
                                .id("task-status")
                                .debug_selector(move || match status {
                                    TaskStatus::Pending => "agent-task-pending".to_string(),
                                    TaskStatus::InProgress => "agent-task-running".to_string(),
                                    TaskStatus::Completed => "agent-task-completed".to_string(),
                                })
                                .flex_none()
                                .w(px(14.0))
                                .h(px(18.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(marker),
                        )
                        .child(div().flex_1().min_w_0().child(task.text.clone())),
                )
        });
        Some(
            div()
                .id(("agent-task-panel", pane_id))
                .w_full()
                .flex_none()
                .flex()
                .flex_col()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(tokens.border_subtle)
                .bg(tokens.pane_bg)
                .text_size(px(12.0))
                .line_height(px(18.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child("TODO")
                        .child(
                            div()
                                .text_color(tokens.text_secondary)
                                .child(format!("{completed}/{total}")),
                        ),
                )
                .child(
                    div()
                        .id(("agent-task-list", pane.id))
                        .debug_selector(|| "agent-task-list".to_string())
                        .max_h(px(120.0))
                        .overflow_y_scroll()
                        .track_scroll(&checklist.scroll)
                        .flex()
                        .flex_col()
                        .children(rows),
                )
                .hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent)
                .on_hover(cx.listener(move |this, hovered, _, cx| {
                    let Some(pane) = this.pane_mut(pane_id) else {
                        return;
                    };
                    let checklist = &mut pane.chat.checklist;
                    let was_browsing = std::mem::replace(&mut checklist.browsing, *hovered);
                    if was_browsing
                        && !hovered
                        && pane.chat.running
                        && let Some(index) = checklist.list.as_ref().and_then(active_task_index)
                    {
                        checklist.scroll.scroll_to_item(index);
                        cx.notify();
                    }
                })),
        )
    }
}
