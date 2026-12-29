use super::*;
use gpui::{HeadlessAppContext, Modifiers, VisualContext, VisualTestContext, point, size};
use std::ops::{Deref, DerefMut};

// VisualTestContext supplies input simulation, while HeadlessAppContext is
// the public constructor that installs a real renderer. Point the visual
// context at the headless app and its executors; keep the owner alive for
// the duration of each test so it can shut the app down afterward.
pub(crate) struct TestAppContext {
    visual: gpui::TestAppContext,
    _headless: HeadlessAppContext,
}

impl TestAppContext {
    pub(crate) fn new() -> Self {
        let text = gpui_platform::current_platform(true).text_system();
        assert!(
            !text.all_font_names().is_empty(),
            "headless visual tests require a real text system and installed fonts; enable gpui-platform's x11 or wayland feature on Linux"
        );
        let headless =
            HeadlessAppContext::with_platform(text.clone(), Arc::new(CombinedAssets), || {
                let renderer = gpui_platform::current_headless_renderer()?
                    .ok_or_else(|| anyhow::anyhow!("headless GPU renderer unavailable"))?;
                Ok(Some(renderer))
            });
        let mut visual =
            gpui::TestAppContext::build_with_text_system(gpui::TestDispatcher::new(0), None, text);
        visual.app = headless.app.clone();
        visual.background_executor = headless.background_executor.clone();
        visual.foreground_executor = headless.foreground_executor.clone();
        Self {
            visual,
            _headless: headless,
        }
    }
}

impl Deref for TestAppContext {
    type Target = gpui::TestAppContext;

    fn deref(&self) -> &Self::Target {
        &self.visual
    }
}

impl DerefMut for TestAppContext {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.visual
    }
}

pub(crate) trait DrawFrame {
    fn draw_frame(&mut self) -> anyhow::Result<()>;
    fn draw_commands(&mut self);
}

impl DrawFrame for VisualTestContext {
    fn draw_frame(&mut self) -> anyhow::Result<()> {
        self.update(|window, cx| {
            window.draw(cx).clear(cx);
            let rendered = window.render_to_image().map(drop);
            // Production runs next-frame callbacks as soon as the frame is
            // presented; make headless frames do the same so paint-timing
            // assertions observe the real ordering.
            window.simulate_next_frame(cx);
            rendered
        })
    }

    fn draw_commands(&mut self) {
        self.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx);
        });
    }
}

pub(super) fn desktop_accessibility_tree(cx: &mut VisualTestContext) -> serde_json::Value {
    cx.draw_commands();
    cx.update(|window, _| {
        serde_json::from_str(
            &window
                .debug_a11y_tree_json()
                .expect("run with GPUI_A11Y_ACTIVE=1"),
        )
        .expect("GPUI accessibility tree JSON")
    })
}

pub(super) fn press_accessible_control(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("enter");
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
}

/// One project with a live terminal session for the visual fixtures.
fn build_app_state(cx: &mut Context<AppState>) -> AppState {
    let palette = ColorPalette::default();
    let dir = std::env::current_dir().expect("current dir");
    let weak = cx.entity().downgrade();
    let (terminal, pid, generation, terminal_subscription) = AppState::spawn_terminal_view(
        Some(&dir),
        palette.clone(),
        weak,
        1,
        None,
        settings::MemorySettings::default().scrollback(),
        cx,
    )
    .expect("terminal view");
    let title = SharedString::from("terminal 1");

    let mut pane = TerminalPane::new(1, generation, terminal, title.clone(), title.clone(), pid);
    pane.terminal_subscription = Some(terminal_subscription);
    // Tests assert exact history indices; the developer machine's real
    // shell history must not leak into that.
    pane.shell_history = Arc::new(Vec::new());

    AppState {
        projects: vec![Project {
            id: 1,
            name: SharedString::from("shob"),
            path: dir,
            projectless: false,
            sessions: vec![Session {
                kind: SessionKind::Terminal,
                id: 1,
                uid: paths::uid("s"),
                scratch_dir: None,
                title: title.clone(),
                display_title: title,
                logo: logos::default_logo(),
                pane_tree: Some(PaneNode::Leaf(1)),
                maximized_pane_id: None,
                panes: vec![pane],
                status: SessionStatus::Idle,
            }],
            active_session_idx: 0,
            expanded: true,
            visible_session_count: 5,
        }],
        scratch_dir: paths::scratch_dir(),
        projectless_agent_draft_pending: false,
        active_project_idx: 0,
        next_id: 2,
        session_index: HashMap::from([(1, (0, 0))]),
        navigation_history: Vec::new(),
        navigation_position: 0,
        pane_index: HashMap::from([(1, (0, 0, 0))]),
        mounted_chat_panes: std::cell::RefCell::new(Vec::new()),
        project_change_counts: HashMap::new(),
        git_snapshots: HashMap::new(),
        github_status: Default::default(),
        conversation_header_branch: None,
        conversation_header_menu_focus: cx.focus_handle(),
        conversation_title_request: None,
        git_requests: HashMap::new(),
        git_request_serial: 0,
        git_worktree_creating: HashSet::new(),
        palette,
        focused_pane_id: Some(1),
        #[cfg(embedded_browser)]
        visible_browser: None,
        sidebar_visible: true,
        compact_sidebar_open: false,
        sidebar_focus: cx.focus_handle(),
        sidebar_navigation: Default::default(),
        sidebar_selection: Default::default(),
        sidebar_inbox_scroll: gpui::ScrollHandle::new(),
        sidebar_presentation: SidebarPresentation::default(),
        sidebar_folder_show_all: HashSet::new(),
        sidebar_folder_menu: None,
        sidebar_menu_focus: cx.focus_handle(),
        sidebar_search: None,
        sidebar_project_picker: None,
        sidebar_thread_menu: None,
        sidebar_hovered_session: None,
        sidebar_custom_snooze: None,
        sidebar_snooze_undo: None,
        sidebar_thread_rename: None,
        system_snapshot: system_detection::Snapshot::default(),
        system_monitor_open: false,
        #[cfg(target_os = "linux")]
        volume_slider: AppState::volume_slider(100, cx),
        sidebar_threads: HashMap::new(),
        bots: Default::default(),
        bot_form: None,
        settled_visible_count: SIDEBAR_SETTLED_INITIAL_COUNT,
        active_view: ActiveView::Workspace,
        theme_preference: ThemePreference::System,
        palette_scheme: PaletteScheme::default(),
        agent_catalog: AgentCatalog::default(),
        native_warmup: None,
        integration_panel_visible: false,
        integration_feedback: SharedString::from(
            "Setup is opt-in. Status becomes Reporting only after a live event arrives.",
        ),
        sidebar_width: SIDEBAR_WIDTH,
        sidebar_resize_offset: None,
        sidebar_resizing: false,
        sidebar_resize_collapse: false,
        tool_panel_chat_drag: None,
        persistence_path: None,
        save_generation: Arc::new(AtomicU64::new(0)),
        workspace_save_task: None,
        agent_preferences_generation: Arc::new(AtomicU64::new(0)),
        agent_preferences_save_task: None,
        scrollback_generation: Arc::new(AtomicU64::new(0)),
        autosave_task: None,
        pending_session_deletions: HashSet::new(),
        workspace_cleared: false,
        clear_data_running: false,
        startup_loaded: true,
        quit_subscription: None,
        window_active: true,
        status_primed: false,
        pending_alerts: Vec::new(),
        attention_seq: 0,
        project_menu: None,
        editor_picker_open: None,
        project_script_form: None,
        available_editors: Vec::new(),
        renaming_project: None,
        terminal_context_menu: None,
        history_search: None,
        image_viewer: None,
        settings: settings::AppSettings::default(),
        color_edits: Default::default(),
        dirty: false,
        last_window_bounds: None,
        persistence_enabled: false,
        settings_section: SettingsSection::default(),
        appearance_expanded: false,
        wallpaper_busy: false,
        loaded_wallpaper: Default::default(),
        settings_navigation_search: None,
        shortcut_map: shortcuts::Keymap::new(&Default::default()),
        shortcuts_ui: ShortcutsUi::default(),
        acp_agents: crate::acp_agents::Discovery::default(),
        acp_manager: Default::default(),
        acp_install_revisions: Default::default(),
        acp_maintenance: Default::default(),
        acp_account_usage: Default::default(),
        acp_tab: AcpTab::default(),
        voice_models: VoiceModelsUi::default(),
        voice_dictation: VoiceDictationUi::default(),
        acp_collapsed: [false; 2],
        skills: SkillsUi::default(),
        settings_focus: cx.focus_handle(),
        browser_install: BrowserInstallState::NotInstalled,
        update_state: updater::State::default(),
        clear_data_confirm: false,
        local_storage: LocalStorageUi::default(),
    }
}

/// Open the app the way `main` does and return a context that can draw it.
pub(crate) fn open_app(cx: &mut TestAppContext) -> (VisualTestContext, Entity<AppState>) {
    load_provider_icons();
    cx.update(|cx| {
        gpui_component::init(cx);
        gpui_kit::component::theme::init(cx);
        gpui_kit::component::GlobalState::init(cx);
        let mode = gpui_component::ThemeMode::Dark;
        let tokens = ThemeTokens::from_mode_with_scheme(mode, PaletteScheme::default());
        theme::apply_component_theme(mode, tokens, None, cx);
        load_embedded_fonts(cx);
        sync_component_fonts(settings::InterfaceFont::default(), cx);
    });

    let state = cx.new(build_app_state);
    let mounted = state.clone();
    let opening = cx
        .update(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(1200.), px(780.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                    window_decorations: Some(WindowDecorations::Client),
                    app_id: Some("shob".to_string()),
                    icon: image::load_from_memory(APP_ICON_PNG)
                        .ok()
                        .map(|image| Arc::new(image.into_rgba8())),
                    ..window_chrome::window_options()
                },
                move |window, cx| {
                    mounted.update(cx, |state, cx| {
                        state.install_shortcuts(window, cx);
                        state.ensure_sidebar_search(window, cx);
                        state.observe_appearance(window, cx);
                    });
                    confirmation_prompt::install(cx);
                    cx.new(|cx| Root::new(mounted, window, cx))
                },
            )
        });
    let handle = cx.foreground_executor().block_test(opening).expect("open window");

    let cx = VisualTestContext::from_window(*handle.deref(), cx);
    cx.run_until_parked();
    (cx, state)
}

#[test]
fn themed_welcome_artwork_fits_resized_windows() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |s, window, cx| {
        s.projects[0].sessions[0].kind = SessionKind::Agent;
        s.palette_scheme = PaletteScheme::MidnightGarden;
        s.settings.beautify = settings::Beautify::Still;
        s.theme_preference = ThemePreference::Dark;
        s.settings.theme_colors =
            theme::ThemeColors::complete_defaults(PaletteScheme::MidnightGarden);
        s.projects[0].sessions[0].panes[0].chat.active = true;
        s.apply_theme_preference(Some(window), cx);
        cx.notify();
    });
    for (width, height) in [
        (1672.0, 940.0),
        (900.0, 650.0),
        (600.0, 400.0),
        (900.0, 1200.0),
        (2400.0, 650.0),
    ] {
        cx.simulate_resize(size(px(width), px(height)));
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("welcome-clouds").is_some());
        let artwork = cx
            .debug_bounds("theme-ascii-glow")
            .expect("ASCII background");
        let composer = cx.debug_bounds("shob-input-bar").expect("welcome composer");
        assert!(
            cx.debug_bounds("focused-agent-info").is_none(),
            "welcome screen hides project details"
        );
        assert!(artwork.size.height <= px(height + 4.0));
        assert!(artwork.size.width <= px(width));
        assert!(artwork.left() >= px(0.0));
        assert!(
            (artwork.right() - px(width)).abs() <= px(4.0),
            "artwork fills the workspace width: {artwork:?}, window width {width}"
        );
        assert!(composer.left() >= px(0.0));
        assert!(composer.right() <= px(width));
        assert!(composer.bottom() <= px(height));
        if let Some(dir) = std::env::var_os("SHOB_WELCOME_SCREENSHOT_DIR") {
            for _ in 0..4 {
                cx.run_until_parked();
                cx.draw_frame().unwrap();
            }
            let path =
                std::path::PathBuf::from(dir).join(format!("welcome-{width:.0}x{height:.0}.png"));
            cx.update(|window, _| window.render_to_image().unwrap().save(path).unwrap());
        }
    }
}

#[test]
fn gradient_ascii_colors_provider_and_model_dialog_inputs() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |s, window, cx| {
        s.palette_scheme = PaletteScheme::MidnightGarden;
        s.theme_preference = ThemePreference::Dark;
        s.settings.theme_colors =
            theme::ThemeColors::complete_defaults(PaletteScheme::MidnightGarden);
        s.settings
            .theme_colors
            .dark
            .style
            .insert("card.bg".into(), "#15385c".into());
        s.apply_theme_preference(Some(window), cx);
        s.open_agent_auth(1, AgentDialogPage::Auth, window, cx);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let filter = cx.debug_bounds("agent-dialog-filter").unwrap();
    let pixel = cx.update(|window, _| {
        let image = window.render_to_image().unwrap();
        let scale = window.scale_factor();
        let x = (f32::from(filter.left() + px(5.0)) * scale) as u32;
        let y = (f32::from(filter.center().y) * scale) as u32;
        *image.get_pixel(x, y)
    });
    assert!(
        pixel.0[..3]
            .iter()
            .zip([0x15, 0x38, 0x5c])
            .all(|(actual, expected)| actual.abs_diff(expected) <= 1),
        "the provider search should use the card background override: {pixel:?}"
    );
    cx.simulate_input("openai");
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, cx| {
        let auth = s.pane_ref(1).unwrap().chat.auth.as_ref().unwrap();
        assert_eq!(auth.filter.read(cx).value().as_str(), "openai");
    });
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_agent_dialog_page(1, AgentDialogPage::Models, window, cx);
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-model-filter").is_some());
}

#[test]
fn primary_theme_reload_repaints_each_settings_section_and_existing_panes() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let magenta = Hsla::from(rgba(0xff00ffff));
    let screenshots = std::env::var_os("SHOB_SETTINGS_SCREENSHOT_DIR").map(PathBuf::from);
    for preference in [ThemePreference::Dark, ThemePreference::Light] {
        let dark = preference == ThemePreference::Dark;
        let reload = |s: &mut AppState, window: &mut Window, cx: &mut Context<AppState>, custom: bool| {
            s.theme_preference = preference;
            let mut colors = theme::ThemeColors::complete_defaults(s.palette_scheme);
            if custom {
                let appearance = if dark { &mut colors.dark } else { &mut colors.light };
                appearance.style.insert("primary.btn.bg".into(), "#ff00ff".into());
                appearance.style.insert("muted".into(), "#808182".into());
            }
            s.settings.theme_colors = colors;
            s.apply_theme_preference(Some(window), cx);
            let config = s.pane_ref(1).unwrap().terminal.read(cx).config();
            assert_eq!(config.selection_color, s.tokens(cx).ring.opacity(0.35));
            assert_eq!(cx.theme().primary == magenta, custom);
            assert_eq!(cx.theme().link == magenta, custom);
            assert_eq!(gpui_kit::component::Theme::global(cx).tokens.button_primary.color == magenta, custom);
            if custom {
                assert_eq!(cx.theme().muted_foreground, rgba(0x808182ff).into());
                assert_eq!(config.active_search_match_color, magenta.opacity(0.55));
            }
        };
        let check_selection = |cx: &mut VisualTestContext, id: &'static str, name: &str| {
            cx.draw_commands();
            let row = cx.debug_bounds(id).unwrap();
            let pixel = cx.update(|window, _| {
                let image = window.render_to_image().unwrap();
                if let Some(dir) = &screenshots {
                    image.save(dir.join(format!("magenta-{preference:?}-{name}.png"))).unwrap();
                }
                let scale = window.scale_factor();
                let x = (f32::from(row.left() + px(5.)) * scale) as u32;
                let y = (f32::from(row.center().y) * scale) as u32;
                *image.get_pixel(x, y)
            });
            assert!(pixel[0].min(pixel[2]) > pixel[1].saturating_add(12), "{name} {preference:?}: {pixel:?}");
        };
        cx.update_window_entity(&state, |s, window, cx| reload(s, window, cx, true));
        for (agent, name) in [(false, "terminal"), (true, "agent")] {
            cx.update_window_entity(&state, |s, _, cx| {
                s.pane_mut(1).unwrap().chat.active = agent;
                cx.notify();
            });
            check_selection(&mut cx, "session-row-1", name);
        }
        cx.update_window_entity(&state, |s, window, cx| {
            s.settings_section = SettingsSection::Appearance;
            s.open_settings(window, cx);
        });
        for (_, sections) in SettingsSection::GROUPS {
            for &section in sections {
                cx.update_window_entity(&state, |s, _, cx| {
                    s.settings_section = section;
                    cx.notify();
                });
                let id = section.page().id;
                check_selection(&mut cx, id, id);
            }
        }
        cx.update_window_entity(&state, |s, window, cx| {
            s.close_settings(window, cx);
            reload(s, window, cx, false);
        });
    }
}

#[test]
fn every_scheme_switches_in_place_and_projects_one_theme() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let magenta: Hsla = rgba(0xff00ffff).into();
    for preference in [ThemePreference::Dark, ThemePreference::Light] {
        for scheme in PaletteScheme::ALL {
            cx.update_window_entity(&state, |s, window, cx| {
                let terminal = s.pane_ref(1).unwrap().terminal.clone();
                let mut colors = theme::ThemeColors::default();
                for appearance in [&mut colors.light, &mut colors.dark] {
                    appearance.style.insert("primary".into(), "#ff00ff".into());
                }
                s.settings.theme_colors = colors;
                s.set_theme_preference(preference, Some(window), cx);
                s.set_palette_scheme(scheme, Some(window), cx);
                s.apply_theme_preference(Some(window), cx);
                let tokens = s.tokens(cx);
                let kit = gpui_kit::component::Theme::global(cx);
                assert_eq!(s.palette_scheme, scheme);
                assert_eq!(cx.theme().is_dark(), preference == ThemePreference::Dark);
                assert_eq!(kit.is_dark(), cx.theme().is_dark());
                assert_eq!(tokens.primary_btn_bg, magenta);
                assert_eq!(cx.theme().link, magenta);
                assert_eq!(kit.tokens.button_primary.color, magenta);
                assert_eq!(terminal.read(cx).config().colors.cursor(), magenta);
                assert_eq!(terminal, s.pane_ref(1).unwrap().terminal);
            });
        }
    }
    cx.update_window_entity(&state, |s, window, cx| {
        s.settings.theme_colors = theme::ThemeColors::default();
        s.apply_theme_preference(Some(window), cx);
        assert_ne!(cx.theme().primary, magenta);
    });
}

#[test]
fn theme_colors_reach_terminal_and_agent_input() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    for (scheme, preference, expected) in [
        (PaletteScheme::MidnightGarden, ThemePreference::Dark, [0x06, 0x1b, 0x3c]),
        (PaletteScheme::Shob, ThemePreference::Light, [0xef, 0xe5, 0xd8]),
        (PaletteScheme::MidnightGarden, ThemePreference::Light, [0xef, 0xe5, 0xd8]),
    ] {
        cx.update_window_entity(&state, |s, window, cx| {
            s.theme_preference = preference;
            s.settings.theme_colors.light.style.extend([
                ("editor.bar.bg".into(), "#efe5d8".into()),
                ("pane.bg".into(), "#f6f0e8".into()),
                ("text.primary".into(), "#3f352c".into()),
            ]);
            let appearance = if preference == ThemePreference::Dark {
                &mut s.settings.theme_colors.dark
            } else {
                &mut s.settings.theme_colors.light
            };
            appearance.style.extend([
                ("pill.inactive.bg".into(), "#26334c".into()),
                ("pill.inactive.fg".into(), "#f2cb7e".into()),
            ]);
            // Selecting a palette must not replace the appearance preference.
            s.set_palette_scheme(scheme, Some(window), cx);
            assert_eq!(s.theme_preference, preference);
            let tokens = s.tokens(cx);
            assert_eq!(cx.theme().editor_background(), tokens.pane_bg);
            assert_eq!(cx.theme().foreground, tokens.text_primary);
            let kit = gpui_kit::component::Theme::global(cx);
            assert_eq!(kit.colors.foreground, tokens.text_primary);
            assert_eq!(kit.colors.title_bar, tokens.titlebar_bg);
        });
        for (kind, agent, has_messages) in [
            (SessionKind::Terminal, false, false),
            (SessionKind::Terminal, true, false),
            (SessionKind::Agent, true, false),
            (SessionKind::Agent, true, true),
        ] {
            cx.update_window_entity(&state, |s, _, cx| {
                let project = &mut s.projects[0];
                project.name = NO_PROJECT_LABEL.into();
                project.projectless = true;
                let session = &mut project.sessions[0];
                session.kind = kind;
                let chat = &mut session.panes[0].chat;
                chat.active = agent;
                chat.selected_model = agent.then(|| agent_auth::AgentModel {
                    provider: "deepseek".into(),
                    id: "deepseek-v4.1-flash".into(),
                    backend: agent_auth::ModelBackend::Shob,
                });
                let messages = chat.visible_messages_mut();
                messages.clear();
                if has_messages {
                    messages.push(Arc::new(ChatMessage::new(ChatRole::User, "Hello".into())));
                }
                cx.notify();
            });
            cx.draw_frame().unwrap();
            let bar = cx.debug_bounds("shob-input-bar").expect("input bar");
            let pill = cx.debug_bounds("select-agent-model-pill");
            assert_eq!(pill.is_some(), agent);
            assert_eq!(
                cx.debug_bounds("composer-context-strip").is_some(),
                kind == SessionKind::Agent && !has_messages
            );
            cx.update(|window, _| {
                let image = window.render_to_image().unwrap();
                let scale = window.scale_factor();
                let device_px = |value| (f32::from(value) * scale) as u32;
                let matches = |pixel: &[u8], color: [u8; 3]| {
                    pixel[..3].iter().zip(color).all(|(actual, expected)| actual.abs_diff(expected) <= 1)
                };
                let pixel = image.get_pixel(
                    device_px(bar.left() + px(18.0)),
                    device_px(bar.bottom() - px(4.0)),
                );
                assert!(
                    matches(&pixel.0, expected),
                    "{scheme:?}, {preference:?}, {kind:?}, agent={agent}, messages={has_messages}: expected {expected:?}, got {pixel:?}"
                );
                if let Some(pill) = pill {
                    let x = device_px(pill.center().x);
                    let y = device_px(pill.top() + px(4.0));
                    let pixel = image.get_pixel(x, y);
                    assert!(matches(&pixel.0, [0x26, 0x33, 0x4c]), "model pill background: {pixel:?}");
                    let label_ink = (device_px(pill.top())..device_px(pill.bottom())).any(|y| {
                        (device_px(pill.left())..device_px(pill.right())).any(|x| {
                            matches(&image.get_pixel(x, y).0, [0xf2, 0xcb, 0x7e])
                        })
                    });
                    assert!(label_ink, "model label should use the pill foreground");
                }
            });
        }
    }
}

#[test]
fn workspace_update_status_sits_left_of_the_right_panel_and_offers_restart_when_ready() {
    use updater::{Ready, State, Transfer};

    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |s, _, cx| {
        s.projects[0].sessions[0].kind = SessionKind::Agent;
        s.projects[0].sessions[0].panes[0].chat.active = true;
        cx.notify();
    });
    let screenshots = std::env::var_os("SHOB_SETTINGS_SCREENSHOT_DIR").map(PathBuf::from);
    for (update, selector, screenshot) in [
        (State::Current, None, "update-before.png"),
        (
            State::Updating(Transfer::Downloading(Some(42))),
            Some("titlebar-update-progress"),
            "update-downloading.png",
        ),
        (
            State::Updating(Transfer::Preparing),
            Some("titlebar-update-progress"),
            "update-preparing.png",
        ),
        (
            State::Ready(Ready {
                version: "99.0.0".parse().unwrap(),
                path: PathBuf::new(),
                #[cfg(unix)]
                app_image: false,
                #[cfg(windows)]
                installer_files: None,
            }),
            Some("titlebar-update-restart"),
            "update-ready.png",
        ),
    ] {
        cx.update_window_entity(&state, |s, _, cx| {
            s.update_state = update;
            cx.notify();
        });
        for width in [1200.0, 400.0] {
            cx.simulate_resize(size(px(width), px(640.0)));
            cx.draw_frame().unwrap();
            let panel = cx.debug_bounds("open-tool-panel").unwrap();
            for name in ["titlebar-update-progress", "titlebar-update-restart"] {
                let bounds = cx.debug_bounds(name);
                assert_eq!(bounds.is_some(), selector == Some(name));
                if let Some(bounds) = bounds {
                    assert!(bounds.right() <= panel.left());
                    assert!(bounds.left() >= px(0.0));
                }
            }
            if width == 1200.0 && let Some(dir) = &screenshots {
                cx.update(|window, _| {
                    window.render_to_image().unwrap().save(dir.join(screenshot)).unwrap();
                });
            }
        }
    }

    cx.simulate_resize(size(px(1200.0), px(640.0)));
    cx.update_window_entity(&state, |s, window, cx| {
        s.projects[0].sessions[0].kind = SessionKind::Terminal;
        s.projects[0].sessions[0].panes[0].chat.active = false;
        s.update_state = State::Updating(Transfer::Downloading(Some(42)));
        s.set_theme_preference(ThemePreference::Dark, Some(window), cx);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("open-tool-panel").is_none());
    assert!(cx.debug_bounds("titlebar-update-progress").is_some());
    if let Some(dir) = &screenshots {
        cx.update(|window, _| {
            window.render_to_image().unwrap().save(dir.join("update-terminal-dark.png")).unwrap();
        });
    }
}

#[test]
fn appearance_edits_only_the_active_mode_and_resets_to_palette() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let click = |cx: &mut VisualTestContext, id: &'static str| {
        let bounds = cx.debug_bounds(id).unwrap_or_else(|| panic!("missing {id}"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.draw_frame().unwrap();
    };
    let capture = |cx: &mut VisualTestContext, name: &str| {
        if let Some(dir) = std::env::var_os("SHOB_SETTINGS_SCREENSHOT_DIR") {
            cx.update(|window, _| window.render_to_image().unwrap().save(PathBuf::from(dir).join(name)).unwrap());
        }
    };
    cx.draw_frame().unwrap();
    capture(&mut cx, "sidebar.png");
    click(&mut cx, "sidebar-settings-entry");
    click(&mut cx, "theme-option-dark");
    click(&mut cx, "style-theme");
    click(&mut cx, "Nord");
    let original = state.read_with(&cx, |s, cx| {
        assert_eq!(s.palette_scheme, PaletteScheme::Nord);
        assert_eq!(s.theme_preference, ThemePreference::Dark);
        s.tokens(cx).primary_btn_bg
    });
    click(&mut cx, "style-accent");
    click(&mut cx, "style-accent-Pink");
    assert_eq!(state.read_with(&cx, |s, cx| appearance_rgb(s.tokens(cx).primary_btn_bg)), 0xdf679c);
    click(&mut cx, "theme-option-light");
    assert_ne!(state.read_with(&cx, |s, cx| appearance_rgb(s.tokens(cx).primary_btn_bg)), 0xdf679c);
    click(&mut cx, "theme-option-dark");
    cx.simulate_resize(size(px(1200.0), px(1680.0)));
    cx.draw_frame().unwrap();
    click(&mut cx, "appearance-advanced");
    click(&mut cx, "custom-colors");
    assert_eq!(state.read_with(&cx, |s, cx| appearance_rgb(s.tokens(cx).primary_btn_bg)), 0xdf679c);
    capture(&mut cx, "custom-colors.png");
    click(&mut cx, "reset-primary.btn.bg");
    assert_eq!(state.read_with(&cx, |s, cx| s.tokens(cx).primary_btn_bg), original);
    for (tab, control) in [
        ("colors-Chat", "color-chat.user.bg"),
        ("colors-Terminal", "color-terminal.cursor"),
        ("colors-Status", "color-block.success"),
        ("colors-Sidebar", "color-sidebar.bg"),
    ] {
        click(&mut cx, tab);
        assert!(cx.debug_bounds(control).is_some());
    }
    cx.update_window_entity(&state, |s, window, cx| {
        s.settings.beautify = settings::Beautify::Animated;
        s.settings.match_wallpaper_colors = false;
        s.settings.theme_colors.light.style.insert("sidebar.bg".into(), "#abcdef".into());
        s.edit_color("terminal.cursor", Some(0x123456), window, cx);
        s.edit_color("chat.user.bg", Some(0x123456), window, cx);
        s.edit_color("block.success", Some(0x12ab56), window, cx);
        assert_eq!(appearance_rgb(s.palette.cursor()), 0x123456);
        assert_eq!(appearance_rgb(s.tokens(cx).chat_user_bg), 0x123456);
        assert_eq!(appearance_rgb(s.tokens(cx).block_success), 0x12ab56);
    });
    click(&mut cx, "reset-mode");
    click(&mut cx, "cancel-reset");
    assert_eq!(state.read_with(&cx, |s, _| appearance_rgb(s.palette.cursor())), 0x123456);
    click(&mut cx, "reset-mode");
    click(&mut cx, "confirm-reset");
    state.read_with(&cx, |s, _| {
        assert_eq!(s.settings.theme_colors.light.style["sidebar.bg"], "#abcdef");
        assert_eq!(s.settings.theme_colors.dark, Default::default());
        assert_eq!(s.palette_scheme, PaletteScheme::Nord);
        assert_eq!(s.settings.beautify, settings::Beautify::Animated);
        assert_eq!(s.palette.cursor(), theme::load_palette(PaletteScheme::Nord, true).cursor());
    });
    click(&mut cx, "reset-appearance");
    capture(&mut cx, "confirm-appearance.png");
    click(&mut cx, "confirm-reset");
    state.read_with(&cx, |s, _| {
        assert_eq!(s.theme_preference, ThemePreference::System);
        assert_eq!(s.palette_scheme, PaletteScheme::Shob);
        assert_eq!(s.settings.beautify, settings::Beautify::Off);
        assert!(s.settings.match_wallpaper_colors);
        assert_eq!(s.settings.theme_colors, theme::ThemeColors::default());
    });
    click(&mut cx, "color-sidebar.bg");
    capture(&mut cx, "color-picker.png");
}

#[test]
fn theme_switcher_toggles_and_applies_changes_immediately() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let switch = if cfg!(target_os = "macos") { "cmd-shift-x" } else { "ctrl-shift-x" };
    let selection = |cx: &VisualTestContext| {
        state.read_with(cx, |s, _| (s.palette_scheme, s.settings.welcome_wallpaper))
    };
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_theme_preference(ThemePreference::Dark, Some(window), cx);
        let pane = s.projects[0].sessions[0].panes[0].id;
        s.focus_workspace_pane(pane, window, cx);
    });
    cx.draw_frame().unwrap();
    let original = selection(&cx);
    let focus_before = cx.update(|window, cx| window.focused(cx));
    assert!(focus_before.is_some());
    cx.simulate_keystrokes(switch);
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("theme-switcher").is_some());
    assert_eq!(selection(&cx), original);
    cx.simulate_keystrokes("left");
    cx.draw_frame().unwrap();
    assert_eq!(selection(&cx).0, PaletteScheme::MidnightGarden);
    assert!(selection(&cx).1.is_some());
    cx.simulate_keystrokes("right right");
    cx.draw_frame().unwrap();
    let applied = selection(&cx);
    assert_eq!(applied.0, PaletteScheme::Github);
    assert!(applied.1.is_some());
    assert!(cx.debug_bounds("theme-switcher").is_some());
    cx.simulate_keystrokes(switch);
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("theme-switcher").is_none());
    assert_eq!(cx.update(|window, cx| window.focused(cx)), focus_before);
    assert_eq!(selection(&cx), applied);

    let pane = cx.update_window_entity(&state, |s, window, cx| {
        let session = &mut s.projects[0].sessions[0];
        session.kind = SessionKind::Agent;
        let pane = session.panes[0].id;
        s.set_chat_mode(pane, true, window, cx);
        s.sidebar_visible = true;
        cx.notify();
        pane
    });
    cx.draw_frame().unwrap();
    let screenshot = |cx: &mut VisualTestContext, name: &str| {
        if let Some(dir) = std::env::var_os("SHOB_SETTINGS_SCREENSHOT_DIR") {
            cx.background_executor.advance_clock(std::time::Duration::from_millis(300));
            cx.run_until_parked();
            cx.draw_frame().unwrap();
            let path = PathBuf::from(dir).join(name);
            cx.update(|window, _| window.render_to_image().unwrap().save(path).unwrap());
        }
    };
    for split in [false, true] {
        if split {
            cx.update_window_entity(&state, |s, window, cx| s.show_tool_panel_chooser(pane, window, cx));
            cx.draw_frame().unwrap();
        }
        let header = cx.debug_bounds("agent-conversation-header").unwrap();
        let sidebar = cx.debug_bounds("sidebar").unwrap();
        assert!(header.left() >= sidebar.right());
        cx.simulate_keystrokes(switch);
        cx.draw_frame().unwrap();
        cx.simulate_keystrokes("right");
        cx.draw_frame().unwrap();
        let modal = cx.debug_bounds("theme-switcher").unwrap();
        assert!((modal.center().x - header.center().x).abs() <= px(4.0), "{modal:?} vs {header:?}");
        assert!(modal.top() >= header.top() && modal.top() <= header.bottom() + px(75.0));
        assert!(modal.left() >= header.left() && modal.right() <= header.right());
        screenshot(&mut cx, if split { "theme-switcher-split.png" } else { "theme-switcher-chat.png" });
        cx.simulate_keystrokes("escape");
        cx.draw_frame().unwrap();
    }

    cx.update_window_entity(&state, |s, window, cx| s.open_settings(window, cx));
    cx.draw_frame().unwrap();
    cx.simulate_keystrokes(switch);
    cx.draw_frame().unwrap();
    cx.simulate_keystrokes("right");
    cx.draw_frame().unwrap();
    let before = selection(&cx);
    cx.simulate_keystrokes("r");
    cx.draw_frame().unwrap();
    let after = selection(&cx);
    assert_eq!(after.0, before.0);
    assert!(after.1.is_some_and(|wallpaper| STOCK_WALLPAPERS.iter().any(|entry| entry.0 == wallpaper)));
    assert_ne!(before.1, after.1);

    cx.simulate_resize(size(px(400.0), px(680.0)));
    cx.draw_frame().unwrap();
    let modal = cx.debug_bounds("theme-switcher").unwrap();
    assert!(modal.left() >= px(0.0) && modal.right() <= px(400.0));
    screenshot(&mut cx, "theme-switcher-compact.png");
    cx.simulate_keystrokes("escape");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("theme-switcher").is_none());
    assert!(cx.debug_bounds("theme-option-system").is_some());
    assert_eq!(selection(&cx), after);
}

#[test]
fn settings_navigation_isolates_pages_and_returns_to_workspace() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let screenshot_dir = std::env::var_os("SHOB_SETTINGS_SCREENSHOT_DIR").map(PathBuf::from);
    let screenshot = |cx: &mut VisualTestContext, name: &str| {
        if let Some(dir) = &screenshot_dir {
            let path = dir.join(name);
            cx.update(|window, _| window.render_to_image().unwrap().save(path).unwrap());
        }
    };
    cx.draw_frame().unwrap();
    let settings = cx.debug_bounds("sidebar-settings-entry").unwrap();
    cx.simulate_click(settings.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar").is_none());
    assert!(cx.debug_bounds("theme-option-system").is_some());
    assert!(cx.debug_bounds("Shob").is_none());
    screenshot(&mut cx, "appearance.png");
    if screenshot_dir.is_some() {
        cx.simulate_resize(size(px(1920.0), px(780.0)));
        cx.update_window_entity(&state, |s, window, cx| {
            s.set_theme_preference(ThemePreference::Dark, Some(window), cx);
        });
        cx.draw_frame().unwrap();
        screenshot(&mut cx, "appearance-wide-dark.png");
        cx.simulate_resize(size(px(1200.0), px(780.0)));
        cx.update_window_entity(&state, |s, window, cx| {
            s.set_theme_preference(ThemePreference::System, Some(window), cx);
        });
        cx.draw_frame().unwrap();
    }
    assert!(cx.debug_bounds("settings-nav-themes").is_none());
    assert!(cx.debug_bounds("settings-nav-beautify").is_none());
    let click = |cx: &mut VisualTestContext, id: &'static str| {
        let bounds = cx.debug_bounds(id).unwrap_or_else(|| panic!("missing {id}"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.draw_frame().unwrap();
    };
    click(&mut cx, "appearance-wallpapers-tab");
    cx.simulate_resize(size(px(1200.0), px(920.0)));
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    screenshot(&mut cx, "wallpapers.png");
    assert!(cx.debug_bounds("style-shader").is_none());
    assert!(cx.debug_bounds("wallpaper-options").is_none());
    for id in ["glowing-blue-sakura-night.jpeg", "rainy-night-cat.jpeg", "white-and-black-cats.jpeg"] {
        assert!(cx.debug_bounds(id).is_some(), "{id} is missing from the gallery");
    }
    click(&mut cx, "appearance-wallpaper-options-tab");
    assert!(cx.debug_bounds("sunset-lake.webp").is_none());
    let options = cx.debug_bounds("wallpaper-options").unwrap();
    screenshot(&mut cx, "wallpaper-options.png");
    let actions = ["upload-wallpaper", "use-desktop-wallpaper", "set-desktop-wallpaper", "match-wallpaper-colors"];
    let rows = actions.map(|id| cx.debug_bounds(id).unwrap());
    assert!(options.top() >= cx.debug_bounds("appearance-wallpaper-options-tab").unwrap().bottom());
    assert!(rows.windows(2).all(|pair| pair[0].bottom() < pair[1].top()));
    assert!(rows.iter().all(|row| options.contains(&row.center())));
    click(&mut cx, "set-desktop-wallpaper");
    assert!(!state.read_with(&cx, |s, _| s.wallpaper_busy));
    click(&mut cx, "appearance-wallpapers-tab");
    click(&mut cx, "rainy-night-cat.jpeg");
    assert_eq!(state.read_with(&cx, |s, _| s.settings.welcome_wallpaper), Some(settings::WelcomeWallpaper::RainyNightCat));
    click(&mut cx, "appearance-wallpaper-options-tab");
    assert!(state.read_with(&cx, |s, _| s.settings.match_wallpaper_colors));
    for enabled in [false, true] {
        click(&mut cx, "match-wallpaper-colors");
        assert_eq!(state.read_with(&cx, |s, _| s.settings.match_wallpaper_colors), enabled);
    }
    click(&mut cx, "appearance-wallpapers-tab");
    click(&mut cx, "wallpaper-none");
    assert_eq!(state.read_with(&cx, |s, _| s.settings.welcome_wallpaper), None);

    cx.simulate_resize(size(px(400.0), px(760.0)));
    cx.draw_frame().unwrap();
    let tabs = cx.debug_bounds("appearance-wallpapers-tab").unwrap();
    let none = cx.debug_bounds("wallpaper-none").unwrap();
    let first = cx.debug_bounds("serene-summer.webp").unwrap();
    assert_eq!(none.top(), first.top());
    assert!(none.right() < first.left() && first.right() <= px(400.0));
    screenshot(&mut cx, "wallpapers-compact.png");
    cx.simulate_event(gpui::ScrollEvent {
        position: point(first.center().x, px(500.0)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-1500.0))),
        ..Default::default()
    });
    cx.draw_frame().unwrap();
    assert_eq!(cx.debug_bounds("appearance-wallpapers-tab"), Some(tabs));
    click(&mut cx, "appearance-wallpaper-options-tab");
    for action in actions {
        let bounds = cx.debug_bounds(action).unwrap();
        assert!(bounds.left() >= px(0.0) && bounds.right() <= px(400.0), "{action} overflows");
        assert!(bounds.top() >= tabs.bottom() && bounds.bottom() <= px(760.0), "{action} is not visible");
    }
    screenshot(&mut cx, "wallpaper-options-compact.png");
    click(&mut cx, "appearance-style-tab");
    cx.simulate_resize(size(px(1200.0), px(780.0)));
    cx.draw_frame().unwrap();
    for (id, mode) in [
        ("shader-Still", settings::Beautify::Still),
        ("shader-Animated", settings::Beautify::Animated),
        ("shader-Off", settings::Beautify::Off),
    ] {
        click(&mut cx, "style-shader");
        click(&mut cx, id);
        assert_eq!(state.read_with(&cx, |s, _| s.settings.beautify), mode);
    }
    click(&mut cx, "style-font");
    click(&mut cx, "style-font-Lilex");
    assert_eq!(cx.update(|_, cx| cx.theme().font_family.clone()), MONO_FONT);
    click(&mut cx, "theme-option-dark");
    click(&mut cx, "style-accent");
    click(&mut cx, "style-accent-Pink");
    assert_eq!(state.read_with(&cx, |s, cx| appearance_rgb(s.tokens(cx).primary_btn_bg)), 0xdf679c);
    click(&mut cx, "copy-theme");
    let json = cx.update(|_, cx| cx.read_from_clipboard().unwrap().text().unwrap());
    let exported: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(exported["interface_font"], "lilex");
    assert_eq!(exported["theme_colors"]["dark"]["style"]["primary.btn.bg"], "#df679c");
    assert!(exported.get("trusted_shob_workspaces").is_none());
    click(&mut cx, "style-accent");
    click(&mut cx, "style-accent-Default");
    click(&mut cx, "style-font");
    click(&mut cx, "style-font-System");
    click(&mut cx, "theme-option-system");
    cx.simulate_resize(size(px(1200.0), px(1680.0)));
    cx.draw_frame().unwrap();
    click(&mut cx, "appearance-advanced");
    screenshot(&mut cx, "advanced.png");
    click(&mut cx, "reduce-motion-On");
    assert!(cx.update(|_, cx| cx.reduce_motion()));
    click(&mut cx, "reduce-motion-Off");
    assert!(!cx.update(|_, cx| cx.reduce_motion()));
    click(&mut cx, "reduce-motion-System");
    let initial_border = state.read_with(&cx, |s, cx| s.tokens(cx).border);
    click(&mut cx, "style-contrast");
    assert_ne!(state.read_with(&cx, |s, cx| s.tokens(cx).border), initial_border);
    click(&mut cx, "full-width");
    click(&mut cx, "pointer-cursors");
    click(&mut cx, "diff-markers-+/−");
    click(&mut cx, "content-font");
    click(&mut cx, "content-font-IBM Plex Sans");
    click(&mut cx, "code-style");
    click(&mut cx, "code-style-Bold");
    click(&mut cx, "content-size");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("19");
    cx.simulate_keystrokes("enter");
    cx.draw_frame().unwrap();
    cx.update(|_, cx| {
        let prefs = crate::appearance::current(cx);
        assert!(prefs.full_width && !prefs.pointer_cursors && prefs.diff_markers);
        assert_eq!(prefs.content_size, 19);
        assert_eq!(prefs.code_style.weight(), gpui::FontWeight::BOLD);
        assert_eq!(prefs.content_family(cx), assets::SANS_FONT);
    });
    click(&mut cx, "theme-option-dark");
    click(&mut cx, "separate-modes");
    click(&mut cx, "style-font");
    click(&mut cx, "style-font-Lilex");
    click(&mut cx, "theme-option-light");
    assert_eq!(cx.update(|_, cx| cx.theme().font_family.clone()), settings::InterfaceFont::System.family());
    click(&mut cx, "theme-option-dark");
    assert_eq!(cx.update(|_, cx| cx.theme().font_family.clone()), MONO_FONT);
    screenshot(&mut cx, "advanced-dark.png");
    click(&mut cx, "custom-colors");
    click(&mut cx, "reset-appearance");
    click(&mut cx, "confirm-reset");
    assert_eq!(cx.update(|_, cx| crate::appearance::current(cx)), Default::default());
    assert!(state.read_with(&cx, |s, _| s.settings.other_mode.is_none()));
    click(&mut cx, "back-to-visual-style");
    for width in [1200.0, 400.0] {
        cx.simulate_resize(size(px(width), px(640.0)));
        cx.draw_frame().unwrap();
        let search = cx.debug_bounds("settings-nav-search").unwrap();
        cx.simulate_click(search.center(), Modifiers::none());
        cx.simulate_input("no such page");
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("settings-nav-no-results").is_some());
        assert!(cx.debug_bounds("settings-nav-appearance").is_none());
        cx.simulate_keystrokes("escape");
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("settings-nav-no-results").is_none());
        assert!(cx.debug_bounds("settings-nav-appearance").is_some());

        cx.simulate_input("appearance themes");
        cx.simulate_keystrokes("enter");
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("style-theme").unwrap().right() <= px(width));
        assert!(cx.debug_bounds("style-shader").unwrap().right() <= px(width));
        assert!(cx.debug_bounds("theme-option-system").is_some());
        cx.simulate_click(search.center(), Modifiers::none());
        cx.simulate_input("ARCHIVED thr");
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("settings-nav-archive").is_some());
        assert!(cx.debug_bounds("settings-nav-restore").is_none());
        cx.simulate_keystrokes("enter");
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("archived-threads").is_some());
        assert!(cx.debug_bounds("settings-nav-restore").is_some());
    }
    cx.simulate_resize(size(px(900.0), px(340.0)));
    cx.draw_frame().unwrap();
    let search = cx.debug_bounds("settings-nav-search").unwrap();
    let browser = cx.debug_bounds("settings-nav-browser").unwrap();
    let position = cx.debug_bounds("settings-nav-appearance").unwrap().center();
    cx.simulate_event(gpui::ScrollEvent {
        position,
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-400.0))),
        ..Default::default()
    });
    cx.draw_frame().unwrap();
    assert_eq!(cx.debug_bounds("settings-nav-search").unwrap(), search);
    let scrolled = cx.debug_bounds("settings-nav-browser").unwrap();
    assert!(scrolled.top() < browser.top() && scrolled.bottom() <= px(340.0));
    cx.simulate_resize(size(px(1200.0), px(780.0)));
    cx.draw_frame().unwrap();

    let updates = cx.debug_bounds("settings-nav-updates").unwrap();
    cx.simulate_click(updates.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("shob-update-action").is_some());
    screenshot(&mut cx, "updates.png");
    for (update, actionable) in [
        (updater::State::Updating(updater::Transfer::Preparing), false),
        (
            updater::State::Failed("Could not reach GitHub. Check your connection and retry.".into()),
            true,
        ),
    ] {
        cx.update_window_entity(&state, |s, _, cx| {
            s.update_state = update;
            cx.notify();
        });
        cx.draw_frame().unwrap();
        assert_eq!(cx.debug_bounds("shob-update-action").is_some(), actionable);
        assert!(cx.debug_bounds("shob-release-notes").is_some());
    }
    if screenshot_dir.is_some() {
        cx.simulate_resize(size(px(400.0), px(640.0)));
        cx.draw_frame().unwrap();
        screenshot(&mut cx, "updates-compact.png");
        cx.simulate_resize(size(px(1200.0), px(780.0)));
        cx.draw_frame().unwrap();
    }

    use settings::SidebarLayout;
    click(&mut cx, "settings-nav-sidebar");
    assert!(cx.debug_bounds("sidebar-multiline").is_none());
    for width in [1200., 720., 360., 400.] {
        cx.simulate_resize(size(px(width), px(640.)));
        cx.draw_frame().unwrap();
        let inbox = cx.debug_bounds("sidebar-layout-Inbox").unwrap();
        let folders = cx.debug_bounds("sidebar-layout-Project folders").unwrap();
        let rail = cx.debug_bounds("sidebar-layout-Project rail").unwrap();
        assert!(inbox.right() <= folders.left() && folders.right() <= rail.left());
        assert!(rail.right() <= px(width) && rail.bottom() <= px(640.));
    }
    screenshot(&mut cx, "sidebar-compact.png");
    click(&mut cx, "sidebar-layout-Project rail");
    assert_eq!(state.read_with(&cx, |s, _| s.settings.sidebar.layout), SidebarLayout::ProjectRail);
    assert!(cx.debug_bounds("sidebar-multiline").is_none());
    screenshot(&mut cx, "sidebar-rail-compact.png");
    cx.simulate_resize(size(px(1200.), px(780.)));
    cx.draw_frame().unwrap();
    screenshot(&mut cx, "sidebar-rail.png");
    click(&mut cx, "sidebar-layout-Project folders");
    click(&mut cx, "sidebar-multiline");
    screenshot(&mut cx, "sidebar.png");
    click(&mut cx, "sidebar-layout-Project rail");
    assert!(cx.debug_bounds("sidebar-multiline").is_none());
    click(&mut cx, "sidebar-layout-Inbox");
    assert!(cx.debug_bounds("sidebar-multiline").is_none());
    state.read_with(&cx, |s, _| {
        assert_eq!(s.settings.sidebar.layout, SidebarLayout::Inbox);
        assert!(s.settings.sidebar.multiline_folder_rows);
    });

    for (section, visible, hidden) in [
        ("settings-nav-restore", "restore-sessions", "archived-threads"),
        ("settings-nav-archive", "archived-threads", "restore-sessions"),
        ("settings-nav-storage", "local-storage-usage", "archived-threads"),
    ] {
        let link = cx.debug_bounds(section).unwrap();
        cx.simulate_click(link.center(), Modifiers::default());
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds(visible).is_some(), "missing {visible}");
        assert!(cx.debug_bounds(hidden).is_none(), "unexpected {hidden}");
        if section == "settings-nav-restore" {
            screenshot(&mut cx, "session-restore.png");
        }
    }
    cx.run_until_parked();
    cx.simulate_resize(size(px(1200.0), px(1000.0)));
    let storage = tempfile::tempdir().unwrap();
    let logs = storage.path().join("logs");
    let sessions = storage.path().join("sessions");
    let conversations = storage.path().join("conversations");
    for dir in [&logs, &sessions, &conversations] {
        std::fs::create_dir(dir).unwrap();
    }
    let selected_log = logs.join("previous-run.log");
    let kept_log = logs.join("current-run.log");
    std::fs::write(&selected_log, [0; 4096]).unwrap();
    std::fs::write(&kept_log, [0; 1024]).unwrap();
    std::fs::write(sessions.join("p-1.txt"), [0; 8192]).unwrap();
    std::fs::write(conversations.join("p-1.jsonl"), [0; 2048]).unwrap();
    use crate::local_storage::{Category, Report};
    let report = Report::scan_roots([storage.path(); 4], &[
        (logs, Category::Logs),
        (sessions, Category::Scrollback),
        (conversations, Category::AgentHistory),
    ]);
    cx.update_window_entity(&state, |s, _, cx| {
        s.local_storage.report = Some(report);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("storage-chart").is_some());
    screenshot(&mut cx, "storage-usage.png");
    let clear = cx.debug_bounds("clear-saved-data").unwrap();
    cx.simulate_click(clear.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("confirm-clear-saved-data").is_some());
    cx.simulate_keystrokes("escape");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("confirm-clear-saved-data").is_none());
    assert!(cx.debug_bounds("clear-saved-data").is_some());

    let log_files = cx.debug_bounds("storage-files-Logs").unwrap();
    cx.simulate_click(log_files.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    screenshot(&mut cx, "local-storage.png");
    let remove = cx.debug_bounds("storage-remove-0").unwrap();
    cx.simulate_click(remove.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("confirm-storage-remove").is_some());
    cx.simulate_keystrokes("escape");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("confirm-storage-remove").is_none());
    assert!(selected_log.exists());
    cx.simulate_click(remove.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    let confirm = cx.debug_bounds("confirm-storage-remove").unwrap();
    cx.simulate_click(confirm.center(), Modifiers::default());
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("confirm-storage-remove").is_none());
    assert!(!selected_log.exists());
    assert_eq!(std::fs::metadata(kept_log).unwrap().len(), 1024);

    if screenshot_dir.is_some() {
        cx.update_window_entity(&state, |s, window, cx| {
            use crate::acp_agents::{AGENTS, Discovery};
            use crate::acp_session::{AccountUsage, AccountUsageWindow};
            s.settings_section = SettingsSection::Acp;
            s.init_acp_search(window, cx);
            s.settings.acp_agents_enabled = true;
            let mut installed = std::array::from_fn(|_| None);
            for (id, path, count) in [
                ("acp-opencode", "/home/demo/.opencode/bin/opencode", 12),
                ("acp-antigravity", "/home/demo/.local/bin/agy", 8),
                ("acp-omp", "/usr/bin/omp", 8),
                ("acp-pi", "/usr/bin/pi", 41),
            ] {
                let index = AGENTS.iter().position(|agent| agent.id == id).unwrap();
                installed[index] = Some(PathBuf::from(path));
                let models = (0..count).map(|index| crate::acp_session::Model {
                    id: format!("model-{index}"),
                    name: format!("Model {index}"),
                }).collect();
                s.agent_catalog.apply_acp_probe(index, Some(Ok(crate::acp_session::Probe {
                    models,
                    current: None,
                    effort: Default::default(),
                })));
            }
            s.acp_agents = Discovery::Ready(Box::new(installed));
            let now = chrono::Utc::now().timestamp();
            for (id, installed, latest, usage) in [
                ("acp-opencode", "2.4.5", "2.5.1", AccountUsage { plan: None, windows: Vec::new() }),
                ("acp-antigravity", "1.5.26", "1.5.28", AccountUsage { plan: None, windows: vec![
                    AccountUsageWindow { label: "5h".into(), used_percent: 42.0,
                        resets_at: Some(now + 2 * 3600 + 24 * 60), duration_mins: Some(300) },
                ] }),
                ("acp-omp", "19.4.9", "19.4.11", AccountUsage { plan: None, windows: vec![
                    AccountUsageWindow { label: "anthropic · Weekly".into(), used_percent: 88.0,
                        resets_at: Some(now + 2 * 86400 + 3 * 3600), duration_mins: Some(10080) },
                ] }),
            ] {
                let index = AGENTS.iter().position(|agent| agent.id == id).unwrap();
                s.acp_account_usage[index] = crate::acp_usage::Usage::Ready(usage);
                s.acp_maintenance[index] = crate::acp_agents::Maintenance::Native {
                    installed: installed.into(),
                    latest: Some(latest.into()),
                };
            }
            let pi = AGENTS.iter().position(|agent| agent.id == "acp-pi").unwrap();
            s.acp_maintenance[pi] = crate::acp_agents::Maintenance::Native {
                installed: "1.8.0".into(),
                latest: Some("1.9.0".into()),
            };
            s.pane_mut(1).unwrap().chat.acp_usage = Some(("acp-pi", 12000, Some(200000)));
            s.set_theme_preference(ThemePreference::Dark, Some(window), cx);
            cx.notify();
        });
        for _ in 0..3 {
            cx.run_until_parked();
            cx.draw_frame().unwrap();
        }
        for (tab, file) in [
            ("acp-tab-usage", "acp-usage-dark.png"),
            ("acp-tab-updates", "acp-updates-dark.png"),
            ("acp-tab-agents", "acp-agents-dark.png"),
        ] {
            let bounds = cx.debug_bounds(tab).unwrap();
            cx.simulate_click(bounds.center(), Modifiers::default());
            cx.draw_frame().unwrap();
            screenshot(&mut cx, file);
        }
        cx.simulate_resize(size(px(420.0), px(1100.0)));
        cx.update_window_entity(&state, |s, window, cx| {
            s.set_theme_preference(ThemePreference::Light, Some(window), cx);
        });
        for _ in 0..3 {
            cx.run_until_parked();
            cx.draw_frame().unwrap();
        }
        screenshot(&mut cx, "acp-agents-compact-light.png");
        cx.simulate_resize(size(px(1200.0), px(780.0)));
        cx.draw_frame().unwrap();
    }

    let back = cx.debug_bounds("settings-close-btn").unwrap();
    cx.simulate_click(back.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("settings-navigation").is_none());
    assert!(cx.debug_bounds("sidebar").is_some());
    state.read_with(&cx, |s, _| {
        assert_eq!(s.active_view, ActiveView::Workspace);
        assert_eq!(s.focused_pane_id, Some(1));
    });
}

#[test]
fn acp_custom_instance_editor_preserves_literal_arguments_and_rejects_invalid_env() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |s, window, cx| {
        s.open_settings(window, cx);
        s.settings_section = SettingsSection::Acp;
        s.init_acp_search(window, cx);
        cx.notify();
    });
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        cx.draw_frame().unwrap();
        let center = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(center, Modifiers::default());
        cx.draw_frame().unwrap();
    };
    cx.simulate_resize(size(px(1200.0), px(960.0)));
    click(&mut cx, "acp-custom");
    if let Some(dir) = std::env::var_os("SHOB_SETTINGS_SCREENSHOT_DIR") {
        cx.update(|window, _| window.render_to_image().unwrap().save(PathBuf::from(dir).join("acp-instance.png")).unwrap());
    }
    cx.update_window_entity(&state, |s, window, cx| {
        let editor = s.acp_manager.editor.as_ref().unwrap();
        for (input, value) in [
            (&editor.name, "Work"),
            (&editor.command, "agent"),
            (&editor.args, r#"["--profile","team one","$HOME"]"#),
            (&editor.env, r#"{"KEY":42}"#),
        ] {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
    });
    click(&mut cx, "acp-save-instance");
    cx.update_window_entity(&state, |s, window, cx| {
        assert!(s.acp_manager.error.is_some());
        let editor = s.acp_manager.editor.as_ref().unwrap();
        editor.env.update(cx, |input, cx| input.set_value(r#"{"KEY":"value"}"#, window, cx));
        let instance = editor.instance(cx).unwrap();
        assert_eq!(instance.launch.args, ["--profile", "team one", "$HOME"]);
        assert_eq!(instance.launch.env["KEY"], "value");
    });
}

#[test]
fn acp_search_includes_unrevealed_agents_and_resets_pagination() {
    use crate::acp_agents::Discovery;
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.simulate_resize(size(px(1200.0), px(960.0)));
    cx.update_window_entity(&state, |s, window, cx| {
        s.open_settings(window, cx);
        s.settings_section = SettingsSection::Acp;
        s.init_acp_search(window, cx);
        let mut paths = std::array::from_fn(|_| None);
        paths[0] = Some("/usr/bin/opencode".into());
        s.acp_agents = Discovery::Ready(Box::new(paths));
        s.acp_manager.registry = [
            ("opencode", "OpenCode"), ("opencode-v2", "OpenCode (legacy)"),
            ("codex-acp", "Codex"), ("claude-acp", "Claude Code"),
            ("gemini", "Gemini CLI"), ("cline", "Cline"),
        ].into_iter().map(|(id, name)| {
            let mut entry: AcpEntry = serde_json::from_value(serde_json::json!({
                "id": id, "name": name, "version": "1.0.0", "distribution": {}
            })).unwrap();
            entry.compatible = true;
            AcpListing::from(entry)
        }).collect();
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let gemini = "acp-install-gemini";
    assert!(cx.debug_bounds("acp-install-codex-acp").is_some());
    assert!(cx.debug_bounds("acp-install-opencode").is_none());
    assert!(cx.debug_bounds("acp-install-opencode-v2").is_none());
    assert!(cx.debug_bounds(gemini).is_none());
    if let Some(dir) = std::env::var_os("SHOB_SETTINGS_SCREENSHOT_DIR") {
        cx.update(|window, _| window.render_to_image().unwrap().save(PathBuf::from(dir).join("acp-first-page.png")).unwrap());
    }
    let more = cx.debug_bounds("acp-more").unwrap();
    cx.simulate_click(more.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds(gemini).is_some());
    assert!(cx.debug_bounds("acp-more").is_none());
    assert!(cx.debug_bounds("acp-install-fx").is_some());
    if let Some(dir) = std::env::var_os("SHOB_SETTINGS_SCREENSHOT_DIR") {
        cx.update(|window, _| window.render_to_image().unwrap().save(PathBuf::from(dir).join("acp-catalog.png")).unwrap());
    }
    let filter = |cx: &mut VisualTestContext, query: &'static str| {
        cx.update_window_entity(&state, |s, window, cx| {
            let input = &s.acp_manager.search.as_ref().unwrap().0;
            input.update(cx, |input, cx| input.set_value(query, window, cx));
        });
        cx.draw_frame().unwrap();
    };
    let install = cx.debug_bounds("acp-install-cline").unwrap();
    cx.update_window_entity(&state, |s, _, cx| {
        s.acp_manager.busy = Some(AcpActivity::Install {
            key: "cline".into(),
            status: "Installing 33%".into(),
        });
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let progress = cx.debug_bounds("acp-install-progress").unwrap();
    assert!((progress.center().y - install.center().y).abs() < px(2.0));
    assert!(cx.debug_bounds("acp-install-cline").is_none());
    assert!(cx.debug_bounds(gemini).is_some());
    if let Some(dir) = std::env::var_os("SHOB_SETTINGS_SCREENSHOT_DIR") {
        cx.update(|window, _| window.render_to_image().unwrap().save(PathBuf::from(dir).join("acp-progress.png")).unwrap());
    }
    filter(&mut cx, "gemini");
    assert!(cx.debug_bounds("acp-install-progress").is_none());
    cx.update_window_entity(&state, |s, _, cx| {
        s.acp_manager.busy = None;
        cx.notify();
    });
    filter(&mut cx, "fx");
    assert!(cx.debug_bounds("acp-install-fx").is_some());
    assert!(cx.debug_bounds(gemini).is_none());
    filter(&mut cx, "GeMiNi");
    assert!(cx.debug_bounds(gemini).is_some());
    assert!(cx.debug_bounds("acp-agent-2").is_none());
    assert!(cx.debug_bounds("acp-agent-0").is_some());
    filter(&mut cx, "");
    assert!(cx.debug_bounds(gemini).is_none());
    assert!(cx.debug_bounds("acp-more").is_some());
    filter(&mut cx, "gemini");
    assert!(cx.debug_bounds(gemini).is_some());
}

#[test]
fn acp_settings_grid_collapses_groups_and_routes_row_actions() {
    use crate::acp_agents::{AGENTS, Discovery};
    use crate::acp_session::{AccountUsage, AccountUsageWindow};
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let index = |id: &str| AGENTS.iter().position(|agent| agent.id == id).unwrap();
    let (opencode, antigravity, codex, claude, pi) = (index("acp-opencode"), index("acp-antigravity"), index("acp-codex"), index("acp-claude"), index("acp-pi"));
    cx.update_window_entity(&state, |s, window, cx| {
        s.open_settings(window, cx);
        s.settings_section = SettingsSection::Acp;
        s.init_acp_search(window, cx);
        s.settings.acp_agents_enabled = true;
        let mut installed = std::array::from_fn(|_| None);
        installed[opencode] = Some(PathBuf::from("/home/demo/.opencode/bin/opencode"));
        installed[antigravity] = Some(PathBuf::from("/home/demo/.local/bin/agy"));
        installed[pi] = Some(PathBuf::from("/usr/bin/pi"));
        s.agent_catalog.apply_acp_probe(opencode, Some(Ok(crate::acp_session::Probe {
            models: vec![crate::acp_session::Model { id: "model-0".into(), name: "Model 0".into() }],
            current: None,
            effort: Default::default(),
        })));
        s.agent_catalog.apply_acp_probe(antigravity, Some(Err("Sign-in required. Open Settings → ACP Agents to sign in.".into())));
        s.acp_agents = Discovery::Ready(Box::new(installed));
        s.acp_account_usage[opencode] = crate::acp_usage::Usage::Ready(AccountUsage {
            plan: None,
            windows: vec![AccountUsageWindow {
                label: "5h".into(),
                used_percent: 42.0,
                resets_at: None,
                duration_mins: None,
            }],
        });
        s.acp_account_usage[antigravity] = crate::acp_usage::Usage::Unavailable("No report".into());
        let chat = &mut s.pane_mut(1).unwrap().chat;
        chat.bridge_model = Some(agent_auth::AgentModel {
            provider: "acp-pi".into(),
            id: "model-0".into(),
            backend: agent_auth::ModelBackend::Shob,
        });
        chat.observe_status(&agent_bridge::AgentEvent::ContextUpdate(
            agent_bridge::ContextUpdate { used: 120, size: 1000, cost: None },
        ));
        chat.bridge_model = None;
        cx.notify();
    });
    let name = |prefix: &str, index: usize| -> &'static str { Box::leak(format!("{prefix}-{index}").into_boxed_str()) };
    let agent = |cx: &mut VisualTestContext, index: usize| cx.debug_bounds(name("acp-agent", index));
    let select_tab = |cx: &mut VisualTestContext, tab: &'static str| {
        let bounds = cx.debug_bounds(tab).unwrap();
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.draw_frame().unwrap();
    };
    cx.draw_frame().unwrap();
    let (first, second, third, fourth) = (
        agent(&mut cx, opencode).unwrap(),
        agent(&mut cx, antigravity).unwrap(),
        agent(&mut cx, codex).unwrap(),
        agent(&mut cx, claude).unwrap(),
    );
    assert!(first.right() < second.left() && first.top() == second.top(), "installed agents fill a row left to right");
    assert!(third.top() > second.bottom(), "available agents start below the installed group");
    assert!(third.right() < fourth.left() && third.top() == fourth.top(), "available agents fill a row left to right");
    assert!(cx.debug_bounds(name("acp-manage", opencode)).is_some());
    assert!(cx.debug_bounds(name("acp-connect", antigravity)).is_some(), "sign-in is the primary action");
    assert!(cx.debug_bounds(name("acp-manage", antigravity)).is_none());
    assert!(cx.debug_bounds(name("acp-connect", claude)).is_some());
    assert!(cx.debug_bounds("acp-refresh-usage").is_none());
    assert!(cx.debug_bounds("acp-check-updates").is_none());

    select_tab(&mut cx, "acp-tab-usage");
    assert!(agent(&mut cx, opencode).is_none());
    assert!(cx.debug_bounds("acp-check-updates").is_none());
    assert!(cx.debug_bounds("acp-refresh-usage").is_some());
    let card = cx.debug_bounds(name("acp-usage-card", opencode)).unwrap();
    let meter = cx.debug_bounds(name(&format!("acp-usage-meter-{opencode}"), 0)).unwrap();
    if let Some(dir) = std::env::var_os("SHOB_SETTINGS_SCREENSHOT_DIR") {
        cx.update(|window, _| window.render_to_image().unwrap().save(PathBuf::from(dir).join("acp-usage.png")).unwrap());
    }
    assert!(meter.left() > card.left() && meter.right() < card.right());
    for index in [opencode, antigravity, pi] {
        assert!(cx.debug_bounds(name("acp-usage-card", index)).is_some());
    }
    for index in [codex, claude] {
        assert!(cx.debug_bounds(name("acp-usage-card", index)).is_none());
    }
    assert!(cx.debug_bounds(name("acp-session-usage", pi)).is_some());

    cx.simulate_resize(size(px(420.0), px(720.0)));
    cx.draw_frame().unwrap();
    let card = cx.debug_bounds(name("acp-usage-card", opencode)).unwrap();
    assert!(card.left() >= px(0.0) && card.right() <= px(420.0));
    select_tab(&mut cx, "acp-tab-updates");
    assert!(agent(&mut cx, opencode).is_none());
    assert!(cx.debug_bounds("acp-refresh-usage").is_none());
    assert!(cx.debug_bounds("acp-check-updates").is_some());
    for index in [opencode, antigravity, pi] {
        assert!(cx.debug_bounds(name("acp-update-status", index)).is_some());
    }
    for index in [codex, claude] {
        assert!(cx.debug_bounds(name("acp-update-status", index)).is_none());
    }

    select_tab(&mut cx, "acp-tab-agents");
    let installed = agent(&mut cx, opencode).unwrap();
    let uninstalled = agent(&mut cx, claude).unwrap();
    assert!(uninstalled.top() > installed.bottom(), "narrow windows stack every agent");
    let tabs = cx.debug_bounds("acp-tab-usage").unwrap();
    let scroll = |cx: &mut VisualTestContext, delta| {
        cx.simulate_event(gpui::ScrollEvent {
            position: installed.center(),
            delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(delta))),
            ..Default::default()
        });
        cx.draw_frame().unwrap();
    };
    scroll(&mut cx, -240.0);
    assert!(agent(&mut cx, claude).unwrap().top() < uninstalled.top(), "only the ACP list scrolls");
    assert_eq!(cx.debug_bounds("acp-tab-usage").unwrap(), tabs);
    select_tab(&mut cx, "acp-tab-usage");
    assert_eq!(cx.debug_bounds(name("acp-usage-card", opencode)).unwrap().top(), card.top());
    select_tab(&mut cx, "acp-tab-agents");
    scroll(&mut cx, 240.0);
    cx.simulate_resize(size(px(1200.0), px(780.0)));
    cx.draw_frame().unwrap();

    for (group, hidden) in [(0, opencode), (1, claude)] {
        let header = cx.debug_bounds(name("acp-group", group)).unwrap();
        cx.simulate_click(header.center(), Modifiers::default());
        cx.draw_frame().unwrap();
        assert!(agent(&mut cx, hidden).is_none(), "group {group} should collapse");
        cx.simulate_click(header.center(), Modifiers::default());
        cx.draw_frame().unwrap();
        assert!(agent(&mut cx, hidden).is_some(), "group {group} should expand again");
    }

    let toggle = cx.debug_bounds("toggle-acp-agents").unwrap();
    cx.simulate_click(toggle.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, _| assert!(!s.settings.acp_agents_enabled));

    let manage = cx.debug_bounds(name("acp-manage", opencode)).unwrap();
    cx.simulate_click(manage.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    cx.simulate_keystrokes("escape");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("settings-navigation").is_some(), "escape dismisses the row menu, not Settings");
    cx.simulate_keystrokes("escape");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("settings-navigation").is_none(), "escape still closes Settings once the menu is gone");
    assert!(cx.debug_bounds(name("acp-usage-card", opencode)).is_none());
}

#[test]
fn voice_settings_pairs_models_searches_and_routes_tabs() {
    use crate::speech_models::CATALOG;
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |s, window, cx| {
        s.open_settings(window, cx);
        s.settings_section = SettingsSection::Voice;
        s.enter_voice_settings(window, cx);
    });
    cx.run_until_parked();
    cx.update_window_entity(&state, |s, _, cx| {
        s.voice_models.installed = Some(vec![false; CATALOG.len()]);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let (first, second, third) = (
        cx.debug_bounds("voice-model-0").unwrap(),
        cx.debug_bounds("voice-model-1").unwrap(),
        cx.debug_bounds("voice-model-2").unwrap(),
    );
    assert!(first.right() < second.left() && first.top() == second.top(), "models fill a row two at a time");
    assert!(third.top() > second.bottom(), "the third model starts the next row");

    let whisper = CATALOG.iter().position(|model| model.name == "Whisper Medium").unwrap();
    let card = |index: usize| -> &'static str { Box::leak(format!("voice-model-{index}").into_boxed_str()) };
    let search = |cx: &mut VisualTestContext, value: &str| {
        cx.update_window_entity(&state, |s, window, cx| {
            let (input, _) = s.voice_models.search.as_ref().expect("search input");
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        });
        cx.draw_frame().unwrap();
    };
    search(&mut cx, "WHISPER");
    assert!(cx.debug_bounds(card(0)).is_none(), "search hides non-matching models");
    assert!(cx.debug_bounds(card(whisper)).is_some(), "search ignores case");
    let tinyasr = CATALOG
        .iter()
        .position(|model| model.id == "TelegramMessenger/TinyASR")
        .unwrap();
    search(&mut cx, "tinyasr");
    assert!(cx.debug_bounds(card(tinyasr)).is_some());
    assert!(cx.debug_bounds(card(whisper)).is_none());
    let bangla = CATALOG
        .iter()
        .position(|model| model.id == "TelegramMessenger/TinyASR/bn")
        .unwrap();
    for query in ["Bangla", "Bengali", "বাংলা", "BN"] {
        search(&mut cx, query);
        assert!(cx.debug_bounds(card(bangla)).is_some(), "Bangla matches {query}");
        assert!(cx.debug_bounds(card(tinyasr)).is_none());
    }
    search(&mut cx, "VoxNexus");
    assert!(cx.debug_bounds("voice-models-empty").is_some());
    assert!(cx.debug_bounds(card(whisper)).is_none());
    search(&mut cx, "");
    assert!(cx.debug_bounds(card(0)).is_some());
    assert!(cx.debug_bounds("voice-models-empty").is_none());

    cx.simulate_resize(size(px(420.0), px(780.0)));
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds(card(1)).unwrap().top() > cx.debug_bounds(card(0)).unwrap().bottom(), "narrow windows stack every model");
    cx.simulate_resize(size(px(1200.0), px(780.0)));
    cx.draw_frame().unwrap();

    if crate::voice_dictation::supported_platform() {
        let cleanup = cx.debug_bounds("voice-tab-Cleanup").unwrap();
        cx.simulate_click(cleanup.center(), Modifiers::default());
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("voice-cleanup").is_some());
        assert!(cx.debug_bounds(card(0)).is_none(), "cleanup hides the model grid");
        assert!(cx.debug_bounds("manage-local-cleanup").is_some());
        let mode = cx.debug_bounds("dictation-cleanup-model").unwrap();
        cx.simulate_click(mode.center(), Modifiers::default());
        cx.draw_frame().unwrap();
        cx.simulate_keystrokes("down down enter");
        cx.draw_frame().unwrap();
        state.read_with(&cx, |s, _| assert!(!s.saved_settings().dictation_clean));
        let mode = cx.debug_bounds("dictation-cleanup-model").unwrap();
        cx.simulate_click(mode.center(), Modifiers::default());
        cx.draw_frame().unwrap();
        cx.simulate_keystrokes("down enter");
        cx.draw_frame().unwrap();
        state.read_with(&cx, |s, _| assert!(s.saved_settings().dictation_clean));

        cx.update_window_entity(&state, |s, _, cx| {
            s.voice_models.input_scan = Some(cx.spawn(async |_, _| std::future::pending().await));
        });
        let devices = cx.debug_bounds("voice-tab-Input Device").unwrap();
        cx.simulate_click(devices.center(), Modifiers::default());
        cx.update_window_entity(&state, |s, _, cx| {
            s.voice_models.inputs = Some(Ok(vec![crate::voice_input::InputDevice {
                id: "test-usb".into(),
                name: "USB Microphone".into(),
            }]));
            cx.notify();
        });
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("voice-input-devices").is_some());
        assert!(cx.debug_bounds("voice-cleanup").is_none());
        let device = cx.debug_bounds("voice-input-device-test-usb").unwrap();
        cx.simulate_click(device.center(), Modifiers::default());
        state.read_with(&cx, |s, _| {
            assert_eq!(s.saved_settings().voice_input_device.as_deref(), Some("test-usb"));
        });
        cx.update_window_entity(&state, |s, _, cx| {
            s.voice_models.inputs = Some(Ok(Vec::new()));
            cx.notify();
        });
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("voice-input-device-test-usb").is_none());
        assert!(cx.debug_bounds("voice-input-status").is_some());
        state.read_with(&cx, |s, _| {
            assert_eq!(s.settings.voice_input_device.as_deref(), Some("test-usb"));
        });
        let system = cx.debug_bounds("voice-input-default").unwrap();
        cx.simulate_click(system.center(), Modifiers::default());
        state.read_with(&cx, |s, _| assert!(s.saved_settings().voice_input_device.is_none()));

        let desktop = cx.debug_bounds("voice-tab-Desktop").unwrap();
        cx.simulate_click(desktop.center(), Modifiers::default());
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("desktop-dictation-settings").is_some());
        assert!(cx.debug_bounds("voice-input-devices").is_none());
        if !cfg!(target_os = "macos") {
            for (selector, terminal) in [("desktop-paste-terminal", true), ("desktop-paste-standard", false)] {
                let control = cx.debug_bounds(selector).unwrap();
                cx.simulate_click(control.center(), Modifiers::default());
                state.read_with(&cx, |s, _| assert_eq!(s.saved_settings().desktop_dictation_terminal_paste, terminal));
                cx.draw_frame().unwrap();
            }
        }
        let record = cx.debug_bounds("record-desktop-dictation-shortcut").unwrap();
        cx.simulate_click(record.center(), Modifiers::default());
        cx.simulate_keystrokes("d");
        state.read_with(&cx, |s, _| {
            assert!(matches!(s.voice_dictation.desktop.shortcut_capture,
                Some(DesktopShortcutCapture::Waiting(Some(_)))));
            assert!(s.settings.desktop_dictation_shortcut.is_none());
        });
        cx.simulate_keystrokes("ctrl-alt-d");
        state.read_with(&cx, |s, _| {
            assert!(matches!(&s.voice_dictation.desktop.shortcut_capture,
                Some(DesktopShortcutCapture::Ready(key)) if key == "Ctrl+Alt+D"));
            assert!(s.settings.desktop_dictation_shortcut.is_none(), "capture does not save before confirmation");
        });
        let screenshots = std::env::var_os("SHOB_DICTATION_SCREENSHOT_DIR").map(PathBuf::from);
        if let Some(dir) = &screenshots {
            cx.draw_frame().unwrap();
            cx.update(|window, _| window.render_to_image().unwrap().save(dir.join("voice-desktop.png")).unwrap());
        }
        cx.simulate_keystrokes("escape");
        state.read_with(&cx, |s, _| assert!(s.voice_dictation.desktop.shortcut_capture.is_none()));
        cx.simulate_click(record.center(), Modifiers::default());

        let hud = cx.update_window_entity(&state, |_, _, cx| {
            let options = desktop_dictation_window_options(cx, false);
            assert!(options.show);
            assert!(!options.focus, "the pill must leave the target field focused");
            assert!(!options.is_resizable);
            cx.open_window(options, |_, cx| {
                let waveform = cx.new(|_| DesktopDotScope::default());
                cx.new(|_| DesktopDictationPill {
                    waveform: Some(waveform),
                    notice: None,
                    copy: None,
                    abort: None,
                })
            })
        });
        let hud = cx.foreground_executor().block_test(hud).unwrap();
        let waveform = hud.update(&mut cx, |pill, window, _| {
            assert_eq!(window.viewport_size(), size(px(132.0), px(46.0)));
            assert!(pill.notice.is_none());
            pill.waveform.clone().unwrap()
        }).unwrap();
        let mut hud_cx = VisualTestContext::from_window(*hud, &app);
        let mut quiet_frame = None;
        for (stage, speaking, file) in [
            (desktop_scope::Stage::Recording, false, "dictation-quiet.png"),
            (desktop_scope::Stage::Recording, true, "dictation-recording.png"),
            (desktop_scope::Stage::Processing, false, "dictation-processing.png"),
        ] {
            hud_cx.update_window_entity(&waveform, |hud, _, cx| {
                hud.meter([1500; crate::voice_dictation::METER_BINS], speaking, cx);
                if stage == desktop_scope::Stage::Processing {
                    hud.begin_processing(cx);
                }
                assert_eq!(hud.stage, stage);
                let now = DotInstant::now();
                let (loudness, _) = hud.speech.advance(now, 0.042, false);
                for _ in 0..40 {
                    hud.scope.advance(1.0 / 60.0, desktop_scope::Frame {
                        stage,
                        loudness,
                        visible: true,
                        reduce_motion: false,
                    });
                }
                cx.notify();
            });
            hud_cx.draw_frame().unwrap();
            let frame = hud_cx.update(|window, _| window.render_to_image().unwrap());
            if let Some(dir) = &screenshots {
                frame.save(dir.join(file)).unwrap();
            }
            if speaking {
                assert!(quiet_frame.as_ref().is_some_and(|quiet| quiet != &frame));
            } else if stage == desktop_scope::Stage::Recording {
                quiet_frame = Some(frame);
            }
        }
        hud_cx.update(|window, _| window.remove_window());

        cx.update_window_entity(&state, |s, _, cx| {
            s.desktop_dictation_notice(DesktopNotice::NoSpeech, None, cx);
        });
        cx.run_until_parked();
        let notice = state.read_with(&cx, |s, _| s.voice_dictation.desktop.notice.unwrap());
        let mut notice_cx = VisualTestContext::from_window(*notice, &app);
        notice_cx.draw_frame().unwrap();
        notice_cx.update(|window, _| {
            assert_eq!(window.viewport_size(), size(px(132.0), px(46.0)));
            if let Some(dir) = &screenshots {
                window.render_to_image().unwrap().save(dir.join("dictation-no-speech.png")).unwrap();
            }
        });

        let models = cx.debug_bounds("voice-tab-Models").unwrap();
        cx.simulate_click(models.center(), Modifiers::default());
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds(card(0)).is_some());
        assert!(cx.debug_bounds("voice-input-devices").is_none());
        assert!(cx.debug_bounds("voice-cleanup").is_none());
        state.read_with(&cx, |s, _| assert!(s.voice_dictation.desktop.shortcut_capture.is_none()));
    } else {
        assert!(cx.debug_bounds("voice-tabs").is_none(), "platforms without dictation hide the cleanup tab");
    }
}

#[test]
fn theme_picker_keeps_all_palettes_reachable_at_narrow_width() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |s, window, cx| {
        s.open_settings(window, cx);
    });
    for (width, columns) in [(1200.0, 3), (500.0, 2)] {
        cx.simulate_resize(size(px(width), px(1000.0)));
        cx.draw_frame().unwrap();
        let themes = cx.debug_bounds("style-theme").unwrap();
        cx.simulate_click(themes.center(), Modifiers::none());
        cx.draw_frame().unwrap();
        let bounds: Vec<_> = PaletteScheme::ALL
            .iter()
            .map(|scheme| cx.debug_bounds(scheme.label()).unwrap())
            .collect();
        for row in bounds.chunks(columns) {
            assert!(row.windows(2).all(|pair| pair[0].right() < pair[1].left()));
        }
        assert!(bounds[0].bottom() < bounds[columns].top());
        assert!(bounds.iter().all(|card| card.right() <= px(width)));
        if let Some(path) = std::env::var_os("SHOB_THEMES_SCREENSHOT") {
            let path = PathBuf::from(path);
            let path = if columns == 3 { path } else { path.with_file_name("settings-compact.png") };
            cx.update(|window, _| window.render_to_image().unwrap().save(path).unwrap());
        }
        if columns == 3 {
            for scheme in [PaletteScheme::Matrix, PaletteScheme::Codex] {
                if cx.debug_bounds(scheme.label()).is_none() {
                    cx.simulate_click(themes.center(), Modifiers::none());
                    cx.draw_frame().unwrap();
                }
                let card = cx.debug_bounds(scheme.label()).unwrap();
                cx.simulate_click(card.center(), Modifiers::default());
                cx.draw_frame().unwrap();
                state.read_with(&cx, |s, cx| {
                    let tokens = s.tokens(cx);
                    assert_eq!(s.saved_settings().palette_scheme, scheme);
                    assert_eq!(
                        terminal::hsla_to_rgb(s.palette.background()),
                        terminal::hsla_to_rgb(tokens.pane_bg),
                    );
                    assert_eq!(gpui_component::Theme::global(cx).colors.foreground, tokens.text_primary);
                });
            }
        }
    }
}

#[test]
fn voice_call_card_mutes_and_resumes_without_sending_a_discarded_turn() {
    if !crate::voice_dictation::supported_platform() {
        return;
    }
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let pane_id = cx.update_window_entity(&state, |s, window, cx| {
        let session = &mut s.projects[0].sessions[0];
        session.kind = SessionKind::Agent;
        let pane = &mut session.panes[0];
        pane.chat.active = true;
        pane.chat.selected_model = Some(agent_auth::AgentModel {
            provider: "google-antigravity".into(),
            id: "gemini-3.8-flash".into(),
            backend: agent_auth::ModelBackend::Shob,
        });
        s.settings.default_voice_model = None;
        let id = pane.id;
        s.theme_preference = ThemePreference::Dark;
        s.apply_theme_preference(None, cx);
        s.set_welcome_wallpaper(Some(settings::WelcomeWallpaper::SunlitTabby), window, cx);
        s.focus_pane_input(id, window, cx);
        cx.notify();
        id
    });
    let screenshot = |cx: &mut VisualTestContext, name: &str| {
        if let Some(dir) = std::env::var_os("SHOB_CALL_SCREENSHOTS") {
            let path = PathBuf::from(dir).join(name);
            cx.background_executor.advance_clock(std::time::Duration::from_millis(300));
            cx.run_until_parked();
            cx.draw_frame().unwrap();
            cx.update(|window, _| window.render_to_image().unwrap().save(path).unwrap());
        }
    };
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("welcome-wallpaper").is_some());
    let call = cx.debug_bounds("agent-call").expect("empty composer waveform");
    assert!(cx.debug_bounds("agent-send").is_none());
    screenshot(&mut cx, "composer.png");
    cx.simulate_input("x");
    cx.draw_frame().unwrap();
    assert_eq!(cx.debug_bounds("agent-send"), Some(call));
    assert!(cx.debug_bounds("agent-call").is_none());
    screenshot(&mut cx, "composer-send.png");
    cx.simulate_keystrokes("backspace");
    cx.draw_frame().unwrap();
    assert_eq!(cx.debug_bounds("agent-call"), Some(call));
    assert!(cx.debug_bounds("agent-send").is_none());

    cx.update_window_entity(&state, |s, _, cx| {
        s.pane_mut(pane_id).unwrap().chat.running = true;
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert_eq!(cx.debug_bounds("agent-stop"), Some(call));
    assert!(cx.debug_bounds("agent-call").is_none());
    assert!(cx.debug_bounds("agent-send").is_none());
    cx.update_window_entity(&state, |s, _, cx| {
        s.pane_mut(pane_id).unwrap().chat.running = false;
        cx.notify();
    });
    cx.draw_frame().unwrap();

    let call_above_composer = |cx: &mut VisualTestContext| {
        let panel = cx.debug_bounds("agent-call-active").unwrap();
        let wallpaper = cx.debug_bounds("welcome-wallpaper").unwrap();
        assert!(wallpaper.contains(&panel.center()));
        assert!(cx.debug_bounds("agent-default-screen").is_none());
        let composer = cx.debug_bounds("shob-input-bar").unwrap();
        assert!((panel.center().x - composer.center().x).abs() <= px(1.0));
        let context = cx.debug_bounds("composer-context-strip").unwrap();
        assert!((panel.bottom() - context.top()).abs() <= px(1.0));
        assert!(panel.left() > composer.left() && panel.right() < composer.right());
        panel
    };
    cx.update_window_entity(&state, |s, window, cx| {
        s.show_tool_panel_chooser(pane_id, window, cx);
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("tool-panel-chooser").is_some());
    let split_call = cx.debug_bounds("agent-call").unwrap();
    cx.simulate_click(split_call.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    call_above_composer(&mut cx);
    screenshot(&mut cx, "call-split.png");
    cx.simulate_keystrokes("escape");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-call-active").is_none());
    assert!(cx.debug_bounds("tool-panel-chooser").is_some());
    cx.update_window_entity(&state, |s, window, cx| {
        s.dismiss_tool_panel_chooser(pane_id, window, cx);
    });
    cx.draw_frame().unwrap();

    let call = cx.debug_bounds("agent-call").unwrap();
    cx.simulate_click(call.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    call_above_composer(&mut cx);
    state.read_with(&cx, |s, cx| {
        let call = s.voice_dictation.call.as_ref().unwrap();
        assert_eq!(call.pane, pane_id);
        assert!(call.panel.read(cx).issue.as_deref().unwrap().contains("speech-to-text"),
            "clicking the waveform starts validation without a second action");
    });
    cx.update_window_entity(&state, |s, window, cx| {
        let input = s.pane_ref(pane_id).unwrap().input_state.clone().unwrap();
        input.update(cx, |input, cx| input.set_value("Keep this draft", window, cx));
    });
    let (capture, commands) = smol::channel::bounded(1);
    let (playback, playback_settings) = tokio::sync::watch::channel(Default::default());
    cx.update_window_entity(&state, |s, _, cx| {
        let call = s.voice_dictation.call.as_mut().unwrap();
        call.runtime = Some(VoiceCallRuntime {
            capture,
            _capture_task: gpui::Task::ready(()),
            capture_ready: true,
            recording: None,
            muted: false,
            tts: CallTts { queue: smol::channel::bounded(1).0, _task: gpui::Task::ready(()), ready: true, playback },
            awaiting_reply: false,
            interrupted: false,
            queued: 0,
            reply: VoiceReplyBuffer::default(),
        });
        s.sync_voice_call(cx);
    });
    let recording = commands.try_recv().expect("the call opens its first recording");
    cx.draw_frame().unwrap();
    assert!(call_above_composer(&mut cx).size.height <= px(100.0));
    screenshot(&mut cx, "call-listening.png");

    let collapse = cx.debug_bounds("agent-call-collapse").unwrap();
    cx.simulate_click(collapse.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-call-body").is_none());
    let expand = cx.debug_bounds("agent-call-collapse").unwrap();
    cx.simulate_click(expand.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-call-body").is_some());

    let speaker = cx.debug_bounds("agent-call-speaker").unwrap();
    cx.simulate_click(speaker.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(playback_settings.borrow().muted);
    assert!(!recording.discard.is_closed(), "muting playback leaves the microphone on");
    cx.simulate_click(speaker.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(!playback_settings.borrow().muted);

    let speed = cx.debug_bounds("agent-call-speed").unwrap();
    cx.simulate_click(speed.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let option = cx.debug_bounds("agent-call-speed-75").unwrap();
    cx.simulate_click(option.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert_eq!(playback_settings.borrow().speed, 75);

    let mute = cx.debug_bounds("agent-call-mute").unwrap();
    let end = cx.debug_bounds("agent-call-end").unwrap();
    assert_eq!(mute.size.height, end.size.height);
    assert_eq!(mute.top(), end.top());
    cx.simulate_click(mute.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(recording.discard.is_closed(), "muting cancels microphone capture");
    cx.background_executor.advance_clock(std::time::Duration::from_secs(2));
    state.read_with(&cx, |s, cx| {
        let call = s.voice_dictation.call.as_ref().unwrap();
        let panel = call.panel.read(cx);
        assert!(panel.muted);
        assert_eq!(panel.elapsed(cx).unwrap().as_secs(), 2);
    });
    screenshot(&mut cx, "call-active.png");

    cx.simulate_resize(size(px(360.0), px(480.0)));
    cx.draw_frame().unwrap();
    assert!(call_above_composer(&mut cx).size.height <= px(100.0));
    screenshot(&mut cx, "call-narrow.png");
    let mute = cx.debug_bounds("agent-call-mute").unwrap();
    let end = cx.debug_bounds("agent-call-end").unwrap();
    assert!(mute.left() >= px(0.0) && end.right() <= px(360.0));
    cx.simulate_click(mute.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(commands.try_recv().is_err(), "wait for the cancelled recording to finish");
    cx.update_window_entity(&state, |s, _, cx| {
        s.voice_call_capture_event(CallCaptureEvent::Transcript("Do not send".into()), cx);
        assert!(s.pane_ref(pane_id).unwrap().chat.messages.is_empty());
    });
    let resumed = commands.try_recv().expect("unmuting opens a fresh recording");
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        chat.messages.push(Arc::new(ChatMessage::new(ChatRole::User, "A voice message".into())));
        chat.mark_active_dirty();
        chat.notify_content(cx);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-call-active").is_some());
    assert!(cx.debug_bounds("welcome-wallpaper").is_none());
    let end = cx.debug_bounds("agent-call-end").unwrap();
    cx.simulate_click(end.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-call-active").is_none());
    assert!(resumed.discard.is_closed(), "hanging up releases the microphone");
    state.read_with(&cx, |s, cx| {
        assert!(s.voice_dictation.call.is_none());
        assert_eq!(s.pane_ref(pane_id).unwrap().input_state.as_ref().unwrap().read(cx).value().as_ref(), "Keep this draft");
    });
}

#[test]
fn model_picker_opens_above_trigger_and_sets_reasoning() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    for agent_layout in [true, false] {
        cx.update_window_entity(&state, |s, _, cx| {
            s.theme_preference = if agent_layout { ThemePreference::Dark } else { ThemePreference::Light };
            s.settings.default_voice_model = Some(crate::speech_models::CATALOG[0].id.clone());
            s.projects[0].sessions[0].kind = if agent_layout {
                SessionKind::Agent
            } else {
                SessionKind::Terminal
            };
            let chat = &mut s.projects[0].sessions[0].panes[0].chat;
            chat.active = true;
            chat.selected_model = Some(agent_auth::AgentModel {
                provider: "google-antigravity".into(),
                id: "gemini-3.8-flash".into(),
                backend: agent_auth::ModelBackend::Shob,
            });
            s.agent_catalog.data.set_levels(chat.selected_model.as_ref().unwrap(), &["off", "minimal", "low", "medium", "high"]);
            s.agent_catalog.data.publish();
            s.apply_theme_preference(None, cx);
            cx.notify();
        });
        cx.draw_frame().unwrap();
        let trigger = cx.debug_bounds("select-agent-model-pill").unwrap();
        let mic = cx.debug_bounds("agent-dictation");
        assert_eq!(mic.is_some(), crate::voice_dictation::supported_platform());
        cx.simulate_click(trigger.center(), Modifiers::default());
        cx.update_window_entity(&state, |s, _, cx| {
            s.agent_catalog.data.providers = vec![agent_auth::Provider {
                name: None,
                custom: false,
                id: "google-antigravity".into(),
                ready: true,
                source: None,
            }];
            s.agent_catalog.data.models = vec![
                s.projects[0].sessions[0].panes[0]
                    .chat
                    .selected_model
                    .clone()
                    .unwrap(),
            ];
            cx.notify();
        });
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("model-effort-slider").is_some());
        assert!(cx.debug_bounds("agent-model-filter").is_some());
        assert!(cx.debug_bounds("model-shortcut-0").is_some());
        let picker = cx.debug_bounds("agent-model-panel").unwrap();
        assert!((trigger.top() - picker.bottom() - px(4.0)).abs() < px(1.0));
        let open_trigger = cx.debug_bounds("select-agent-model-pill").unwrap();
        assert_eq!(cx.debug_bounds("agent-dictation"), mic);
        assert_eq!(open_trigger, trigger);
        assert!((picker.right() - open_trigger.right()).abs() < px(1.0));
        let medium = cx.debug_bounds("model-reasoning-medium").unwrap();
        let slider = cx.debug_bounds("model-effort-slider").unwrap();
        cx.simulate_click(medium.center(), Modifiers::default());
        cx.draw_frame().unwrap();
        assert_eq!(cx.debug_bounds("select-agent-model-pill").unwrap().right(), open_trigger.right());
        assert_eq!(cx.debug_bounds("agent-model-panel"), Some(picker));
        assert_eq!(cx.debug_bounds("model-effort-slider"), Some(slider));
        state.read_with(&cx, |s, _| {
            assert_eq!(
                s.projects[0].sessions[0].panes[0]
                    .chat
                    .effective_thinking_level(),
                "medium"
            );
        });
        if let Some(path) = std::env::var_os("SHOB_MODEL_PICKER_SCREENSHOT") {
            let mut path = PathBuf::from(path);
            if !agent_layout { path.set_file_name("model-picker-light.png"); }
            cx.update(|window, _| window.render_to_image().unwrap().save(path).unwrap());
        }
        let shelf = cx.debug_bounds("sidebar-shelf");
        let low = cx.debug_bounds("model-reasoning-low").unwrap().center();
        let outside = point(low.x, slider.bottom() + px(24.0));
        cx.simulate_mouse_down(medium.center(), gpui::MouseButton::Left, Modifiers::none());
        let between = point(low.x + px(12.0), low.y);
        cx.simulate_mouse_move(between, Some(gpui::MouseButton::Left), Modifiers::none());
        cx.draw_frame().unwrap();
        let thumb = cx.debug_bounds("model-effort-thumb").unwrap();
        assert!((thumb.center().x - between.x).abs() <= px(1.0));
        for position in [low, outside] {
            cx.simulate_mouse_move(position, Some(gpui::MouseButton::Left), Modifiers::none());
            cx.draw_frame().unwrap();
        }
        if agent_layout && let Some(path) = std::env::var_os("SHOB_MODEL_PICKER_SCREENSHOT") {
            let path = PathBuf::from(path).with_file_name("effort-drag.png");
            cx.update(|window, _| window.render_to_image().unwrap().save(path).unwrap());
        }
        assert!(!cx.update(|_, cx| cx.has_active_drag()));
        assert_eq!(cx.debug_bounds("sidebar-shelf"), shelf);
        assert_eq!(cx.debug_bounds("model-effort-slider"), Some(slider));
        assert_eq!(
            state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].chat.effective_thinking_level()),
            "low"
        );
        cx.simulate_mouse_up(point(between.x, outside.y), gpui::MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(medium.center(), None, Modifiers::none());
        cx.draw_frame().unwrap();
        assert!((cx.debug_bounds("model-effort-thumb").unwrap().center().x - low.x).abs() <= px(1.0));
        let reset = cx.debug_bounds("model-effort-reset").unwrap();
        cx.simulate_click(reset.center(), Modifiers::default());
        state.read_with(&cx, |s, _| {
            assert_eq!(
                s.projects[0].sessions[0].panes[0]
                    .chat
                    .effective_thinking_level(),
                "inherit"
            );
        });
        assert!(cx.debug_bounds("agent-model-0").is_some());
        cx.simulate_click(open_trigger.center(), Modifiers::default());
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("agent-model-panel").is_none());
    }
    cx.simulate_resize(size(px(520.0), px(405.0)));
    cx.simulate_scale_factor_change(1.0);
    cx.update_window_entity(&state, |s, window, cx| {
        s.theme_preference = ThemePreference::Light;
        s.apply_theme_preference(Some(window), cx);
    });
    cx.draw_frame().unwrap();
    let trigger = cx.debug_bounds("select-agent-model-pill").unwrap();
    cx.simulate_click(trigger.center(), Modifiers::default());
    cx.update_window_entity(&state, |s, _, cx| {
        let selected = s.projects[0].sessions[0].panes[0]
            .chat
            .selected_model
            .clone()
            .unwrap();
        s.agent_catalog.data.providers = vec![agent_auth::Provider {
            name: None,
            custom: false,
            id: selected.provider.clone(),
            ready: true,
            source: None,
        }];
        s.agent_catalog.data.models = (1..=12)
            .map(|index| agent_auth::AgentModel {
                id: format!("Example model {index:02}"),
                ..selected.clone()
            })
            .collect();
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let picker = cx.debug_bounds("agent-model-panel").unwrap();
    assert!(picker.left() >= px(8.0) && picker.right() <= px(512.0));
    assert!(picker.top() >= px(8.0) && picker.bottom() <= px(397.0));
    let row = cx.debug_bounds("agent-model-0").unwrap();
    let manage = cx.debug_bounds("agent-more-providers").unwrap();
    assert!(manage.bottom() < row.top());
    if let Some(path) = std::env::var_os("SHOB_MODEL_PICKER_SCREENSHOT") {
        let path = PathBuf::from(path).with_file_name("shob-picker-light-narrow.png");
        cx.update(|window, _| window.render_to_image().unwrap().save(path).unwrap());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn titlebar_close_responds_at_the_edge_of_the_button() {
    let mut app = TestAppContext::new();
    let (mut cx, _) = open_app(&mut app);
    let window = cx.update(|window, _| window.window_handle());
    cx.simulate_window_decorations_change(
        window,
        gpui::Decorations::Client {
            tiling: Default::default(),
        },
    );
    cx.draw_frame().unwrap();
    let close = cx.debug_bounds("close").expect("client close button");
    cx.simulate_click(
        point(close.left() + px(3.0), close.center().y),
        Modifiers::none(),
    );
    cx.run_until_parked();
    app.update(|cx| assert!(cx.windows().is_empty()));
}

#[test]
fn conversation_header_switcher_activates_a_session() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("conversation-session-switcher").is_none());
    cx.update_window_entity(&state, |s, window, cx| {
        s.projects[0].sessions[0].kind = SessionKind::Agent;
        let pane = &mut s.projects[0].sessions[0].panes[0];
        pane.chat.active = true;
        pane.one_mode = true;
        pane.chat.set_prompt_title("First chat".into());
        s.create_project_session(0, SessionKind::Agent, window, cx);
        assert_eq!(s.projects[0].active_session_idx, 1);
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("conversation-session-switcher").is_none());
    cx.update_window_entity(&state, |s, _, cx| {
        let pane_id = s.one_mode_pane(s.active_session().unwrap()).unwrap().id;
        s.pane_mut(pane_id).unwrap().chat.set_prompt_title("Second chat".into());
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let header = cx.debug_bounds("agent-conversation-header").unwrap();
    let switcher = cx.debug_bounds("conversation-session-switcher").unwrap();
    let info = cx.debug_bounds("focused-agent-info-toggle").unwrap();
    assert!(header.contains(&switcher.center()) && header.contains(&info.center()));
    cx.simulate_click(switcher.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let first = cx.debug_bounds("conversation-session-1").unwrap();
    cx.simulate_click(first.center(), Modifiers::none());
    assert_eq!(
        state.read_with(&cx, |s, _| s.projects[0].active_session_idx),
        0
    );
    cx.draw_frame().unwrap();
    let switcher = cx.debug_bounds("conversation-session-switcher").unwrap();
    cx.simulate_click(switcher.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    cx.simulate_keystrokes("down enter");
    assert_eq!(
        state.read_with(&cx, |s, _| s.projects[0].active_session_idx),
        1
    );
    cx.draw_frame().unwrap();
    let actions = cx.debug_bounds("conversation-actions").unwrap();
    cx.simulate_click(actions.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let rename = cx.debug_bounds("conversation-action-rename").unwrap();
    cx.simulate_click(rename.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    cx.simulate_input("Greeting");
    cx.simulate_keystrokes("enter");
    state.read_with(&cx, |s, _| {
        let session = &s.projects[0].sessions[1];
        assert_eq!(s.conversation_header_title(session).as_str(), "Greeting");
        assert!(s.sidebar_thread_rename.is_none());
    });

    if let Some(dir) = std::env::var_os("SHOB_CONVERSATION_HEADER_SCREENSHOT_DIR").map(PathBuf::from) {
        for (theme, name) in [(ThemePreference::Dark, "conversation-header-dark.png"), (ThemePreference::Light, "conversation-header-light.png")] {
            cx.update_window_entity(&state, |s, window, cx| {
                s.set_theme_preference(theme, Some(window), cx);
            });
            cx.draw_frame().unwrap();
            let actions = cx.debug_bounds("conversation-actions").unwrap();
            cx.simulate_click(actions.center(), Modifiers::none());
            cx.draw_frame().unwrap();
            cx.update(|window, _| window.render_to_image().unwrap().save(dir.join(name)).unwrap());
            cx.simulate_keystrokes("escape");
        }
    }
}

fn open_conversation_collaboration(cx: &mut gpui::VisualTestContext) {
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("thread-collaboration").is_none());
    let actions = cx.debug_bounds("conversation-actions").unwrap();
    cx.simulate_click(actions.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    cx.simulate_keystrokes("down enter");
    cx.draw_frame().unwrap();
}

#[test]
fn unnamed_chat_copies_a_reference_to_its_pane_not_its_tab() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let expected = cx.update_window_entity(&state, |s, window, cx| {
        s.create_project_session(0, SessionKind::Agent, window, cx);
        let session = s.active_session().unwrap();
        let pane = s.one_mode_pane(session).unwrap();
        assert_ne!(pane.uid, session.uid);
        format!("@thread:{}", pane.uid)
    });
    open_conversation_collaboration(&mut cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some(expected),
    );
}

#[test]
fn collaboration_menu_forks_navigates_and_shares_a_draft() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let (source, source_uid) = cx.update_window_entity(&state, |s, window, cx| {
        s.create_project_session(0, SessionKind::Agent, window, cx);
        let source = s.one_mode_pane(s.active_session().unwrap()).unwrap().id;
        let pane = s.pane_mut(source).unwrap();
        pane.chat
            .visible_messages_mut()
            .push(Arc::new(ChatMessage::new(
                ChatRole::Assistant,
                "Use the audited configuration.".into(),
            )));
        cx.notify();
        (source, pane.uid.clone())
    });
    let click = |cx: &mut gpui::VisualTestContext, selector: &'static str| {
        cx.draw_frame().unwrap();
        let bounds = cx.debug_bounds(selector).unwrap();
        cx.simulate_click(bounds.center(), Modifiers::none());
    };

    open_conversation_collaboration(&mut cx);
    click(&mut cx, "thread-fork-chat");
    let fork = cx.update_window_entity(&state, |s, window, cx| {
        let pane = s.one_mode_pane(s.active_session().unwrap()).unwrap();
        assert_ne!(pane.id, source);
        let input = pane.input_state.clone().unwrap();
        set_input_text(&input, "Keep this draft.".into(), window, cx);
        pane.id
    });

    open_conversation_collaboration(&mut cx);
    cx.simulate_keystrokes("down down down enter enter");
    assert_eq!(state.read_with(&cx, |s, _| s.focused_pane_id), Some(source));

    open_conversation_collaboration(&mut cx);
    cx.simulate_keystrokes("down down down down enter enter");
    state.read_with(&cx, |s, cx| {
        assert_eq!(s.focused_pane_id, Some(fork));
        let pane = s.pane_ref(fork).unwrap();
        let input = pane.input_state.as_ref().unwrap().read(cx);
        assert_eq!(
            input.value().as_str(),
            format!(
                "Keep this draft.\n\nResult from @thread:{source_uid}:\n\nUse the audited configuration."
            )
        );
        assert!(!pane.chat.running);
    });
}

#[test]
fn collaboration_menu_creates_a_linked_draft_without_reusing_it_for_new_thread() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let source = cx.update_window_entity(&state, |s, window, cx| {
        s.create_project_session(0, SessionKind::Agent, window, cx);
        let source = s.focused_pane_id.unwrap();
        s.pane_mut(source).unwrap().chat.messages.push(Arc::new(ChatMessage::new(
            ChatRole::Assistant, "Source conversation".into(),
        )));
        source
    });
    open_conversation_collaboration(&mut cx);
    let create = cx.debug_bounds("thread-new-linked").unwrap();
    cx.simulate_click(create.center(), Modifiers::none());
    cx.update_window_entity(&state, |s, window, cx| {
        let linked = s.focused_pane_id.unwrap();
        assert_ne!(linked, source);
        assert_eq!(s.thread_lineage(linked).first().unwrap().0, source);
        assert!(s.pane_ref(linked).unwrap().chat.messages.is_empty());
        s.create_new_sidebar_session(Some(0), SessionKind::Agent, window, cx);
        assert!(![Some(source), Some(linked)].contains(&s.focused_pane_id));
    });
}

#[test]
fn focused_environment_panel_opens_on_narrow_windows() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |s, _, cx| {
        s.projects[0].sessions[0].kind = SessionKind::Agent;
        s.available_editors = vec![("Zed".into(), PathBuf::from("zed"))];
        s.projects[0].sessions[0].panes[0].chat.active = true;
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(
        cx.debug_bounds("focused-agent-info").is_none(),
        "the welcome screen hides project details"
    );
    cx.update_window_entity(&state, |s, _, cx| {
        let messages = s.projects[0].sessions[0].panes[0].chat.visible_messages_mut();
        messages.push(Arc::new(ChatMessage::new(ChatRole::User, "Hello".into())));
        push_chat_event(messages, agent_bridge::AgentEvent::Subagents {
            tool_id: "workers".into(),
            workers: [ ("Scanning", "running"), ("Reviewed", "completed") ]
                .into_iter()
                .map(|(id, status)| subagent_chat::Worker {
                    id: id.into(),
                    title: id.into(),
                    status: status.into(),
                    detached: false,
                    activity: None,
                    transcript: None,
                    result: None,
                })
                .collect(),
        });
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let toggle = cx
        .debug_bounds("focused-agent-info-toggle")
        .expect("compact environment button");
    assert!(cx.debug_bounds("agent-changes").is_none());
    assert!(cx.debug_bounds("agent-info-toggle").is_none());
    cx.simulate_click(toggle.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let changes = cx.debug_bounds("agent-changes").unwrap();
    let agents = cx.debug_bounds("active-agents").unwrap();
    assert!(agents.top() > changes.bottom());
    let worker = cx.debug_bounds("active-agent-Scanning").unwrap();
    let avatar = cx.debug_bounds("active-agent-avatar").unwrap();
    let loader = cx.debug_bounds("active-agent-loader").unwrap();
    assert!(avatar.right() < worker.center().x && loader.left() > worker.center().x);
    let loader_colors = |cx: &mut VisualTestContext| {
        cx.update(|window, _| {
            let scale = window.scale_factor();
            let bounds = loader.scale(scale);
            window.painted_quads().into_iter()
                .filter(|quad| quad.bounds.size.width == px(4.0).scale(scale)
                    && bounds.contains(&quad.bounds.center())
                    && quad.content_mask.bounds.contains(&quad.bounds.center()))
                .map(|quad| quad.background)
                .collect::<Vec<_>>()
        })
    };
    let before = loader_colors(&mut cx);
    assert_eq!(before.len(), 9);
    cx.background_executor
        .advance_clock(std::time::Duration::from_millis(2765));
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    let after = loader_colors(&mut cx);
    assert_eq!(after.len(), 9);
    assert_ne!(before, after, "loader must keep animating after the old one-shot ends");
    assert!(cx.debug_bounds("active-agent-Reviewed").is_none());
    assert!(cx.debug_bounds("Open in Zed").is_some());
    let primary = cx.debug_bounds("open-default-editor").unwrap();
    let chevron = cx.debug_bounds("open-editor-picker").unwrap();
    assert!(primary.right() <= chevron.left());
    cx.simulate_click(chevron.center(), Modifiers::none());
    assert!(state.read_with(&cx, |s, _| s.editor_picker_open.is_some()));
    cx.simulate_click(chevron.center(), Modifiers::none());
    assert!(state.read_with(&cx, |s, _| s.editor_picker_open.is_none()));
    cx.simulate_click(toggle.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-changes").is_none());
    assert!(cx.debug_bounds("active-agents").is_none());
    cx.simulate_click(toggle.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let active_agent = cx.debug_bounds("active-agent-Scanning").unwrap();
    cx.simulate_click(active_agent.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("subagent-back").is_some());
}

#[test]
fn focused_chat_scrolls_from_both_side_margins() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |s, _, cx| {
        s.projects[0].sessions[0].kind = SessionKind::Agent;
        s.settings.beautify = settings::Beautify::Still;
        s.projects[0].sessions[0].panes[0].chat.active = true;
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("welcome-clouds").is_some());
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.projects[0].sessions[0].panes[0].chat;
        for index in 0..50 {
            chat.messages.push(Arc::new(ChatMessage::new(
                ChatRole::User,
                format!("Message {index}"),
            )));
        }
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("welcome-clouds").is_none());
    let chat_bounds = cx.debug_bounds("agent-chat").unwrap();
    let y = chat_bounds.top() + chat_bounds.size.height / 2.0;
    let scroll_top = |cx: &VisualTestContext| {
        state.read_with(cx, |s, _| {
            s.projects[0].sessions[0].panes[0]
                .chat
                .list_state
                .logical_scroll_top()
                .item_ix
        })
    };
    for x in [chat_bounds.left() + px(8.0), chat_bounds.right() - px(30.0)] {
        let previous = scroll_top(&cx);
        cx.simulate_event(gpui::ScrollEvent {
            position: point(x, y),
            delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(300.0))),
            ..Default::default()
        });
        cx.draw_frame().unwrap();
        assert!(
            scroll_top(&cx) < previous,
            "wheel events in each margin scroll the chat"
        );
    }
    let button = cx
        .debug_bounds("scroll-to-bottom-btn")
        .expect("scroll to bottom button");
    assert_eq!(button.center().x, chat_bounds.center().x);
    cx.simulate_click(button.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("scroll-to-bottom-btn").is_none());

    for resize in [false, true] {
        if resize {
            cx.simulate_resize(gpui::size(px(1050.0), px(800.0)));
            cx.draw_frame().unwrap();
        }
        let track = cx.debug_bounds("focused-chat-scrollbar-track").unwrap();
        cx.simulate_click(
            point(track.center().x, track.top() + px(2.0)),
            Modifiers::none(),
        );
        cx.draw_frame().unwrap();
        assert_eq!(
            scroll_top(&cx),
            0,
            "track must reach unmeasured rows (after resize: {resize})"
        );
        assert!(cx.debug_bounds("scroll-to-bottom-btn").is_some());

        cx.simulate_click(
            point(track.center().x, track.bottom() - px(2.0)),
            Modifiers::none(),
        );
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("scroll-to-bottom-btn").is_none());
    }

    let track = cx.debug_bounds("focused-chat-scrollbar-track").unwrap();
    let thumb = |cx: &mut VisualTestContext| {
        cx.update(|window, _| {
            let scale = window.scale_factor();
            let track = track.scale(scale);
            window
                .painted_quads()
                .into_iter()
                .find(|quad| {
                    quad.bounds.size.width == px(7.0).scale(scale)
                        && track.contains(&quad.bounds.center())
                })
                .expect("chat scrollbar should have a 7 px thumb")
                .bounds
        })
    };
    let initial_thumb = thumb(&mut cx);
    let scale = cx.update(|window, _| window.scale_factor());
    let grab = point(
        track.center().x,
        px(initial_thumb.center().y.0 / scale),
    );
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::none());
    let mut previous = scroll_top(&cx);
    for fraction in [0.75, 0.6, 0.45] {
        cx.simulate_mouse_move(
            point(grab.x, track.top() + track.size.height * fraction),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        cx.draw_frame().unwrap();
        let current = scroll_top(&cx);
        assert!(
            current > 0 && current < previous,
            "drag should stay in history and move monotonically"
        );
        previous = current;
        let height = thumb(&mut cx).size.height.0;
        assert!(
            (height - initial_thumb.size.height.0).abs() <= 1.0,
            "thumb height changed beyond device-pixel rounding"
        );
    }
    cx.simulate_mouse_up(
        point(grab.x, track.top()),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.draw_frame().unwrap();
    assert_eq!(
        scroll_top(&cx),
        0,
        "release must use the final pointer position"
    );

    let viewport = cx.debug_bounds("agent-chat").unwrap();
    // The left margin now focuses the minimap rather than the transcript.
    cx.simulate_click(point(viewport.right() - px(30.), viewport.center().y), Modifiers::none());
    cx.draw_commands();
    cx.update_window_entity(&state, |s, window, _| {
        let pane = &s.projects[0].sessions[0].panes[0];
        assert!(pane.chat.transcript_focus.get().unwrap().is_focused(window));
    });
    cx.simulate_keystrokes("pagedown");
    cx.draw_frame().unwrap();
    let page = scroll_top(&cx);
    assert!((1..40).contains(&page), "page down should move into history, got row {page}");
    cx.simulate_keystrokes("pageup");
    cx.draw_frame().unwrap();
    assert_eq!(scroll_top(&cx), 0);
    cx.simulate_keystrokes("end");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("scroll-to-bottom-btn").is_none());
    cx.simulate_keystrokes("home");
    cx.draw_frame().unwrap();
    assert_eq!(scroll_top(&cx), 0);
}

#[test]
fn focused_layout_places_usage_beside_conversation_actions() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |s, _, cx| {
        s.projects[0].sessions[0].kind = SessionKind::Agent;
        let chat = &mut s.projects[0].sessions[0].panes[0].chat;
        chat.active = true;
        chat.messages
            .push(Arc::new(ChatMessage::new(ChatRole::User, "Hello".into())));
        chat.set_usage(crate::agent_protocol::AgentUsage {
            input: 100,
            output: 20,
            ..Default::default()
        });
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let usage = cx.debug_bounds("agent-usage").expect("usage visible");
    let composer = cx.debug_bounds("shob-input-bar").unwrap();
    assert!(cx.debug_bounds("input-mode-terminal-pill").is_none());
    assert!(cx.debug_bounds("input-mode-agent-pill").is_none());
    let chat = cx.debug_bounds("agent-chat").unwrap();
    let first_row = cx.debug_bounds("agent-chat-row").unwrap();
    assert_eq!(first_row.top(), chat.top() + px(8.0), "short transcripts start at the top");
    let track = cx.debug_bounds("focused-chat-scrollbar-track").unwrap();
    assert!(track.bottom() >= composer.bottom());
    assert_eq!(track.right(), chat.right());
    let row = cx.debug_bounds("agent-chat-row").unwrap();
    assert_eq!(composer.left(), row.left() + px(16.0));
    assert_eq!(composer.right(), row.right() - px(16.0));
    let header = cx.debug_bounds("agent-conversation-header").unwrap();
    let actions = cx.debug_bounds("conversation-actions").unwrap();
    assert!(header.contains(&usage.center()));
    assert!(usage.left() > actions.right());
    assert!(chat.size.width > composer.size.width);
}

#[test]
fn usage_composer_accumulates_finalized_responses_and_preserves_unknown_cost() {
    use agent_bridge::AgentEvent;
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |s, _, cx| {
        s.projects[0].sessions[0].kind = SessionKind::Agent;
        let chat = &mut s.projects[0].sessions[0].panes[0].chat;
        chat.active = true;
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(
        cx.debug_bounds("agent-usage").is_none(),
        "usage is hidden before a response"
    );
    let empty_bar_height = cx.debug_bounds("shob-input-bar").unwrap().size.height;
    assert!(cx.debug_bounds("agent-context-toggle").is_none());
    assert!(cx.debug_bounds("agent-context-usage").is_none());
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.projects[0].sessions[0].panes[0].chat;
        chat.observe_status(&AgentEvent::Usage(crate::agent_protocol::AgentUsage::default()));
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(
        cx.debug_bounds("agent-usage").is_none(),
        "empty usage remains hidden"
    );
    assert!(cx.debug_bounds("agent-context-toggle").is_none());
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.projects[0].sessions[0].panes[0].chat;
        // Start a fresh total so the test below can verify known cost accumulation.
        chat.usage = None;
        chat.context_usage = Default::default();
        chat.running = true;
        for (input, read, rate) in [(0, 0, "—"), (1200, 0, "0%"), (0, 8000, "100%")] {
            chat.preview_usage(&crate::agent_protocol::AgentUsage {
                input, output: 12, cache_read: read, ..Default::default()
            });
            assert!(chat.usage_label.contains(&format!("CH{rate}")));
            assert!(chat.context_usage.total.is_none());
        }
        chat.observe_status(&AgentEvent::Usage(crate::agent_protocol::AgentUsage {
            input: 1200,
            output: 80,
            cache_read: 8000,
            cache_write: 500,
            cost: Some(0.012),
            ..Default::default()
        }));
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let no_limit = cx.debug_bounds("agent-context-usage").expect("context shown before Done");
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.projects[0].sessions[0].panes[0].chat;
        for output in [5, 12] {
            chat.preview_usage(&crate::agent_protocol::AgentUsage {
                input: 300, output, cache_read: 1000, ..Default::default()
            });
            let preview = chat.usage.as_ref().unwrap();
            assert_eq!((preview.input, preview.output, preview.cache_read), (1500, 80 + output, 9000));
            assert!(chat.usage_label.contains("81.8%"));
        }
        chat.observe_status(&AgentEvent::Cancelled);
        assert_eq!(chat.usage.as_ref().unwrap().output, 80);
        assert_eq!(chat.usage_label.as_str(), "↑1.2k ↓80 R8.0k W500 CH82.5% $0.012");
        assert!(chat.usage_detail.contains("1,200"));
        chat.turn_cancelled = false;
        chat.preview_usage(&crate::agent_protocol::AgentUsage {
            input: 300, output: 18, ..Default::default()
        });
        chat.observe_status(&AgentEvent::Usage(crate::agent_protocol::AgentUsage {
            input: 300,
            output: 20,
            cache_read: 1000,
            cache_write: 0,
            cost: Some(0.003),
            response: Some(Box::new(crate::agent_protocol::ResponseContext {
                context_limit: Some(200_000),
                ..Default::default()
            })),
            ..Default::default()
        }));
        assert!(chat.running);
        assert_eq!(
            chat.usage.as_ref().unwrap().clone(),
            crate::agent_protocol::AgentUsage {
                input: 1500,
                output: 100,
                cache_read: 9000,
                cache_write: 500,
                cost: Some(0.015),
                ..Default::default()
            }
        );
        cx.notify();
    });
    cx.draw_frame().expect("render conversation header usage");
    let known_limit = cx.debug_bounds("agent-context-usage").unwrap();
    assert!(known_limit.size.width > no_limit.size.width, "the reported limit updates the header before Done");
    let usage = cx.debug_bounds("agent-usage").expect("agent usage visible");
    let editor = cx.debug_bounds("agent-composer-input").unwrap();
    let bar = cx.debug_bounds("shob-input-bar").unwrap();
    assert_eq!(
        empty_bar_height, bar.size.height,
        "usage must not change input height"
    );
    assert!(usage.bottom() < editor.top());
    if let Some(path) = std::env::var_os("SHOB_USAGE_SCREENSHOT") {
        cx.update(|window, _| window.render_to_image().unwrap().save(path).unwrap());
    }
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.projects[0].sessions[0].panes[0].chat;
        chat.observe_status(&AgentEvent::Usage(crate::agent_protocol::AgentUsage {
            input: 5,
            output: 1,
            ..Default::default()
        }));
        assert_eq!(chat.usage.as_ref().unwrap().input, 1505);
        assert_eq!(
            chat.usage.as_ref().unwrap().cost,
            None,
            "partial pricing must not understate cost"
        );
        chat.observe_status(&AgentEvent::Done);
        chat.active = false;
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(
        cx.debug_bounds("agent-usage").is_none(),
        "terminal mode hides agent metrics"
    );
}

#[test]
fn agent_changes_indicator_opens_the_reusable_changes_pane() {
    use agent_bridge::{AgentBridge, AgentEvent};

    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |state, _, cx| {
        state.projects[0].sessions[0].kind = SessionKind::Agent;
        let pane = state.pane_mut(1).unwrap();
        pane.chat.active = true;
        pane.chat.info_open_compact = true;
        pane.chat.bridge = Some(AgentBridge::spawn_model(Path::new("."), None).unwrap());
        pane.chat
            .messages
            .push(Arc::new(ChatMessage::new(ChatRole::User, "Hello".into())));
        let path = state.projects[0].path.clone();
        state.project_change_counts.insert(
            path,
            Some(project_diff::ChangeSummary {
                files: 3,
                additions: 12,
                deletions: 4,
            }),
        );
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-changes").is_some());
    assert!(cx.debug_bounds("agent-changes-added").is_some());
    assert!(cx.debug_bounds("agent-changes-removed").is_some());
    assert!(cx.debug_bounds("agent-change-summary").is_none());

    cx.update_window_entity(&state, |state, _, _| {
        state.pane_mut(1).unwrap().chat.running = true;
    });
    let receive = |cx: &mut gpui::VisualTestContext, events| {
        cx.update_window_entity(&state, |state, _, cx| {
            state.pane_mut(1).unwrap().chat.bridge.as_mut().unwrap().queue_replay(events);
            state.poll_agent_events(cx);
        });
        cx.draw_frame().unwrap();
    };
    let start = |id: &str, name: &str, input: &str| AgentEvent::ToolStart {
        id: Some(id.into()), name: name.into(), input: input.into(),
    };
    let end = |id: &str, name: &str| AgentEvent::ToolEnd {
        id: Some(id.into()), name: name.into(), output: "ok".into(), failed: false,
    };
    receive(&mut cx, vec![start("read", "read", "{}")]);
    assert!(cx.debug_bounds("agent-change-summary").is_none());
    receive(&mut cx, vec![start("edit", "edit", "{}"), start("write", "write", "{}")]);
    assert!(cx.debug_bounds("agent-change-summary").is_some());
    receive(&mut cx, vec![end("edit", "edit")]);
    assert!(cx.debug_bounds("agent-change-summary").is_some());
    receive(&mut cx, vec![end("write", "write")]);
    assert!(cx.debug_bounds("agent-change-summary").is_none());
    receive(&mut cx, vec![start("batch", "batch", r#"{"calls":[{"tool":"read"},{"tool":"write"}]}"#)]);
    let button = cx.debug_bounds("agent-change-summary").expect("chat change summary");
    let chat = cx.debug_bounds("agent-chat").expect("chat viewport");
    assert!((button.center().x - chat.center().x).abs() < px(1.0));
    cx.simulate_click(button.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    state.read_with(&cx, |state, _| {
        let session = &state.projects[0].sessions[0];
        assert_eq!(session.panes.len(), 2);
        assert!(
            session
                .panes
                .iter()
                .any(|pane| pane.preview_owner == Some(1) && pane.diff_preview.is_some())
        );
    });
    receive(&mut cx, vec![AgentEvent::Done]);
    assert!(cx.debug_bounds("agent-change-summary").is_none());
}

#[test]
fn created_pr_belongs_to_the_originating_chat_even_on_a_shared_branch() {
    use git_hosting::{ChatPullRequest, GitHubBranch, GitHubRepo, PullRequest, PullRequestLookup, PullRequestState};
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let worktree = tempfile::tempdir().unwrap();
    let repo = GitHubRepo::from_remote("https://github.com/example/repo").unwrap();
    let branch = GitHubBranch { head: repo.clone(), base: repo, name: "feature".into() };
    let lookup = PullRequestLookup::Branch(branch.clone());
    let key = branch.pr_key(42);
    let started_at = git_hosting::unix_time();
    let pr = PullRequest { number: 42, title: "Add feature".into(), state: PullRequestState::Open, created_at: started_at + 1 };
    cx.update_window_entity(&state, |state, window, cx| {
        state.projects[0].sessions[0].kind = SessionKind::Agent;
        state.sidebar_visible = true;
        state.create_project_session(0, SessionKind::Agent, window, cx);
        let other = &state.projects[0].sessions[1];
        assert_eq!(other.id, 2);
        for id in [1, state.one_mode_pane(other).unwrap().id] {
            let pane = state.pane_mut(id).unwrap();
            pane.one_mode = true;
            let chat = &mut pane.chat;
            chat.active = true;
            chat.info_open = Some(true);
            chat.info_open_compact = true;
            chat.workspace_override = Some(worktree.path().to_path_buf());
            chat.prompt_title = Some("PR thread".into());
            chat.messages.push(Arc::new(ChatMessage::new(ChatRole::User, "PR thread".into())));
        }
        state.git_snapshots.insert(worktree.path().into(), git_workspace::GitWorkspaceSnapshot {
            is_git_repo: true,
            current_branch: Some(branch.name.clone()),
            github: Some(branch.clone()),
            ..Default::default()
        });
        state.pane_mut(1).unwrap().chat.pull_request = Some(ChatPullRequest::Creating { branch: branch.clone(), started_at });
        assert!(state.github_status.watch_creation(branch.clone(), 1));
        assert!(state.github_status.begin(&lookup, std::time::Duration::ZERO));
        state.apply_pull_request_result(&lookup, Ok(Some(pr.clone())), cx);
        assert_eq!(state.pane_ref(1).unwrap().chat.pull_request, Some(ChatPullRequest::Linked(key.clone())));
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("open-project-pr").is_none());
    assert!(cx.debug_bounds("sidebar-pull-request-1").is_some());
    assert!(cx.debug_bounds("sidebar-pull-request-2").is_none());

    cx.update_window_entity(&state, |state, window, cx| {
        state.select_session(0, 0, window, cx);
        state.pane_mut(1).unwrap().chat.workspace_override = None;
        let exact = PullRequestLookup::Linked(key.clone());
        assert!(state.github_status.begin(&exact, std::time::Duration::ZERO));
        state.apply_pull_request_result(&exact, Ok(Some(PullRequest { state: PullRequestState::Merged, ..pr })), cx);
        assert_eq!(state.github_status.get(&exact).unwrap().pr.as_ref().unwrap().state, PullRequestState::Merged);
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("open-project-pr").is_some());
    assert!(cx.debug_bounds("sidebar-pull-request-1").is_some());
}


#[test]
fn branch_pr_is_discovered_only_for_a_single_chat_and_unlink_sticks() {
    use git_hosting::{ChatPullRequest, GitHubBranch, GitHubRepo, PullRequest, PullRequestLookup, PullRequestScope, PullRequestState};
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let repo = GitHubRepo::from_remote("https://github.com/example/repo").unwrap();
    let branch = GitHubBranch { head: repo.clone(), base: repo, name: "feature".into() };
    let lookup = PullRequestLookup::Branch(branch.clone());
    let scope = PullRequestScope { branch: branch.clone(), since: 100 };
    cx.update_window_entity(&state, |state, window, cx| {
        state.create_project_session(0, SessionKind::Terminal, window, cx);
        let other = state.projects[0].sessions[1].panes[0].id;
        let record = |state: &mut AppState, pane_id, scope| {
            state.pane_mut(pane_id).unwrap().chat.pull_request_scope = scope;
        };
        let receive = |state: &mut AppState, number, created_at, status, cx: &mut Context<AppState>| {
            assert!(state.github_status.begin(&lookup, std::time::Duration::ZERO));
            state.apply_pull_request_result(&lookup, Ok(Some(PullRequest {
                number, title: "Feature".into(), state: status, created_at,
            })), cx);
        };
        let linked = |state: &AppState, id| state.pane_ref(id).unwrap().chat.pull_request.clone();
        record(state, 1, Some(scope.clone()));
        receive(state, 42, 99, PullRequestState::Open, cx);
        assert!(linked(state, 1).is_none(), "don't adopt a PR older than this chat's branch assignment");

        record(state, other, Some(scope));
        receive(state, 43, 110, PullRequestState::Open, cx);
        assert!(linked(state, 1).is_none());
        assert!(linked(state, other).is_none(), "don't guess when two chats worked on the branch");

        record(state, other, None);
        receive(state, 43, 110, PullRequestState::Draft, cx);
        assert_eq!(linked(state, 1), Some(ChatPullRequest::Linked(branch.pr_key(43))));
        assert!(linked(state, other).is_none());
        state.clear_chat_pull_request(1, cx);
        receive(state, 43, 110, PullRequestState::Merged, cx);
        assert_eq!(linked(state, 1), Some(ChatPullRequest::Dismissed(branch.pr_key(43))));
        receive(state, 44, 120, PullRequestState::Open, cx);
        assert_eq!(linked(state, 1), Some(ChatPullRequest::Linked(branch.pr_key(44))));
    });
}

#[test]
fn manual_pr_link_dialog_opens_and_cancels_without_changing_chat() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |state, window, cx| state.open_link_pull_request_dialog(1, window, cx));
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("link-pr-form").is_some());
    cx.simulate_keystrokes("escape");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("link-pr-form").is_none());
    assert!(state.read_with(&cx, |state, _| state.pane_ref(1).unwrap().chat.pull_request.is_none()));
}

#[test]
fn legacy_workspace_restores_terminal_splits_and_native_agent_draft() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let (split_id, chat_id) = cx.update_window_entity(&state, |state, window, cx| {
        state.split_pane(1, gpui::Axis::Horizontal, window, cx);
        let split_id = state.focused_pane_id.unwrap();
        state.create_new_session_in_project(0, window, cx);
        let chat_id = state.focused_pane_id.unwrap();
        let mut workspace = state.saved_workspace(cx);
        let sessions = &mut workspace.projects[0].sessions;
        sessions[0].kind = None;
        sessions[0].panes[0].draft = "echo left".into();
        sessions[0].panes[1].draft = "echo right".into();
        sessions[1].kind = None;
        let chat = sessions[1]
            .panes
            .iter_mut()
            .find(|pane| pane.id == chat_id)
            .unwrap();
        chat.one_mode = true;
        chat.chat_active = true;
        chat.agent_draft = "Unsent native prompt".into();
        let workspace = workspace_state::load_from_text(&serde_json::to_string(&workspace).unwrap());
        state.startup_loaded = false;
        state.settings.restore.agent_history = false;
        state.apply_saved_workspace(
            RestoreData {
                workspace,
                scrollbacks: HashMap::new(),
                transcripts: HashMap::new(),
            },
            cx,
        );
        (split_id, chat_id)
    });

    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-conversation-header").is_some());
    state.read_with(&cx, |state, cx| {
        assert_eq!(state.focused_pane_id, Some(chat_id));
        let pane = state.pane_ref(chat_id).unwrap();
        assert!(pane.chat.active);
        let input = pane.input_state.as_ref().unwrap().read(cx);
        assert_eq!(input.value().as_str(), "Unsent native prompt");
    });

    cx.update_window_entity(&state, |state, window, cx| {
        state.select_session(0, 0, window, cx);
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-conversation-header").is_none());
    state.read_with(&cx, |state, cx| {
        let session = state.active_session().unwrap();
        assert_eq!(session.panes.len(), 2);
        let tree = session.pane_tree.as_ref().unwrap();
        assert!(tree.contains(1) && tree.contains(split_id));
        for (id, draft) in [(1, "echo left"), (split_id, "echo right")] {
            let pane = state.pane_ref(id).unwrap();
            assert!(!pane.chat.active);
            let input = pane.input_state.as_ref().unwrap().read(cx);
            assert_eq!(input.value().as_str(), draft);
        }
        let saved = state.saved_workspace(cx);
        let sessions = &saved.projects[0].sessions;
        assert_eq!(sessions[0].kind, Some(SessionKind::Terminal));
        assert_eq!(sessions[1].kind, Some(SessionKind::Agent));
    });
}

#[test]
fn sidebar_show_more_reveals_the_rest_of_the_active_threads() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_theme_preference(ThemePreference::Light, Some(window), cx);
        for idx in 2..=17 {
            let title: SharedString = format!("Session {idx:02}: conversation title").into();
            s.projects[0].sessions.push(Session {
                kind: SessionKind::Terminal,
                id: idx,
                uid: paths::uid("s"),
                scratch_dir: None,
                title: title.clone(),
                display_title: title,
                logo: logos::default_logo(),
                pane_tree: None,
                maximized_pane_id: None,
                panes: Vec::new(),
                status: SessionStatus::Idle,
            });
        }
        s.rebuild_session_index();
        cx.notify();
    });
    cx.simulate_resize(size(px(1200.0), px(900.0)));
    cx.simulate_mouse_move(point(px(600.0), px(400.0)), None, Modifiers::none());
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    let more = cx.debug_bounds("sidebar-active-show-more").unwrap();
    let content = cx.debug_bounds("sidebar-reveal-content").unwrap();
    assert!((more.center().x - content.center().x).abs() <= px(1.0));
    assert!(cx.debug_bounds("session-row-2").is_none());
    cx.simulate_click(more.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, _| {
        let groups = s.sidebar_thread_groups();
        assert_eq!(groups.active.len(), 17);
        assert_eq!(groups.hidden_active, 0);
    });
    cx.simulate_mouse_move(more.center(), None, Modifiers::none());
    cx.simulate_event(gpui::ScrollEvent {
        position: more.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-3000.0))),
        ..Default::default()
    });
    cx.draw_frame().unwrap();
    let less = cx.debug_bounds("sidebar-active-show-more").unwrap();
    let content = cx.debug_bounds("sidebar-reveal-content").unwrap();
    assert!((less.center().x - content.center().x).abs() <= px(1.0));
    cx.simulate_click(less.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("session-row-2").is_none());
}

#[test]
fn sidebar_session_hover_card_tracks_rows_and_yields_to_actions() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |state, window, cx| {
        window.activate_window();
        state.set_theme_preference(ThemePreference::Dark, Some(window), cx);
        let cwd = state.agent_working_directory_ref(state.pane_ref(1).unwrap()).to_path_buf();
        state.git_snapshots.insert(cwd, git_workspace::GitWorkspaceSnapshot {
            current_branch: Some("feature/sidebar-hover".into()),
            ..Default::default()
        });
        let session = &mut state.projects[0].sessions[0];
        session.kind = SessionKind::Agent;
        session.panes[0].chat.set_prompt_title(session.title.to_string());
        session.panes[0].chat.selected_model = Some(agent_auth::AgentModel {
            provider: "anthropic".into(),
            id: "claude-sonnet-4-6".into(),
            backend: agent_auth::ModelBackend::Embedded,
        });
        state.projects[0].sessions.push(Session {
            kind: SessionKind::Terminal,
            id: 2,
            uid: paths::uid("s"),
            scratch_dir: None,
            title: "Settled terminal".into(),
            display_title: "Settled terminal".into(),
            logo: logos::default_logo(),
            pane_tree: None,
            maximized_pane_id: None,
            panes: Vec::new(),
            status: SessionStatus::Idle,
        });
        state.rebuild_session_index();
        state.settle_sidebar_thread(0, 1, cx);
    });
    cx.run_until_parked();
    assert!(cx.update(|window, _| window.is_window_active()));
    cx.draw_frame().unwrap();
    let agent = cx.debug_bounds("session-row-1").unwrap();
    let inside = point(agent.left() + px(20.0), agent.center().y);
    cx.simulate_mouse_move(inside, None, Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar-thread-tooltip").is_none());
    cx.background_executor.advance_clock(SIDEBAR_TOOLTIP_HOVER);
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    let preview = cx.debug_bounds("sidebar-thread-tooltip").unwrap();
    assert!(preview.left() >= agent.right());
    assert!((preview.top() - agent.top()).abs() <= px(1.0));
    assert!(cx.debug_bounds("sidebar-thread-tooltip-branch").is_some());
    assert!(cx.debug_bounds("sidebar-thread-tooltip-model").is_some());
    if let Some(dir) = std::env::var_os("SHOB_SIDEBAR_SCREENSHOT_DIR") {
        let path = PathBuf::from(dir).join("session-hover.png");
        cx.update(|window, _| window.render_to_image().unwrap().save(path).unwrap());
    }

    let actions = cx.debug_bounds("sidebar-thread-menu").unwrap();
    cx.simulate_mouse_move(actions.center(), None, Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar-thread-tooltip").is_none());
    assert!(cx.debug_bounds("sidebar-tooltip").is_some());
    cx.simulate_mouse_move(inside, None, Modifiers::none());
    cx.background_executor.advance_clock(SIDEBAR_TOOLTIP_GRACE);
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar-thread-tooltip-model").is_some());

    let terminal = cx.debug_bounds("session-row-2").unwrap();
    cx.simulate_mouse_move(point(terminal.left() + px(20.0), terminal.center().y), None, Modifiers::none());
    cx.draw_frame().unwrap();
    let preview = cx.debug_bounds("sidebar-thread-tooltip").unwrap();
    assert!(preview.left() >= terminal.right());
    assert!(preview.top() > agent.bottom());
    assert!(cx.debug_bounds("sidebar-thread-tooltip-model").is_none());
    cx.simulate_mouse_move(point(px(600.0), px(400.0)), None, Modifiers::none());
    cx.background_executor.advance_clock(SIDEBAR_TOOLTIP_GRACE);
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar-thread-tooltip").is_none());
}

#[cfg(unix)]
#[test]
fn empty_status_batch_does_not_invalidate_the_root() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    assert!(STATUS_BUS.is_some());
    cx.draw_commands();
    let before = APP_ROOT_RENDERS.with(|count| count.get());
    cx.update_window_entity(&state, |state, _, cx| state.apply_status_events(Vec::new(), cx));
    cx.draw_commands();
    assert_eq!(APP_ROOT_RENDERS.with(|count| count.get()), before);
}

#[test]
fn empty_closed_sidebar_search_does_not_invalidate_the_root() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.draw_commands();
    let before = APP_ROOT_RENDERS.with(|count| count.get());
    cx.update_window_entity(&state, |state, window, cx| state.close_sidebar_search(window, cx));
    cx.draw_commands();
    assert_eq!(APP_ROOT_RENDERS.with(|count| count.get()), before);
}
