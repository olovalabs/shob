use crate::acp_instances::{Instance as AcpInstance, Launch as AcpLaunch};
use crate::acp_registry::Entry as AcpEntry;

#[derive(Default)]
struct AcpManager {
    registry: Vec<AcpListing>,
    checked: Option<std::time::Instant>,
    fetching: bool,
    fetch_error: Option<SharedString>,
    busy: Option<AcpActivity>,
    failed_install: Option<(String, SharedString)>,
    error: Option<SharedString>,
    search: Option<(Entity<InputState>, gpui::Subscription)>,
    page: usize,
    editor: Option<AcpEditor>,
}

enum AcpActivity {
    Change(&'static str),
    Install { key: String, status: SharedString },
}

impl AcpActivity {
    fn installing(key: &str) -> Self {
        Self::Install { key: key.to_owned(), status: "Starting 0%".into() }
    }
}

impl AcpManager {
    fn install_status(&self, key: &str, tokens: ThemeTokens) -> Option<gpui::Div> {
        if let Some(AcpActivity::Install { key: active, status }) = &self.busy
            && active == key {
            return Some(acp_badge(status.clone(), tokens.ring)
                .debug_selector(|| "acp-install-progress".into()));
        }
        None
    }

    fn install_failure(&self, key: &str) -> Option<SharedString> {
        self.failed_install.as_ref().filter(|(failed, _)| failed == key).map(|(_, error)| error.clone())
    }
}

struct AcpListing {
    entry: std::sync::Arc<AcpEntry>,
    keywords: String,
    title: SharedString,
    detail: SharedString,
    featured: Option<usize>,
}

impl From<AcpEntry> for AcpListing {
    fn from(entry: AcpEntry) -> Self {
        Self {
            keywords: format!("{} {} {}", entry.name, entry.id, entry.description).to_lowercase(),
            title: entry.name.clone().into(),
            detail: format!("{} · {}\n{}", entry.name, entry.version, entry.description).into(),
            featured: crate::acp_agents::AGENTS.iter().position(|agent| {
                agent.id.strip_prefix("acp-") == Some(crate::acp_instances::registry_key(&entry.id))
            }),
            entry: std::sync::Arc::new(entry),
        }
    }
}

struct AcpEditor {
    original: AcpInstance,
    name: Entity<InputState>,
    command: Entity<InputState>,
    args: Entity<InputState>,
    env: Entity<InputState>,
}

impl AcpEditor {
    fn instance(&self, cx: &App) -> Result<AcpInstance, String> {
        let name = self.name.read(cx).value().trim().to_owned();
        let command = self.command.read(cx).value().trim().to_owned();
        if name.is_empty() || command.is_empty() {
            return Err("Enter a display name and an executable.".into());
        }
        let mut launch = AcpLaunch { command, ..Default::default() };
        let args = self.args.read(cx).value();
        if !args.trim().is_empty() {
            launch.args = serde_json::from_str(&args)
                .map_err(|_| "Arguments must be a JSON array of strings.")?;
        }
        let env = self.env.read(cx).value();
        if !env.trim().is_empty() {
            launch.env = serde_json::from_str(&env)
                .map_err(|_| "Environment must be a JSON object with string values.")?;
        }
        let managed = launch.command == self.original.launch.command
            && launch.args == self.original.launch.args;
        Ok(AcpInstance {
            id: self.original.id.clone(),
            name,
            launch,
            registry_id: if managed { self.original.registry_id.clone() } else { None },
            version: if managed { self.original.version.clone() } else { None },
        })
    }
}

fn acp_grid(columns: u16) -> gpui::Div {
    div().grid().grid_cols(columns).gap_x(px(40.0)).gap_y(px(20.0))
}

fn acp_listing_icon(entry: &AcpEntry, tokens: ThemeTokens) -> gpui::Div {
    // Match only bundled artwork; never request arbitrary URLs from a registry response.
    let icon = entry.icon.as_deref().and_then(|url| url.rsplit('/').next())
        .and_then(|file| file.strip_suffix(".svg")).unwrap_or(&entry.id);
    let tile = div().size(px(30.0)).flex_shrink_0().rounded(px(8.0))
        .flex().items_center().justify_center().text_color(tokens.text_primary);
    let key = crate::acp_instances::registry_key(icon);
    if let Some(agent) = crate::acp_agents::AGENTS.iter().find(|agent| agent.id.strip_prefix("acp-") == Some(key)) {
        if let Some((path, _)) = acp_logo(agent.id) {
            return tile.overflow_hidden().child(gpui::img(path).size(px(30.0)));
        }
        return tile.child(svg().path(agent.icon).size(px(22.0)).text_color(tokens.text_primary));
    }
    let path = match key {
        "cline" => return tile.child(gpui::img("logos/cline.png").size(px(26.0))),
        "gemini" => "icons/provider/google.svg",
        "github-copilot-cli" => "icons/provider/github-copilot.svg",
        "gitlab-duo" => "icons/provider/gitlab.svg",
        "kilo" => "icons/provider/kilo.svg",
        "kimi" | "kimi-code" => "icons/provider/kimi-for-coding.svg",
        "minimax-code" => "icons/provider/minimax.svg",
        "mistral-vibe" => "icons/provider/mistral.svg",
        "qwen-code" => "icons/provider/alibaba.svg",
        _ => return tile.bg(tokens.card_hover).font_weight(gpui::FontWeight::SEMIBOLD)
            .child(entry.name.chars().take(1).collect::<String>()),
    };
    tile.child(svg().path(path).size(px(22.0)).text_color(tokens.text_primary))
}

fn install_managed_agent(entry: &AcpEntry, mut instance: AcpInstance, progress: &mut dyn FnMut(String)) -> Result<(), String> {
    let mut launch = crate::acp_registry::install(entry, &mut *progress)?;
    progress("Saving…".into());
    launch.env.extend(instance.launch.env);
    instance.launch = launch;
    instance.registry_id = Some(entry.id.clone());
    instance.version = Some(entry.version.clone());
    crate::acp_instances::save(instance)?;
    progress("Installed 100%".into());
    Ok(())
}

fn managed_sign_in(item: &AcpInstance) -> Option<String> {
    let path = || crate::attachments::prompt_path(Path::new(&item.launch.command));
    match item.registry_id.as_deref()? {
        "cline" => Some(format!("{} auth", path())),
        "fx" => Some(format!("FX_AUTO_UPGRADE=0 {} login", path())),
        _ => None,
    }
}

impl AppState {
    fn refresh_acp_registry(&mut self, force: bool, cx: &mut Context<Self>) {
        let manager = &mut self.acp_manager;
        if manager.fetching || (!force && manager.checked.is_some_and(|at| at.elapsed().as_secs() < 900)) {
            return;
        }
        manager.fetching = true;
        manager.fetch_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = smol::unblock(|| {
                crate::acp_registry::fetch().map(|entries| entries.into_iter().map(AcpListing::from).collect())
            }).await;
            let _ = this.update(cx, |this, cx| {
                let manager = &mut this.acp_manager;
                manager.fetching = false;
                manager.checked = Some(std::time::Instant::now());
                match result {
                    Ok(entries) => {
                        manager.registry = entries;
                        manager.page = 0;
                    }
                    Err(error) => manager.fetch_error = Some(error.into()),
                }
                cx.notify();
            });
        }).detach();
    }

    fn init_acp_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.acp_manager.search.is_some() { return; }
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search agents").max_bytes(256));
        let subscription = cx.subscribe(&search, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.acp_manager.page = 0;
                cx.notify();
            }
        });
        self.acp_manager.search = Some((search, subscription));
        self.acp_manager.page = 0;
    }

    fn edit_acp_instance(&mut self, instance: AcpInstance, window: &mut Window, cx: &mut Context<Self>) {
        if self.acp_manager.busy.is_some() || self.acp_manager.editor.is_some() { return; }
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Work account")
            .max_bytes(256).default_value(instance.name.clone()));
        let command = cx.new(|cx| InputState::new(window, cx).placeholder("Executable name or absolute path")
            .max_bytes(4096).default_value(instance.launch.command.clone()));
        let args = cx.new(|cx| InputState::new(window, cx).multi_line(true).rows(2).max_bytes(65536)
            .placeholder(r#"["--acp", "--profile", "work"]"#)
            .default_value(if instance.launch.args.is_empty() { String::new() } else {
                serde_json::to_string(&instance.launch.args).unwrap()
            }));
        let env = cx.new(|cx| InputState::new(window, cx).multi_line(true).rows(3).max_bytes(65536)
            .placeholder(r#"{"PROFILE": "work"}"#)
            .default_value(if instance.launch.env.is_empty() { String::new() } else {
                serde_json::to_string_pretty(&instance.launch.env).unwrap()
            }));
        name.update(cx, |input, cx| input.focus(window, cx));
        self.acp_manager.editor = Some(AcpEditor { original: instance, name, command, args, env });
        self.acp_manager.error = None;
        cx.notify();
    }

    fn mutate_acp_instance(
        &mut self,
        id: &str,
        activity: AcpActivity,
        task: impl FnOnce(&mut dyn FnMut(String)) -> Result<(), String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.acp_manager.busy.is_some() { return; }
        if !id.is_empty() && self.projects.iter().flat_map(|p| &p.sessions).flat_map(|s| &s.panes)
            .any(|pane| pane.chat.running && pane.chat.bridge_model.as_ref().is_some_and(|model| model.provider == id)) {
            self.acp_manager.error = Some("Finish active turns for this agent before changing it.".into());
            cx.notify();
            return;
        }
        self.acp_manager.busy = Some(activity);
        self.acp_manager.failed_install = None;
        self.acp_manager.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (sender, mut receiver) = tokio::sync::watch::channel(String::new());
            let work = smol::unblock(move || task(&mut |status| { sender.send_replace(status); }));
            let (result, ()) = smol::future::zip(work, async {
                while receiver.changed().await.is_ok() {
                    let message = receiver.borrow_and_update().clone();
                    let _ = this.update(cx, |this, cx| {
                        if let Some(AcpActivity::Install { status, .. }) = &mut this.acp_manager.busy {
                            *status = message.into();
                            cx.notify();
                        }
                    });
                }
            }).await;
            let _ = this.update(cx, |this, cx| {
                let activity = this.acp_manager.busy.take();
                match result {
                    Ok(()) => {
                        this.acp_manager.editor = None;
                        this.instances_changed(cx);
                    }
                    Err(error) => {
                        if let Some(AcpActivity::Install { key, .. }) = activity {
                            this.acp_manager.failed_install = Some((key, error.into()));
                        } else {
                            this.acp_manager.error = Some(error.into());
                        }
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn install_acp_instance(&mut self, entry: std::sync::Arc<AcpEntry>, mut instance: AcpInstance, cx: &mut Context<Self>) {
        if instance.id.is_empty() {
            let instances = crate::acp_instances::list();
            instance.name = entry.name.clone();
            let mut suffix = 2;
            while instances.iter().any(|item| item.name == instance.name) {
                instance.name = format!("{} {suffix}", entry.name);
                suffix += 1;
            }
        }
        let id = instance.id.clone();
        let activity = AcpActivity::installing(if id.is_empty() { &entry.id } else { &id });
        self.mutate_acp_instance(&id, activity, move |progress| install_managed_agent(&entry, instance, progress), cx);
    }

    fn confirm_remove_acp_instance(&mut self, instance: &AcpInstance, window: &mut Window, cx: &mut Context<Self>) {
        let id = instance.id.clone();
        let answer = window.prompt(gpui::PromptLevel::Warning, &format!("Remove {}?", instance.name),
            Some("This removes the instance and its saved configuration, not the executable."),
            &[gpui::PromptButton::Cancel("Cancel".into()), gpui::PromptButton::Ok("Remove".into())], cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(1) {
                let _ = this.update_in(cx, |this, _, cx| {
                    this.mutate_acp_instance(&id.clone(), AcpActivity::Change("Removing agent…"),
                        move |_| crate::acp_instances::remove(&id), cx);
                });
            }
        }).detach();
    }

    fn render_acp_editor(&self, editor: &AcpEditor, cx: &mut Context<Self>) -> gpui::Div {
        let tokens = self.tokens(cx);
        let field = |title: &'static str, state: &Entity<InputState>| {
            div().flex().flex_col().gap(px(5.0)).child(title).child(Input::new(state).bg(tokens.card_hover))
        };
        div().flex().flex_col().gap(px(10.0))
            .child(field("Display name", &editor.name))
            .child(field("Command", &editor.command))
            .child(field("Arguments · JSON array", &editor.args))
            .child(field("Environment · JSON object", &editor.env))
            .child(div().text_size(px(12.0)).text_color(tokens.text_secondary)
                .child("Values are stored locally in plain text. Only run commands you trust."))
            .when(editor.original.registry_id.is_some(), |form| form.child(div().text_size(px(12.0))
                .text_color(tokens.block_warning).child("Changing the command or arguments switches this instance to manual updates.")))
            .child(div().flex().justify_end().gap(px(8.0))
                .child(Button::new("acp-cancel-edit").small().child("Cancel").on_click(cx.listener(|this, _, window, cx| {
                    this.acp_manager.editor = None;
                    this.acp_manager.error = None;
                    this.settings_focus.focus(window, cx);
                    cx.notify();
                })))
                .child(Button::new("acp-save-instance").debug_selector(|| "acp-save-instance".into()).small().child("Save").on_click(cx.listener(|this, _, _, cx| {
                    let Some(editor) = &this.acp_manager.editor else { return; };
                    match editor.instance(cx) {
                        Ok(instance) => this.mutate_acp_instance(&instance.id.clone(), AcpActivity::Change("Saving agent…"),
                            move |_| crate::acp_instances::save(instance), cx),
                        Err(error) => {
                            this.acp_manager.error = Some(error.into());
                            cx.notify();
                        }
                    }
                }))))
    }

    fn render_available_agents(
        &self,
        paths: Option<&[Option<PathBuf>]>,
        instances: &[AcpInstance],
        columns: u16,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use crate::acp_agents::AGENTS;
        use crate::acp_instances::registry_key;
        use gpui_component::button::ButtonVariants as _;
        const PAGE_SIZE: usize = 8;
        let manager = &self.acp_manager;
        let tokens = self.tokens(cx);
        let query = manager.search.as_ref().map(|(input, _)| input.read(cx).value().trim().to_lowercase()).unwrap_or_default();
        let busy = manager.busy.is_some() || manager.editor.is_some();
        let mut panel = div().flex().flex_col().gap(px(18.0))
            .child(div().flex().items_center().flex_wrap().gap(px(8.0))
                .when_some(manager.search.as_ref(), |row, (input, _)| {
                    row.child(div().id("acp-search").debug_selector(|| "acp-search".into())
                        .flex_1().min_w(px(140.0)).h(px(32.0))
                        .child(sidebar_input(input, tokens).small().size_full().px(px(10.0))
                            .rounded(px(8.0)).bg(tokens.card_hover).cleanable(true)
                            .prefix(svg().path("ui_icons/search.svg").size(px(15.0)).mr(px(4.0)).text_color(tokens.text_secondary))))
                })
                .child(Button::new("acp-custom").debug_selector(|| "acp-custom".into())
                    .small().ghost().disabled(busy).child("Custom command")
                    .on_click(cx.listener(|this, _, window, cx| this.edit_acp_instance(Default::default(), window, cx)))))
            .when_some(manager.fetch_error.clone(), |panel, error| panel.child(div().text_size(px(12.0))
                .text_color(tokens.block_warning).child(error)));
        let installed = |key: &str| instances.iter().any(|item| {
            item.registry_id.as_deref().map(registry_key) == Some(key)
        });
        let featured = AGENTS.iter().enumerate().filter_map(|(index, agent)| {
            if paths?[index].is_some() || installed(agent.id.strip_prefix("acp-")?) { return None; }
            let listing = manager.registry.iter().find(|item| item.featured == Some(index) && item.entry.id != "opencode-v2");
            if query.is_empty() || agent.name.to_lowercase().contains(&query) || agent.command.contains(&query)
                || listing.is_some_and(|item| item.keywords.contains(&query)) {
                Some((index, listing))
            } else { None }
        });
        let registry = manager.registry.iter().enumerate().filter_map(|(index, item)| {
            (item.featured.is_none() && !installed(registry_key(&item.entry.id)) && item.keywords.contains(&query))
                .then_some((AGENTS.len() + index, Some(item)))
        });
        let mut results = featured.chain(registry).peekable();
        if results.peek().is_none() {
            let message = if manager.fetching || paths.is_none() { "Loading agents…" }
                else if query.is_empty() { "No more agents available" } else { "No matching agents" };
            return panel.child(div().text_size(px(13.0)).text_color(tokens.text_secondary).child(message));
        }
        let grid = acp_grid(columns).children(results.by_ref().take((manager.page + 1) * PAGE_SIZE).map(|(index, listing)| {
            let Some(item) = listing else { return self.render_acp_agent(index, None, cx); };
            let entry = item.entry.clone();
            let detail = item.detail.clone();
            let action = if let Some(status) = manager.install_status(&entry.id, tokens) {
                status.into_any_element()
            } else {
                let selector = entry.clone();
                let failure = manager.install_failure(&entry.id);
                let label = if failure.is_some() { "Retry" } else if entry.compatible { "Install" } else { "Unsupported" };
                Button::new(("acp-install", index)).small().ghost()
                    .debug_selector(move || format!("acp-install-{}", selector.id))
                    .disabled(busy || !entry.compatible || manager.fetching)
                    .tooltip(failure.unwrap_or_else(|| "Only install agents you trust. They run with your permissions.".into()))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.install_acp_instance(entry.clone(), Default::default(), cx)))
                    .into_any_element()
            };
            let title = item.featured.map_or_else(|| item.title.clone(), |i| AGENTS[i].name.into());
            div().id(("acp-agent", index)).debug_selector(move || format!("acp-agent-{index}"))
                .min_w_0().flex().items_center().gap(px(12.0))
                .child(acp_listing_icon(&item.entry, tokens))
                .child(div().id(("acp-detail", index)).flex_1().min_w_0().truncate()
                    .text_size(px(14.0)).font_weight(gpui::FontWeight::MEDIUM).child(title)
                    .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(detail.clone()).build(window, cx)))
                .child(action)
        }));
        panel = panel.child(grid);
        if results.next().is_some() {
            panel = panel.child(div().flex().justify_center()
                .child(Button::new("acp-more").debug_selector(|| "acp-more".into()).small().ghost()
                    .child("See more").child(svg().path("icons/chevron-down.svg").size(px(14.0)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.acp_manager.page += 1;
                        cx.notify();
                    }))));
        }
        panel
    }

    fn sign_in_managed_agent(&mut self, item: &AcpInstance, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(command) = managed_sign_in(item) {
            self.agent_catalog.invalidate_acp();
            self.create_projectless_session_with_draft(SessionKind::Terminal, Some(command), window, cx);
        }
    }

    fn render_configured_agent(&self, instances: &Arc<Vec<AcpInstance>>, index: usize, cx: &mut Context<Self>) -> gpui::Div {
        use gpui_component::button::ButtonVariants as _;
        use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
        let tokens = self.tokens(cx);
        let item = &instances[index];
        let listing = self.acp_manager.registry.iter().find(|listing| Some(&listing.entry.id) == item.registry_id.as_ref());
        let error = self.agent_catalog.instance_errors.get(&item.id);
        let needs_sign_in = error.is_some_and(|message| crate::acp_session::requires_sign_in(message));
        let can_sign_in = matches!(item.registry_id.as_deref(), Some("cline" | "fx"));
        let ready = self.agent_catalog.acp_data.providers.iter().any(|p| p.id == item.id);
        let (label, color) = if !self.settings.acp_agents_enabled {
            ("Detected".to_owned(), tokens.text_secondary)
        } else if needs_sign_in {
            ("Sign-in required".to_owned(), tokens.block_warning)
        } else if error.is_some() {
            ("Couldn’t load models".to_owned(), tokens.block_warning)
        } else if ready {
            let count = self.agent_catalog.acp_data.models.iter().filter(|m| m.provider == item.id && !m.id.is_empty()).count();
            (match count { 0 => "Default model".into(), 1 => "1 model".into(), n => format!("{n} models") }, tokens.ring)
        } else {
            ("Checking models…".to_owned(), tokens.text_secondary)
        };
        let detail = error.unwrap_or(&item.launch.command).clone();
        let state = cx.entity().downgrade();
        let items = instances.clone();
        div().min_w_0().flex().items_center().gap(px(12.0))
            .child(listing.map_or_else(
                || div().size(px(32.0)).flex_shrink_0().flex().items_center().justify_center()
                    .child(svg().path(item.agent().icon).size(px(20.0)).text_color(tokens.text_primary)),
                |listing| acp_listing_icon(&listing.entry, tokens)))
            .child(div().min_w_0().flex_1().flex().flex_wrap().items_center().gap(px(7.0))
                .child(div().id(("acp-instance-detail", index)).truncate().text_size(px(14.0))
                    .font_weight(gpui::FontWeight::MEDIUM).child(item.name.clone())
                    .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(detail.clone()).build(window, cx)))
                .child(if self.settings.acp_agents_enabled && needs_sign_in && can_sign_in {
                    let agents = instances.clone();
                    Button::new(("acp-sign-in", index)).small().compact().ghost()
                        .debug_selector(move || format!("acp-sign-in-{index}"))
                        .tooltip("Sign in in a terminal, then rescan agents")
                        .child(acp_badge("Sign in", color))
                        .on_click(cx.listener(move |this, _, window, cx| this.sign_in_managed_agent(&agents[index], window, cx)))
                        .into_any_element()
                } else {
                    acp_badge(label, color).into_any_element()
                }))
            .child(Button::new(("acp-instance-menu", index)).small().compact().ghost().tooltip("Manage")
                .disabled(self.acp_manager.busy.is_some() || self.acp_manager.editor.is_some())
                .child(svg().path("icons/ellipsis.svg").size(px(16.0)).text_color(tokens.text_secondary))
                .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
                    let mut menu = menu;
                    if can_sign_in {
                        let sign_in = state.clone();
                        let agents = items.clone();
                        menu = menu.item(PopupMenuItem::new("Manage sign-in").on_click(move |_, window, cx| {
                            let _ = sign_in.update(cx, |this, cx| this.sign_in_managed_agent(&agents[index], window, cx));
                        }));
                    }
                    for action in ["Edit", "Duplicate", "Remove"] {
                        let state = state.clone();
                        let items = items.clone();
                        menu = menu.item(PopupMenuItem::new(action).on_click(move |_, window, cx| {
                            let _ = state.update(cx, |this, cx| {
                                if action == "Remove" {
                                    this.confirm_remove_acp_instance(&items[index], window, cx);
                                } else {
                                    let mut instance = items[index].clone();
                                    if action == "Duplicate" {
                                        instance.id.clear();
                                        instance.name.push_str(" copy");
                                    }
                                    this.edit_acp_instance(instance, window, cx);
                                }
                            });
                        }));
                    }
                    menu
                }))
    }

    fn render_acp_instance_updates(&self, cx: &mut Context<Self>) -> gpui::Div {
        let tokens = self.tokens(cx);
        let manager = &self.acp_manager;
        let mut panel = div().flex().flex_col().gap(px(12.0))
            .when_some(manager.fetch_error.clone(), |panel, error| panel.child(div().text_color(tokens.block_failure).child(error)))
            .when_some(manager.error.clone(), |panel, error| panel.child(div().text_color(tokens.block_failure).child(error)));
        let instances = crate::acp_instances::list();
        for (index, item) in instances.iter().enumerate() {
            let entry = manager.registry.iter().find(|listing| Some(&listing.entry.id) == item.registry_id.as_ref())
                .map(|listing| &listing.entry);
            let installed = item.version.as_deref().unwrap_or("Unknown");
            let update = entry.filter(|entry| entry.compatible && crate::acp_agents::newer_release(installed, &entry.version));
            let status = if item.registry_id.is_none() {
                "Manual update".into()
            } else if manager.fetching {
                "Checking…".into()
            } else if let Some(entry) = update {
                format!("{installed} → {}", entry.version)
            } else if entry.is_some_and(|entry| !entry.compatible) {
                format!("{installed} · Unsupported")
            } else if entry.is_some_and(|entry| entry.version == installed) {
                format!("{installed} · Up to date")
            } else {
                format!("{installed} · Latest unknown")
            };
            panel = panel.child(div().flex().items_center().gap(px(10.0))
                .child(div().flex_1().min_w_0().truncate().child(item.name.clone()))
                .child(div().text_size(px(12.0)).text_color(tokens.text_secondary).child(status))
                .when_some(update, |row, entry| {
                    if let Some(progress) = manager.install_status(&item.id, tokens) {
                        return row.child(progress);
                    }
                    let entry = entry.clone();
                    let items = instances.clone();
                    let failure = manager.install_failure(&item.id);
                    row.child(Button::new(("acp-upgrade", index)).small().child(if failure.is_some() { "Retry" } else { "Update" })
                        .when_some(failure, |button, error| button.tooltip(error))
                        .disabled(manager.fetching || manager.busy.is_some() || manager.editor.is_some())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.install_acp_instance(entry.clone(), items[index].clone(), cx);
                        })))
                }));
        }
        panel
    }
}
