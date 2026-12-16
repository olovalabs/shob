const SETTINGS_NAV_WIDTH: Pixels = px(246.0);

struct SettingsPage {
    id: &'static str,
    title: &'static str,
    description: &'static str,
    icon: SettingsIcon,
}

#[derive(Clone, Copy, PartialEq)]
struct SettingsIcon {
    #[cfg(test)]
    path: &'static str,
    markup: &'static str,
}

macro_rules! settings_icon {
    ($path:literal) => {
        SettingsIcon {
            #[cfg(test)]
            path: $path,
            markup: include_str!(concat!("../../../assets/", $path)),
        }
    };
}

#[derive(Clone, Copy, PartialEq)]
struct SettingsSize {
    compact: bool,
    narrow: bool,
}

impl SettingsSize {
    fn new(window: &Window) -> Self {
        let width = window.viewport_size().width;
        let compact = width < px(720.0);
        Self {
            compact,
            narrow: width < if compact { px(540.0) } else { SETTINGS_NAV_WIDTH + px(636.0) },
        }
    }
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

    fn label(self, compact: bool) -> &'static str {
        match (compact, self) {
            (true, Self::Shortcuts) => "Shortcuts",
            (true, Self::Restore) => "Restore",
            (true, Self::Archive) => "Archive",
            (true, Self::Storage) => "Storage",
            _ => self.page().title,
        }
    }

    fn page(self) -> SettingsPage {
        let (id, title, description, icon) = match self {
            Self::Appearance => (
                "settings-nav-appearance",
                "Appearance",
                "Choose light, dark, or system appearance.",
                settings_icon!("icons/sun.svg"),
            ),
            Self::Themes => (
                "settings-nav-themes",
                "Themes",
                "Choose a palette for Shob and the terminal.",
                settings_icon!("icons/palette.svg"),
            ),
            Self::Shortcuts => (
                "settings-nav-shortcuts",
                "Keyboard shortcuts",
                "Customize keyboard shortcuts for Shob, the agent, and the terminal.",
                settings_icon!("icons/keyboard.svg"),
            ),
            Self::Restore => (
                "settings-nav-restore",
                "Session restore",
                "Choose what Shob brings back when you reopen it.",
                settings_icon!("icons/history.svg"),
            ),
            Self::Archive => (
                "settings-nav-archive",
                "Archived threads",
                "Restore archived threads to your workspace sidebar.",
                settings_icon!("icons/archive.svg"),
            ),
            Self::Storage => (
                "settings-nav-storage",
                "Local storage",
                "See what takes up space and remove selected local files.",
                settings_icon!("icons/database.svg"),
            ),
            Self::Browser => (
                "settings-nav-browser",
                "Browser",
                if crate::browser_automation::SUPPORTED {
                    "Use the Browser pane from Agent chat."
                } else {
                    "Install optional browser support for @browser in Agent chat."
                },
                settings_icon!("icons/globe.svg"),
            ),
            Self::Skills => (
                "settings-nav-skills",
                "Skills",
                "Extend Agent chat with reusable instructions for specific tasks.",
                settings_icon!("ui_icons/blocks.svg"),
            ),
            Self::Acp => (
                "settings-nav-acp",
                "ACP Agents",
                "",
                settings_icon!("icons/terminal.svg"),
            ),
            Self::Voice => (
                "settings-nav-voice",
                "Voice",
                "",
                settings_icon!("icons/mic.svg"),
            ),
            Self::Updates => (
                "settings-nav-updates",
                "Updates",
                "Check for new stable releases of Shob.",
                settings_icon!("icons/download.svg"),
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AcpTab {
    #[default]
    Agents,
    Usage,
    Updates,
}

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

fn acp_usage_duration(seconds: i64) -> String {
    let minutes = seconds / 60;
    match minutes {
        1440.. => format!("{}d {}h", minutes / 1440, minutes % 1440 / 60),
        60.. => format!("{}h {}m", minutes / 60, minutes % 60),
        1.. => format!("{minutes}m"),
        _ => "<1m".into(),
    }
}

struct AcpUsagePace {
    expected_remaining: f64,
    tone: Hsla,
    amount: String,
    eta: String,
}

fn acp_usage_pace(
    window: &crate::acp_session::AccountUsageWindow,
    until_reset: i64,
    tokens: &crate::theme::ThemeTokens,
) -> Option<AcpUsagePace> {
    let duration = window.duration_mins? as f64 * 60.0;
    if until_reset <= 0 || until_reset as f64 >= duration {
        return None;
    }
    let elapsed = (1.0 - until_reset as f64 / duration).max(0.05);
    let expected_used = elapsed * 100.0;
    let projected = window.used_percent / elapsed;
    let delta = window.used_percent - expected_used;
    let amount = match delta.abs().round() as u64 {
        0 => String::new(),
        amount if delta > 0.0 => format!("{amount}% in deficit"),
        amount => format!("{amount}% in reserve"),
    };
    let (tone, eta) = if window.used_percent >= 100.0 {
        (tokens.block_failure, "Limit reached".into())
    } else if projected > 100.0 {
        let seconds = (100.0 - window.used_percent) / projected * duration;
        (
            tokens.block_failure,
            format!("Runs out in {}", acp_usage_duration(seconds as i64)),
        )
    } else {
        (
            if projected > 80.0 { tokens.block_warning } else { tokens.block_success },
            "Lasts until reset".into(),
        )
    };
    Some(AcpUsagePace {
        expected_remaining: 100.0 - expected_used,
        tone,
        amount,
        eta,
    })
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
                self.refresh_acp_usage(cx);
                self.check_acp_updates(cx);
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
        if matches!(self.acp_agents, Discovery::Checking(_))
            || self.acp_maintenance.iter().any(|state| matches!(state, crate::acp_agents::Maintenance::Updating(_)))
            || (!force && self.acp_agents.paths().is_some()) {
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
                let previous = this.acp_agents.paths();
                for (index, path) in agents.iter().enumerate() {
                    if previous.is_none_or(|previous| previous[index] != *path) {
                        this.acp_install_revisions[index] = this.acp_install_revisions[index].wrapping_add(1);
                        this.acp_maintenance[index] = Default::default();
                        this.acp_account_usage[index] = Default::default();
                    }
                }
                this.acp_agents = Discovery::Ready(Box::new(agents));
                this.check_acp_updates(cx);
                this.refresh_acp_usage(cx);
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
        use crate::acp_agents::{AGENTS, Discovery, Maintenance};
        if self.acp_maintenance.iter().any(|state| matches!(state, Maintenance::Updating(_))) { return; }
        let Discovery::Ready(paths) = &self.acp_agents else { return; };
        let paths = paths.as_ref().clone();
        for (index, path) in paths.into_iter().enumerate() {
            let Some(path) = path else { continue; };
            if self.acp_maintenance[index].busy() { continue; }
            self.acp_maintenance[index] = Maintenance::Checking;
            let revision = self.acp_install_revisions[index];
            cx.spawn(async move |this, cx| {
                let result = smol::unblock(move || crate::acp_agents::check_maintenance(&AGENTS[index], &path)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.acp_install_revisions[index] != revision {
                        return;
                    }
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
        let busy = matches!(self.acp_agents, crate::acp_agents::Discovery::Checking(_))
            || self.acp_maintenance.iter().any(Maintenance::busy);
        let mut section = div().flex().flex_col().gap(px(12.0))
            .child(div().flex().items_center().justify_between()
                .child(div().text_size(px(16.0)).font_weight(gpui::FontWeight::MEDIUM).child("Agent updates"))
                .child(Button::new("acp-check-updates").small().child(if busy { "Working…" } else { "Check for updates" })
                    .debug_selector(|| "acp-check-updates".into())
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.check_acp_updates(cx)))));
        if let Some(paths) = self.acp_agents.paths() {
            for (index, agent) in AGENTS.iter().enumerate().filter(|(i, _)| paths[*i].is_some()) {
                let (message, can_update, detail) = match &self.acp_maintenance[index] {
                    Maintenance::Idle => ("Not checked".into(), false, None),
                    Maintenance::Checking => ("Checking…".into(), false, None),
                    Maintenance::Updating(message) => ("Updating…".into(), false, Some(message.clone())),
                    Maintenance::Ready { installed, latest, .. } if crate::acp_agents::newer_release(installed, latest) => (format!("{installed} → {latest}"), true, None),
                    Maintenance::Ready { installed, .. } => (format!("{installed} · Up to date"), false, None),
                    Maintenance::Native { installed, latest: Some(latest) }
                        if crate::acp_agents::newer_release(installed, latest) => (
                            format!("{installed} → {latest}"),
                            false,
                            Some("Update using the agent’s original installer.".into()),
                        ),
                    Maintenance::Native { installed, latest: Some(_) } => (format!("{installed} · Up to date"), false, None),
                    Maintenance::Native { installed, latest: None } => (format!("{installed} · Latest unknown"), false, None),
                    Maintenance::Failed(error) => ("Failed".into(), false, Some(error.clone())),
                    Maintenance::Unsupported(reason) => ("Manual update".into(), false, Some(reason.clone())),
                };
                section = section.child(div().flex().items_center().gap(px(12.0))
                    .child(div().flex_1().min_w_0().child(agent.name))
                    .child(div().id(("acp-update-status", index))
                        .debug_selector(move || format!("acp-update-status-{index}")).text_size(px(12.0))
                        .text_color(tokens.text_secondary).child(message)
                        .when_some(detail, |label, detail| label.tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(detail.clone()).build(window, cx)
                        })))
                    .when(can_update && !busy, |row| row.child(Button::new(("acp-update", index)).small().child("Update")
                        .on_click(cx.listener(move |this, _, _, cx| this.update_acp_agent(index, cx))))));
            }
        }
        section
    }

    fn refresh_acp_usage(&mut self, cx: &mut Context<Self>) {
        use crate::acp_agents::{AGENTS, Discovery};
        use crate::acp_usage::{self, Usage};
        let Discovery::Ready(paths) = &self.acp_agents else { return; };
        let paths = paths.as_ref().clone();
        for (index, path) in paths.into_iter().enumerate() {
            let Some(path) = path else { continue; };
            let id = AGENTS[index].id;
            if !acp_usage::supports_account_usage(id) || matches!(self.acp_account_usage[index], Usage::Checking(_)) {
                continue;
            }
            let previous = match std::mem::take(&mut self.acp_account_usage[index]) {
                Usage::Ready(account) => Some(account),
                _ => None,
            };
            self.acp_account_usage[index] = Usage::Checking(previous);
            let revision = self.acp_install_revisions[index];
            cx.spawn(async move |this, cx| {
                let result = smol::spawn(async move { acp_usage::check(id, &path).await }).await;
                let _ = this.update(cx, |this, cx| {
                    if this.acp_install_revisions[index] != revision {
                        return;
                    }
                    this.acp_account_usage[index] = result;
                    cx.notify();
                });
            }).detach();
        }
        cx.notify();
    }

    fn render_acp_usage(&self, cx: &mut Context<Self>) -> gpui::Div {
        use crate::acp_agents::{AGENTS, Discovery};
        use crate::acp_usage::{self, Usage};
        let tokens = self.tokens(cx);
        let now = chrono::Utc::now().timestamp();
        let paths = self.acp_agents.paths();
        let installed = (0..AGENTS.len()).filter(|&index| paths.is_some_and(|paths| paths[index].is_some()));
        let checking = matches!(self.acp_agents, Discovery::Checking(_))
            || self.acp_account_usage.iter().any(|usage| matches!(usage, Usage::Checking(_)));
        let mut session_usage = [None; AGENTS.len()];
        for pane in self.projects.iter().flat_map(|project| &project.sessions).flat_map(|session| &session.panes) {
            let Some((id, used, limit)) = pane.chat.acp_usage else { continue; };
            if let Some(index) = AGENTS.iter().position(|agent| agent.id == id)
                && (session_usage[index].is_none() || self.focused_pane_id == Some(pane.id)) {
                session_usage[index] = Some((used, limit));
            }
        }
        div().flex().flex_col().gap(px(12.0))
            .child(div().flex().items_center().justify_between().gap(px(8.0))
                .child(div().text_size(px(16.0)).font_weight(gpui::FontWeight::MEDIUM).child("Provider usage"))
                .child(Button::new("acp-refresh-usage").small().outline()
                    .debug_selector(|| "acp-refresh-usage".into())
                    .disabled(checking || !installed.clone().any(|index| acp_usage::supports_account_usage(AGENTS[index].id)))
                    .child(div().flex().items_center().gap(px(6.0))
                        .child(svg().path("ui_icons/refresh.svg").size(px(14.0)).text_color(tokens.text_secondary))
                        .child("Refresh"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_acp_usage(cx)))))
            .children(installed.map(|index| self.render_acp_usage_card(index, now, session_usage[index], &tokens)))
    }

    fn render_acp_usage_card(
        &self, index: usize, now: i64, session_usage: Option<(u64, Option<u64>)>,
        tokens: &crate::theme::ThemeTokens,
    ) -> gpui::Stateful<gpui::Div> {
        use crate::acp_usage::{self, Usage};
        let agent = &crate::acp_agents::AGENTS[index];
        let usage = &self.acp_account_usage[index];
        let account = match usage {
            Usage::Ready(account) | Usage::Checking(Some(account)) => Some(account),
            _ => None,
        };
        let badge = match usage {
            Usage::Checking(_) => Some(("Checking…", tokens.text_secondary)),
            Usage::Unavailable(_) => Some(("Unavailable", tokens.block_failure)),
            Usage::Ready(account) if account.windows.is_empty() => Some((
                if agent.id == crate::acp_agents::OPENCODE_ID { "No Go limits" } else { "No limits reported" },
                tokens.text_secondary,
            )),
            Usage::Ready(account) => account.plan.as_deref().map(|plan| (plan, tokens.text_secondary)),
            Usage::Idle if !acp_usage::supports_account_usage(agent.id) => Some(("Session usage only", tokens.text_secondary)),
            Usage::Idle => None,
        };
        div().id(("acp-usage-card", index)).debug_selector(move || format!("acp-usage-card-{index}"))
            .flex().flex_col().gap(px(14.0)).p(px(16.0)).rounded(px(12.0))
            .border_1().border_color(tokens.card_border).bg(tokens.card_bg)
            .child(div().flex().items_center().justify_between().gap(px(8.0))
                .child(div().flex().min_w_0().items_center().gap(px(10.0))
                    .child(div().size(px(28.0)).flex_shrink_0().rounded(px(8.0))
                        .border_1().border_color(tokens.card_border).bg(tokens.pill_inactive_bg)
                        .flex().items_center().justify_center()
                        .child(acp_logo(agent.id).map_or_else(
                            || svg().path(agent.icon).size(px(16.0)).text_color(tokens.text_primary).into_any_element(),
                            |(path, square)| gpui::img(path).size(px(16.0))
                                .when(square, |image| image.rounded(px(4.0))).into_any_element(),
                        )))
                    .child(div().truncate().text_size(px(14.0)).font_weight(gpui::FontWeight::SEMIBOLD).child(agent.name)))
                .when_some(badge, |row, (label, color)| {
                    row.child(acp_badge(label.to_owned(), color).id(("acp-usage-badge", index))
                        .when_some(if let Usage::Unavailable(error) = usage { Some(error.clone()) } else { None },
                            |pill, error| pill.tooltip(move |window, cx| {
                                gpui_component::tooltip::Tooltip::new(error.clone()).build(window, cx)
                            })))
                }))
            .when_some(account.filter(|account| !account.windows.is_empty()), |card, account| {
                card.child(div().flex().flex_col().gap(px(12.0)).children(
                    account.windows.iter().enumerate().map(|(window_index, window)| {
                        Self::render_acp_usage_window(index, window_index, window, now, tokens)
                    }),
                ))
            })
            .when_some(session_usage.filter(|_| account.is_none_or(|account| account.windows.is_empty())), |card, (used, limit)| {
                card.child(div().id(("acp-session-usage", index)).debug_selector(move || format!("acp-session-usage-{index}"))
                    .flex().flex_wrap().justify_between().gap(px(6.0)).text_color(tokens.text_secondary)
                    .child("Session context")
                    .child(limit.map_or_else(|| format!("{used} tokens"), |limit| format!("{used} / {limit} tokens"))))
            })
    }

    fn render_acp_usage_window(
        agent_index: usize,
        index: usize,
        window: &crate::acp_session::AccountUsageWindow,
        now: i64,
        tokens: &crate::theme::ThemeTokens,
    ) -> gpui::Div {
        let remaining = 100.0 - window.used_percent;
        let fill = if remaining <= 10.0 { tokens.block_failure } else if remaining <= 25.0 { tokens.block_warning } else { tokens.block_success };
        let until_reset = window.resets_at.map(|reset| reset.saturating_sub(now));
        let pace = until_reset.and_then(|seconds| acp_usage_pace(window, seconds, tokens));
        let dot = pace.as_ref().map_or(fill, |pace| pace.tone);
        let left = format!("{}% left", remaining.round());
        let reset = until_reset.map(|seconds| {
            if seconds < 60 { "Resets soon".into() } else { format!("Resets in {}", acp_usage_duration(seconds)) }
        });
        let captions = || div().flex().items_center().justify_between().gap(px(6.0))
            .text_size(px(12.0)).text_color(tokens.text_secondary);
        div().flex().flex_col().gap(px(6.0))
            .child(div().flex().items_center().gap(px(6.0))
                .child(div().font_weight(gpui::FontWeight::MEDIUM).child(window.label.clone()))
                .child(div().size(px(6.0)).rounded_full().bg(dot)))
            .child(div().id(("acp-usage-meter", index))
                .debug_selector(move || format!("acp-usage-meter-{agent_index}-{index}"))
                .role(gpui::Role::ProgressIndicator).aria_label(window.label.clone()).aria_value(left.clone())
                .relative().w_full().h(px(8.0)).overflow_hidden().rounded_full().bg(tokens.pill_inactive_bg)
                .child(div().h_full().w(relative(remaining as f32 / 100.0)).rounded_full().bg(fill))
                .when_some(pace.as_ref().filter(|_| remaining > 0.0 && remaining < 100.0), |track, pace| {
                    track.child(div().absolute().top_0().left(relative(pace.expected_remaining as f32 / 100.0))
                        .ml(px(-4.0)).w(px(8.0)).h_full().flex().justify_center().bg(tokens.card_bg)
                        .child(div().w(px(2.0)).h_full().rounded_full().bg(pace.tone)))
                }))
            .child(captions().child(left).when_some(reset, |row, reset| row.child(reset)))
            .when_some(pace, |row, pace| row.child(captions().child(pace.amount).child(pace.eta)))
    }

    #[cfg(test)]
    fn render_acp_tabs(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let tokens = self.tokens(cx);
        div()
            .id("acp-tabs")
            .role(gpui::Role::TabList)
            .aria_label("ACP settings")
            .flex()
            .items_center()
            .gap(px(18.0))
            .border_b_1()
            .border_color(tokens.card_border)
            .children([
                (AcpTab::Agents, "ACP", "acp-tab-agents"),
                (AcpTab::Usage, "Usage", "acp-tab-usage"),
                (AcpTab::Updates, "Updates", "acp-tab-updates"),
            ].map(|(tab, label, id)| {
                let selected = self.acp_tab == tab;
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .role(gpui::Role::Tab)
                    .aria_label(label)
                    .aria_selected(selected)
                    .tab_index(0)
                    .relative()
                    .px(px(2.0))
                    .pb(px(9.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(if selected { tokens.text_primary } else { tokens.text_secondary })
                    .hover(move |tab| tab.text_color(tokens.text_primary))
                    .focus_visible(move |tab| tab.bg(tokens.card_hover))
                    .when(selected, |tab| tab.child(
                        div().absolute().left_0().right_0().bottom(px(-1.0))
                            .h(px(2.0)).rounded_full().bg(tokens.ring),
                    ))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.acp_tab = tab;
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            this.acp_tab = tab;
                            cx.notify();
                        }
                    }))
            }))
    }

    fn render_acp_settings(&self, narrow: bool, cx: &mut Context<Self>) -> gpui::Div {
        if self.acp_tab == AcpTab::Agents {
            return self.render_acp_agents(narrow, cx);
        }
        let tokens = self.tokens(cx);
        let content = match self.acp_agents.paths() {
            None => div().text_color(tokens.text_secondary).child("Looking for local agents…"),
            Some(paths) if !paths.iter().any(Option::is_some) => {
                div().text_color(tokens.text_secondary).child("No agents found")
            }
            Some(_) if self.acp_tab == AcpTab::Usage => self.render_acp_usage(cx),
            Some(_) => self.render_acp_maintenance(cx),
        };
        content.text_size(px(13.0))
    }

    fn render_acp_agents(&self, narrow: bool, cx: &mut Context<Self>) -> gpui::Div {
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
            .child(div().min_w_0().flex_1().text_size(px(14.0))
                .font_weight(gpui::FontWeight::MEDIUM).child("Show ACP agents in model picker"))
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
            div().text_size(px(12.0)).text_color(tokens.text_secondary).child("No agents found")
        } else {
            self.render_acp_grid(&installed, paths, columns, cx)
        };
        div()
            .flex().flex_col().gap(px(28.0))
            .text_size(px(13.0)).text_color(tokens.text_primary)
            .child(div().flex().items_center().gap(px(8.0)).child(toggle).child(rescan))
            .child(self.render_acp_group(ACP_INSTALLED, "Installed", installed_body, cx))
            .when(!available.is_empty(), |page| {
                page.child(self.render_acp_group(ACP_AVAILABLE, "Not installed", self.render_acp_grid(&available, paths, columns, cx), cx))
            })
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
        let detail: SharedString = match path {
            Some(path) => error.map_or_else(|| path.display().to_string(), str::to_owned).into(),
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
                let hint = if agent.adapter {
                    format!("Needs the {} adapter", agent.command)
                } else {
                    format!("Needs {} on your PATH", agent.command)
                };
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
            .child(div().min_w_0().flex_1().flex().flex_wrap().items_center().gap(px(7.0))
                .child(div().id(("acp-detail", index)).truncate().text_size(px(14.0)).font_weight(gpui::FontWeight::MEDIUM)
                    .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(detail.clone()).build(window, cx))
                    .child(agent.name))
                .when_some(status, |row, (label, color)| row.child(acp_badge(label, color))))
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

    fn settings_query(&self, cx: &App) -> SharedString {
        self.settings_navigation_search
            .as_ref()
            .and_then(|(input, _)| {
                let input = input.read(cx);
                (input.text().len() != 0).then(|| input.value())
            })
            .unwrap_or_default()
    }

    fn settings_matches(&self, cx: &App) -> u16 {
        let query = self.settings_query(cx);
        if query.is_empty() {
            return u16::MAX;
        }
        SettingsSection::GROUPS.into_iter()
            .flat_map(|(group, sections)| SettingsSection::matching(group, sections, &query))
            .fold(0, |mask, section| mask | (1 << section as u8))
    }

    fn render_settings_search(&self, cx: &App) -> gpui::Div {
        let tokens = self.tokens(cx);
        div().flex().flex_col().when_some(self.settings_navigation_search.as_ref(), |header, (input, _)| {
            header.child(
                div()
                    .id("settings-nav-search")
                    .debug_selector(|| "settings-nav-search".into())
                    .h(px(32.0))
                    .flex_shrink_0()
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
        })
    }

    fn render_settings_empty(&self, cx: &App) -> gpui::Div {
        div()
            .debug_selector(|| "settings-nav-no-results".into())
            .px(px(9.0))
            .py(px(6.0))
            .text_size(px(13.0))
            .text_color(self.tokens(cx).text_secondary)
            .child("No matching settings")
    }

    fn render_settings_widget(&self, size: SettingsSize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let tokens = self.tokens(cx);
        let (key, content) = match self.settings_section {
            SettingsSection::Acp => (("acp-tab-scroll", self.acp_tab as usize), self.render_acp_settings(size.narrow, cx)),
            SettingsSection::Voice => (("voice-scroll", 0), self.render_voice_models(size.narrow, cx)),
            _ => return div().into_any_element(),
        };
        div()
            .id(key)
            .size_full()
            .text_color(tokens.text_primary)
            .child(
                div().size_full().overflow_y_scrollbar().child(
                    div()
                        .w_full()
                        .pt(px(16.0))
                        .pb(px(if size.compact { 20.0 } else { 30.0 }))
                        .child(content),
                ),
            )
            .into_any_element()
    }

    fn render_settings_filter(&self) -> gpui::AnyElement {
        let input = match self.settings_section {
            SettingsSection::Skills => self.skills.search.as_ref().map(|(input, _)| input),
            SettingsSection::Shortcuts => self.shortcuts_ui.search.as_ref(),
            _ => None,
        };
        div().size_full().children(input.map(|input| Input::new(input).small().size_full())).into_any_element()
    }

    fn render_settings_titlebar(&self, compact: bool, cx: &mut Context<Self>) -> TitleBar {
        let tokens = self.tokens(cx);
        self.desktop_titlebar(cx)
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
            )
    }

    #[cfg(test)]
    fn render_settings_page(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let tokens = self.tokens(cx);
        let SettingsSize { compact, narrow: narrow_content } = SettingsSize::new(window);
        let section = self.settings_section;
        let is_acp = section == SettingsSection::Acp;
        let page = section.page();
        let padding_x = px(if compact { 16.0 } else { 28.0 });
        let padding_y = px(if compact { 20.0 } else { 30.0 });
        let page_header = || {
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
                })
        };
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
        let titlebar = self.render_settings_titlebar(compact, cx);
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
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .when(is_acp, |column| {
                                column.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_shrink_0()
                                        .w_full()
                                        .max_w(px(800.0))
                                        .mx_auto()
                                        .px(padding_x)
                                        .pt(padding_y)
                                        .gap(px(16.0))
                                        .child(page_header())
                                        .child(self.render_acp_tabs(cx)),
                                )
                            })
                            .child(
                                div()
                                    .id(if is_acp {
                                        ("acp-tab-scroll", self.acp_tab as usize)
                                    } else {
                                        ("settings-page-scroll", 0)
                                    })
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_hidden()
                                    .child(
                                        div().size_full().overflow_y_scrollbar().child(
                                            div()
                                                .w_full()
                                                .max_w(px(800.0))
                                                .mx_auto()
                                                .px(padding_x)
                                                .pt(if is_acp { px(16.0) } else { padding_y })
                                                .pb(padding_y)
                                                .flex()
                                                .flex_col()
                                                .gap(px(22.0))
                                                .when(!is_acp, |page| page.child(page_header()))
                                                .child(content),
                                        ),
                                    ),
                            ),
                    ),
            )
    }

    #[cfg(test)]
    fn render_settings_navigation(
        &self,
        compact: bool,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let query = self.settings_query(cx);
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
                    .child(self.render_settings_search(cx)),
            );
        let no_results = empty.then(|| self.render_settings_empty(cx));
        if compact {
            rail.w_full().border_b_1().child(
                div().px(px(10.0)).pb(px(8.0)).when_else(
                    empty,
                    |list| list.children(no_results),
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
                        .children(no_results)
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

    #[cfg(test)]
    fn render_settings_link(
        &self,
        section: SettingsSection,
        compact: bool,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let page = section.page();
        let selected = self.settings_section == section;
        let label = section.label(compact);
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
                    .path(page.icon.path)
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
