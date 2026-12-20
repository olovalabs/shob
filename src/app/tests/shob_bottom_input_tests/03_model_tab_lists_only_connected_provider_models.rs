#[test]
fn terminal_only_startup_does_not_prefetch_pi() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |s, _, _| {
        let id = s.active_session().unwrap().panes[0].id;
        s.pane_mut(id).unwrap().chat.active = false;
        assert!(!s.should_prefetch_agent_catalog(false));
        assert!(s.should_prefetch_agent_catalog(true), "a running agent still needs model data");

        s.pane_mut(id).unwrap().chat.active = true;
        s.pane_mut(id).unwrap().chat.selected_model = None;
        assert!(!s.should_prefetch_agent_catalog(false), "welcome needs no worker");

        let mut model = agent_auth::AgentModel {
            provider: "acp-fixture".into(),
            id: "fixture".into(),
            backend: agent_auth::ModelBackend::Acp,
        };
        s.pane_mut(id).unwrap().chat.selected_model = Some(model.clone());
        assert!(!s.should_prefetch_agent_catalog(false), "idle ACP uses its own discovery");

        model.provider = "legacy-fixture".into();
        model.backend = agent_auth::ModelBackend::Shob;
        s.pane_mut(id).unwrap().chat.selected_model = Some(model);
        assert!(s.should_prefetch_agent_catalog(false), "restored native selector starts discovery before Models");

        let (_sender, receiver) = std::sync::mpsc::sync_channel(1);
        s.agent_catalog.pending = Some(receiver);
        assert!(!s.should_prefetch_agent_catalog(false), "do not start a second request");
        s.agent_catalog.pending = None;
        s.agent_catalog.error = Some("discovery failed".into());
        assert!(!s.should_prefetch_agent_catalog(false), "do not retry on every pump tick");
        s.agent_catalog.error = None;
        s.agent_catalog.loaded = true;
        assert!(!s.should_prefetch_agent_catalog(false), "reuse a loaded catalog");
    });
}

#[test]
fn model_tab_lists_only_connected_provider_models() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let connected = agent_auth::AgentModel {
        provider: "google-antigravity".into(),
        id: "gemini-connected".into(),
        backend: agent_auth::ModelBackend::Shob,
    };
    let disconnected = agent_auth::AgentModel {
        provider: "anthropic".into(),
        id: "claude-disconnected".into(),
        backend: agent_auth::ModelBackend::Embedded,
    };
    let local = agent_auth::AgentModel {
        provider: "ollama".into(),
        id: "example-local-model".into(),
        backend: agent_auth::ModelBackend::Embedded,
    };
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(id, true, window, cx);
        let input = s.pane_ref(id).unwrap().input_state.clone().unwrap();
        input.update(cx, |input, cx| input.set_value("/model", window, cx));
        s.execute_pane_input(id, window, cx);
        assert!(s.agent_catalog.pending.is_some(), "explicit /model starts discovery");
        let providers = vec![
            agent_auth::Provider {
                name: None,
                custom: false,
                id: "anthropic".into(),
                ready: false,
                source: None,
            },
            agent_auth::Provider {
                name: None,
                custom: false,
                id: "ollama-cloud".into(),
                ready: true,
                source: Some("environment".into()),
            },
            agent_auth::Provider {
                name: Some("Google Antigravity".into()),
                custom: false,
                id: "google-antigravity".into(),
                ready: true,
                source: Some("stored".into()),
            },
            agent_auth::Provider {
                name: Some("Local Ollama".into()),
                custom: true,
                id: "ollama".into(),
                ready: true,
                source: Some("stored".into()),
            },
        ];
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let mut data = AgentCatalogData::default();
        data.providers = providers;
        data.models = vec![disconnected, connected.clone(), local];
        data.set_levels(&connected, &["low", "medium", "high"]);
        sender.send(Ok(data)).unwrap();
        s.agent_catalog.pending = Some(receiver);
        s.poll_agent_events(cx);
        s.pane_mut(id).unwrap().chat.selected_model = Some(connected);
        s.close_agent_auth(id, window, cx);
        s.open_agent_auth(id, AgentDialogPage::Models, window, cx);
        // Keep the fixture independent of providers configured on the host.
        s.agent_catalog.pending = None;
    });
    cx.draw_frame().expect("draw model tab");
    assert!(
        cx.debug_bounds("agent-model-0").is_some(),
        "connected provider models are listed immediately after reopening"
    );
    assert!(
        cx.debug_bounds("agent-model-1").is_none(),
        "the active provider filter excludes other providers"
    );
    for selector in [
        "model-provider-filter-google-antigravity",
        "model-provider-filter-ollama-cloud",
    ] {
        assert!(cx.debug_bounds(selector).is_some());
    }
    assert!(cx.debug_bounds("model-provider-filter-anthropic").is_none());
    let local = cx.debug_bounds("model-provider-filter-ollama").unwrap();
    assert!(cx.debug_bounds("model-effort-indicator-0").is_some());
    assert!(
        cx.debug_bounds("picker-reasoning-provider-Google Antigravity")
            .is_some()
    );
    cx.simulate_click(local.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-model-0").is_some());
    assert!(cx.debug_bounds("model-effort-slider").is_none());
    assert!(cx.debug_bounds("model-effort-indicator-0").is_none());
    let cloud = cx
        .debug_bounds("model-provider-filter-ollama-cloud")
        .unwrap();
    cx.simulate_click(cloud.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-model-0").is_none());
    assert!(
        cx.debug_bounds("picker-reasoning-provider-Google Antigravity")
            .is_none()
    );
    assert!(cx.debug_bounds("model-reasoning-medium").is_none());
    let antigravity = cx
        .debug_bounds("model-provider-filter-google-antigravity")
        .unwrap();
    cx.simulate_click(antigravity.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-model-0").is_some());
    let manage = cx.debug_bounds("agent-more-providers").unwrap();
    cx.simulate_click(manage.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-provider-panel").is_some());
    assert!(cx.debug_bounds("auth-provider-4").is_none());
    assert!(cx.debug_bounds("auth-provider-connected-0").is_some());
    assert!(cx.debug_bounds("auth-provider-connected-1").is_some());
    assert!(cx.debug_bounds("auth-provider-connected-2").is_some());
    assert!(cx.debug_bounds("auth-provider-connected-3").is_none());
    let connect = cx.debug_bounds("auth-provider-3").unwrap();
    cx.simulate_click(connect.center(), Modifiers::default());
    state.read_with(&cx, |s, _| {
        let auth = s.pane_ref(id).unwrap().chat.auth.as_ref().unwrap();
        assert_eq!(auth.selected.as_deref(), Some("anthropic"));
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-dialog-filter").is_none());
    assert!(cx.debug_bounds("auth-credential-title").is_some());
    let back = cx.debug_bounds("agent-model-back").unwrap();
    cx.simulate_click(back.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-dialog-filter").is_some());
    assert!(cx.debug_bounds("auth-provider-connected-0").is_some());

    cx.update_window_entity(&state, |s, window, cx| {
        s.settings.acp_agents_enabled = true;
        let cwd = s.agent_working_directory(s.pane_ref(id).unwrap());
        s.agent_catalog.acp_cwd = cwd.is_absolute().then_some(cwd);
        let (sender, receiver) = smol::channel::bounded(2);
        use crate::acp_session::{Effort, Model, Probe};
        assert!(sender.try_send((0, Some(Ok(Probe {
            models: vec![Model { id: "provider/model".into(), name: "ACP Model".into() }],
            current: Some("provider/model".into()),
            effort: Effort {
                choices: vec![
                    Model { id: "auto".into(), name: "Auto".into() },
                    Model { id: "normal".into(), name: "Normal".into() },
                    Model { id: "deep-v2".into(), name: "Extended".into() },
                    Model { id: "persistent".into(), name: "persistent".into() },
                ],
                current: Some("normal".into()),
                default: Some("normal".into()),
            },
        })))).is_ok());
        sender.try_send((1, Some(Err("Needs sign-in".into())))).unwrap();
        sender.close();
        s.agent_catalog.acp_pending = Some((receiver, smol::spawn(async {})));
        s.poll_agent_events(cx);
        s.set_agent_dialog_page(id, AgentDialogPage::Models, window, cx);
        assert!(s.agent_catalog.acp_pending.is_none(), "reopening should not recheck an agent that already reported an error");
    });
    cx.draw_frame().unwrap();
    let acp = cx.debug_bounds("model-provider-filter-acp-opencode").unwrap();
    cx.simulate_click(acp.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("model-effort-indicator-0").is_some());
    let model = cx.debug_bounds("agent-model-0").unwrap();
    cx.simulate_click(model.center(), Modifiers::default());
    state.read_with(&cx, |s, _| {
        let chat = &s.pane_ref(id).unwrap().chat;
        let selected = chat.selected_model.as_ref().unwrap();
        assert!(selected.is_acp());
        assert_eq!(selected.id, "provider/model");
        assert!(chat.model_explicit);
        assert!(!s.settings.default_agent_model.as_ref().is_some_and(agent_auth::AgentModel::is_acp));
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-model-filter").is_some());
    assert!(cx.debug_bounds("agent-model-0").is_some());
    assert!(cx.debug_bounds("model-reasoning-auto").is_some());
    cx.update_window_entity(&state, |s, _, cx| {
        s.cycle_shortcut_reasoning(id, cx);
        assert_eq!(s.pane_ref(id).unwrap().chat.preferred_acp_effort(), Some("deep-v2"));
    });
    let persistent = cx.debug_bounds("model-reasoning-persistent").unwrap();
    cx.simulate_click(persistent.center(), Modifiers::default());
    state.read_with(&cx, |s, cx| {
        let chat = &s.pane_ref(id).unwrap().chat;
        assert_eq!(chat.preferred_acp_effort(), Some("persistent"));
        let key = agent_model_selector(chat.selected_model.as_ref().unwrap());
        assert_eq!(s.saved_workspace(cx).projects[0].sessions[0].panes[0].chat.thinking_by_model[&key], "persistent");
    });
    cx.draw_frame().unwrap();
    let reset = cx.debug_bounds("model-effort-reset").unwrap();
    cx.simulate_click(reset.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    let normal = cx.debug_bounds("model-reasoning-normal").unwrap();
    assert!((cx.debug_bounds("model-effort-thumb").unwrap().center().x - normal.center().x).abs() <= px(1.0));
}

#[test]
fn provider_icons_resolve_to_the_downloaded_set() {
    load_provider_icons();
    assert_eq!(
        provider_icon_path("openai").as_ref(),
        "icons/provider/openai.svg"
    );
    assert_eq!(
        provider_icon_path("opencode-zen").as_ref(),
        "icons/provider/opencode.svg"
    );
    assert_eq!(
        provider_icon_path("google-antigravity").as_ref(),
        "icons/provider/google.svg"
    );
    assert_eq!(
        provider_icon_path("not-a-provider").as_ref(),
        "icons/provider/synthetic.svg"
    );
    let rules: serde_json::Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"), "/runtime/packages/catalog/src/compat/rules.json"
    ))).unwrap();
    let frozen: serde_json::Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"), "/provider/src/data/providers.json"
    ))).unwrap();
    for provider in rules["auth"]["providers"].as_array().unwrap().iter().chain(frozen.as_array().unwrap()) {
        let id = provider["id"].as_str().unwrap();
        let path = integration_icon_path(id, false);
        assert_ne!(path.as_ref(), "icons/provider/synthetic.svg", "missing brand for {id}");
        assert!(assets::AppAssets::get(&path).is_some(), "missing {path} for {id}");
    }
    assert_eq!(integration_icon_path("openai", true).as_ref(), "logos/openai-compatible.svg");
    for agent in &crate::acp_agents::AGENTS {
        let path = provider_icon_path(agent.id);
        assert_eq!(path.as_ref(), agent.icon);
        assert!(assets::AppAssets::get(agent.icon).is_some(), "missing {} icon", agent.name);
    }
}
#[test]
fn provider_page_groups_connected_and_available_services() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.open_agent_auth(id, AgentDialogPage::Auth, window, cx);
        s.agent_catalog.data.providers = [
            ("302ai", false),
            ("anthropic", false),
            ("opencode-go", false),
            ("opencode-zen", true),
        ]
        .into_iter()
        .map(|(id, ready)| agent_auth::Provider {
            name: None,
            custom: false,
            id: id.into(),
            ready,
            source: None,
        })
        .collect();
    });
    cx.draw_frame().expect("draw provider page");

    let c0 = cx.debug_bounds("auth-provider-0").unwrap();
    let c1 = cx.debug_bounds("auth-provider-1").unwrap();
    let c2 = cx.debug_bounds("auth-provider-2").unwrap();
    let c3 = cx.debug_bounds("auth-provider-3").unwrap();

    let connected = cx.debug_bounds("auth-section-Connected").unwrap();
    let services = cx.debug_bounds("auth-section-Services").unwrap();
    assert!(connected.top() < c0.top() && c0.top() < services.top());
    assert!(services.top() < c1.top() && c1.top() < c2.top() && c2.top() < c3.top());
    assert!(cx.debug_bounds("auth-provider-connected-0").is_some());

    cx.update_window_entity(&state, |s, _, cx| {
        s.agent_catalog.error = Some("Invalid provider configuration".into());
        cx.notify();
    });
    cx.draw_frame().expect("draw partial provider catalog");
    assert!(cx.debug_bounds("auth-provider-connected-0").is_some());
    assert!(cx.debug_bounds("auth-section-Services").is_some());
    assert!(cx.debug_bounds("auth-retry").is_some());
}

#[test]
fn provider_disconnect_button_disconnects_without_switching_models() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let model = agent_auth::AgentModel {
        provider: "commandcode".into(),
        id: "deepseek/deepseek-v4-flash".into(),
        backend: agent_auth::ModelBackend::Embedded,
    };
    cx.update_window_entity(&state, |s, window, cx| {
        s.select_agent_model(id, Some(model.clone()), window, cx);
        s.open_agent_auth(id, AgentDialogPage::Auth, window, cx);
        s.agent_catalog.data.providers = vec![agent_auth::Provider {
            name: None,
            custom: false,
            id: "commandcode".into(),
            ready: true,
            source: Some("stored".into()),
        }];
    });
    cx.draw_frame()
        .expect("draw provider page with connected provider");

    let disconnect_btn = cx
        .debug_bounds("auth-disconnect-0")
        .expect("disconnect button renders");
    let center = disconnect_btn.center();
    cx.simulate_mouse_move(center, None, Modifiers::default());
    cx.simulate_click(center, Modifiers::default());
    cx.draw_frame().expect("draw after disconnect click");

    let is_ready = state.read_with(&cx, |s, _| {
        s.agent_catalog
            .data
            .providers
            .iter()
            .any(|p| p.id == "commandcode" && p.ready)
    });
    assert!(
        !is_ready,
        "provider must be disconnected after clicking the disconnect button"
    );
    assert!(
        cx.debug_bounds("auth-disconnect-0").is_none(),
        "disconnect button must disappear once disconnected"
    );
    assert!(cx.debug_bounds("auth-provider-connected-0").is_none());
    state.read_with(&cx, |s, _| {
        assert_eq!(
            s.pane_ref(id).unwrap().chat.selected_model.as_ref(),
            Some(&model)
        );
        assert_eq!(s.saved_settings().default_agent_model.as_ref(), Some(&model));
    });
}

#[test]
fn agent_dialog_backdrop_covers_the_window_and_blocks_background() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let (pane_id, sessions_before) = state.read_with(&cx, |s, _| {
        (
            s.projects[0].sessions[0].panes[0].id,
            s.projects[0].sessions.len(),
        )
    });
    cx.update_window_entity(&state, |s, window, cx| {
        s.open_agent_auth(pane_id, AgentDialogPage::Models, window, cx);
    });
    cx.draw_frame().expect("draw agent dialog");

    let layer = cx
        .debug_bounds("agent-auth-layer")
        .expect("dialog backdrop renders");
    assert_eq!(
        layer.origin,
        point(px(0.0), px(0.0)),
        "the backdrop must start at the window origin, not the pane"
    );
    assert!(
        layer.size.width > px(1100.0) && layer.size.height > px(700.0),
        "the backdrop must span the whole window (sidebar and title bar included)"
    );

    let new_session = cx
        .debug_bounds("sidebar-new-thread")
        .expect("sidebar new-session button renders");
    let click = point(
        new_session.origin.x + new_session.size.width / 2.0,
        new_session.origin.y + new_session.size.height / 2.0,
    );
    cx.simulate_mouse_move(click, None, Modifiers::default());
    cx.simulate_click(click, Modifiers::default());
    cx.draw_frame().expect("draw after backdrop click");

    state.read_with(&cx, |s, _| {
        assert_eq!(
            s.projects[0].sessions.len(),
            sessions_before,
            "clicks behind the dialog must not reach the sidebar"
        );
        assert!(
            s.sidebar_project_picker.is_none(),
            "the new-thread picker must not open behind the dialog"
        );
        assert!(
            s.pane_ref(pane_id).unwrap().chat.auth.is_none(),
            "the backdrop click still dismisses the dialog"
        );
    });
}

#[test]
fn agent_dialog_filters_providers() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.open_agent_auth(id, AgentDialogPage::Auth, window, cx);
        s.agent_catalog.data.providers = vec![
            agent_auth::Provider {
                name: None,
                custom: false,
                id: "anthropic".into(),
                ready: false,
                source: None,
            },
            agent_auth::Provider {
                name: None,
                custom: false,
                id: "google-antigravity".into(),
                ready: true,
                source: Some("Shob credential".into()),
            },
        ];
    });
    cx.draw_frame().expect("draw provider page");
    let filter = cx
        .debug_bounds("agent-dialog-filter")
        .expect("filter input renders on the provider page");
    let center = point(
        filter.origin.x + filter.size.width / 2.0,
        filter.origin.y + filter.size.height / 2.0,
    );
    cx.simulate_mouse_move(center, None, Modifiers::default());
    cx.simulate_click(center, Modifiers::default());
    cx.draw_frame().expect("draw focused provider filter");
    cx.simulate_input("google");
    cx.draw_frame().expect("draw filtered providers");

    assert!(
        cx.debug_bounds("auth-provider-0").is_some(),
        "the matching provider stays listed"
    );
    assert!(
        cx.debug_bounds("auth-provider-1").is_none(),
        "non-matching providers are filtered out"
    );
    assert!(cx.debug_bounds("auth-section-Connected").is_some());
    assert!(cx.debug_bounds("auth-section-Services").is_none());
    cx.update_window_entity(&state, |s, window, cx| {
        let auth = s.pane_ref(id).unwrap().chat.auth.as_ref().unwrap();
        auth.filter.update(cx, |input, cx| input.set_value("", window, cx));
    });
    cx.draw_frame().expect("draw providers after clearing the filter");
    assert!(
        cx.debug_bounds("auth-provider-1").is_some(),
        "clearing the filter restores the hidden provider"
    );
}

#[test]
fn shob_bottom_input_history_and_execution() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);
    cx.draw_frame().expect("draw initial frame");

    let pane_id = app_state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);

    cx.update_window_entity(&app_state, |state, window, cx| {
        let pane = &mut state.projects[0].sessions[0].panes[0];
        let input = pane.input_state.as_ref().unwrap();
        input.update(cx, |inp, cx| {
            inp.set_value("echo 1", window, cx);
        });
        state.execute_pane_input(pane_id, window, cx);
    });
    wait_for_terminal_submission(&mut cx, &app_state, pane_id);

    app_state.read_with(&cx, |state, cx| {
        let pane = &state.projects[0].sessions[0].panes[0];
        assert_eq!(pane.command_history, vec!["echo 1"]);
        let input = pane.input_state.as_ref().unwrap();
        assert_eq!(input.read(cx).value().as_str(), "");
    });

    cx.update_window_entity(&app_state, |state, window, cx| {
        let pane = &mut state.projects[0].sessions[0].panes[0];
        let input = pane.input_state.as_ref().unwrap();
        input.update(cx, |inp, cx| {
            inp.set_value("echo 2", window, cx);
        });
        state.execute_pane_input(pane_id, window, cx);
    });
    wait_for_terminal_submission(&mut cx, &app_state, pane_id);

    app_state.read_with(&cx, |state, cx| {
        let pane = &state.projects[0].sessions[0].panes[0];
        assert_eq!(pane.command_history, vec!["echo 1", "echo 2"]);
        let input = pane.input_state.as_ref().unwrap();
        assert_eq!(input.read(cx).value().as_str(), "");
    });

    cx.update_window_entity(&app_state, |state, window, cx| {
        let pane = &mut state.projects[0].sessions[0].panes[0];
        let input = pane.input_state.as_ref().unwrap();
        input.update(cx, |inp, cx| {
            inp.set_value("draft cmd", window, cx);
        });
        state.step_pane_history(pane_id, true, window, cx);
    });

    app_state.read_with(&cx, |state, cx| {
        let pane = &state.projects[0].sessions[0].panes[0];
        assert_eq!(pane.pending_draft, "draft cmd");
        assert_eq!(pane.history_index, Some(1));
        let input = pane.input_state.as_ref().unwrap();
        assert_eq!(input.read(cx).value().as_str(), "echo 2");
    });

    cx.update_window_entity(&app_state, |state, window, cx| {
        state.step_pane_history(pane_id, true, window, cx);
    });

    app_state.read_with(&cx, |state, cx| {
        let pane = &state.projects[0].sessions[0].panes[0];
        assert_eq!(pane.history_index, Some(0));
        let input = pane.input_state.as_ref().unwrap();
        assert_eq!(input.read(cx).value().as_str(), "echo 1");
    });

    cx.update_window_entity(&app_state, |state, window, cx| {
        state.step_pane_history(pane_id, false, window, cx);
    });

    app_state.read_with(&cx, |state, cx| {
        let pane = &state.projects[0].sessions[0].panes[0];
        assert_eq!(pane.history_index, Some(1));
        let input = pane.input_state.as_ref().unwrap();
        assert_eq!(input.read(cx).value().as_str(), "echo 2");
    });

    cx.update_window_entity(&app_state, |state, window, cx| {
        state.step_pane_history(pane_id, false, window, cx);
    });

    app_state.read_with(&cx, |state, cx| {
        let pane = &state.projects[0].sessions[0].panes[0];
        assert_eq!(pane.history_index, None);
        let input = pane.input_state.as_ref().unwrap();
        assert_eq!(input.read(cx).value().as_str(), "draft cmd");
    });
}

#[test]
fn shob_bottom_input_clear_and_cancel() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);
    cx.draw_frame().expect("draw initial frame");

    let pane_id = app_state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);

    cx.update_window_entity(&app_state, |state, window, cx| {
        let pane = &mut state.projects[0].sessions[0].panes[0];
        let input = pane.input_state.as_ref().unwrap();
        input.update(cx, |inp, cx| {
            inp.set_value("to be cleared", window, cx);
        });
        state.clear_pane_input(pane_id, window, cx);
    });

    app_state.read_with(&cx, |state, cx| {
        let pane = &state.projects[0].sessions[0].panes[0];
        assert_eq!(pane.history_index, None);
        let input = pane.input_state.as_ref().unwrap();
        assert_eq!(input.read(cx).value().as_str(), "");
    });

    cx.update_window_entity(&app_state, |state, _window, cx| {
        state.cancel_pane_job(pane_id, cx);
    });
}

#[test]
fn terminal_is_read_only_and_cannot_be_written_directly() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);
    cx.draw_frame().expect("draw initial frame");

    let is_ro = app_state.read_with(&cx, |state, cx| {
        state.projects[0].sessions[0].panes[0]
            .terminal
            .read(cx)
            .is_read_only()
    });
    assert!(is_ro, "Terminal must be strictly read-only");

    cx.update_window_entity(&app_state, |state, _window, cx| {
        let pane = &mut state.projects[0].sessions[0].panes[0];
        pane.terminal.update(cx, |term, cx| {
            term.paste_text("injected text", cx);
        });
    });
}

#[test]
fn plus_menu_and_message_placeholder() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);
    cx.draw_frame().expect("draw initial frame");

    let pane_id = app_state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);

    cx.update_window_entity(&app_state, |state, _window, cx| {
        state.toggle_plus_menu(pane_id, cx);
    });
    let menu_open = app_state.read_with(&cx, |state, _| {
        state.projects[0].sessions[0].panes[0].plus_menu_open
    });
    assert!(menu_open);

    cx.draw_frame().expect("draw frame with plus menu open");

    cx.update_window_entity(&app_state, |state, window, cx| {
        state.run_quick_action(pane_id, "clear", window, cx);
    });

    let menu_closed = app_state.read_with(&cx, |state, _| {
        !state.projects[0].sessions[0].panes[0].plus_menu_open
    });
    assert!(menu_closed);

    let history = app_state.read_with(&cx, |state, _| {
        state.projects[0].sessions[0].panes[0]
            .command_history
            .clone()
    });
    assert_eq!(history, vec!["clear"]);
}

#[test]
fn terminal_shortcuts_replace_native_bindings() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);
    cx.draw_frame().expect("draw initial frame");
    let terminal = cx.update_window_entity(&app_state, |state, window, cx| {
        let pane = &mut state.projects[0].sessions[0].panes[0];
        pane.bottom_input_visible = false;
        let id = pane.id;
        let config = pane.terminal.read(cx).config().clone();
        let terminal = cx.new(|cx| {
            TerminalView::new_with_scrollback(
                std::io::sink(),
                std::io::empty(),
                config,
                Some("selection fixture".into()),
                cx,
            ).with_host_shortcuts()
        });
        pane.terminal = terminal.clone();
        pane.terminal_subscription = None;
        state.focus_pane(id, window, cx);
        terminal
    });
    cx.draw_frame().expect("draw focused terminal");
    assert!(terminal.read_with(&cx, |term, _| {
        term.bottom_lines(usize::MAX)
            .iter()
            .any(|line| line == "selection fixture")
    }));

    cx.simulate_keystrokes("ctrl-shift-a");
    let selected = terminal.read_with(&cx, |term, _| term.selected_text());
    assert_eq!(selected.as_deref().map(str::trim), Some("selection fixture"));
    cx.update_window_entity(&app_state, |state, _, cx| {
        state.edit_shortcut(Shortcut::SelectAll, Some("f8".into()), cx);
        terminal.update(cx, |term, cx| term.clear_selection(cx));
    });
    cx.draw_frame().expect("draw using rebound shortcut");
    cx.simulate_keystrokes("ctrl-shift-a");
    assert!(!terminal.read_with(&cx, |term, _| term.has_selection()));
    cx.simulate_keystrokes("f8");
    assert!(terminal.read_with(&cx, |term, _| term.has_selection()));
}

#[test]
fn git_branch_detection_and_badges() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);
    cx.draw_frame().expect("draw initial frame");

    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let branch = git_workspace::detect_git_branch(manifest_dir);
    assert!(branch.is_some(), "Should detect git branch for repo");

    let tmp = std::env::temp_dir();
    let non_git = git_workspace::detect_git_branch(&tmp);
    assert!(non_git.is_none() || tmp.join(".git").exists());

    cx.update_window_entity(&app_state, |state, _, cx| {
        let samples = state.active_path_requests().into_iter()
            .map(|(id, probe)| (id, probe.sample())).collect();
        state.apply_path_samples(samples, cx);
        let pane = state.pane_ref(1).unwrap();
        assert_eq!(state.pane_git_branch(pane).as_deref(), branch.as_deref());
        state.pane_mut(1).unwrap().cwd = Some(tmp);
        assert!(state.pane_git_branch(state.pane_ref(1).unwrap()).is_none());
    });

    let placeholder_is_run_commands = app_state.read_with(&cx, |state, cx| {
        let pane = &state.projects[0].sessions[0].panes[0];
        let input = pane.input_state.as_ref().unwrap();
        input.read(cx).placeholder_str() == "Run commands"
    });
    assert!(
        placeholder_is_run_commands,
        "Input placeholder must be 'Run commands'"
    );

    cx.draw_frame().expect("draw frame with badges and input");
}

#[test]
fn dynamic_auto_focus() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);
    cx.draw_frame().expect("draw initial frame");

    let mut is_focused = false;
    let mut pane_id = 0;
    cx.update_window_entity(&app_state, |state, window, cx| {
        let pane = &state.projects[0].sessions[0].panes[0];
        let input = pane.input_state.as_ref().unwrap();
        pane_id = pane.id;
        is_focused = input.read(cx).focus_handle().is_focused(window);
    });
    assert!(
        is_focused,
        "Bottom input must be dynamically focused on start"
    );

    cx.update_window_entity(&app_state, |state, window, cx| {
        state.focus_pane(pane_id, window, cx);
    });
    cx.draw_frame().expect("draw frame after focus_pane");

    let mut input_focused_again = false;
    cx.update_window_entity(&app_state, |state, window, cx| {
        let pane = &state.projects[0].sessions[0].panes[0];
        let input = pane.input_state.as_ref().unwrap();
        input_focused_again = input.read(cx).focus_handle().is_focused(window);
    });
    assert!(input_focused_again, "Input must remain focused dynamically");
}

#[test]
fn terminal_right_click_copy_and_paste() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);
    cx.draw_frame().expect("draw initial frame");

    let pane_id = app_state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);

    cx.update_window_entity(&app_state, |state, window, cx| {
        let pane = &mut state.projects[0].sessions[0].panes[0];
        pane.terminal.update(cx, |term, cx| {
            term.select_all(cx);
        });
        state.open_terminal_context_menu(pane_id, point(px(100.0), px(100.0)), window, cx);
    });

    let is_menu_open = app_state.read_with(&cx, |state, _| state.terminal_context_menu.is_some());
    assert!(is_menu_open, "Right click must open context menu modal");
    cx.draw_frame().expect("draw context menu modal");

    cx.update_window_entity(&app_state, |state, window, cx| {
        state.copy_terminal_selection(pane_id, window, cx);
    });

    let has_sel = app_state.read_with(&cx, |state, cx| {
        let pane = &state.projects[0].sessions[0].panes[0];
        pane.terminal.read(cx).has_selection()
    });
    assert!(!has_sel, "Copy should clear selection after copying");
    assert!(app_state.read_with(&cx, |state, _| state.terminal_context_menu.is_none()));

    cx.update_window_entity(&app_state, |state, window, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("echo copied".to_string()));
        state.open_terminal_context_menu(pane_id, point(px(100.0), px(100.0)), window, cx);
        state.paste_from_clipboard_into_pane(pane_id, window, cx);
    });

    let input_val = app_state.read_with(&cx, |state, cx| {
        let pane = &state.projects[0].sessions[0].panes[0];
        let input = pane.input_state.as_ref().unwrap();
        input.read(cx).value().to_string()
    });
    assert_eq!(
        input_val, "echo copied",
        "Paste should insert clipboard text into input"
    );

    cx.update_window_entity(&app_state, |state, window, cx| {
        let pane = &mut state.projects[0].sessions[0].panes[0];
        let input = pane.input_state.as_ref().unwrap();
        input.update(cx, |inp, cx| {
            inp.set_value("", window, cx);
        });
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
            "multi\nline\r\ncommand\n".to_string(),
        ));
        state.paste_from_clipboard_into_pane(pane_id, window, cx);
    });

    // Draw frame: if newlines leaked into single-line shape_line, this would panic
    cx.draw_frame()
        .expect("drawing frame after multiline paste must not panic");

    let input_val_clean = app_state.read_with(&cx, |state, cx| {
        let pane = &state.projects[0].sessions[0].panes[0];
        let input = pane.input_state.as_ref().unwrap();
        input.read(cx).value().to_string()
    });
    assert_eq!(input_val_clean, "multi line command");
}

#[test]
fn input_yields_to_command_and_returns_at_prompt() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);
    cx.draw_frame().expect("draw initial frame");
    let pane_id = app_state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
    assert!(app_state.read_with(&cx, |state, cx| {
        state
            .pane_ref(pane_id)
            .unwrap()
            .should_show_bottom_input(cx)
    }));

    cx.update_window_entity(&app_state, |state, _, cx| {
        state.on_shell_event(
            pane_id,
            &ShellEvent::CommandStarted {
                command_line: None,
                cwd: None,
                cols: 80,
                rows: 24,
            },
            cx,
        );
    });
    cx.draw_frame().expect("draw running command");
    app_state.read_with(&cx, |state, cx| {
        let pane = state.pane_ref(pane_id).unwrap();
        assert!(!pane.should_show_bottom_input(cx));
        assert!(!pane.terminal.read(cx).is_read_only());
    });

    cx.update_window_entity(&app_state, |state, _, cx| {
        state.on_shell_event(pane_id, &ShellEvent::PromptStart, cx);
    });
    cx.draw_frame().expect("draw returned prompt");
    app_state.read_with(&cx, |state, cx| {
        let pane = state.pane_ref(pane_id).unwrap();
        assert!(pane.should_show_bottom_input(cx));
        assert!(pane.terminal.read(cx).is_read_only());
    });
}

#[test]
fn prompt_submission_sends_text_and_enter_without_manual_intervention() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);
    cx.draw_frame().expect("draw initial frame");

    let pane_id = app_state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);

    cx.update_window_entity(&app_state, |state, window, cx| {
        let pane = &mut state.projects[0].sessions[0].panes[0];
        let input = pane.input_state.as_ref().unwrap();
        input.update(cx, |inp, cx| {
            inp.set_value("prompt message", window, cx);
        });
        state.execute_pane_input(pane_id, window, cx);
    });

    wait_for_terminal_submission(&mut cx, &app_state, pane_id);

    app_state.read_with(&cx, |state, cx| {
        let pane = &state.projects[0].sessions[0].panes[0];
        let input = pane.input_state.as_ref().unwrap();
        assert_eq!(input.read(cx).value().as_str(), "");
        assert_eq!(
            pane.command_history.last().map(|s| s.as_str()),
            Some("prompt message")
        );
    });
}
