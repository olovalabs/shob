#[test]
fn branch_picker_switches_branches_and_jumps_worktrees() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("branch-repo");
    let wt_root = temp.path().join("worktrees");
    init_test_git_repo(&repo, "main");
    test_git(&repo, &["branch", "feat/test"]);
    let wt = git_workspace::create_worktree(&repo, &wt_root, Some("main")).unwrap();

    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);

    cx.update_window_entity(&state, |s, window, cx| {
        s.projects[0].path = repo.clone();
        s.projects[0].name = SharedString::from("branch-repo");
        s.set_chat_mode(pane_id, true, window, cx);
        s.projects[0].sessions[0].kind = SessionKind::Agent;
        s.palette_scheme = PaletteScheme::MidnightGarden;
        s.theme_preference = ThemePreference::Dark;
        s.apply_theme_preference(Some(window), cx);
        if let Some(pane) = s.pane_mut(pane_id) {
            pane.pid = None;
            pane.cwd = Some(repo.clone());
        }
        s.schedule_git_refresh(repo.clone(), cx);
        cx.notify();
    });
    cx.run_until_parked();
    cx.draw_frame().unwrap();

    let settings = cx.debug_bounds("agent-workspace-selector").unwrap();
    cx.simulate_click(settings.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let branch_btn = cx.debug_bounds("agent-branch-selector").unwrap();
    cx.simulate_click(branch_btn.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-branch-menu").is_some());
    assert!(cx.debug_bounds("agent-branch-search").is_some());

    cx.simulate_input("feat/test");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("branch-option-1").is_none());
    let feat_btn = cx.debug_bounds("branch-option-0").unwrap();
    cx.simulate_click(feat_btn.center(), Modifiers::none());
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert_eq!(
        git_workspace::detect_git_branch(&repo).as_deref(),
        Some("feat/test")
    );

    // Open branch picker again and select the branch checked out in the worktree -> switches workspace!
    let settings = cx.debug_bounds("agent-workspace-selector").unwrap();
    cx.simulate_click(settings.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let branch_btn = cx.debug_bounds("agent-branch-selector").unwrap();
    cx.simulate_click(branch_btn.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    cx.update_window_entity(&state, |s, window, cx| {
        let pane = s.pane_ref(pane_id).unwrap();
        assert!(pane.branch_picker.is_some());
        pane.input_state
            .as_ref()
            .unwrap()
            .update(cx, |input, cx| input.focus(window, cx));
    });
    cx.draw_frame().unwrap();
    let search = cx.debug_bounds("agent-branch-search").unwrap();
    cx.simulate_click(
        point(search.left() + px(3.0), search.center().y),
        Modifiers::none(),
    );
    cx.draw_frame().unwrap();
    cx.simulate_input(wt.branch.as_deref().unwrap());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("branch-option-1").is_none());
    let search = cx.debug_bounds("agent-branch-search").unwrap();
    cx.simulate_click(
        point(search.left() + px(24.0), search.center().y),
        Modifiers::none(),
    );
    cx.simulate_input("x");
    state.read_with(&cx, |s, cx| {
        let picker = s.pane_ref(pane_id).unwrap().branch_picker.as_ref().unwrap();
        assert_eq!(
            picker.input.read(cx).value().as_str(),
            format!("x{}", wt.branch.as_deref().unwrap())
        );
    });
    cx.simulate_keystrokes("backspace");
    cx.draw_frame().unwrap();
    let wt_branch_btn = cx.debug_bounds("branch-option-0").unwrap();
    cx.simulate_click(wt_branch_btn.center(), Modifiers::none());
    cx.run_until_parked();
    cx.draw_frame().unwrap();

    state.read_with(&cx, |s, _| {
        let pane = s.pane_ref(pane_id).unwrap();
        assert_eq!(
            pane.chat
                .workspace_override
                .as_deref()
                .map(|p| git_workspace::paths_equal(p, &wt.path)),
            Some(true)
        );
    });
}

#[test]
fn sidebar_thread_sections_prioritize_snooze_settle_and_archive() {
    let now = 1_000_000;
    assert_eq!(
        SidebarThreadState::default().section(now),
        Some(SidebarSection::Active)
    );
    assert_eq!(
        SidebarThreadState {
            pinned: true,
            ..Default::default()
        }
        .section(now),
        Some(SidebarSection::Pinned)
    );
    assert_eq!(
        SidebarThreadState {
            settled: true,
            ..Default::default()
        }
        .section(now),
        Some(SidebarSection::Settled)
    );
    assert_eq!(
        SidebarThreadState {
            snoozed_until_ms: Some(now + 1),
            settled: true,
            ..Default::default()
        }
        .section(now),
        Some(SidebarSection::Snoozed)
    );
    assert_eq!(
        SidebarThreadState {
            archived: true,
            pinned: true,
            ..Default::default()
        }
        .section(now),
        None
    );
    assert_eq!(sidebar_relative_time(now, now - 5 * 60_000), "5m");
    assert!(sidebar_matches("build", "Rebuild the parser"));
}

#[test]
fn system_monitor_button_toggles_live_panel() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.draw_frame().unwrap();
    let button = cx.debug_bounds("system-monitor").unwrap();
    cx.simulate_click(button.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(state.read_with(&cx, |state, _| state.system_monitor_open));
    assert!(cx.debug_bounds("system-monitor-panel").is_some());
    #[cfg(target_os = "linux")]
    {
        let down = cx.debug_bounds("volume-down").unwrap();
        let up = cx.debug_bounds("volume-up").unwrap();
        cx.simulate_click(down.center(), Modifiers::none());
        cx.draw_frame().unwrap();
        assert_eq!(state.read_with(&cx, |state, _| state.saved_settings().app_volume), 95);
        cx.simulate_click(up.center(), Modifiers::none());
        cx.draw_frame().unwrap();
        assert_eq!(state.read_with(&cx, |state, cx| state.volume_slider.read(cx).value().end()), 100.);
    }
    cx.simulate_click(button.center(), Modifiers::none());
    assert!(!state.read_with(&cx, |state, _| state.system_monitor_open));
}

#[test]
fn sidebar_quick_settle_moves_active_thread_to_settled() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |state, _, cx| {
        state.settings.sidebar.layout = settings::SidebarLayout::ProjectFolders;
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar-thread-status").is_some());
    assert!(cx.debug_bounds("sidebar-quick-settle").is_none());

    let row = cx.debug_bounds("session-row-1").unwrap();
    cx.simulate_mouse_move(row.center(), None, Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar-thread-status").is_none());
    let logo = cx.debug_bounds("sidebar-thread-logo").unwrap();
    let settle = cx.debug_bounds("sidebar-quick-settle").unwrap();
    let menu = cx.debug_bounds("sidebar-thread-menu").unwrap();
    assert!(logo.right() <= settle.left());
    assert!(settle.right() <= menu.left());
    assert!(row.contains(&logo.center()));
    assert!(row.contains(&settle.center()));
    assert!(row.contains(&menu.center()));

    cx.simulate_click(settle.center(), Modifiers::none());
    state.read_with(&cx, |state, _| {
        let uid = &state.projects[0].sessions[0].uid;
        assert!(state.sidebar_thread_state(uid).settled);
        assert!(state.settings.sidebar.settled_expanded);
        let groups = state.sidebar_thread_groups();
        assert!(groups.active.is_empty());
        assert_eq!(groups.settled.len(), 1);
    });
}

#[test]
fn sidebar_working_section_counts_and_keeps_active_when_collapsed() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |state, _, cx| {
        state.settings.sidebar.working_expanded = true;
        state.projects[0].sessions[0].status = SessionStatus::Working;
        let title: SharedString = "Other running task".into();
        state.projects[0].sessions.push(Session {
            kind: SessionKind::Terminal,
            id: 999,
            uid: "working-test".into(),
            scratch_dir: None,
            title: title.clone(),
            display_title: title,
            logo: logos::default_logo(),
            pane_tree: None,
            maximized_pane_id: None,
            panes: Vec::new(),
            status: SessionStatus::Working,
        });
        let groups = state.sidebar_thread_groups();
        assert_eq!(groups.working_count, 2);
        assert_eq!(groups.working.len(), 2);
        assert!(groups.active.is_empty());
        cx.notify();
    });
    cx.draw_frame().unwrap();
    cx.background_executor.advance_clock(SIDEBAR_ROW_MOTION);
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("session-row-999").is_some());
    let toggle = cx.debug_bounds("sidebar-working-toggle").unwrap();
    cx.simulate_click(toggle.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    cx.background_executor.advance_clock(SIDEBAR_ROW_MOTION);
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("session-row-999").is_none());
    assert!(cx.debug_bounds("session-row-1").is_some());
    assert!(!state.read_with(&cx, |state, _| state.settings.sidebar.working_expanded));
}

#[test]
fn sidebar_new_button_chooses_project_before_creating_thread() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |state, window, cx| {
        state.projects.push(Project {
            id: 2,
            name: "Second project".into(),
            path: state.projects[0].path.join("second"),
            projectless: false,
            sessions: Vec::new(),
            active_session_idx: 0,
            expanded: false,
            visible_session_count: SIDEBAR_ACTIVE_INITIAL_COUNT,
        });
        state.next_id = 3;
        state.theme_preference = ThemePreference::Dark;
        state.apply_theme_preference(Some(window), cx);
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar-new-thread").is_some());
    assert!(cx.debug_bounds("sidebar-search-field").is_some());
    assert!(cx.debug_bounds("sidebar-footer").is_some());
    let new_thread = cx.debug_bounds("sidebar-new-thread").unwrap();
    cx.simulate_click(new_thread.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    if let Some(path) = std::env::var_os("SHOB_PROJECT_PICKER_SCREENSHOT") {
        cx.update(|window, _| {
            window.render_to_image().unwrap().save(PathBuf::from(path)).unwrap();
        });
    }
    let close = cx.debug_bounds("new-session-project-close").unwrap();
    cx.simulate_click(close.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("new-session-project-modal").is_none());
    cx.simulate_click(new_thread.center(), Modifiers::none());
    cx.draw_frame().unwrap();

    cx.simulate_resize(size(px(360.0), px(260.0)));
    cx.draw_frame().unwrap();
    let modal = cx.debug_bounds("new-session-project-modal").unwrap();
    let hints = cx.debug_bounds("new-session-project-hints").unwrap();
    assert!(modal.right() <= px(360.0) && modal.bottom() <= px(260.0));
    assert!((modal.center().x - px(180.0)).abs() <= px(1.0));
    assert!(modal.origin.y >= px(16.0) && modal.origin.y <= px(32.0));
    assert!(modal.contains(&hints.center()));
    cx.simulate_click(hints.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("new-session-project-modal").is_some());
    assert_eq!(
        state.read_with(&cx, |state, _| state.projects[0].sessions.len()),
        1
    );
    cx.simulate_keystrokes("enter");
    assert_eq!(
        state.read_with(&cx, |state, _| state.projects[0].sessions.len()),
        2
    );
    cx.simulate_resize(size(px(1200.0), px(780.0)));
    let (draft_id, pane_id) = cx.update_window_entity(&state, |state, window, cx| {
        let draft_id = state.active_session().unwrap().id;
        let pane_id = state.focused_pane_id.unwrap();
        let input = state.pane_ref(pane_id).unwrap().input_state.as_ref().unwrap();
        set_input_text(input, "unsent prompt".into(), window, cx);
        state.poll_sessions_status_with(&HashMap::new(), cx);
        state.select_session(0, 0, window, cx);
        state.settings.sidebar.project_scope = Some(state.projects[0].path.clone());
        cx.notify();
        (draft_id, pane_id)
    });
    let new_local_thread = |cx: &mut gpui::VisualTestContext| {
        cx.draw_frame().unwrap();
        let new_thread = cx.debug_bounds("sidebar-new-thread").unwrap();
        cx.simulate_click(
            new_thread.center(),
            Modifiers {
                shift: true,
                ..Modifiers::none()
            },
        );
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("new-session-project-modal").is_some());
        cx.simulate_keystrokes("enter");
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("new-session-project-modal").is_none());
    };
    new_local_thread(&mut cx);
    cx.update_window_entity(&state, |state, _, cx| {
        assert_eq!(state.projects[0].sessions.len(), 2);
        assert_eq!(state.active_session().unwrap().id, draft_id);
        assert_eq!(state.focused_pane_id, Some(pane_id));
        let pane = state.pane_mut(pane_id).unwrap();
        assert_eq!(
            pane.input_state.as_ref().unwrap().read(cx).value(),
            "unsent prompt"
        );
        pane.chat.messages.push(Arc::new(ChatMessage::new(
            ChatRole::User,
            "sent prompt".into(),
        )));
    });
    new_local_thread(&mut cx);
    state.read_with(&cx, |state, _| {
        assert_eq!(state.projects[0].sessions.len(), 3);
        assert_ne!(state.active_session().unwrap().id, draft_id);
    });
}

#[test]
fn sidebar_new_projectless_sessions_use_separate_workspaces_and_restore() {
    let scratch = tempfile::tempdir().unwrap();
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |state, _, cx| {
        state.scratch_dir = scratch.path().join("scratch");
        state.settings.sidebar.project_scope = Some(state.projects[0].path.clone());
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let new_thread = cx.debug_bounds("sidebar-new-thread").unwrap();
    cx.simulate_click(new_thread.center(), Modifiers::none());
    cx.simulate_input("NO PRO");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("new-session-no-project").is_some());
    cx.update_window_entity(&state, |state, window, cx| {
        state.choose_new_session_target(NewSessionTarget::NoProject, window, cx);
        state.choose_new_session_target(NewSessionTarget::NoProject, window, cx);
    });
    cx.run_until_parked();
    let (chat_uid, chat_dir) = state.read_with(&cx, |state, _| {
        assert_eq!(state.projects[0].sessions.len(), 1);
        assert!(state.settings.sidebar.project_scope.is_none());
        let chat = state.active_session().unwrap();
        let pane = state.one_mode_pane(chat).unwrap();
        assert_eq!(chat.kind, SessionKind::Agent);
        assert!(pane.chat.active);
        (chat.uid.clone(), state.agent_working_directory(pane))
    });

    cx.draw_frame().unwrap();
    let new_thread = cx.debug_bounds("sidebar-new-thread").unwrap();
    cx.simulate_click(new_thread.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    cx.simulate_input("TERMINAL");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("new-session-terminal").is_some());
    assert!(cx.debug_bounds("new-session-no-project").is_none());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    state.read_with(&cx, |state, _| {
        assert_eq!(
            state.sidebar_project_picker.as_ref().map(|picker| picker.mode),
            Some(SidebarProjectPickerMode::TerminalProject { reuse_existing: false }),
        );
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("terminal-project-modal").is_some());
    cx.simulate_input("scratch");
    cx.draw_frame().unwrap();
    let scratch_option = cx.debug_bounds("new-scratch-terminal").unwrap();
    cx.simulate_click(scratch_option.center(), Modifiers::none());
    cx.run_until_parked();
    let (terminal_uid, terminal_dir, saved) = cx.update_window_entity(&state, |state, window, cx| {
        let terminal = state.active_session().unwrap();
        assert_eq!(terminal.kind, SessionKind::Terminal);
        assert!(!terminal.panes[0].chat.active);
        let terminal_uid = terminal.uid.clone();
        let terminal_dir = state.pane_cwd_path(&terminal.panes[0]).unwrap();
        let pane_id = terminal.panes[0].id;
        state.split_pane(pane_id, gpui::Axis::Horizontal, window, cx);
        (terminal_uid, terminal_dir, state.saved_workspace(cx))
    });
    assert_eq!(chat_dir, scratch.path().join("scratch").join(&chat_uid));
    assert_eq!(terminal_dir, scratch.path().join("scratch").join(&terminal_uid));
    assert_ne!(chat_dir, terminal_dir);
    assert!(chat_dir.is_dir() && terminal_dir.is_dir());

    let workspace = workspace_state::load_from_text(&serde_json::to_string(&saved).unwrap());
    cx.update_window_entity(&state, |state, _, cx| {
        state.startup_loaded = false;
        state.apply_saved_workspace(
            RestoreData {
                workspace,
                scrollbacks: HashMap::new(),
                transcripts: HashMap::new(),
            },
            cx,
        );
    });
    cx.draw_frame().unwrap();
    state.read_with(&cx, |state, _| {
        let project = state.active_project().unwrap();
        assert!(project.projectless);
        let [chat, terminal] = project.sessions.as_slice() else {
            panic!("expected one chat and one terminal session without a project");
        };
        assert_eq!(chat.uid, chat_uid);
        assert_eq!(chat.kind, SessionKind::Agent);
        let pane = state.one_mode_pane(chat).unwrap();
        assert_eq!(state.agent_working_directory(pane), chat_dir);
        assert_eq!(state.active_session().unwrap().uid, terminal_uid);
        assert_eq!(terminal.kind, SessionKind::Terminal);
        assert_eq!(terminal.panes.len(), 2);
        assert!(
            terminal
                .panes
                .iter()
                .all(|pane| state.pane_cwd_ref(pane) == Some(terminal_dir.as_path()))
        );
    });
    cx.update_window_entity(&state, |state, window, cx| {
        state.choose_new_session_target(NewSessionTarget::NoProject, window, cx);
        assert_eq!(state.active_project().unwrap().sessions.len(), 2);
        assert_eq!(state.active_session().unwrap().uid, chat_uid);
    });
}

#[test]
fn sidebar_always_reveals_the_active_route() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |state, _, cx| {
        let uid = state.projects[0].sessions[0].uid.clone();
        state.settings.sidebar.project_scope = Some(PathBuf::from("/not-this-project"));
        state.settings.sidebar.settled_expanded = false;
        state.sidebar_threads.insert(
            uid,
            SidebarThreadState {
                settled: true,
                archived: true,
                ..Default::default()
            },
        );
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("session-row-1").is_some());
}

#[test]
fn sidebar_snooze_orders_deadlines_without_losing_working_or_pinned_placement() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |state, window, cx| {
        state.settings.sidebar.layout = settings::SidebarLayout::Inbox;
        state.create_project_session(0, SessionKind::Terminal, window, cx);
        state.create_project_session(0, SessionKind::Terminal, window, cx);
        for session in &mut state.projects[0].sessions {
            session.status = SessionStatus::Working;
        }
        state.toggle_sidebar_thread_pin(0, 0, cx);
        let uid = state.projects[0].sessions[0].uid.clone();
        let pin_order = state.sidebar_thread_state(&uid).pin_order;
        let groups = state.sidebar_thread_groups();
        assert_eq!(groups.pinned[0].session_idx, 0);
        assert_eq!(groups.working_count, 2);

        state.snooze_sidebar_thread(0, 0, u64::MAX - 1, cx);
        state.snooze_sidebar_thread(0, 1, u64::MAX - 2, cx);
        state.snooze_sidebar_thread(0, 2, u64::MAX, cx);
        let groups = state.sidebar_thread_groups();
        assert!(groups.pinned.is_empty());
        assert!(groups.working.is_empty());
        assert_eq!(groups.working_count, 0);
        assert_eq!(
            groups.snoozed.iter().map(|row| row.session_idx).collect::<Vec<_>>(),
            [1, 0, 2]
        );
        let saved = state.saved_workspace(cx);
        let pinned = saved.threads.iter().find(|thread| thread.session_uid == uid).unwrap();
        assert_eq!(pinned.snoozed_until_ms, Some(u64::MAX - 1));
        assert_eq!(pinned.pin_order, pin_order);

        state.wake_sidebar_thread(0, 0, cx);
        let groups = state.sidebar_thread_groups();
        assert_eq!(groups.pinned[0].session_idx, 0);
        assert_eq!(state.sidebar_thread_state(&uid).pin_order, pin_order);
        assert_eq!(state.projects[0].sessions[0].status, SessionStatus::Working);
    });
}

#[test]
fn sidebar_snooze_poll_wakes_on_deadline_or_new_attention_without_reordering_settled() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |state, _, cx| {
        let uid = state.projects[0].sessions[0].uid.clone();
        let pane_id = state.projects[0].sessions[0].panes[0].id;
        let foregrounds = HashMap::new();
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.active = true;
        chat.running = true;
        chat.status = SessionStatus::Working;
        state.poll_sessions_status_with(&foregrounds, cx);
        state.settle_sidebar_thread(0, 0, cx);
        let settled_at = state.sidebar_thread_state(&uid).parked_at_ms;

        state.snooze_sidebar_thread(0, 0, u64::MAX, cx);
        state.poll_sessions_status_with(&foregrounds, cx);
        assert_eq!(state.projects[0].sessions[0].status, SessionStatus::Working);
        assert_eq!(state.sidebar_thread_groups().snoozed[0].session_idx, 0);

        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.running = false;
        chat.status = SessionStatus::Done;
        state.poll_sessions_status_with(&foregrounds, cx);
        assert_eq!(state.sidebar_thread_state(&uid).snoozed_until_ms, Some(u64::MAX));

        state.pane_mut(pane_id).unwrap().chat.status = SessionStatus::Error;
        state.poll_sessions_status_with(&foregrounds, cx);
        assert_eq!(state.sidebar_thread_groups().settled[0].session_idx, 0);
        assert_eq!(state.sidebar_thread_state(&uid).snoozed_until_ms, None);

        state.snooze_sidebar_thread(0, 0, u64::MAX, cx);
        state.poll_sessions_status_with(&foregrounds, cx);
        assert_eq!(state.sidebar_thread_state(&uid).snoozed_until_ms, Some(u64::MAX));

        state.snooze_sidebar_thread(0, 0, 1, cx);
        state.poll_sessions_status_with(&foregrounds, cx);
        let saved = state.saved_workspace(cx);
        let settled = saved.threads.iter().find(|thread| thread.session_uid == uid).unwrap();
        assert!(settled.settled);
        assert_eq!(settled.parked_at_ms, settled_at);
        assert_eq!(settled.snoozed_until_ms, None);

        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.running = true;
        chat.status = SessionStatus::Working;
        state.poll_sessions_status_with(&foregrounds, cx);
        state.snooze_sidebar_thread(0, 0, u64::MAX, cx);
        state.pane_mut(pane_id).unwrap().chat.status = SessionStatus::Blocked;
        state.poll_sessions_status_with(&foregrounds, cx);
        assert_eq!(state.sidebar_thread_groups().settled[0].session_idx, 0);
        state.snooze_sidebar_thread(0, 0, u64::MAX, cx);
        assert_eq!(state.sidebar_thread_state(&uid).snoozed_until_ms, None);

        let pane = state.pane_mut(pane_id).unwrap();
        pane.chat.active = false;
        pane.chat.running = false;
        pane.native_status = Some(SessionStatus::Working);
        pane.poll_cache = None;
        state.poll_sessions_status_with(&foregrounds, cx);
        state.snooze_sidebar_thread(0, 0, u64::MAX, cx);
        let pane = state.pane_mut(pane_id).unwrap();
        pane.native_status = Some(SessionStatus::Blocked);
        pane.poll_cache = None;
        state.poll_sessions_status_with(&foregrounds, cx);
        assert_eq!(state.projects[0].sessions[0].status, SessionStatus::Blocked);
        assert_eq!(state.sidebar_thread_groups().settled[0].session_idx, 0);
    });
}

#[test]
fn sidebar_snooze_survives_local_commands_and_unsent_queued_prompts() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.draw_frame().unwrap();
    cx.update_window_entity(&state, |state, window, cx| {
        let uid = state.projects[0].sessions[0].uid.clone();
        let pane_id = state.projects[0].sessions[0].panes[0].id;
        state.set_chat_mode(pane_id, true, window, cx);
        state.snooze_sidebar_thread(0, 0, u64::MAX, cx);
        let input = state.pane_ref(pane_id).unwrap().input_state.clone().unwrap();
        input.update(cx, |input, cx| input.set_value("/version", window, cx));
        state.submit_agent_prompt(pane_id, window, cx);
        assert_eq!(state.sidebar_thread_state(&uid).snoozed_until_ms, Some(u64::MAX));

        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.running = true;
        chat.selected_model = None;
        input.update(cx, |input, cx| input.set_value("Try the follow-up", window, cx));
        state.submit_agent_prompt(pane_id, window, cx);
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        assert_eq!(chat.follow_ups.front().map(String::as_str), Some("Try the follow-up"));
        chat.running = false;
        assert_eq!(state.sidebar_thread_state(&uid).snoozed_until_ms, Some(u64::MAX));

        state.send_queued_follow_up(pane_id, cx);
        let chat = &state.pane_ref(pane_id).unwrap().chat;
        assert!(chat.follow_ups_paused);
        assert_eq!(chat.follow_ups.front().map(String::as_str), Some("Try the follow-up"));
        assert_eq!(state.sidebar_thread_state(&uid).snoozed_until_ms, Some(u64::MAX));
    });
}
