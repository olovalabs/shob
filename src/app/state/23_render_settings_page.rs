enum BrowserInstallState {
    Checking,
    Unsupported,
    NotInstalled,
    Installing,
    Installed(PathBuf, Option<String>),
    Removing,
    Failed(String),
}

impl BrowserInstallState {
    fn path(&self) -> Option<&Path> {
        match self {
            Self::Installed(path, _) => Some(path),
            _ => None,
        }
    }
}

impl AppState {
    fn check_browser_install(&mut self, cx: &mut Context<Self>) {
        if !browser::supported() {
            self.browser_install = BrowserInstallState::Unsupported;
            return;
        }
        cx.spawn(async move |this, cx| {
            let installed = smol::unblock(browser::installed).await;
            let _ = this.update(cx, |this, cx| {
                this.browser_install = match installed {
                    Ok(Some(path)) => BrowserInstallState::Installed(path, None),
                    Ok(None) => BrowserInstallState::NotInstalled,
                    Err(error) => BrowserInstallState::Failed(format!("{error:#}")),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn install_browser(&mut self, cx: &mut Context<Self>) {
        use BrowserInstallState::*;
        if !matches!(self.browser_install, NotInstalled | Failed(_)) {
            return;
        }
        self.browser_install = Installing;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = smol::unblock(browser::install).await;
            let _ = this.update(cx, |this, cx| {
                this.browser_install = match result {
                    Ok(path) => Installed(path, None),
                    Err(error) => Failed(format!("{error:#}")),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_browser(&mut self, cx: &mut Context<Self>) {
        use BrowserInstallState::*;
        let Installed(path, _) = &self.browser_install else {
            return;
        };
        let path = path.clone();
        self.browser_install = Removing;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (path, result) = smol::unblock(move || {
                let result = browser::remove(&path);
                (path, result)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.browser_install = match result {
                    Ok(()) => NotInstalled,
                    Err(error) => Installed(path, Some(format!("{error:#}"))),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn render_browser_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        use BrowserInstallState::*;
        use gpui_component::button::ButtonVariants as _;
        let tokens = self.tokens(cx);
        let native = crate::browser_automation::SUPPORTED;
        #[cfg(embedded_browser)]
        let engine_status = cx.try_global::<crate::browser_engine::InstallStatus>()
            .map(|status| status.label.clone().unwrap_or_else(|| "Chromium is installed.".into()));
        #[cfg(not(embedded_browser))]
        let engine_status: Option<SharedString> = None;
        let message: SharedString = match &self.browser_install {
            Checking => "Checking for browser support…".into(),
            Unsupported => "Browser installation is unavailable on this platform.".into(),
            NotInstalled => {
                "Not installed. Setup downloads agent-browser and Chrome for Testing.".into()
            }
            Installing => "Downloading and installing browser support…".into(),
            Installed(_, None) if native => "The old agent-browser helper is no longer needed.".into(),
            Installed(_, None) => format!(
                "Installed · agent-browser {}. Use @browser in Agent chat.",
                browser::VERSION
            )
            .into(),
            Installed(_, Some(error)) => format!("Removal failed. {error}").into(),
            Removing => "Removing agent-browser…".into(),
            Failed(error) => format!("Installation failed. {error}").into(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .when(native, |page| {
                page.child(
                    div()
                        .text_size(px(13.0))
                        .text_color(tokens.text_secondary)
                        .child("Agents can use the Browser pane automatically outside Plan Mode. @browser is optional. Shared tabs allow actions without confirmation. Shob installs the browser engine in the background at startup."),
                )
            })
            .when_some(engine_status, |page, status| {
                page.child(div().text_size(px(13.0)).text_color(tokens.text_secondary).child(status))
            })
            .when(!native || matches!(self.browser_install, Installed(..) | Removing), |page| {
                page.child(
                    div()
                        .text_size(px(13.0))
                        .text_color(tokens.text_secondary)
                        .child(message),
                )
            })
            .when(
                !native && matches!(self.browser_install, NotInstalled | Failed(_)),
                |page| {
                    page.child(
                        div()
                            .debug_selector(|| "browser-install-action".into())
                            .child(
                                Button::new("install-browser")
                                    .label(if matches!(self.browser_install, Failed(_)) {
                                        "Try again"
                                    } else {
                                        "Install browser"
                                    })
                                    .primary()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.install_browser(cx);
                                    })),
                            ),
                    )
                },
            )
            .when(matches!(self.browser_install, Installed(..)), |page| {
                page.child(
                    Button::new("remove-browser-helper")
                        .label("Remove helper")
                        .on_click(cx.listener(|this, _, _, cx| this.remove_browser(cx))),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(tokens.text_secondary)
                        .child("Chrome for Testing is shared and is not removed."),
                )
            })
    }

    fn check_for_updates(&mut self, auto_download: bool, cx: &mut Context<Self>) {
        use updater::State;
        self.update_state = State::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = smol::unblock(updater::check).await;
            let _ = this.update(cx, |this, cx| {
                this.update_state =
                    result.unwrap_or_else(|error| State::Failed(error.to_string()));
                if auto_download && matches!(this.update_state, State::Available(_)) {
                    this.download_update(cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn download_update(&mut self, cx: &mut Context<Self>) {
        use updater::{State, Transfer};
        let State::Available(update) =
            std::mem::replace(&mut self.update_state, State::Updating(Transfer::Downloading(None)))
        else {
            unreachable!();
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (tx, rx) = smol::channel::bounded(1);
            let worker = smol::unblock(move || {
                updater::apply_with_progress(*update, |progress| {
                    let _ = tx.force_send(progress);
                })
            });
            let progress = async {
                while let Ok(progress) = rx.recv().await {
                    if this.update(cx, |this, cx| {
                        this.update_state = State::Updating(progress);
                        cx.notify();
                    }).is_err() {
                        break;
                    }
                }
            };
            let (result, ()) = smol::future::zip(worker, progress).await;
            let _ = this.update(cx, |this, cx| {
                this.update_state = match result {
                    Ok(ready) => State::Ready(ready),
                    Err(error) => State::Failed(error.to_string()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn activate_update(&mut self, window: &Window, cx: &mut Context<Self>) {
        use updater::State;
        match &mut self.update_state {
            State::Available(_) => self.download_update(cx),
            #[cfg(windows)]
            State::Ready(ready) => {
                let path = ready.path.clone();
                if let Some(temp) = ready.installer_files.take() {
                    // Windows Installer needs these files after Shob exits.
                    let _ = temp.keep();
                }
                self.save_all_sync(Some(window), cx);
                cx.set_restart_path(path);
                cx.restart();
            }
            #[cfg(unix)]
            State::Ready(ready) => {
                let path = ready.path.clone();
                let app_image = ready.app_image;
                self.save_all_sync(Some(window), cx);
                self.update_state = State::Restarting;
                cx.notify();
                cx.spawn(async move |this, cx| {
                    let result =
                        smol::unblock(move || updater::schedule_restart(&path, app_image)).await;
                    let _ = this.update(cx, |this, cx| match result {
                        Ok(()) => cx.quit(),
                        Err(error) => {
                            this.update_state = State::Failed(error.to_string());
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            #[cfg(unix)]
            State::Restarting => {}
            State::Checking | State::Updating(_) => {}
            State::Idle | State::Current | State::External(_) | State::Failed(_) => {
                self.check_for_updates(false, cx);
            }
        }
    }

    fn render_titlebar_update(
        &self,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use updater::{State, Transfer};
        let (label, icon, progress) = match &self.update_state {
            State::Updating(Transfer::Downloading(progress)) => {
                ("Downloading update…", "icons/download.svg", *progress)
            }
            State::Updating(Transfer::Preparing) => {
                ("Preparing update…", "icons/clock.svg", None)
            }
            State::Ready(ready) => {
                return Some(
                    Button::new("titlebar-update-restart")
                        .debug_selector(|| "titlebar-update-restart".into())
                        .small()
                        .outline()
                        .rounded(px(6.0))
                        .label("Restart to update")
                        .icon(
                            gpui_component::Icon::default()
                                .path("icons/status-check.svg")
                                .text_color(tokens.block_success),
                        )
                        .tooltip(format!(
                            "Shob {} is ready. Restarting closes running terminals.",
                            ready.version
                        ))
                        .on_click(cx.listener(|this, _, window, cx| this.activate_update(window, cx)))
                        .into_any_element(),
                );
            }
            #[cfg(unix)]
            State::Restarting => ("Restarting Shob…", "icons/clock.svg", None),
            _ => return None,
        };
        let mut chip = div()
            .id("titlebar-update-progress")
            .debug_selector(|| "titlebar-update-progress".into())
            .relative()
            .overflow_hidden()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(24.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .bg(tokens.ring.opacity(0.10))
            .text_size(px(11.5))
            .text_color(tokens.titlebar_fg)
            .child(svg().path(icon).size(px(13.0)).text_color(tokens.ring))
            .child(label);
        if let Some(percent) = progress {
            chip = chip
                .role(gpui::Role::ProgressIndicator)
                .aria_label("Downloading update")
                .aria_numeric_value(f64::from(percent))
                .aria_min_numeric_value(0.0)
                .aria_max_numeric_value(100.0)
                .child(div().min_w(px(28.0)).text_right().child(format!("{percent}%")))
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .w(gpui::relative(f32::from(percent) / 100.0))
                        .h(px(2.0))
                        .bg(tokens.ring),
                );
        }
        Some(chip.into_any_element())
    }

    fn render_updates(&self, cx: &mut Context<Self>) -> gpui::Div {
        use gpui_component::button::ButtonVariants as _;
        use updater::State;
        let tokens = self.tokens(cx);
        let (title, detail, icon, accent, action) = match &self.update_state {
            State::Idle => (
                "Check for a new version",
                "Find the latest stable release on GitHub.".into(),
                "icons/download.svg",
                tokens.ring,
                Some("Check for updates"),
            ),
            State::Checking => (
                "Checking for updates…",
                "Looking for the latest stable release.".into(),
                "icons/clock.svg",
                tokens.ring,
                None,
            ),
            State::Current => (
                "Shob is up to date",
                "No newer stable release is available.".into(),
                "icons/status-check.svg",
                tokens.block_success,
                Some("Check again"),
            ),
            State::Available(update) => (
                "Update available",
                format!("Shob {} is ready to download.", update.version()),
                "icons/download.svg",
                tokens.ring,
                Some("Install update"),
            ),
            State::Updating(updater::Transfer::Downloading(progress)) => (
                "Downloading update…",
                progress.map_or_else(
                    || "Shob is downloading the new version in the background.".into(),
                    |percent| format!("{percent}% downloaded. You can keep working while Shob updates."),
                ),
                "icons/download.svg",
                tokens.ring,
                None,
            ),
            State::Updating(updater::Transfer::Preparing) => (
                "Preparing update…",
                "Download verified. Shob is getting the new version ready.".into(),
                "icons/clock.svg",
                tokens.ring,
                None,
            ),
            State::Ready(ready) => (
                "Restart to finish updating",
                format!(
                    "Shob {} is ready. Restart when you can close your running terminals.",
                    ready.version
                ),
                "icons/status-check.svg",
                tokens.block_success,
                Some("Restart to update"),
            ),
            #[cfg(unix)]
            State::Restarting => (
                "Restarting Shob…",
                "Shob will reopen to finish the update.".into(),
                "icons/clock.svg",
                tokens.ring,
                None,
            ),
            State::External(message) => (
                "New version available",
                message.clone(),
                "icons/info.svg",
                tokens.ring,
                Some("Check again"),
            ),
            State::Failed(error) => (
                "Could not update Shob",
                error.clone(),
                "icons/info.svg",
                tokens.block_failure,
                Some("Try again"),
            ),
        };
        let status = div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(
                div()
                    .size(px(32.0))
                    .flex_shrink_0()
                    .rounded(px(7.0))
                    .bg(accent.opacity(0.12))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(svg().path(icon).size(px(17.0)).text_color(accent)),
            )
            .child(
                div()
                    .text_size(px(15.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(title),
            );
        let installed = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(8.0))
            .py(px(4.0))
            .rounded_full()
            .bg(tokens.card_hover)
            .text_size(px(12.0))
            .text_color(tokens.text_secondary)
            .child("Installed")
            .child(
                div()
                    .text_color(tokens.text_primary)
                    .child(env!("CARGO_PKG_VERSION")),
            );
        div()
            .flex()
            .flex_col()
            .rounded(px(10.0))
            .border_1()
            .border_color(tokens.card_border)
            .bg(tokens.card_bg)
            .child(
                div()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(status)
                            .child(installed),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(tokens.text_secondary)
                            .child(detail),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .px(px(16.0))
                    .py(px(12.0))
                    .border_t_1()
                    .border_color(tokens.card_border)
                    .children(action.map(|label| {
                        Button::new("shob-update-action")
                            .debug_selector(|| "shob-update-action".into())
                            .label(label)
                            .primary()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.activate_update(window, cx)),
                            )
                    }))
                    .child(
                        Button::new("shob-release-notes")
                            .debug_selector(|| "shob-release-notes".into())
                            .label("View releases")
                            .on_click(|_, _, cx| cx.open_url(updater::RELEASES)),
                    ),
            )
    }

    fn render_theme_file_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        let tokens = self.tokens(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(14.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(tokens.card_border)
            .bg(tokens.card_bg)
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(tokens.text_primary)
                    .child("Theme settings file"),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(tokens.text_secondary)
                    .child("Edit settings.json, save it, then reload to apply your theme."),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("open-theme-settings")
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(tokens.secondary_btn_bg)
                            .text_color(tokens.secondary_btn_fg)
                            .cursor(CursorStyle::PointingHand)
                            .on_click(cx.listener(|_, _, _, _| {
                                if let Err(error) =
                                    paths::open_in_file_manager(&paths::settings_path())
                                {
                                    eprintln!("failed to open settings file: {error}");
                                }
                            }))
                            .child("Open settings.json"),
                    )
                    .child(
                        div()
                            .id("reload-theme-settings")
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(tokens.secondary_btn_bg)
                            .text_color(tokens.secondary_btn_fg)
                            .cursor(CursorStyle::PointingHand)
                            .on_click(cx.listener(|this, _, window, cx| {
                                match settings::reload() {
                                    Ok(settings) => {
                                        this.settings.theme_colors = settings.theme_colors;
                                        this.color_edits.apply(&mut this.settings.theme_colors);
                                        if !this.color_edits.restore_defaults {
                                            this.theme_preference = settings.theme;
                                            this.palette_scheme = settings.palette_scheme;
                                            this.settings.other_mode = settings.other_mode;
                                            this.settings.interface_font = settings.interface_font;
                                            this.settings.appearance = settings.appearance;
                                            this.settings.beautify = settings.beautify;
                                        }
                                        this.apply_theme_preference(Some(window), cx);
                                    }
                                    Err(error) => window.push_notification(
                                        Notification::new()
                                            .title("Could not reload settings")
                                            .message(error)
                                            .with_type(NotificationType::Error),
                                        cx,
                                    ),
                                }
                            }))
                            .child("Reload theme"),
                    ),
            )
    }

    fn sidebar_layout_preview(
        &self,
        layout: settings::SidebarLayout,
        narrow: bool,
        tokens: ThemeTokens,
    ) -> Div {
        use settings::SidebarLayout;
        let unit = |n: f32| px(if narrow { n * 0.75 } else { n });
        let ink = tokens.sidebar_fg;
        let bar = |width, height, color| {
            div().w(gpui::relative(width)).h(unit(height)).rounded_full().bg(color)
        };
        let icon = |path: &'static str| {
            svg().path(path).flex_none().size(unit(13.)).text_color(tokens.sidebar_icon)
        };
        let tile = |color: Hsla, size| {
            div().flex_none().size(unit(size)).rounded(unit(size * 0.3)).bg(color.opacity(0.65))
        };
        let projects = [tokens.ring, tokens.block_success, tokens.block_warning];
        let multiline = layout == SidebarLayout::ProjectFolders && self.settings.sidebar.multiline_folder_rows;
        let row = || div().flex().items_center().gap(unit(6.)).px(unit(5.)).h(unit(22.)).rounded(unit(5.));
        let session = |width, active, project: usize| {
            let color = if active { tokens.sidebar_item_active_fg } else { ink };
            row()
                .when(active, |item| item.bg(tokens.sidebar_item_active))
                .when(layout == SidebarLayout::ProjectFolders, |item| item.pl(unit(22.)))
                .when(layout == SidebarLayout::Inbox, |item| item.child(tile(projects[project], 12.)))
                .child(
                    div().flex_1().min_w_0().flex().flex_col().gap(unit(3.))
                        .child(bar(width, 5., color.opacity(if active { 0.68 } else { 0.4 })))
                        .when(multiline, |lines| lines.child(bar(0.4, 3., color.opacity(0.23)))),
                )
                .child(div().flex_none().size(unit(5.)).rounded_full().bg(color.opacity(0.24)))
        };
        let heading = |path, width| {
            row().child(icon(path)).child(bar(width, 5., ink.opacity(0.58)))
        };
        let list = div().flex_1().min_w_0().flex().flex_col().p(unit(7.));
        let preview = div().flex().h(unit(178.)).rounded(unit(7.)).overflow_hidden()
            .bg(tokens.sidebar_bg).border_1().border_color(tokens.sidebar_border);
        match layout {
            SidebarLayout::Inbox => preview.child(
                list.child(session(0.78, true, 0))
                    .child(session(0.51, false, 1))
                    .child(session(0.65, false, 0))
                    .child(session(0.86, false, 2))
                    .child(session(0.58, false, 1))
                    .child(div().flex_1())
                    .child(heading("icons/chevron-right.svg", 0.36))
                    .child(heading("icons/chevron-right.svg", 0.47)),
            ),
            SidebarLayout::ProjectFolders => preview.child(
                list.child(heading("icons/folder.svg", 0.52))
                    .child(session(0.76, true, 0))
                    .child(session(0.49, false, 0))
                    .child(heading("icons/folder.svg", 0.38).mt(unit(6.)))
                    .child(session(0.63, false, 1))
                    .child(session(0.85, false, 1))
                    .child(div().flex_1())
                    .child(heading("icons/chevron-right.svg", 0.47)),
            ),
            SidebarLayout::ProjectRail => preview
                .child(
                    div().flex_none().flex().flex_col().items_center().w(unit(34.))
                        .pt(unit(9.)).gap(unit(9.)).border_r_1().border_color(tokens.sidebar_border)
                        .bg(ink.opacity(0.04))
                        .child(tile(projects[0], 20.).border_2().border_color(tokens.ring))
                        .child(tile(projects[1], 20.))
                        .child(tile(projects[2], 20.))
                        .child(icon("icons/plus.svg")),
                )
                .child(
                    list.child(
                        div().flex().flex_col().gap(unit(5.)).p(unit(5.))
                            .child(bar(0.56, 6., ink.opacity(0.7)))
                            .child(bar(0.84, 4., ink.opacity(0.27))),
                    )
                    .child(heading("icons/plus.svg", 0.48).my(unit(7.))
                        .border_1().border_color(tokens.sidebar_border).bg(ink.opacity(0.05)))
                    .child(session(0.82, true, 0))
                    .child(session(0.53, false, 0))
                    .child(session(0.69, false, 0))
                    .child(session(0.44, false, 0)),
                ),
        }
    }

    fn render_sidebar_settings(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        use settings::SidebarLayout;
        let tokens = self.tokens(cx);
        let layout = self.settings.sidebar.layout;
        let choices = [
            (SidebarLayout::Inbox, "Inbox", "All sessions in one list"),
            (SidebarLayout::ProjectFolders, "Project folders", "Sessions grouped by project"),
            (SidebarLayout::ProjectRail, "Project rail", "One project at a time"),
        ];
        let cards = choices.into_iter().map(|(value, label, description)| {
            let selected = layout == value;
            div()
                .id(("sidebar-layout", value as usize))
                .debug_selector(move || format!("sidebar-layout-{label}"))
                .role(gpui::Role::Button).aria_label(label).aria_selected(selected).tab_index(0)
                .min_w_0().p(px(if narrow { 3. } else { 6. })).rounded(px(12.))
                .border_2().border_color(if selected { tokens.ring } else { tokens.card_border })
                .bg(if selected { tokens.ring.opacity(0.06) } else { tokens.card_bg })
                .cursor_pointer()
                .hover(move |card| card.bg(tokens.card_hover))
                .focus_visible(move |card| card.border_color(tokens.text_primary))
                .child(self.sidebar_layout_preview(value, narrow, tokens))
                .child(
                    div().flex().items_center().pt(px(8.)).pb(px(4.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .when_else(
                            narrow,
                            |row| row.justify_center().text_center().text_size(px(11.)),
                            |row| row.justify_between().px(px(5.)),
                        )
                        .child(label)
                        .when(selected && !narrow, |row| row.child(svg().path("icons/status-check.svg")
                            .size(px(14.)).text_color(tokens.ring))),
                )
                .when(!narrow, |card| card.child(
                    div().px(px(5.)).pb(px(5.)).text_size(px(12.))
                        .text_color(tokens.text_secondary).child(description),
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.settings.sidebar.layout != value {
                        this.settings.sidebar.layout = value;
                        this.sidebar_selection = SidebarSelection::default();
                        this.reset_sidebar_motion();
                        this.sidebar_layout_changed(cx);
                    }
                }))
        });
        div()
            .text_size(px(13.0))
            .child(div().grid().grid_cols(3).gap(px(if narrow { 6. } else { 12. })).pb(px(18.)).children(cards))
            .when(layout == SidebarLayout::ProjectFolders, |page| {
                let app = cx.weak_entity();
                let switch = gpui_component::switch::Switch::new("sidebar-multiline")
                    .small()
                    .checked(self.settings.sidebar.multiline_folder_rows)
                    .on_click(move |value, _, cx| {
                        let _ = app.update(cx, |this, cx| {
                            this.settings.sidebar.multiline_folder_rows = *value;
                            this.sidebar_layout_changed(cx);
                        });
                    });
                page.child(style_row(
                    "Multi-line folder rows",
                    "Show the Git branch below each session when available.",
                    div().debug_selector(|| "sidebar-multiline".into()).child(switch),
                    narrow,
                    tokens,
                ))
            })
    }

    fn sidebar_layout_changed(&mut self, cx: &mut Context<Self>) {
        self.sidebar_inbox_scroll.set_offset(Point::default());
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn render_restore_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        let tokens = self.tokens(cx);
        let restore = self.settings.restore.clone();
        let toggles = [
            (
                "close-to-background",
                "Keep Shob running when the window closes",
                "Keep sessions and desktop dictation running when a system tray or menu-bar icon is available.",
                self.settings.close_to_background,
            ),
            (
                "restore-sessions",
                "Restore sessions on launch",
                "Reopen projects, tabs, splits, focus and working directories.",
                restore.sessions,
            ),
            (
                "restore-scrollback",
                "Restore terminal scrollback",
                "Seed the previous screen text above the fresh shell prompt.",
                restore.scrollback,
            ),
            (
                "restore-agent-history",
                "Save agent history",
                "Keep conversation transcripts and resume shob sessions after a restart.",
                restore.agent_history,
            ),
            (
                "share-launch-stats",
                "Share daily launch statistics",
                "Starting next launch, send install ID, OS, architecture, version, theme, startup time range, restore setting and workspace size and modes. No content or providers. Reports kept 30 days.",
                self.settings.share_launch_stats,
            ),
        ];
        let toggle_rows = toggles
            .into_iter()
            .map(|(id, title, subtitle, on)| {
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(tokens.card_border)
                    .cursor(CursorStyle::PointingHand)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_restore_option(id, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(tokens.text_primary)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(tokens.text_secondary)
                                    .child(subtitle),
                            ),
                    )
                    .child(
                        div()
                            .w(px(34.0))
                            .h(px(20.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .when(on, |switch| switch.justify_end())
                            .p(px(2.0))
                            .rounded_full()
                            .bg(if on {
                                tokens.ring
                            } else {
                                tokens.pill_inactive_bg
                            })
                            .child(div().size(px(16.0)).rounded_full().bg(tokens.text_primary)),
                    )
            })
            .collect::<Vec<_>>();

        div()
            .rounded(px(8.0))
            .border_1()
            .border_color(tokens.card_border)
            .bg(tokens.card_bg)
            .overflow_hidden()
            .children(toggle_rows)
    }

    fn render_archive_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        let tokens = self.tokens(cx);
        let archived_threads = self.sidebar_archived_thread_refs();
        let empty = archived_threads.is_empty();
        let archived_rows = archived_threads
            .into_iter()
            .map(|(project_idx, session_idx, title)| {
                div()
                    .id(ElementId::Name(
                        format!("archived-thread-{project_idx}-{session_idx}").into(),
                    ))
                    .debug_selector(|| "archived-thread".into())
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(7.0))
                    .border_t_1()
                    .border_color(tokens.card_border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.0))
                            .text_color(tokens.text_primary)
                            .child(title),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(
                                format!("restore-thread-{project_idx}-{session_idx}").into(),
                            ))
                            .tab_index(0)
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(tokens.card_border)
                            .text_size(px(11.0))
                            .text_color(tokens.text_primary)
                            .cursor(CursorStyle::PointingHand)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.restore_sidebar_thread(project_idx, session_idx, cx);
                            }))
                            .child("Restore"),
                    )
            })
            .collect::<Vec<_>>();
        div()
            .debug_selector(|| "archived-threads".into())
            .rounded(px(8.0))
            .border_1()
            .border_color(tokens.card_border)
            .bg(tokens.card_bg)
            .overflow_hidden()
            .when(empty, |card| {
                card.child(
                    div()
                        .p(px(16.0))
                        .text_size(px(13.0))
                        .text_color(tokens.text_secondary)
                        .child("No archived threads yet."),
                )
            })
            .children(archived_rows)
    }

    fn render_storage_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        let tokens = self.tokens(cx);
        let confirm = self.clear_data_confirm;
        let data_dir = paths::data_dir();
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(10.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(tokens.card_border)
                    .bg(tokens.card_bg)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .min_w(px(0.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(tokens.text_secondary)
                                    .child("App data folder"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(tokens.text_primary)
                                    .truncate()
                                    .child(data_dir.display().to_string()),
                            ),
                    )
                    .child(
                        div()
                            .id("open-data-folder")
                            .debug_selector(|| "open-data-folder".into())
                            .tab_index(0)
                            .flex_shrink_0()
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(tokens.card_border)
                            .text_size(px(12.0))
                            .text_color(tokens.text_primary)
                            .cursor(CursorStyle::PointingHand)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_data_folder(cx);
                            }))
                            .child("Open folder"),
                    ),
            )
            .child(self.render_local_storage_usage(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .p(px(14.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(tokens.block_failure.opacity(0.4))
                    .bg(tokens.card_bg)
                    .child(div().text_size(px(13.0)).font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary).child("Clear saved sessions & history"))
                    .child(div().text_size(px(12.0)).text_color(tokens.text_secondary)
                        .child(if self.clear_data_running {
                            "Clearing saved data…"
                        } else if confirm {
                            "This cannot be undone. Your settings will be kept. Restart Shob to resume saving the workspace."
                        } else if self.workspace_cleared {
                            "Workspace saving is paused until you restart Shob."
                        } else {
                            "Delete saved layouts, scrollback, and Shob-owned agent sessions. Your settings will be kept."
                        }))
                    .child(
                        div().flex().flex_wrap().gap(px(8.0))
                            .when(confirm, |actions| actions.child(
                                div().id("cancel-clear-saved-data").debug_selector(|| "cancel-clear-saved-data".into())
                                    .tab_index(0).px(px(10.0)).py(px(6.0)).rounded(px(6.0))
                                    .bg(tokens.secondary_btn_bg).text_size(px(12.0)).text_color(tokens.text_primary)
                                    .cursor_pointer().hover(move |button| button.bg(tokens.secondary_btn_hover))
                                    .child("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.clear_data_confirm = false;
                                        this.settings_focus.focus(window, cx);
                                        cx.notify();
                                    })),
                            ))
                            .child(
                                div().id(if confirm { "confirm-clear-saved-data" } else { "clear-saved-data" })
                                    .debug_selector(move || if confirm { "confirm-clear-saved-data" } else { "clear-saved-data" }.into())
                                    .tab_index(0).px(px(10.0)).py(px(6.0)).rounded(px(6.0))
                                    .bg(tokens.block_failure.opacity(0.12)).text_color(tokens.block_failure).text_size(px(12.0))
                                    .cursor_pointer().hover(move |button| button.bg(tokens.block_failure.opacity(0.20)))
                                    .child(if !confirm { "Clear saved data…" } else if self.local_storage.busy { "Updating storage…" } else { "Confirm clear" })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.settings_focus.focus(window, cx);
                                        this.clear_saved_data(cx);
                                    })),
                            ),
                    ),
            )
    }
}
