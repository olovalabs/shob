impl AppState {
    fn update_chat_mode(
        pane: &mut TerminalPane,
        active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if pane.tool_panel || pane.chat.active == active {
            return false;
        }
        let Some(input) = pane.input_state.clone() else {
            return false;
        };
        let current = input.read(cx).value().to_string();
        let draft = if active {
            pane.chat.terminal_draft = current;
            std::mem::take(&mut pane.chat.agent_draft)
        } else {
            pane.chat.agent_draft = current;
            std::mem::take(&mut pane.chat.terminal_draft)
        };
        pane.chat.active = active;
        pane.input_browser_mentioned = active && agent_bridge::has_browser_mention(&draft);
        pane.input_skill_mentioned = active && skills::mention(&draft)
            && !pane.chat.selected_model.as_ref().is_some_and(agent_auth::AgentModel::is_acp);
        pane.input_prompt_empty = draft.trim().is_empty();
        pane.chat.park_worker_view();
        pane.completion_menu = None;
        pane.history_index = None;
        pane.pending_draft.clear();
        input.update(cx, |state, cx| {
            if active {
                state.clear_highlighter(cx);
            } else {
                state.set_highlighter("bash", cx);
            }
            state.set_placeholder(
                if active {
                    Self::plan_placeholder(pane)
                } else {
                    "Run commands"
                },
                window,
                cx,
            );
        });
        set_input_text(&input, draft, window, cx);
        true
    }
    fn open_agent_auth(
        &mut self,
        pane_id: usize,
        page: AgentDialogPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        let cwd = self.agent_working_directory(pane);
        let model = pane.chat.selected_model.clone();
        let needs_acp_session = model.as_ref().is_some_and(|model| {
            pane.chat.bridge.is_none()
                || pane.chat.bridge_model.as_ref() != Some(model)
                || pane.chat.cwd.as_deref() != Some(&cwd)
        });
        self.focused_pane_id = Some(pane_id);
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Enter API key or credential"));
        input.update(cx, |state, cx| state.set_masked(true, window, cx));
        let filter = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if page == AgentDialogPage::Models {
                "Search models…"
            } else {
                "Search"
            })
        });
        let provider_scroll = VirtualListScrollHandle::new();
        let model_scroll = VirtualListScrollHandle::new();
        let model_cursor = Rc::new(std::cell::Cell::new(None));
        let scroll = provider_scroll.clone();
        let model_search_scroll = model_scroll.clone();
        let cursor = model_cursor.clone();
        let filter_subscription = cx.subscribe(&filter, move |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                scroll.set_offset(gpui::point(px(0.0), px(0.0)));
                model_search_scroll.set_offset(gpui::point(px(0.0), px(0.0)));
                cursor.set(None);
                cx.notify();
            }
        });
        let focus = cx.focus_handle();
        filter.update(cx, |state, cx| state.focus(window, cx));
        let auth = AuthModal {
            page,
            temporary_model: false,
            live_models: None,
            live_models_pending: None,
            model_filter: ModelPickerFilter::All,
            model_scroll,
            model_cursor,
            effort_drag: Rc::default(),
            provider_scroll,
            _filter_subscription: filter_subscription,
            focus,
            custom_provider: None,
            custom_capabilities: None,
            provider_operation: None,
            filter,
            input,
            login: None,
            selected: None,
            output: String::new(),
            error: None,
        };
        if page == AgentDialogPage::Models {
            self.agent_catalog.refresh_acp(self.settings.acp_agents_enabled, Some(cwd), false, model.as_ref());
            self.agent_catalog.probe_acp_effort(model, needs_acp_session);
        }
        if let Some(pane) = self.pane_mut(pane_id) {
            pane.permission_menu_open = false;
            pane.chat.auth = Some(auth);
            cx.notify();
        }
        if page == AgentDialogPage::Models {
            self.refresh_native_model_picker(pane_id, cx);
        } else {
            self.agent_catalog.refresh();
        }
    }

    fn refresh_native_model_picker(&mut self, pane_id: usize, cx: &mut Context<Self>) {
        let query = self.pane_ref(pane_id).and_then(|pane| {
            if pane.chat.auth_refresh_pending
                || pane.chat.selected_model.as_ref().is_some_and(agent_auth::AgentModel::is_acp)
            {
                return None;
            }
            pane.chat.bridge.as_ref()?.query_models(self.agent_working_directory_ref(pane))
        });
        let Some(query) = query else {
            self.agent_catalog.refresh();
            return;
        };
        let generation = self.agent_catalog.credential_generation;
        let task = cx.spawn(async move |this, cx| {
            let result = query.wait().await;
            let _ = this.update(cx, |this, cx| {
                let Some(pane) = this.pane_ref(pane_id) else { return; };
                let Some(auth) = pane.chat.auth.as_ref() else { return; };
                if auth.page != AgentDialogPage::Models {
                    return;
                }
                let result = result.filter(|result| {
                    !pane.chat.auth_refresh_pending
                        && this.agent_catalog.credential_generation == generation
                        && pane.chat.bridge.as_ref().is_some_and(|bridge| {
                            bridge.owns_model_availability(this.agent_working_directory_ref(pane), result)
                        })
                });
                if result.is_none() {
                    this.agent_catalog.refresh();
                }
                if let Some(auth) = this.pane_mut(pane_id).and_then(|pane| pane.chat.auth.as_mut()) {
                    auth.live_models_pending = None;
                    auth.live_models = result.map(|models| (generation, models));
                    auth.model_cursor.set(None);
                }
                cx.notify();
            });
        });
        if let Some(auth) = self.pane_mut(pane_id).and_then(|pane| pane.chat.auth.as_mut()) {
            auth.live_models_pending = Some(task);
        }
    }

    fn set_model_picker_filter(
        &mut self,
        pane_id: usize,
        filter: ModelPickerFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(auth) = self
            .pane_mut(pane_id)
            .and_then(|pane| pane.chat.auth.as_mut())
        {
            let placeholder = if filter == ModelPickerFilter::Favorites {
                "Search starred…"
            } else {
                "Search models…"
            };
            auth.filter_models(filter);
            auth.filter.update(cx, |state, cx| {
                state.set_placeholder(placeholder, window, cx);
                state.focus(window, cx);
            });
            cx.notify();
        }
    }

    fn close_agent_auth(&mut self, pane_id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = self.pane_mut(pane_id) {
            pane.permission_menu_open = false;
            if pane.chat.auth.as_ref().is_some_and(|auth| auth.provider_operation.is_some()) {
                return;
            }
            if let Some(auth) = pane.chat.auth.take() {
                auth.input
                    .update(cx, |state, cx| state.set_value("", window, cx));
            }
        }
        if let Some(form) = &self.bot_form {
            form.name.update(cx, |input, cx| input.focus(window, cx));
        } else {
            self.focus_pane(pane_id, window, cx);
        }
        cx.notify();
    }

    fn set_agent_dialog_page(
        &mut self,
        pane_id: usize,
        page: AgentDialogPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let acp = (page == AgentDialogPage::Models).then(|| {
            self.pane_ref(pane_id).map(|pane| {
                let cwd = self.agent_working_directory(pane);
                let model = pane.chat.selected_model.clone();
                let needs_session = model.as_ref().is_some_and(|model| {
                    pane.chat.bridge.is_none()
                        || pane.chat.bridge_model.as_ref() != Some(model)
                        || pane.chat.cwd.as_deref() != Some(&cwd)
                });
                (cwd, model, needs_session)
            })
        }).flatten();
        let Some(auth) = self
            .pane_mut(pane_id)
            .and_then(|pane| pane.chat.auth.as_mut())
        else {
            return;
        };
        if auth.provider_operation.is_some() {
            return;
        }
        if page == AgentDialogPage::Models && auth.page != page {
            auth.custom_provider = None;
            auth.login = None;
            auth.input
                .update(cx, |state, cx| state.set_value("", window, cx));
            auth.selected = None;
            auth.output.clear();
            auth.error = None;
        }
        let changed_page = auth.page != page;
        if changed_page {
            auth.effort_drag.set(None);
            auth.live_models = None;
            auth.live_models_pending = None;
            let placeholder = if page == AgentDialogPage::Models {
                "Search models…"
            } else {
                "Search"
            };
            auth.filter.update(cx, |state, cx| {
                state.set_placeholder(placeholder, window, cx);
                state.set_value("", window, cx);
            });
        }
        auth.page = page;
        auth.filter.update(cx, |state, cx| state.focus(window, cx));
        if let Some((cwd, model, needs_session)) = acp {
            self.agent_catalog.refresh_acp(self.settings.acp_agents_enabled, Some(cwd), false, model.as_ref());
            self.agent_catalog.probe_acp_effort(model, needs_session);
        }
        if changed_page {
            if page == AgentDialogPage::Models {
                self.refresh_native_model_picker(pane_id, cx);
            } else {
                self.agent_catalog.refresh();
            }
        }
        cx.notify();
    }

    fn set_permission_mode(&mut self, mode: agent_bridge::PermissionMode, cx: &mut Context<Self>) {
        self.settings.permission_mode = mode;
        for project in &mut self.projects {
            for session in &mut project.sessions {
                for pane in &mut session.panes {
                    pane.chat.permission_mode = pane.chat.thread_origin.as_ref()
                        .map_or(mode, |origin| origin.permission(mode));
                    pane.permission_menu_open = false;
                    if let Some(bridge) = &pane.chat.bridge {
                        bridge.set_permission_mode(pane.chat.permission_mode);
                    }
                }
            }
        }
        self.save_agent_preferences(cx);
        cx.notify();
    }

    fn model_has_effort(&self, pane: &TerminalPane, model: &agent_auth::AgentModel) -> bool {
        if !model.is_acp() {
            return !pane.chat.native_thinking_levels(model).is_empty();
        }
        let effort = if pane.chat.selected_model.as_ref() == Some(model) {
            self.acp_effort_for_pane(pane)
        } else if self.agent_catalog.acp_cwd.as_deref() == Some(self.agent_working_directory_ref(pane)) {
            self.agent_catalog.acp_efforts.get(model)
        } else {
            None
        };
        effort.is_some_and(|effort| effort.choices.len() > 1)
    }

    fn select_agent_model(
        &mut self,
        pane_id: usize,
        model: Option<agent_auth::AgentModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        let warm_cwd = self.agent_working_directory(pane);
        let keep_picker_open = self.bot_form.is_none()
            && model.as_ref().is_some_and(|model| {
                !pane.chat.selected_model.as_ref().is_some_and(|current| current.same_selector(model))
                    && self.model_has_effort(pane, model)
            })
            && pane.chat.active
            && pane.model_picker_bounds.get().size.width > px(0.0)
            && pane
                .chat
                .auth
                .as_ref()
                .is_some_and(|auth| auth.page == AgentDialogPage::Models);
        if self.bot_form.is_none()
            && (model.as_ref().is_some_and(agent_auth::AgentModel::is_acp)
                || pane.chat.selected_model.as_ref().is_some_and(agent_auth::AgentModel::is_acp))
        {
            let cwd = self.agent_working_directory(pane);
            let needs_session = model.as_ref().is_some_and(|model| {
                pane.chat.bridge.is_none()
                    || pane.chat.bridge_model.as_ref() != Some(model)
                    || pane.chat.cwd.as_deref() != Some(&cwd)
            });
            self.agent_catalog.refresh_acp(self.settings.acp_agents_enabled, Some(cwd), false, model.as_ref());
            self.agent_catalog.probe_acp_effort(model.clone(), needs_session);
            if let Some(pane) = self.pane_mut(pane_id) {
                pane.chat.startup_error = None;
                pane.chat.model_explicit = true;
                pane.chat.selected_model = model;
            }
            self.schedule_workspace_save(cx);
            if keep_picker_open {
                cx.notify();
            } else {
                self.close_agent_auth(pane_id, window, cx);
            }
            return;
        }
        if self.bot_form.is_none()
            && let Some(pane) = self.pane_mut(pane_id).filter(|pane| {
                pane.chat.thread_origin.is_some() || pane.chat.auth.as_ref().is_some_and(|auth| auth.temporary_model)
            })
        {
            pane.chat.startup_error = None;
            pane.chat.selected_model = model;
            pane.chat.model_explicit = true;
            pane.chat.request_warm_native_model(&warm_cwd);
            self.schedule_workspace_save(cx);
            if keep_picker_open {
                cx.notify();
            } else {
                self.close_agent_auth(pane_id, window, cx);
            }
            return;
        }
        self.settings.default_agent_model = model.clone();
        for project in &mut self.projects {
            for session in &mut project.sessions {
                for pane in &mut session.panes {
                    if pane.chat.thread_origin.is_some() || pane.chat.selected_model.as_ref().is_some_and(agent_auth::AgentModel::is_acp) {
                        continue;
                    }
                    pane.chat.startup_error = None;
                    pane.chat.model_explicit = false;
                    pane.chat.selected_model = model.clone();
                    if pane.id == pane_id {
                        pane.chat.request_warm_native_model(&warm_cwd);
                    }
                }
            }
        }
        self.save_agent_preferences(cx);
        if keep_picker_open {
            cx.notify();
        } else {
            self.close_agent_auth(pane_id, window, cx);
        }
    }

    fn toggle_favorite_model(&mut self, model: &agent_auth::AgentModel, cx: &mut Context<Self>) {
        if let Some(index) = self
            .settings
            .favorite_agent_models
            .iter()
            .position(|favorite| favorite.same_selector(model))
        {
            self.settings.favorite_agent_models.remove(index);
        } else {
            self.settings.favorite_agent_models.push(model.clone());
        }
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn back_to_provider_list(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(auth) = self
            .pane_mut(pane_id)
            .and_then(|pane| pane.chat.auth.as_mut())
        else {
            return;
        };
        if auth.provider_operation.is_some() {
            return;
        }
        auth.login = None;
        auth.selected = None;
        auth.custom_provider = None;
        auth.error = None;
        auth.output.clear();
        auth.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        auth.filter.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn select_provider_for_auth(
        &mut self,
        pane_id: usize,
        provider: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(auth) = self
            .pane_mut(pane_id)
            .and_then(|pane| pane.chat.auth.as_mut())
        else {
            return;
        };
        if auth.provider_operation.is_some() {
            return;
        }
        auth.login = None;
        let input_to_focus = auth.input.clone();
        auth.input.update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.set_placeholder("API key, or leave blank for setup prompts", window, cx);
            state.focus(window, cx);
        });
        auth.selected = Some(provider.clone());
        auth.output.clear();
        auth.error = None;
        cx.notify();
        window.defer(cx, move |window, cx| {
            input_to_focus.update(cx, |state, cx| {
                state.focus(window, cx);
            });
        });
    }

    fn start_agent_oauth(
        &mut self,
        pane_id: usize,
        provider: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(auth) = self
            .pane_mut(pane_id)
            .and_then(|pane| pane.chat.auth.as_mut())
        else {
            return;
        };
        if auth.provider_operation.is_some() {
            return;
        }
        auth.input.update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.set_placeholder("Enter code or response if prompted...", window, cx);
            state.focus(window, cx);
        });
        auth.selected = Some(provider.clone());
        auth.output.clear();
        auth.error = None;
        match agent_auth::Login::start(&provider, None) {
            Ok(login) => auth.login = Some(login),
            Err(error) => auth.error = Some(error),
        }
        cx.notify();
    }

    fn open_custom_provider(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_compatible_form(pane_id, None, window, cx);
    }

    fn open_compatible_form(
        &mut self, pane_id: usize, edit_provider: Option<String>, window: &mut Window, cx: &mut Context<Self>,
    ) {
        let editing = edit_provider.is_some();
        let fields = [
            "Provider ID (e.g. my-provider)",
            "Provider name",
            "https://example.com/v1",
            "API key",
            "Model IDs, separated by commas",
        ]
        .map(|placeholder| cx.new(|cx| InputState::new(window, cx).placeholder(placeholder)));
        fields[3].update(cx, |state, cx| state.set_masked(true, window, cx));
        fields[if editing { 4 } else { 0 }].update(cx, |state, cx| state.focus(window, cx));
        let values = agent_auth::EFFORT_LEVELS.map(|level| {
            cx.new(|cx| InputState::new(window, cx).placeholder(
                if level == "off" { "Default, omit, or none-effort" } else { "Provider API value" }
            ))
        });
        for (index, field) in values.iter().enumerate().skip(1) {
            field.update(cx, |state, cx| state.set_value(agent_auth::EFFORT_LEVELS[index], window, cx));
        }
        let format = cx.new(|cx| InputState::new(window, cx).placeholder("openai"));
        format.update(cx, |input, cx| input.set_value("openai", window, cx));
        let capabilities = CompatibleCapabilitiesForm {
            edit_provider, reasoning: (!editing).then_some(false), images: (!editing).then_some(false),
            enabled: [true, false, true, true, true, false, false], values, format,
        };
        if let Some(auth) = self.pane_mut(pane_id).and_then(|p| p.chat.auth.as_mut()) {
            if auth.provider_operation.is_some() {
                return;
            }
            auth.login = None;
            auth.selected = None;
            auth.error = None;
            auth.filter
                .update(cx, |state, cx| state.set_value("", window, cx));
            auth.custom_provider = Some(fields);
            auth.custom_capabilities = Some(capabilities);
        }
        cx.notify();
    }

    fn save_custom_provider(&mut self, pane_id: usize, cx: &mut Context<Self>) {
        let Some(auth) = self.pane_mut(pane_id).and_then(|p| p.chat.auth.as_mut()) else {
            return;
        };
        if auth.provider_operation.is_some() {
            return;
        }
        let Some(fields) = &auth.custom_provider else {
            return;
        };
        let [id, name, endpoint, key, models] = fields
            .each_ref()
            .map(|field| field.read(cx).value().trim().to_string());
        let models = models
            .split([',', '\n'])
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .take(129)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let Some(form) = &auth.custom_capabilities else { return; };
        let edit_provider = form.edit_provider.clone();
        let capabilities = agent_auth::CompatibleCapabilities {
            reasoning: form.reasoning,
            images: form.images,
            enabled: form.enabled,
            values: form.values.each_ref().map(|value| value.read(cx).value().trim().to_owned()),
            format: form.format.read(cx).value().trim().to_ascii_lowercase(),
        };
        auth.change_provider(move || {
            if let Some(provider) = edit_provider {
                agent_auth::update_compatible_capabilities(&provider, &models, &capabilities)
                    .map(|()| ProviderChange::Updated(provider))
            } else {
                agent_auth::add_openai_compatible_provider(&id, &name, &endpoint, &key, &models, &capabilities)
                    .map(|()| ProviderChange::Added)
            }
        });
        cx.notify();
    }

    fn submit_agent_auth(&mut self, pane_id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        let Some(auth) = pane.chat.auth.as_mut() else {
            return;
        };
        if auth.page != AgentDialogPage::Auth || auth.provider_operation.is_some() {
            return;
        }
        if auth.custom_provider.is_some() {
            self.save_custom_provider(pane_id, cx);
            return;
        }

        // Forward input to an interactive login while it is active.
        if let Some(login) = auth.login.as_mut() {
            let value = auth.input.read(cx).value().to_string();
            auth.error = login.submit(&value).err();
            if auth.error.is_none() {
                auth.input
                    .update(cx, |state, cx| state.set_value("", window, cx));
            }
            cx.notify();
            return;
        }

        if let Some(provider) = &auth.selected
            && agent_auth::auth_methods(provider).api_key
        {
            let key = auth.input.read(cx).value().trim().to_owned();
            match agent_auth::Login::start(provider, Some(key)) {
                Ok(login) => {
                    auth.login = Some(login);
                    auth.error = None;
                    auth.output.clear();
                    auth.input.update(cx, |state, cx| {
                        state.set_value("", window, cx);
                        state.set_placeholder("Enter a response if prompted…", window, cx);
                    });
                }
                Err(error) => auth.error = Some(error),
            }
            cx.notify();
        }
    }

    fn remove_custom_provider(&mut self, pane_id: usize, provider: String, cx: &mut Context<Self>) {
        let Some(auth) = self.pane_mut(pane_id).and_then(|p| p.chat.auth.as_mut()) else {
            return;
        };
        auth.change_provider(move || {
            agent_auth::remove_custom_provider(&provider).map(|()| ProviderChange::Removed(provider))
        });
        cx.notify();
    }

    fn disconnect_agent_provider(
        &mut self,
        pane_id: usize,
        provider: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_mut(pane_id) else {
            return;
        };
        let Some(auth) = pane.chat.auth.as_mut() else {
            return;
        };
        if auth.provider_operation.is_some() {
            return;
        }
        let id = provider.clone();
        auth.change_provider(move || {
            agent_auth::disconnect_provider(&provider).map(|()| ProviderChange::Disconnected(provider))
        });
        // Do not offer new turns with a credential being removed.
        if let Some(provider) = self.agent_catalog.data.providers.iter_mut().find(|p| p.id == id) {
            provider.ready = false;
        }
        cx.notify();
    }

    fn instances_changed(&mut self, cx: &mut Context<Self>) {
        let previous = self.agent_catalog.instances.clone();
        let current = crate::acp_instances::list();
        for old in previous.iter() {
            if !current.iter().any(|new| new.id == old.id && new.launch == old.launch) {
                self.refresh_bridges_for_provider(&old.id);
            }
        }
        self.agent_catalog.reset_acp_directory(None);
        self.refresh_acp_agents(true, cx);
        cx.notify();
    }

    fn refresh_bridges_for_provider(&mut self, provider: &str) {
        for pane in self
            .projects
            .iter_mut()
            .flat_map(|project| &mut project.sessions)
            .flat_map(|session| &mut session.panes)
        {
            if pane.chat.bridge.is_some()
                && pane
                    .chat
                    .bridge_model
                    .as_ref()
                    .is_some_and(|model| model.provider == provider)
            {
                pane.chat.auth_refresh_pending = true;
                if pane.chat.native_follow_up.is_some() && let Some(bridge) = pane.chat.bridge.as_ref() {
                    bridge.cancel_native_follow_up();
                }
            }
        }
    }
}
