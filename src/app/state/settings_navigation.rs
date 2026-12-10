const SETTINGS_NAV_WIDTH: Pixels = px(246.0);

struct SettingsPage {
    id: &'static str,
    title: &'static str,
    description: &'static str,
    icon: &'static str,
}

impl SettingsSection {
    const GROUPS: [(&'static str, &'static [Self]); 3] = [
        (
            "App",
            &[Self::Appearance, Self::Themes, Self::Voice, Self::Shortcuts, Self::Updates],
        ),
        ("Workspace", &[Self::Restore, Self::Archive, Self::Storage]),
        ("Integrations", &[Self::Acp, Self::Skills, Self::Browser]),
    ];

    fn matching(
        group: &'static str,
        sections: &'static [Self],
        query: &str,
    ) -> impl Iterator<Item = Self> {
        sections.iter().copied().filter(move |section| {
            let page = section.page();
            query.split_whitespace().all(|term| {
                [page.title, page.description, group].iter().any(|text| {
                    text.as_bytes()
                        .windows(term.len())
                        .any(|part| part.eq_ignore_ascii_case(term.as_bytes()))
                })
            })
        })
    }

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
            Self::Shortcuts => (
                "settings-nav-shortcuts",
                "Keyboard shortcuts",
                "Customize keyboard shortcuts for Shob, the agent, and the terminal.",
                "icons/keyboard.svg",
            ),
            Self::Restore => (
                "settings-nav-restore",
                "Session restore",
                "Choose what Shob brings back when you reopen it.",
                "icons/history.svg",
            ),
            Self::Archive => (
                "settings-nav-archive",
                "Archived threads",
                "Restore archived threads to your workspace sidebar.",
                "icons/archive.svg",
            ),
            Self::Storage => (
                "settings-nav-storage",
                "Local storage",
                "See what takes up space and remove selected local files.",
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
                "ui_icons/blocks.svg",
            ),
            Self::Acp => (
                "settings-nav-acp",
                "ACP Agents",
                "Connect coding agents installed on this device.",
                "icons/terminal.svg",
            ),
            Self::Voice => (
                "settings-nav-voice",
                "Voice",
                "",
                "icons/mic.svg",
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

const ACP_INSTALLED: usize = 0;
const ACP_AVAILABLE: usize = 1;

fn acp_badge(label: impl Into<SharedString>, color: Hsla) -> gpui::Div {
    div().flex_shrink_0().px(px(7.0)).py(px(2.0)).rounded_full()
        .bg(color.opacity(0.12)).text_color(color).text_size(px(11.0)).child(label.into())
}

/// Full-color logo asset, and whether its artwork has square corners to round.
fn acp_logo(id: &str) -> Option<(&'static str, bool)> {
    match id {
        "acp-opencode" => Some(("logos/opencode.webp", false)),
        "acp-antigravity" => Some(("icons/provider/antigravity.png", false)),
        "acp-codex" => Some(("logos/codex.png", true)),
        "acp-claude" => Some(("logos/claude.png", true)),
        "acp-cursor" => Some(("logos/cursor.png", true)),
        "acp-grok" => Some(("logos/grok.png", true)),
        "acp-pi" => Some(("logos/pi.png", false)),
        "acp-omp" => Some(("logos/omp.png", false)),
        _ => None,
    }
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
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search settings")
                .max_bytes(256)
        });
        let subscription = cx.subscribe_in(&search, window, |this, input, event, window, cx| {
            match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { secondary: false } => {
                    let query = input.read(cx).value();
                    let query = query.trim();
                    if !query.is_empty()
                        && let Some(section) = SettingsSection::GROUPS
                            .into_iter()
                            .flat_map(|(group, sections)| {
                                SettingsSection::matching(group, sections, query)
                            })
                            .next()
                    {
                        this.settings_focus.focus(window, cx);
                        this.select_settings_section(section, window, cx);
                    }
                }
                _ => {}
            }
        });
        self.settings_navigation_search = Some((search, subscription));
        self.active_view = ActiveView::Settings;
        self.settings_focus.focus(window, cx);
        self.enter_settings_section(window, cx);
        cx.notify();
    }

    fn select_settings_section(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_section = section;
        self.clear_data_confirm = false;
        self.local_storage.confirm = None;
        self.clear_settings_navigation_search(window, cx);
        self.enter_settings_section(window, cx);
        cx.notify();
    }

    fn clear_settings_navigation_search(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some((input, _)) = &self.settings_navigation_search
            && input.read(cx).text().len() != 0
        {
            input.update(cx, |input, cx| input.set_value("", window, cx));
            true
        } else {
            false
        }
    }

    fn enter_settings_section(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.voice_dictation.desktop.shortcut_capture = None;
        self.stop_shortcut_recording();
        self.shortcut_map.cancel();
        match self.settings_section {
            SettingsSection::Shortcuts => self.enter_shortcut_settings(window, cx),
            SettingsSection::Skills => self.enter_skills_settings(window, cx),
            SettingsSection::Acp => {
                self.refresh_acp_agents(false, cx);
                if self.acp_maintenance.iter().all(|state| matches!(state, crate::acp_agents::Maintenance::Idle)) {
                    self.check_acp_updates(cx);
                }
            },
            SettingsSection::Voice => self.enter_voice_settings(window, cx),
            SettingsSection::Storage => self.update_local_storage(None, cx),
            _ => {}
        }
    }

    fn refresh_acp_agents(&mut self, force: bool, cx: &mut Context<Self>) {
        use crate::acp_agents::Discovery;
        let cwd = self.focused_pane_id.and_then(|id| self.pane_ref(id)).map(|pane| self.agent_working_directory(pane));
        self.agent_catalog.refresh_acp(self.settings.acp_agents_enabled, cwd, force, None);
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
                if this.acp_maintenance.iter().all(|state| matches!(state, crate::acp_agents::Maintenance::Idle)) {
                    this.check_acp_updates(cx);
                }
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

    fn toggle_acp_group(&mut self, group: usize, cx: &mut Context<Self>) {
        self.acp_collapsed[group] = !self.acp_collapsed[group];
        cx.notify();
    }

    fn check_acp_updates(&mut self, cx: &mut Context<Self>) {
        use crate::acp_agents::Maintenance;
        if self.acp_maintenance.iter().any(Maintenance::busy) { return; }
        let Some(paths) = self.acp_agents.paths().cloned() else { return; };
        for (index, path) in paths.into_iter().enumerate() {
            let Some(path) = path else { self.acp_maintenance[index] = Maintenance::Idle; continue; };
            self.acp_maintenance[index] = Maintenance::Checking;
            cx.spawn(async move |this, cx| {
                let result = smol::unblock(move || crate::acp_agents::check_maintenance(&path)).await;
                let _ = this.update(cx, |this, cx| {
                    this.acp_maintenance[index] = result;
                    cx.notify();
                });
            }).detach();
        }
        cx.notify();
    }

    fn update_acp_agent(&mut self, index: usize, cx: &mut Context<Self>) {
        use crate::acp_agents::{AGENTS, Maintenance};
        if self.acp_maintenance.iter().any(Maintenance::busy) { return; }
        let Some(path) = self.acp_agents.paths().and_then(|paths| paths[index].clone()) else { return; };
        let Maintenance::Ready { package, installed, latest } = self.acp_maintenance[index].clone() else { return; };
        if !crate::acp_agents::newer_release(&installed, &latest) { return; }
        if self.projects.iter().flat_map(|p| &p.sessions).flat_map(|s| &s.panes)
            .any(|pane| pane.chat.running && pane.chat.bridge_model.as_ref().is_some_and(|model| model.provider == AGENTS[index].id)) {
            self.acp_maintenance[index] = Maintenance::Failed("Finish active agent turns before updating, then check again.".into());
            cx.notify();
            return;
        }
        self.acp_maintenance[index] = Maintenance::Updating("Installing update…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (sender, receiver) = smol::channel::bounded(8);
            let (done_tx, done_rx) = smol::channel::bounded(1);
            smol::spawn(async move {
                let result = smol::unblock(move || crate::acp_agents::update_maintenance(&path, &package, &latest, |message| {
                    let _ = sender.try_send(message);
                })).await;
                let _ = done_tx.send(result).await;
            }).detach();
            while let Ok(message) = receiver.recv().await {
                let _ = this.update(cx, |this, cx| {
                    this.acp_maintenance[index] = Maintenance::Updating(message);
                    cx.notify();
                });
            }
            let Ok(result) = done_rx.recv().await else { return; };
            let _ = this.update(cx, |this, cx| {
                this.acp_maintenance[index] = result;
                this.agent_catalog.invalidate_acp();
                this.refresh_acp_agents(true, cx);
                cx.notify();
            });
        }).detach();
    }

    fn render_acp_maintenance(&self, cx: &mut Context<Self>) -> gpui::Div {
        use crate::acp_agents::{AGENTS, Maintenance};
        let tokens = self.tokens(cx);
        let busy = self.acp_maintenance.iter().any(Maintenance::busy);
        let mut section = div().flex().flex_col().gap(px(12.0))
            .child(div().flex().items_center().justify_between()
                .child(div().text_size(px(16.0)).font_weight(gpui::FontWeight::MEDIUM).child("Agent updates"))
                .child(Button::new("acp-check-updates").small().child(if busy { "Working…" } else { "Check for updates" })
                    .on_click(cx.listener(|this, _, _, cx| this.check_acp_updates(cx)))))
            .child(div().text_size(px(12.0)).text_color(tokens.text_secondary)
                .child("Checks the installed ACP package against its npm release. Other installation methods must be updated with their original installer."));
        if let Some(paths) = self.acp_agents.paths() {
            for (index, agent) in AGENTS.iter().enumerate().filter(|(i, _)| paths[*i].is_some()) {
                let (message, can_update) = match &self.acp_maintenance[index] {
                    Maintenance::Idle => ("Not checked".into(), false),
                    Maintenance::Checking => ("Checking installed and latest versions…".into(), false),
                    Maintenance::Updating(message) => (message.clone(), false),
                    Maintenance::Ready { installed, latest, .. } if installed == latest => (format!("{installed} · Up to date"), false),
                    Maintenance::Ready { installed, latest, .. } if crate::acp_agents::newer_release(installed, latest) => (format!("{installed} → {latest}"), true),
                    Maintenance::Ready { installed, latest, .. } => (format!("Installed {installed} · registry {latest}"), false),
                    Maintenance::Failed(error) => (format!("Failed: {error}"), false),
                    Maintenance::Unsupported(reason) => (format!("Manual update: {reason}"), false),
                };
                section = section.child(div().flex().items_center().gap(px(12.0))
                    .child(div().flex_1().min_w_0().flex().flex_col()
                        .child(agent.name)
                        .child(div().text_size(px(12.0)).text_color(tokens.text_secondary).child(message)))
                    .when(can_update && !busy, |row| row.child(Button::new(("acp-update", index)).small().child("Update")
                        .on_click(cx.listener(move |this, _, _, cx| this.update_acp_agent(index, cx))))));
            }
        }
        section
    }

    fn refresh_acp_usage(&mut self, cx: &mut Context<Self>) {
        if self.acp_usage_pending { return; }
        self.acp_usage_pending = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = crate::acp_session::codex_account_usage().await;
            let _ = this.update(cx, |this, cx| {
                this.acp_account_usage = Some(result);
                this.acp_usage_pending = false;
                cx.notify();
            });
        }).detach();
    }

    fn render_acp_usage(&self, cx: &mut Context<Self>) -> gpui::Div {
        let tokens = self.tokens(cx);
        let mut section = div().flex().flex_col().gap(px(12.0))
            .child(div().flex().items_center().justify_between()
                .child(div().text_size(px(16.0)).font_weight(gpui::FontWeight::MEDIUM).child("ACP usage"))
                .child(Button::new("acp-refresh-usage").small().child(if self.acp_usage_pending { "Refreshing…" } else { "Refresh usage" })
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_acp_usage(cx)))))
            .child(div().font_weight(gpui::FontWeight::MEDIUM).child("Codex account limits"))
            .child(div().text_size(px(12.0)).text_color(tokens.text_secondary)
                .child("Context usage reported by ACP conversations in this workspace. These are not account rate limits."));
        match &self.acp_account_usage {
            Some(Ok(windows)) => {
                for window in windows {
                    let reset = window.resets_at.and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
                        .map_or("Reset unknown".into(), |time| format!("Resets {} UTC", time.format("%b %d, %H:%M")));
                    section = section.child(div().flex().flex_col().gap(px(6.0))
                        .child(div().flex().justify_between().child(window.label.clone())
                            .child(format!("{:.0}% used", window.used_percent)))
                        .child(div().h(px(5.0)).rounded_full().bg(tokens.pill_inactive_bg)
                            .child(div().h_full().rounded_full().w(relative(window.used_percent as f32 / 100.0)).bg(tokens.ring)))
                        .child(div().text_size(px(12.0)).text_color(tokens.text_secondary).child(reset)));
                }
            }
            Some(Err(error)) => section = section.child(div().text_size(px(12.0)).text_color(tokens.text_secondary).child(error.clone())),
            None => section = section.child(div().text_size(px(12.0)).text_color(tokens.text_secondary).child("Refresh to read limits from the signed-in Codex CLI.")),
        }
        section = section.child(div().font_weight(gpui::FontWeight::MEDIUM).child("Workspace context usage"));
        let mut found = false;
        for pane in self.projects.iter().flat_map(|p| &p.sessions).flat_map(|s| &s.panes) {
            let Some(model) = pane.chat.bridge_model.as_ref().or(pane.chat.selected_model.as_ref()) else { continue; };
            let Some(agent) = crate::acp_agents::by_id(&model.provider) else { continue; };
            let usage = &pane.chat.context_usage;
            let Some(used) = usage.tokens() else { continue; };
            found = true;
            let percent = usage.usage_percent();
            let description = format!("{} / {} tokens · Cost {}", used, usage.limit().map_or("Unknown".into(), |n| n.to_string()), usage.cost_label());
            section = section.child(div().flex().flex_col().gap(px(6.0))
                .child(div().flex().justify_between().child(format!("{} · Pane {}", agent.name, pane.id))
                    .child(percent.map_or("Unknown".into(), |n| format!("{n}%"))))
                .child(div().text_size(px(12.0)).text_color(tokens.text_secondary).child(description))
                .when_some(percent, |row, n| row.child(div().h(px(5.0)).rounded_full().bg(tokens.pill_inactive_bg)
                    .child(div().h_full().rounded_full().w(relative(n.min(100) as f32 / 100.0)).bg(tokens.ring)))));
        }
        if !found {
            section = section.child(div().text_size(px(12.0)).text_color(tokens.text_secondary).child("No ACP usage reported yet."));
        }
        section
    }

    fn render_acp_settings(&self, narrow: bool, cx: &mut Context<Self>) -> gpui::Div {
        use crate::acp_agents::{AGENTS, Discovery};
        let tokens = self.tokens(cx);
        let enabled = self.settings.acp_agents_enabled;
        let busy = matches!(self.acp_agents, Discovery::Checking(_)) || self.agent_catalog.acp_pending.is_some();
        let paths = self.acp_agents.paths().map(|paths| paths.as_slice());
        let columns: u16 = if narrow { 1 } else { 2 };
        let switch_label = if enabled { "Disable ACP agents" } else { "Enable ACP agents" };
        let toggle = div()
            .id("toggle-acp-agents")
            .debug_selector(|| "toggle-acp-agents".into())
            .role(gpui::Role::Button)
            .aria_label(switch_label)
            .tab_index(0)
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(12.0))
            .py(px(8.0))
            .rounded(px(8.0))
            .cursor_pointer()
            .hover(move |row| row.bg(tokens.card_hover))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_acp_agents(cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    this.toggle_acp_agents(cx);
                }
            }))
            .child(div().min_w_0().flex_1().flex().flex_col().gap(px(2.0))
                .child(div().truncate().text_size(px(14.0)).font_weight(gpui::FontWeight::MEDIUM).child("Show ACP agents in the model picker"))
                .child(div().text_size(px(12.0)).text_color(tokens.text_secondary).child("Uses your existing CLI sign-ins. Credentials stay with each agent.")))
            .child(div().w(px(34.0)).h(px(20.0)).flex_shrink_0().flex().items_center()
                .when(enabled, |switch| switch.justify_end())
                .p(px(2.0)).rounded_full()
                .bg(if enabled { tokens.ring } else { tokens.pill_inactive_bg })
                .child(div().size(px(16.0)).rounded_full().bg(tokens.text_primary)));
        let rescan = div()
            .id("refresh-acp-models")
            .debug_selector(|| "refresh-acp-models".into())
            .role(gpui::Role::Button)
            .aria_label("Rescan for agents")
            .tab_index(0)
            .flex_shrink_0()
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(7.0))
            .text_size(px(12.0))
            .text_color(if busy { tokens.text_muted } else { tokens.text_secondary })
            .when(!busy, |button| {
                button.cursor_pointer().hover(move |button| button.bg(tokens.card_hover).text_color(tokens.text_primary))
            })
            .child(if busy { "Rescanning…" } else { "Rescan" })
            .on_click(cx.listener(move |this, _, _, cx| {
                if !busy {
                    this.refresh_acp_agents(true, cx);
                }
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if !busy && matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    this.refresh_acp_agents(true, cx);
                }
            }));
        let installed: Vec<usize> = paths.map_or_else(Vec::new, |paths| (0..AGENTS.len()).filter(|&index| paths[index].is_some()).collect());
        let available: Vec<usize> = paths.map_or_else(Vec::new, |paths| (0..AGENTS.len()).filter(|&index| paths[index].is_none()).collect());
        let installed_body = if paths.is_none() {
            div().text_size(px(12.0)).text_color(tokens.text_secondary).child("Looking for local agents…")
        } else if installed.is_empty() {
            div().text_size(px(12.0)).text_color(tokens.text_secondary).child("No supported agents found. Install a CLI or adapter, then rescan.")
        } else {
            self.render_acp_grid(&installed, paths, columns, cx)
        };
        div()
            .flex().flex_col().gap(px(38.0))
            .text_size(px(13.0)).text_color(tokens.text_primary)
            .child(div().flex().items_center().gap(px(8.0)).child(toggle).child(rescan))
            .child(self.render_acp_group(ACP_INSTALLED, "Installed", installed_body, cx))
            .when(!available.is_empty(), |page| {
                page.child(self.render_acp_group(ACP_AVAILABLE, "Available", self.render_acp_grid(&available, paths, columns, cx), cx))
            })
            .child(self.render_acp_maintenance(cx))
            .child(self.render_acp_usage(cx))
    }

    fn render_acp_group(&self, group: usize, label: &'static str, body: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        let tokens = self.tokens(cx);
        let collapsed = self.acp_collapsed[group];
        div()
            .flex()
            .flex_col()
            .gap(px(22.0))
            .child(
                div()
                    .id(("acp-group", group))
                    .debug_selector(move || format!("acp-group-{group}"))
                    .role(gpui::Role::Button)
                    .aria_label(if collapsed { format!("Expand {label}") } else { format!("Collapse {label}") })
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .text_size(px(16.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(label)
                    .child(svg().path(if collapsed { "icons/chevron-right.svg" } else { "icons/chevron-down.svg" })
                        .size(px(14.0))
                        .text_color(tokens.text_secondary))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_acp_group(group, cx)))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            this.toggle_acp_group(group, cx);
                        }
                    })),
            )
            .when(!collapsed, |section| section.child(body))
    }

    fn render_acp_grid(
        &self,
        indexes: &[usize],
        paths: Option<&[Option<PathBuf>]>,
        columns: u16,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        div()
            .grid()
            .grid_cols(columns)
            .gap_x(px(40.0))
            .gap_y(px(26.0))
            .children(indexes.iter().map(|&index| self.render_acp_agent(index, paths.and_then(|paths| paths[index].as_deref()), cx)))
    }

    fn render_acp_agent(&self, index: usize, path: Option<&Path>, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        use gpui_component::button::ButtonVariants as _;
        use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
        let tokens = self.tokens(cx);
        let agent = &crate::acp_agents::AGENTS[index];
        let state = cx.entity().downgrade();
        let error = self.agent_catalog.acp_errors[index].as_deref();
        let needs_sign_in = error.is_some_and(crate::acp_session::requires_sign_in);
        let ready = self.agent_catalog.acp_data.providers.iter().any(|provider| provider.id == agent.id);
        let models = self.agent_catalog.acp_data.models.iter().filter(|model| model.provider == agent.id && !model.id.is_empty()).count();
        let status: Option<(SharedString, Hsla)> = if path.is_none() {
            None
        } else if !self.settings.acp_agents_enabled {
            Some(("Detected".into(), tokens.text_secondary))
        } else if needs_sign_in {
            Some(("Sign-in required".into(), tokens.block_warning))
        } else if error.is_some() {
            Some(("Couldn’t load models".into(), tokens.block_warning))
        } else if ready {
            let label: SharedString = match models {
                0 => "Default model".into(),
                1 => "1 model".into(),
                count => format!("{count} models").into(),
            };
            Some((label, tokens.ring))
        } else if self.agent_catalog.acp_pending.is_some() {
            Some(("Checking models…".into(), tokens.text_secondary))
        } else {
            Some(("Detected".into(), tokens.text_secondary))
        };
        let (subtitle, subtitle_color): (SharedString, Hsla) = match (path, error.filter(|_| !needs_sign_in)) {
            (Some(_), Some(error)) => (error.to_owned().into(), tokens.block_warning),
            (Some(path), None) => (path.display().to_string().into(), tokens.text_secondary),
            (None, _) if agent.adapter => (format!("Needs the {} adapter", agent.command).into(), tokens.text_secondary),
            (None, _) => (format!("Needs {} on your PATH", agent.command).into(), tokens.text_secondary),
        };
        let detail: SharedString = match path {
            Some(path) => path.display().to_string().into(),
            None => format!("Install {}, then run `{}` to sign in.", agent.command, agent.login).into(),
        };
        let sign_in = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            this.agent_catalog.invalidate_acp();
            this.create_projectless_session_with_draft(SessionKind::Terminal, Some(agent.login.to_owned()), window, cx);
        };
        let action = match path {
            Some(_) if needs_sign_in => Button::new(("acp-connect", index))
                .small()
                .compact()
                .ghost()
                .debug_selector(move || format!("acp-connect-{index}"))
                .tooltip(format!("Sign in with {}", agent.login))
                .child(svg().path("icons/plus.svg").size(px(16.0)).text_color(tokens.ring))
                .on_click(cx.listener(move |this, _, window, cx| sign_in(this, window, cx)))
                .into_any_element(),
            Some(_) => Button::new(("acp-manage", index))
                .small()
                .compact()
                .ghost()
                .debug_selector(move || format!("acp-manage-{index}"))
                .tooltip("Manage")
                .child(svg().path("icons/ellipsis.svg").size(px(16.0)).text_color(tokens.text_secondary))
                .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
                    let refresh = state.clone();
                    let manage = state.clone();
                    menu.item(PopupMenuItem::new("Refresh models").on_click(move |_, _, cx| {
                        let _ = refresh.update(cx, |this, cx| this.refresh_acp_agents(true, cx));
                    }))
                    .item(PopupMenuItem::new("Manage sign-in").on_click(move |_, window, cx| {
                        let _ = manage.update(cx, |this, cx| sign_in(this, window, cx));
                    }))
                })
                .into_any_element(),
            None => {
                let hint = subtitle.clone();
                Button::new(("acp-connect", index))
                    .small()
                    .compact()
                    .ghost()
                    .debug_selector(move || format!("acp-connect-{index}"))
                    .tooltip(detail.clone())
                    .child(svg().path("icons/plus.svg").size(px(16.0)).text_color(tokens.text_secondary))
                    .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
                        menu.item(PopupMenuItem::label(hint.clone()))
                            .item(PopupMenuItem::new("Copy sign-in command").on_click(move |_, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(agent.login.to_owned()));
                            }))
                    })
                    .into_any_element()
            }
        };
        div()
            .id(("acp-agent", index))
            .debug_selector(move || format!("acp-agent-{index}"))
            .flex()
            .items_center()
            .gap(px(12.0))
            .min_w_0()
            .child(acp_logo(agent.id).map_or_else(
                || {
                    div().size(px(32.0)).flex_shrink_0().flex().items_center().justify_center()
                        .child(svg().path(agent.icon).size(px(20.0)).text_color(tokens.text_primary))
                        .into_any_element()
                },
                |(path, square)| {
                    // One pixel taller than its clip: the renderer bleeds a faint line into the quad's last row.
                    let logo = gpui::img(path).size(px(33.0)).flex_shrink_0();
                    let logo = if square { logo.rounded(px(8.0)) } else { logo };
                    div().size(px(32.0)).flex_shrink_0().overflow_hidden().child(logo).into_any_element()
                },
            ))
            .child(div().min_w_0().flex_1().flex().flex_col().gap(px(2.0))
                .child(div().flex().items_center().gap(px(7.0)).min_w_0()
                    .child(div().truncate().text_size(px(14.0)).font_weight(gpui::FontWeight::MEDIUM).child(agent.name))
                    .when_some(status, |row, (label, color)| row.child(acp_badge(label, color)))
                    .when(path.is_some_and(|path| agent.uses_pi_rpc(path)), |row| row.child(acp_badge("Native RPC", tokens.text_secondary))))
                .child(div().id(("acp-detail", index)).truncate().text_size(px(12.0)).text_color(subtitle_color)
                    .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(detail.clone()).build(window, cx))
                    .child(subtitle)))
            .child(action)
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.voice_dictation.desktop.shortcut_capture = None;
        self.stop_shortcut_recording();
        self.shortcut_map.cancel();
        self.clear_data_confirm = false;
        self.settings_navigation_search = None;
        self.local_storage.confirm = None;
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
        let width = window.viewport_size().width;
        let compact = width < px(720.0);
        let narrow_content = width < if compact { px(540.0) } else { SETTINGS_NAV_WIDTH + px(636.0) };
        let section = self.settings_section;
        let page = section.page();
        let content = match section {
            SettingsSection::Appearance => self.render_appearance_section(narrow_content, cx),
            SettingsSection::Shortcuts => self.render_shortcuts_section(narrow_content, cx),
            SettingsSection::Themes => self.render_themes_section(narrow_content, cx),
            SettingsSection::Restore => self.render_restore_section(cx),
            SettingsSection::Archive => self.render_archive_section(cx),
            SettingsSection::Storage => self.render_storage_section(cx),
            SettingsSection::Browser => self.render_browser_section(cx),
            SettingsSection::Skills => self.render_skills_section(narrow_content, cx),
            SettingsSection::Acp => self.render_acp_settings(narrow_content, cx),
            SettingsSection::Voice => self.render_voice_models(narrow_content, cx),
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
                                                .when(!page.description.is_empty(), |header| {
                                                    header.child(
                                                        div()
                                                            .text_size(px(13.0))
                                                            .text_color(tokens.text_secondary)
                                                            .child(page.description),
                                                    )
                                                }),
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
        let query = self
            .settings_navigation_search
            .as_ref()
            .and_then(|(input, _)| {
                let input = input.read(cx);
                (input.text().len() != 0).then(|| input.value())
            })
            .unwrap_or_default();
        let mut groups = SettingsSection::GROUPS
            .into_iter()
            .filter_map(|(label, sections)| {
                let mut matches = SettingsSection::matching(label, sections, &query).peekable();
                matches.peek()?;
                Some((label, matches))
            })
            .peekable();
        let empty = groups.peek().is_none();
        let rail = div()
            .id("settings-navigation")
            .debug_selector(|| "settings-navigation".into())
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(tokens.sidebar_bg)
            .border_color(tokens.sidebar_border)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .px(px(10.0))
                    .py(px(if compact { 6.0 } else { 15.0 }))
                    .when(!compact, |header| {
                        header.child(
                            div()
                                .pl(px(8.0))
                                .text_size(px(17.0))
                                .line_height(px(22.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child("Settings"),
                        )
                    })
                    .when_some(self.settings_navigation_search.as_ref(), |header, (input, _)| {
                        header.child(
                            div()
                                .id("settings-nav-search")
                                .debug_selector(|| "settings-nav-search".into())
                                .h(px(32.0))
                                .child(
                                    sidebar_input(input, tokens)
                                        .small()
                                        .size_full()
                                        .px(px(10.0))
                                        .rounded_full()
                                        .bg(tokens.sidebar_bg)
                                        .cleanable(true)
                                        .prefix(
                                            svg()
                                                .path("ui_icons/search.svg")
                                                .size(px(15.0))
                                                .mr(px(4.0))
                                                .flex_none()
                                                .text_color(tokens.text_secondary),
                                        ),
                                ),
                        )
                    }),
            );
        let no_results = || {
            div()
                .debug_selector(|| "settings-nav-no-results".into())
                .px(px(9.0))
                .py(px(6.0))
                .text_size(px(13.0))
                .text_color(tokens.text_secondary)
                .child("No matching settings")
        };
        if compact {
            rail.w_full().border_b_1().child(
                div().px(px(10.0)).pb(px(8.0)).when_else(
                    empty,
                    |list| list.child(no_results()),
                    |list| {
                        list.grid().grid_cols(3).gap(px(3.0)).children(
                            groups
                                .flat_map(|(_, sections)| sections)
                                .map(|section| self.render_settings_link(section, true, tokens, cx)),
                        )
                    },
                ),
            )
        } else {
            rail.w(SETTINGS_NAV_WIDTH).h_full().border_r_1().child(
                div().flex_1().min_h_0().overflow_y_scrollbar().child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(16.0))
                        .px(px(10.0))
                        .pb(px(14.0))
                        .when(empty, |list| list.child(no_results()))
                        .children(groups.map(|(label, sections)| {
                            div()
                                .flex()
                                .flex_col()
                                .flex_none()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .pl(px(9.0))
                                        .pb(px(5.0))
                                        .text_size(px(12.0))
                                        .line_height(px(18.0))
                                        .text_color(tokens.sidebar_section_header)
                                        .child(label),
                                )
                                .children(sections.map(|section| {
                                    self.render_settings_link(section, false, tokens, cx)
                                }))
                        })),
                ),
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
            (true, SettingsSection::Shortcuts) => "Shortcuts",
            (true, SettingsSection::Restore) => "Restore",
            (true, SettingsSection::Archive) => "Archive",
            (true, SettingsSection::Storage) => "Storage",
            _ => page.title,
        };
        let icon_color = if selected {
            tokens.sidebar_item_active_fg
        } else {
            tokens.text_secondary
        };
        div()
            .id(page.id)
            .debug_selector(move || page.id.into())
            .role(gpui::Role::Button)
            .aria_label(page.title)
            .aria_selected(selected)
            .tab_index(0)
            .min_w_0()
            .h(px(if compact { 30.0 } else { 32.0 }))
            .px(px(8.0))
            .border_1()
            .border_color(gpui::transparent_black())
            .rounded(px(8.0))
            .flex()
            .items_center()
            .gap(px(if compact { 7.0 } else { 9.0 }))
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
                    .size(px(16.0))
                    .flex_shrink_0()
                    .text_color(icon_color),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(if compact { 12.0 } else { 13.0 }))
                    .line_height(px(18.0))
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
                    item.child(
                        div()
                            .size(px(6.0))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(tokens.ring),
                    )
                },
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_settings_section(section, window, cx);
            }))
    }
}
