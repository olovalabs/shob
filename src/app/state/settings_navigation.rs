struct SettingsPage {
    id: &'static str,
    title: &'static str,
    description: &'static str,
    icon: &'static str,
}

impl SettingsSection {
    const GROUPS: [(&str, &[Self]); 3] = [
        ("Personal", &[Self::Appearance, Self::Themes, Self::Skills]),
        ("Workspace", &[Self::Restore, Self::Archive, Self::Storage]),
        ("Application", &[Self::Browser, Self::Acp, Self::Updates]),
    ];

    fn page(self) -> SettingsPage {
        let (id, title, description, icon) = match self {
            Self::Appearance => (
                "settings-nav-appearance",
                "Appearance",
                "Choose a light or dark appearance, or follow your system.",
                "icons/sun.svg",
            ),
            Self::Themes => (
                "settings-nav-themes",
                "Themes",
                "Choose a palette for Shob and the terminal.",
                "icons/palette.svg",
            ),
            Self::Restore => (
                "settings-nav-restore",
                "Session Restore",
                "Choose what Shob brings back when you reopen it.",
                "icons/history.svg",
            ),
            Self::Archive => (
                "settings-nav-archive",
                "Archived Threads",
                "Restore archived threads to your workspace sidebar.",
                "icons/archive.svg",
            ),
            Self::Storage => (
                "settings-nav-storage",
                "Storage",
                "Manage local data, scrollback, and saved history.",
                "icons/database.svg",
            ),
            Self::Browser => (
                "settings-nav-browser",
                "Browser",
                if crate::browser_automation::SUPPORTED {
                    "Use the Browser pane from Agent chat."
                } else {
                    "Install optional browser support for @browser in Agent chat."
                },
                "icons/globe.svg",
            ),
            Self::Skills => (
                "settings-nav-skills",
                "Skills",
                "Extend Agent chat with reusable instructions for specific tasks.",
                "icons/sparkle.svg",
            ),
            Self::Acp => (
                "settings-nav-acp",
                "ACP Agents",
                "Connect coding agents installed on this device.",
                "icons/terminal.svg",
            ),
            Self::Updates => (
                "settings-nav-updates",
                "Updates",
                "Check for new stable releases of Shob.",
                "icons/download.svg",
            ),
        };
        SettingsPage {
            id,
            title,
            description,
            icon,
        }
    }
}

fn acp_badge(label: impl Into<SharedString>, color: Hsla) -> gpui::Div {
    div().flex_shrink_0().px(px(7.0)).py(px(2.0)).rounded_full()
        .bg(color.opacity(0.12)).text_color(color).text_size(px(11.0)).child(label.into())
}

impl AppState {
    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_sidebar_search(window, cx);
        self.close_sidebar_project_picker(window, cx);
        self.close_sidebar_thread_menu(cx);
        self.close_terminal_context_menu(cx);
        self.close_history_search(window, cx);
        self.compact_sidebar_open = false;
        self.clear_data_confirm = false;
        self.active_view = ActiveView::Settings;
        self.settings_focus.focus(window, cx);
        self.enter_settings_section(window, cx);
        cx.notify();
    }

    fn enter_settings_section(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.settings_section {
            SettingsSection::Skills => self.enter_skills_settings(window, cx),
            SettingsSection::Acp => self.refresh_acp_agents(false, cx),
            _ => {}
        }
    }

    fn refresh_acp_agents(&mut self, force: bool, cx: &mut Context<Self>) {
        use crate::acp_agents::Discovery;
        let cwd = self.focused_pane_id.and_then(|id| self.pane_ref(id)).map(|pane| self.agent_working_directory(pane));
        self.agent_catalog.refresh_acp(self.settings.acp_agents_enabled, cwd, force);
        if matches!(self.acp_agents, Discovery::Checking(_)) || (!force && self.acp_agents.paths().is_some()) {
            return;
        }
        let previous = match std::mem::take(&mut self.acp_agents) {
            Discovery::Ready(paths) => Some(paths),
            _ => None,
        };
        self.acp_agents = Discovery::Checking(previous);
        cx.spawn(async move |this, cx| {
            let agents = smol::unblock(crate::acp_agents::discover).await;
            let _ = this.update(cx, |this, cx| {
                this.acp_agents = Discovery::Ready(Box::new(agents));
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_acp_agents(&mut self, cx: &mut Context<Self>) {
        self.settings.acp_agents_enabled = !self.settings.acp_agents_enabled;
        self.refresh_acp_agents(self.settings.acp_agents_enabled, cx);
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn render_acp_settings(&self, narrow: bool, cx: &mut Context<Self>) -> gpui::Div {
        use crate::acp_agents::{AGENTS, Discovery};
        use gpui_component::Disableable as _;
        let tokens = self.tokens(cx);
        let enabled = self.settings.acp_agents_enabled;
        let busy = matches!(self.acp_agents, Discovery::Checking(_)) || self.agent_catalog.acp_pending.is_some();
        let paths = self.acp_agents.paths();
        let installed_count = paths.map_or(0, |paths| paths.iter().flatten().count());
        let switch_label = if enabled { "Disable ACP agents" } else { "Enable ACP agents" };
        let toggle = div()
            .id("toggle-acp-agents")
            .debug_selector(|| "toggle-acp-agents".into())
            .role(gpui::Role::Button)
            .aria_label(switch_label)
            .tab_index(0)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .px(px(14.0))
            .py(px(12.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(tokens.card_border)
            .bg(tokens.card_bg)
            .hover(move |row| row.bg(tokens.card_hover))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| this.toggle_acp_agents(cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    this.toggle_acp_agents(cx);
                }
            }))
            .child(div().min_w_0().flex_1().flex().flex_col().gap(px(3.0))
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("Show ACP agents in the model picker"))
                .child(div().text_size(px(12.0)).text_color(tokens.text_secondary).child("Uses your existing CLI sign-ins. Credentials stay with each agent.")))
            .child(div().w(px(34.0)).h(px(20.0)).flex_shrink_0().flex().items_center()
                .when(enabled, |switch| switch.justify_end())
                .p(px(2.0)).rounded_full()
                .bg(if enabled { tokens.ring } else { tokens.pill_inactive_bg })
                .child(div().size(px(16.0)).rounded_full().bg(tokens.text_primary)));
        let refresh = Button::new("refresh-acp-models")
            .small()
            .outline()
            .label(if busy { "Refreshing…" } else if enabled { "Refresh models" } else { "Rescan" })
            .disabled(busy)
            .on_click(cx.listener(|this, _, _, cx| this.refresh_acp_agents(true, cx)));
        let installed_header = div().flex().items_center().justify_between().gap(px(8.0))
            .child(div().flex().items_center().gap(px(8.0))
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("Installed agents"))
                .when(paths.is_some(), |heading| heading.child(acp_badge(installed_count.to_string(), tokens.text_secondary))))
            .child(refresh);
        let installed = div().rounded(px(8.0)).border_1().border_color(tokens.card_border).bg(tokens.card_bg).overflow_hidden();
        let installed = if let Some(paths) = paths.filter(|_| installed_count > 0) {
            installed.children(paths.iter().enumerate().filter_map(|(index, path)| path.as_deref().map(|path| (index, path)))
                .enumerate().map(|(row, (index, path))| self.render_installed_acp_agent(index, path, narrow, cx)
                    .when(row != 0, |row| row.border_t_1().border_color(tokens.card_border))))
        } else {
            installed.child(div().px(px(14.0)).py(px(16.0)).flex().flex_col().gap(px(4.0))
                .child(if paths.is_none() { "Looking for local agents…" } else { "No supported agents found" })
                .when(paths.is_some(), |empty| empty.child(div().text_size(px(12.0)).text_color(tokens.text_secondary)
                    .child("Install a CLI or adapter from the list below, then refresh."))))
        };
        div()
            .flex().flex_col().gap(px(20.0))
            .text_size(px(13.0)).text_color(tokens.text_primary)
            .child(toggle)
            .child(div().flex().flex_col().gap(px(8.0)).child(installed_header).child(installed))
            .when_some(paths.filter(|_| installed_count < AGENTS.len()), |body, paths| {
                body.child(div().flex().flex_col().gap(px(8.0))
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("Not installed"))
                    .child(div().grid().grid_cols(if narrow { 1 } else { 2 }).gap(px(6.0))
                        .children(AGENTS.iter().zip(paths).filter(|(_, path)| path.is_none()).map(|(agent, _)| {
                            div().flex().items_center().gap(px(8.0)).px(px(10.0)).py(px(6.0))
                                .rounded(px(6.0)).border_1().border_color(tokens.card_border).bg(tokens.card_bg)
                                .child(Self::render_picker_provider_icon(agent.id, agent.icon.into(), px(16.0), tokens.text_secondary))
                                .child(div().min_w_0().flex_1().truncate().child(agent.name))
                                .child(div().flex_shrink_0().text_size(px(11.0)).text_color(tokens.text_secondary)
                                    .child(if agent.adapter { format!("Adapter: {}", agent.command) } else { agent.command.to_owned() }))
                        }))))
            })
    }

    fn render_installed_acp_agent(&self, index: usize, path: &Path, narrow: bool, cx: &mut Context<Self>) -> gpui::Div {
        use gpui_component::button::ButtonVariants as _;
        let tokens = self.tokens(cx);
        let agent = &crate::acp_agents::AGENTS[index];
        let error = self.agent_catalog.acp_errors[index].as_deref();
        let needs_sign_in = error.is_some_and(crate::acp_session::requires_sign_in);
        let ready = self.agent_catalog.acp_data.providers.iter().any(|provider| provider.id == agent.id);
        let (label, color): (SharedString, Hsla) = if !self.settings.acp_agents_enabled {
            ("Detected".into(), tokens.text_secondary)
        } else if needs_sign_in {
            ("Sign-in required".into(), tokens.block_warning)
        } else if error.is_some() {
            ("Couldn’t load models".into(), tokens.block_warning)
        } else if ready {
            let models = self.agent_catalog.acp_data.models.iter().filter(|model| model.provider == agent.id && !model.id.is_empty()).count();
            (match models {
                0 => "Default model".into(),
                1 => "1 model".into(),
                count => format!("{count} models").into(),
            }, tokens.block_success)
        } else if self.agent_catalog.acp_pending.is_some() {
            ("Checking models…".into(), tokens.text_secondary)
        } else {
            ("Detected".into(), tokens.text_secondary)
        };
        let path_label: SharedString = path.display().to_string().into();
        let full_path = path_label.clone();
        let identity = div().min_w_0().flex_1().flex().items_center().gap(px(10.0))
            .child(div().size(px(32.0)).flex_shrink_0().flex().items_center().justify_center().rounded(px(7.0)).bg(tokens.card_hover)
                .child(Self::render_picker_provider_icon(agent.id, agent.icon.into(), px(18.0), tokens.text_primary)))
            .child(div().min_w_0().flex_1().flex().flex_col().gap(px(2.0))
                .child(div().flex().items_center().gap(px(6.0))
                    .child(div().truncate().font_weight(gpui::FontWeight::SEMIBOLD).child(agent.name))
                    .when(agent.uses_pi_rpc(path), |name| name.child(acp_badge("Native RPC", tokens.text_secondary))))
                .child(div().id(("acp-executable", index)).truncate().text_size(px(11.0)).text_color(tokens.text_secondary)
                    .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(full_path.clone()).build(window, cx))
                    .child(path_label)));
        let sign_in = Button::new(("acp-sign-in", index))
            .small().label(if needs_sign_in { "Sign in" } else { "Manage sign-in" })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.agent_catalog.invalidate_acp();
                this.create_projectless_session_with_draft(SessionKind::Terminal, Some(agent.login.to_owned()), window, cx);
            }));
        div().flex().flex_col().gap(px(6.0)).px(px(12.0)).py(px(8.0))
            .child(div().flex().gap(px(8.0)).items_center()
                .when(narrow, |row| row.flex_col().items_start())
                .child(identity.when(narrow, |identity| identity.w_full()))
                .child(div().flex().flex_shrink_0().items_center().gap(px(6.0))
                    .when(narrow, |actions| actions.w_full().pl(px(42.0)).justify_between())
                    .child(acp_badge(label, color))
                    .child(if needs_sign_in { sign_in.outline() } else { sign_in.ghost() })))
            .when_some(error.filter(|_| !needs_sign_in), |row, error| {
                row.child(div().pl(px(42.0)).text_size(px(12.0)).text_color(tokens.text_secondary).child(error.to_owned()))
            })
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_data_confirm = false;
        self.active_view = ActiveView::Workspace;
        if let Some(pane_id) = self.focused_pane_id {
            self.focus_pane(pane_id, window, cx);
        }
        cx.notify();
    }

    fn render_settings_page(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let tokens = self.tokens(cx);
        let compact = window.viewport_size().width < px(720.0);
        let narrow_content = window.viewport_size().width < px(if compact { 540.0 } else { 850.0 });
        let section = self.settings_section;
        let page = section.page();
        let content = match section {
            SettingsSection::Appearance => self.render_appearance_section(narrow_content, cx),
            SettingsSection::Themes => self.render_themes_section(narrow_content, cx),
            SettingsSection::Restore => self.render_restore_section(cx),
            SettingsSection::Archive => self.render_archive_section(cx),
            SettingsSection::Storage => self.render_storage_section(cx),
            SettingsSection::Browser => self.render_browser_section(cx),
            SettingsSection::Skills => self.render_skills_section(narrow_content, cx),
            SettingsSection::Acp => self.render_acp_settings(narrow_content, cx),
            SettingsSection::Updates => self.render_updates(cx),
        };
        let titlebar = self
            .desktop_titlebar(cx)
            .h(px(42.0))
            .bg(tokens.titlebar_bg)
            .border_color(tokens.titlebar_border)
            .child(
                div()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .id("settings-close-btn")
                            .debug_selector(|| "settings-close-btn".into())
                            .role(gpui::Role::Button)
                            .aria_label("Back to workspace")
                            .tab_index(0)
                            .occlude()
                            .h(px(30.0))
                            .px(px(8.0))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .rounded(px(7.0))
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .text_size(px(12.0))
                            .text_color(tokens.text_secondary)
                            .cursor_pointer()
                            .hover(move |button| {
                                button.bg(tokens.card_hover).text_color(tokens.text_primary)
                            })
                            .focus_visible(move |button| button.border_color(tokens.ring))
                            .child(
                                svg()
                                    .path("icons/arrow-left.svg")
                                    .size(px(15.0))
                                    .text_color(tokens.text_secondary),
                            )
                            .child("Workspace")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.close_settings(window, cx)),
                            ),
                    )
                    .when(compact, |bar| {
                        bar.child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child("Settings"),
                        )
                    }),
            );
        div()
            .id("settings-root")
            .track_focus(&self.settings_focus)
            .tab_group()
            .size_full()
            .flex()
            .flex_col()
            .bg(tokens.window_bg)
            .text_color(tokens.text_primary)
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                let shortcut =
                    key.modifiers.control || cfg!(target_os = "macos") && key.modifiers.platform;
                if key.key == "escape" && this.clear_data_confirm {
                    this.clear_data_confirm = false;
                    cx.stop_propagation();
                    cx.notify();
                } else if key.key == "escape" || shortcut && !key.modifiers.alt && key.key == "," {
                    cx.stop_propagation();
                    this.close_settings(window, cx);
                }
            }))
            .child(titlebar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(compact, |layout| layout.flex_col())
                    .child(self.render_settings_navigation(compact, tokens, cx))
                    .child(
                        div()
                            .id(("settings-scroll", section as usize))
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .child(
                                div().size_full().overflow_y_scrollbar().child(
                                    div()
                                        .w_full()
                                        .max_w(px(800.0))
                                        .mx_auto()
                                        .px(px(if compact { 16.0 } else { 28.0 }))
                                        .py(px(if compact { 20.0 } else { 30.0 }))
                                        .flex()
                                        .flex_col()
                                        .gap(px(22.0))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap(px(5.0))
                                                .child(
                                                    div()
                                                        .text_size(px(25.0))
                                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                                        .child(page.title),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(13.0))
                                                        .text_color(tokens.text_secondary)
                                                        .child(page.description),
                                                ),
                                        )
                                        .child(content),
                                ),
                            ),
                    ),
            )
    }

    fn render_settings_navigation(
        &self,
        compact: bool,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let rail = div()
            .id("settings-navigation")
            .debug_selector(|| "settings-navigation".into())
            .flex_shrink_0()
            .bg(tokens.sidebar_bg)
            .border_color(tokens.sidebar_border);
        if compact {
            rail.w_full()
                .border_b_1()
                .p(px(8.0))
                .grid()
                .grid_cols(3)
                .gap(px(4.0))
                .children(
                    SettingsSection::GROUPS
                        .iter()
                        .flat_map(|(_, sections)| sections.iter().copied())
                        .map(|section| self.render_settings_link(section, true, tokens, cx)),
                )
        } else {
            rail.w(px(214.0))
                .h_full()
                .border_r_1()
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(17.0))
                .overflow_y_scroll()
                .child(
                    div()
                        .px(px(9.0))
                        .py(px(4.0))
                        .text_size(px(17.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child("Settings"),
                )
                .children(
                    SettingsSection::GROUPS
                        .into_iter()
                        .map(|(label, sections)| {
                            div()
                                .flex()
                                .flex_col()
                                .flex_shrink_0()
                                .gap(px(3.0))
                                .child(
                                    div()
                                        .px(px(10.0))
                                        .pb(px(4.0))
                                        .text_size(px(11.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(tokens.text_secondary)
                                        .child(label),
                                )
                                .children(sections.iter().map(|&section| {
                                    self.render_settings_link(section, false, tokens, cx)
                                }))
                        }),
                )
        }
    }

    fn render_settings_link(
        &self,
        section: SettingsSection,
        compact: bool,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let page = section.page();
        let selected = self.settings_section == section;
        let label = match (compact, section) {
            (true, SettingsSection::Restore) => "Restore",
            (true, SettingsSection::Archive) => "Archive",
            _ => page.title,
        };
        let icon_color = if selected {
            tokens.ring
        } else {
            tokens.sidebar_muted
        };
        div()
            .id(page.id)
            .debug_selector(move || page.id.into())
            .role(gpui::Role::Button)
            .aria_label(page.title)
            .tab_index(0)
            .min_w_0()
            .h(px(if compact { 32.0 } else { 36.0 }))
            .px(px(8.0))
            .border_1()
            .border_color(gpui::transparent_black())
            .rounded(px(7.0))
            .flex()
            .items_center()
            .gap(px(7.0))
            .cursor_pointer()
            .when(selected, |item| item.bg(tokens.sidebar_item_active))
            .hover(move |item| {
                item.bg(if selected {
                    tokens.sidebar_item_active
                } else {
                    tokens.sidebar_item_hover
                })
            })
            .focus_visible(move |item| item.border_color(tokens.ring))
            .child(
                svg()
                    .path(page.icon)
                    .size(px(15.0))
                    .flex_shrink_0()
                    .text_color(icon_color),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(if selected {
                        tokens.sidebar_item_active_fg
                    } else {
                        tokens.sidebar_fg
                    })
                    .child(label),
            )
            .when(
                section == SettingsSection::Updates && self.update_state.needs_attention(),
                |item| {
                    item.child(div().flex_1()).child(
                        div()
                            .size(px(6.0))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(tokens.ring),
                    )
                },
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.settings_section = section;
                this.clear_data_confirm = false;
                this.enter_settings_section(window, cx);
                cx.notify();
            }))
    }
}
