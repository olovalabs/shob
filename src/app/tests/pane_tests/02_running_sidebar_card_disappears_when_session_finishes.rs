#[test]
fn running_sidebar_card_disappears_when_session_finishes() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);
    cx.draw_frame().expect("initial frame");
    assert!(cx.debug_bounds("sidebar-working-toggle").is_none());

    cx.update_window_entity(&app_state, |state, _, cx| {
        state.projects[0].sessions[0].status = SessionStatus::Working;
        cx.notify();
    });
    cx.draw_frame().expect("running frame");
    assert!(cx.debug_bounds("sidebar-working-toggle").is_some());

    cx.update_window_entity(&app_state, |state, _, cx| {
        state.projects[0].sessions[0].status = SessionStatus::Done;
        cx.notify();
    });
    cx.draw_frame().expect("completed frame");
    assert!(cx.debug_bounds("sidebar-working-toggle").is_none());
    assert!(cx.debug_bounds("session-row-1").is_some());
}

#[test]
#[ignore = "requires GPUI_A11Y_ACTIVE=1"]
fn desktop_accessibility_tree_sidebar_rows_and_attention() {
    use resize_tests::{desktop_accessibility_tree, press_accessible_control};

    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    desktop_accessibility_tree(&mut cx);
    cx.update_window_entity(&state, |state, _, cx| {
        let project = &mut state.projects[0];
        state.settings.sidebar.project_scope = Some(project.path.clone());
        state.settings.sidebar.layout = settings::SidebarLayout::Inbox;
        project.sessions.push(Session {
            id: 2,
            uid: paths::uid("s"),
            kind: SessionKind::Terminal,
            title: "Release notes".into(),
            display_title: "Release notes".into(),
            scratch_dir: None,
            logo: logos::default_logo(),
            pane_tree: None,
            maximized_pane_id: None,
            panes: Vec::new(),
            status: SessionStatus::Blocked,
        });
        state.rebuild_session_index();
        state.pending_alerts.push(attention::AppAlert {
            pane_id: 1,
            kind: attention::AlertKind::Blocked,
            name: "Agent".into(),
            place: "shob · Release notes".into(),
            looking: true,
        });
        cx.notify();
    });

    let tree = desktop_accessibility_tree(&mut cx);
    let nodes = tree["nodes"].as_object().unwrap();
    let release = nodes
        .values()
        .find(|node| node["aria"]["label"] == "Release notes")
        .unwrap();
    assert_eq!(release["aria"]["role"], "Button");
    assert_eq!(release["aria"]["description"], "shob, blocked");
    assert_eq!(release["aria"]["selected"], false);
    let actions = release["aria"]["on_action"].as_array().unwrap();
    assert!(actions.iter().any(|action| action == "Focus"));
    assert!(actions.iter().any(|action| action == "Click"));
    assert!(nodes.values().any(|node| node["aria"]["label"] == "Projects: shob"));
    assert!(
        nodes.values().any(|node| {
            node["aria"]["role"] == "Status"
                && node["aria"]["label"] == "shob · Release notes needs attention."
        }),
        "attention status nodes: {:?}",
        nodes.values().filter(|node| node["aria"]["role"] == "Status").collect::<Vec<_>>(),
    );

    cx.update_window_entity(&state, |state, _, cx| {
        state.settings.sidebar.layout = settings::SidebarLayout::ProjectFolders;
        state.projects[0].sessions[1].status = SessionStatus::Done;
        state.pending_alerts.push(attention::AppAlert {
            pane_id: 1,
            kind: attention::AlertKind::Done,
            name: "Agent".into(),
            place: "shob · Release notes".into(),
            looking: false,
        });
        cx.notify();
    });
    let tree = desktop_accessibility_tree(&mut cx);
    let nodes = tree["nodes"].as_object().unwrap();
    assert!(nodes.values().any(|node| {
        node["aria"]["label"] == "Release notes" && node["aria"]["description"] == "shob, done"
    }));
    assert!(nodes.values().any(|node| {
        node["aria"]["role"] == "Status"
            && node["aria"]["label"] == "shob · Release notes finished."
    }));
    cx.background_executor.advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();

    cx.update_window_entity(&state, |state, window, cx| {
        state.open_sidebar_search(window, cx);
    });
    cx.simulate_input("Release notes");
    let tree = desktop_accessibility_tree(&mut cx);
    let nodes = tree["nodes"].as_object().unwrap();
    assert!(nodes.values().any(|node| {
        node["aria"]["label"] == "Release notes"
            && node["aria"]["description"] == "shob, done, search result"
    }));
    assert!(!nodes.values().any(|node| {
        node["aria"]["role"] == "Status" && node["aria"]["label"].as_str().is_some()
    }));

    cx.update_window_entity(&state, |state, window, cx| {
        state.focus_sidebar_row(SidebarNavKey::Thread(2), window, cx);
    });
    let tree = desktop_accessibility_tree(&mut cx);
    let focus = tree["gpui_focus"].as_str().unwrap();
    assert_eq!(tree["nodes"][focus]["aria"]["label"], "Release notes");
    press_accessible_control(&mut cx);
    state.read_with(&cx, |state, _| {
        assert_eq!(state.active_session().unwrap().id, 2);
    });
    let tree = desktop_accessibility_tree(&mut cx);
    assert!(tree["nodes"].as_object().unwrap().values().any(|node| {
        node["aria"]["label"] == "Release notes" && node["aria"]["selected"] == true
    }));
}

#[test]
fn sidebar_project_rail_switches_sessions_and_preserves_inbox_scope() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let dir = tempfile::tempdir().unwrap();
    let other = dir.path().join("Design");
    std::fs::create_dir(&other).unwrap();
    cx.update_window_entity(&state, |s, window, cx| {
        s.settings.sidebar.layout = settings::SidebarLayout::ProjectRail;
        s.settings.sidebar.project_scope = Some(s.projects[0].path.clone());
        s.open_project_path(other.clone(), window, cx);
        s.projects[0].sessions[0].status = SessionStatus::Blocked;
        s.sidebar_width = SIDEBAR_MIN_WIDTH;
    });
    cx.simulate_resize(size(px(960.), px(640.)));
    cx.draw_frame().unwrap();
    let first = cx.debug_bounds("sidebar-rail-project-1").unwrap();
    let second = cx.debug_bounds("sidebar-rail-project-2").unwrap();
    let add = cx.debug_bounds("sidebar-rail-add").unwrap();
    let header = cx.debug_bounds("sidebar-rail-header").unwrap();
    let rail = cx.debug_bounds("sidebar-project-rail").unwrap();
    let sidebar = cx.debug_bounds("sidebar-actions").unwrap();
    assert_eq!(rail.top(), sidebar.top() + SIDEBAR_CHROME_HEIGHT);
    assert_eq!(header.top(), rail.top());
    assert!(first.bottom() <= second.top() && second.bottom() <= add.top());
    assert!(first.right() <= header.left());
    assert!(cx.debug_bounds("sidebar-rail-status-1").is_some());
    assert!(cx.debug_bounds("sidebar-project-filter").is_none());
    assert!(cx.debug_bounds("session-row-1").is_none());
    assert!(cx.debug_bounds("session-row-2").is_some());

    cx.simulate_click(first.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("session-row-1").is_some());
    assert!(cx.debug_bounds("session-row-2").is_none());
    let new = cx.debug_bounds("sidebar-rail-new-session").unwrap();
    cx.simulate_click(new.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("new-session-project-modal").is_some());
    assert_eq!(state.read_with(&cx, |s, _| s.projects[0].sessions.len()), 1);
    cx.simulate_keystrokes("enter");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("new-session-project-modal").is_none());
    cx.background_executor.advance_clock(SIDEBAR_ROW_MOTION);
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    let created = state.read_with(&cx, |s, _| {
        assert_eq!(s.active_project_idx, 0);
        assert_eq!(s.projects[0].sessions.len(), 2);
        assert_eq!(s.projects[1].sessions.len(), 1);
        let id = s.active_session().unwrap().id;
        assert!(s.sidebar_row_bounds(SidebarNavKey::Thread(id)).is_some());
        id
    });
    if let Some(dir) = std::env::var_os("SHOB_SETTINGS_SCREENSHOT_DIR") {
        let path = PathBuf::from(dir).join("project-rail.png");
        cx.update(|window, _| window.render_to_image().unwrap().save(path).unwrap());
    }

    cx.simulate_click(second.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, cx| {
        assert_eq!(s.active_session().unwrap().id, 2);
        assert_eq!(s.saved_workspace(cx).active_project.as_ref(), Some(&other));
        assert_eq!(s.settings.sidebar.project_scope.as_ref(), Some(&s.projects[0].path));
    });
    cx.update_window_entity(&state, |s, window, cx| {
        s.open_sidebar_project_picker(SidebarProjectPickerMode::Scope, window, cx);
    });
    cx.draw_frame().unwrap();
    cx.simulate_input("shob");
    cx.simulate_keystrokes("enter");
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, _| {
        assert_eq!(s.active_session().unwrap().id, created);
        assert!(s.sidebar_project_picker.is_none());
    });
}

#[test]
fn sidebar_renders_collapsed_and_expanded_projects() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);
    cx.draw_frame().expect("initial frame");

    let dir = scratch_project_dir("shob-multi-project-collapse");
    cx.update_window_entity(&app_state, |state, window, cx| {
        state.settings.sidebar.layout = settings::SidebarLayout::ProjectFolders;
        state.open_project_path(dir, window, cx);
        let pane_id = state.focused_pane_id.unwrap();
        state.pane_mut(pane_id).unwrap().chat.set_agent_title("Review project".into());
        state.sync_session_title(pane_id);
    });
    cx.draw_frame().expect("frame with two expanded projects");

    let folder = cx.debug_bounds("sidebar-project-folder-1").unwrap();
    cx.simulate_mouse_move(folder.center(), None, Modifiers::none());
    cx.draw_frame().unwrap();
    let plus = cx.debug_bounds("sidebar-folder-new-1").unwrap();
    cx.simulate_click(plus.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("new-session-project-modal").is_some());
    cx.simulate_keystrokes("escape");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("new-session-project-modal").is_none());
    app_state.read_with(&cx, |s, _| {
        assert_eq!(s.active_project_idx, 1);
        assert_eq!(s.projects[0].sessions.len(), 1);
        assert!(s.projects[0].expanded);
    });
    cx.simulate_click(folder.center(), Modifiers::none());
    cx.draw_frame().expect("frame with one collapsed project");
    cx.background_executor.advance_clock(SIDEBAR_ROW_MOTION);
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    let expanded = app_state.read_with(&cx, |state, _| {
        (state.projects[0].expanded, state.projects[1].expanded)
    });
    assert_eq!(expanded, (false, true));
    assert!(cx.debug_bounds("session-row-1").is_none());

    // Activating a collapsed project expands it again.
    cx.update_window_entity(&app_state, |state, window, cx| {
        state.activate_project(0, window, cx);
    });
    cx.draw_frame().expect("frame after activating a project");
    cx.background_executor.advance_clock(SIDEBAR_ROW_MOTION);
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    let (active, expanded) = app_state.read_with(&cx, |state, _| {
        (state.active_project_idx, state.projects[0].expanded)
    });
    assert_eq!(active, 0);
    assert!(expanded);

    let second = app_state.read_with(&cx, |state, _| state.projects[1].sessions[0].id);
    let second_row = app_state.read_with(&cx, |state, _| {
        state.sidebar_row_bounds(SidebarNavKey::Thread(second)).unwrap()
    });
    cx.simulate_click(second_row.center(), Modifiers { shift: true, ..Modifiers::none() });
    cx.draw_frame().unwrap();
    app_state.read_with(&cx, |state, _| {
        assert_eq!(*state.sidebar_selection.members, HashSet::from([1, second]));
        assert_eq!(state.active_session().unwrap().id, 1);
    });
    cx.simulate_mouse_down(second_row.center(), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(second_row.center(), MouseButton::Right, Modifiers::none());
    cx.draw_frame().unwrap();
    let pin = cx.debug_bounds("sidebar-thread-pin").unwrap();
    cx.simulate_click(pin.center(), Modifiers::none());
    app_state.read_with(&cx, |state, _| {
        assert_eq!(state.sidebar_thread_groups().pinned.len(), 2);
    });
    cx.draw_frame().unwrap();
    let other = cx.debug_bounds("sidebar-project-folder-2").unwrap();
    cx.simulate_mouse_down(other.center(), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(other.center(), MouseButton::Right, Modifiers::none());
    cx.draw_frame().unwrap();
    let new = cx.debug_bounds("sidebar-folder-menu-new").unwrap();
    cx.simulate_click(new.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("new-session-project-modal").is_some());
    assert!(cx.debug_bounds("sidebar-folder-menu-new").is_none());
    assert_eq!(app_state.read_with(&cx, |s, _| s.active_project_idx), 0);
    cx.simulate_keystrokes("enter");
    cx.draw_frame().unwrap();
    app_state.read_with(&cx, |s, _| {
        assert_eq!(s.active_project_idx, 1);
        assert_eq!(s.active_session().unwrap().kind, SessionKind::Agent);
        assert!(s.sidebar_project_picker.is_none());
    });
}

#[test]
fn sidebar_renders_with_agent_and_worker() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);

    cx.update_window_entity(&app_state, |state, _window, cx| {
        let pane = &mut state.projects[0].sessions[0].panes[0];
        pane.is_agent = true;
        pane.app = Some(SharedString::from("claude"));
        pane.status = SessionStatus::Done;
        pane.attention.seen = false;
        pane.attention.last = Some(SessionStatus::Done);
        pane.attention.since = 42;
        pane.sub_agents.insert(
            "child".into(),
            attention::SubAgent {
                id: "child".into(),
                title: Some("explore".into()),
                status: SessionStatus::Working,
                since: 41,
                seq: 41,
            },
        );
        cx.notify();
    });
    // Drawing a frame with agent and sub-agent panes succeeds without panic.
    cx.draw_frame().expect("frame with agent pane");
    let agents = app_state.read_with(&cx, |state, _| {
        state
            .projects
            .iter()
            .flat_map(|project| &project.sessions)
            .flat_map(|session| &session.panes)
            .filter(|pane| pane.is_agent)
            .count()
    });
    assert_eq!(agents, 1);
}

#[test]
fn sidebar_thread_menu_exposes_delete_for_the_selected_thread() {
    let mut cx = TestAppContext::new();
    let (mut cx, state) = open_app(&mut cx);
    cx.draw_frame().unwrap();
    let row = cx.debug_bounds("session-row-1").unwrap();
    cx.simulate_mouse_move(row.center(), None, Modifiers::none());
    cx.draw_frame().unwrap();
    let menu = cx.debug_bounds("sidebar-thread-menu").unwrap();
    cx.simulate_click(menu.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar-thread-menu-popover").is_some());
    let delete = cx.debug_bounds("session-close").unwrap();
    cx.simulate_click(delete.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.update(|window, _| window.has_active_prompt()));
    cx.simulate_keystrokes("escape");
    cx.draw_frame().unwrap();
    assert!(!cx.update(|window, _| window.has_active_prompt()));
    cx.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::none());
    cx.draw_frame().unwrap();
    let rename = cx.debug_bounds("sidebar-thread-rename").unwrap();
    cx.simulate_click(rename.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(state.read_with(&cx, |state, _| state.sidebar_thread_rename.is_some()));
    cx.simulate_input("Sidebar planning notes");
    state.read_with(&cx, |state, cx| {
        let rename = state.sidebar_thread_rename.as_ref().unwrap();
        assert_eq!(rename.input.read(cx).value().as_str(), "Sidebar planning notes");
    });
    cx.simulate_keystrokes("enter");
    state.read_with(&cx, |state, cx| {
        let saved = state.saved_workspace(cx);
        assert_eq!(saved.threads[0].title.as_deref(), Some("Sidebar planning notes"));
        let result = state.sidebar_search_thread_refs("planning notes");
        assert_eq!(state.sidebar_thread_id(result[0]), 1);
    });
}

#[test]
fn sidebar_snooze_ellipsis_custom_duration_and_quick_wake() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let capture = |cx: &mut gpui::VisualTestContext, file| {
        if let Some(dir) = std::env::var_os("SHOB_SIDEBAR_SCREENSHOT_DIR") {
            let path = PathBuf::from(dir).join(file);
            cx.update(|window, _| window.render_to_image().unwrap().save(path).unwrap());
        }
    };
    cx.draw_frame().unwrap();
    cx.update_window_entity(&state, |state, window, cx| {
        state.set_theme_preference(ThemePreference::Dark, Some(window), cx);
    });
    cx.draw_frame().unwrap();
    let row = cx.debug_bounds("session-row-1").unwrap();
    cx.simulate_mouse_move(row.center(), None, Modifiers::none());
    cx.draw_frame().unwrap();
    capture(&mut cx, "sidebar.png");
    let menu = cx.debug_bounds("sidebar-thread-menu").unwrap();
    cx.simulate_click(menu.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar-thread-rename").is_some());
    assert!(cx.debug_bounds("sidebar-snooze-indefinitely").is_none());
    capture(&mut cx, "thread-actions.png");
    cx.simulate_keystrokes("down down down enter");
    cx.draw_frame().unwrap();
    capture(&mut cx, "snooze-submenu.png");
    let indefinitely = cx.debug_bounds("sidebar-snooze-indefinitely").unwrap();
    cx.simulate_click(indefinitely.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    state.read_with(&cx, |state, cx| {
        assert_eq!(state.saved_workspace(cx).threads[0].snoozed_until_ms, Some(u64::MAX));
        assert_eq!(state.sidebar_thread_groups().snoozed.len(), 1);
    });

    let row = cx.debug_bounds("session-row-1").unwrap();
    cx.simulate_mouse_move(row.center(), None, Modifiers::none());
    cx.draw_frame().unwrap();
    let wake = cx.debug_bounds("sidebar-quick-wake").unwrap();
    cx.simulate_click(wake.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(state.read_with(&cx, |state, _| state.sidebar_thread_groups().snoozed.is_empty()));

    let row = cx.debug_bounds("session-row-1").unwrap();
    cx.simulate_mouse_move(row.center(), None, Modifiers::none());
    cx.draw_frame().unwrap();
    let snooze = cx.debug_bounds("sidebar-quick-snooze").unwrap();
    cx.simulate_click(snooze.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let custom = cx.debug_bounds("sidebar-custom-snooze").unwrap();
    cx.simulate_click(custom.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar-custom-snooze-dialog").is_some());
    capture(&mut cx, "custom-snooze.png");
    let calendar = cx.debug_bounds("sidebar-snooze-calendar").unwrap();
    cx.simulate_click(calendar.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(state.read_with(&cx, |state, cx| state.sidebar_custom_snooze.as_ref().unwrap().date.read(cx).is_open()));
    capture(&mut cx, "custom-snooze-calendar.png");
    cx.simulate_keystrokes("escape");
    cx.draw_frame().unwrap();
    assert!(state.read_with(&cx, |state, cx| !state.sidebar_custom_snooze.as_ref().unwrap().date.read(cx).is_open()));
    let duration = cx.debug_bounds("sidebar-snooze-duration").unwrap();
    cx.simulate_click(duration.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let set_amount = |cx: &mut gpui::VisualTestContext, value: &str| {
        cx.update_window_entity(&state, |state, window, cx| {
            let dialog = state.sidebar_custom_snooze.as_ref().unwrap();
            dialog.input.update(cx, |input, cx| input.set_value(value.to_owned(), window, cx));
        });
    };
    set_amount(&mut cx, "0");
    cx.simulate_keystrokes("enter");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar-custom-snooze-error").is_some());
    assert!(state.read_with(&cx, |state, _| state.sidebar_thread_groups().snoozed.is_empty()));
    set_amount(&mut cx, "1.5");
    let now = sidebar_now_ms();
    cx.simulate_keystrokes("enter");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar-custom-snooze-dialog").is_none());
    state.read_with(&cx, |state, cx| {
        let until = state.saved_workspace(cx).threads[0].snoozed_until_ms.unwrap();
        assert!((now + 5_400_000..=sidebar_now_ms() + 5_400_000).contains(&until));
    });
    let undo = cx.debug_bounds("sidebar-snooze-undo").unwrap();
    cx.simulate_click(undo.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(state.read_with(&cx, |state, _| state.sidebar_thread_groups().snoozed.is_empty()));

    let row = cx.debug_bounds("session-row-1").unwrap();
    cx.simulate_mouse_move(row.center(), None, Modifiers::none());
    cx.draw_frame().unwrap();
    let snooze = cx.debug_bounds("sidebar-quick-snooze").unwrap();
    cx.simulate_click(snooze.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let custom = cx.debug_bounds("sidebar-custom-snooze").unwrap();
    cx.simulate_click(custom.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let set_date = |cx: &mut gpui::VisualTestContext, value: chrono::NaiveDate| {
        cx.update_window_entity(&state, |state, window, cx| {
            let dialog = state.sidebar_custom_snooze.as_ref().unwrap();
            dialog.date.update(cx, |date, cx| date.set_date(value, window, cx));
        });
    };
    set_date(&mut cx, chrono::NaiveDate::from_ymd_opt(2000, 1, 1).unwrap());
    set_amount(&mut cx, "00:00");
    cx.simulate_keystrokes("enter");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar-custom-snooze-error").is_some());
    let wake = Local.with_ymd_and_hms(Local::now().year() + 1, 7, 15, 12, 0, 0).unwrap();
    set_date(&mut cx, wake.date_naive());
    set_amount(&mut cx, "12:00");
    cx.simulate_keystrokes("enter");
    cx.draw_frame().unwrap();
    state.read_with(&cx, |state, cx| {
        assert_eq!(
            state.saved_workspace(cx).threads[0].snoozed_until_ms,
            Some(wake.timestamp_millis() as u64),
        );
    });
}

#[test]
fn sidebar_snooze_presets_deduplicate_local_wake_minutes() {
    let now = chrono::Utc.with_ymd_and_hms(2026, 12, 13, 17, 0, 30).unwrap();
    let presets = sidebar_snooze_presets(now);
    assert_eq!(
        presets.iter().map(|preset| (preset.label, preset.detail.as_str())).collect::<Vec<_>>(),
        [("In 1 hour", "6:00 PM"), ("In 3 hours", "8:00 PM"), ("Tomorrow", "9:00 AM"), ("Indefinitely", "")]
    );
    let clicked = now.timestamp_millis() as u64 + 60_000;
    assert_eq!(presets[0].deadline.resolve(clicked), Some(clicked + 3_600_000));
    let tomorrow = presets[2].deadline.resolve(clicked).unwrap();
    assert_eq!(presets[2].deadline.resolve(tomorrow - 1), Some(tomorrow));
    assert_eq!(presets[2].deadline.resolve(tomorrow), None);
}

#[test]
fn sidebar_session_indices_keep_the_newest_on_the_first_page() {
    assert_eq!(
        sidebar_session_indices(0, 5).collect::<Vec<_>>(),
        Vec::<usize>::new()
    );
    assert_eq!(
        sidebar_session_indices(3, 5).collect::<Vec<_>>(),
        vec![2, 1, 0]
    );
    assert_eq!(
        sidebar_session_indices(6, 5).collect::<Vec<_>>(),
        vec![5, 4, 3, 2, 1]
    );
    assert_eq!(
        sidebar_session_indices(17, 15).collect::<Vec<_>>(),
        (2..17).rev().collect::<Vec<_>>()
    );
}

#[test]
fn sidebar_keeps_an_older_active_session_visible_without_duplicates() {
    assert_eq!(
        sidebar_visible_sessions(8, 5, Some(0)),
        vec![7, 6, 5, 4, 3, 0]
    );
    assert_eq!(sidebar_visible_sessions(8, 5, Some(5)), vec![7, 6, 5, 4, 3]);
    assert_eq!(sidebar_visible_sessions(2, 5, Some(9)), vec![1, 0]);
    assert!(sidebar_visible_sessions(0, 5, Some(0)).is_empty());
}

#[test]
fn new_sidebar_session_renders_first_and_stays_on_the_first_page() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);
    cx.update_window_entity(&app_state, |state, _, cx| {
        for idx in 2..=6 {
            let title: SharedString = format!("Session {idx}").into();
            state.projects[0].sessions.push(Session {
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
        state.next_id = 7;
        state.rebuild_session_index();
        cx.notify();
    });
    cx.draw_frame().expect("sidebar with New thread");
    let new_thread = cx.debug_bounds("sidebar-new-thread").unwrap();
    cx.simulate_click(new_thread.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    cx.simulate_keystrokes("enter");
    cx.update_window_entity(&app_state, |state, _, cx| {
        assert_eq!(state.active_session().unwrap().id, 7);
        let pane = state.pane_mut(state.focused_pane_id.unwrap()).unwrap();
        assert!(pane.chat.active);
        pane.chat.agent_title = Some("Newest thread".into());
        state.sync_session_title(state.focused_pane_id.unwrap());
        cx.notify();
    });
    cx.draw_frame()
        .expect("sidebar with the newest session first");
    cx.background_executor.advance_clock(SIDEBAR_ROW_MOTION);
    cx.run_until_parked();
    cx.draw_frame().unwrap();

    let newest = cx
        .debug_bounds("session-row-7")
        .expect("newest session row");
    let previous = cx
        .debug_bounds("session-row-6")
        .expect("previous session row");
    assert!(
        newest.top() < previous.top(),
        "a new session must render above older sessions"
    );
    assert!(
        cx.debug_bounds("session-row-1").is_none(),
        "the oldest session must leave the first page instead of hiding the new one"
    );
}

#[test]
fn new_sidebar_thread_search_filters_projects_from_keyboard_input() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let project = tempfile::Builder::new()
        .prefix("picker-target-")
        .tempdir()
        .unwrap();
    cx.update_window_entity(&state, |state, _, cx| {
        state.projects[0].sessions[0].panes[0].chat.active = true;
        state.projects.push(Project {
            id: 2,
            name: "Another project".into(),
            path: project.path().to_path_buf(),
            projectless: false,
            sessions: Vec::new(),
            active_session_idx: 0,
            expanded: false,
            visible_session_count: 5,
        });
        for id in 3..10 {
            let name = format!("Project {id}");
            state.projects.push(Project {
                id,
                path: project.path().with_file_name(&name),
                name: name.into(),
                projectless: false,
                sessions: Vec::new(),
                active_session_idx: 0,
                expanded: false,
                visible_session_count: 5,
            });
        }
        state.next_id = 10;
        state.rebuild_session_index();
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let new_thread = cx.debug_bounds("sidebar-new-thread").unwrap();
    cx.simulate_click(new_thread.center(), Modifiers::none());
    cx.simulate_resize(size(px(360.0), px(260.0)));
    cx.draw_frame().unwrap();
    cx.simulate_keystrokes("down down down down down down down down");
    cx.draw_frame().unwrap();
    state.read_with(&cx, |state, _| {
        let picker = state.sidebar_project_picker.as_ref().unwrap();
        assert_eq!(picker.selected, 8);
        assert!(picker.scroll.offset().y < px(0.0));
    });
    let modal = cx.debug_bounds("new-session-project-modal").unwrap();
    let hints = cx.debug_bounds("new-session-project-hints").unwrap();
    assert!(modal.bottom() <= px(260.0));
    assert!(modal.contains(&hints.center()));

    cx.simulate_input("picker-target");
    assert_eq!(
        state.read_with(&cx, AppState::sidebar_project_picker_query),
        "picker-target"
    );
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("new-session-project-empty").is_none());
    state.read_with(&cx, |state, _| {
        let picker = state.sidebar_project_picker.as_ref().unwrap();
        assert_eq!(picker.selected, 0);
        assert_eq!(picker.scroll.offset().y, px(0.0));
    });

    let search = cx.debug_bounds("new-session-project-search").unwrap();
    cx.simulate_click(search.center(), Modifiers::none());
    cx.simulate_keystrokes("end");
    cx.simulate_input("z");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("new-session-project-empty").is_some());
    cx.simulate_keystrokes("enter");
    assert!(state.read_with(&cx, |state, _| state.sidebar_project_picker.is_some()));
    cx.draw_frame().unwrap();

    cx.simulate_keystrokes("backspace enter");
    state.read_with(&cx, |state, _| {
        assert!(state.sidebar_project_picker.is_none());
        assert_eq!(state.active_project_idx, 1);
        assert_eq!(state.projects[1].sessions.len(), 1);
    });
}

#[test]
fn sidebar_search_opens_a_match_outside_the_inbox_scope() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);
    cx.update_window_entity(&app_state, |state, _, cx| {
        let title = SharedString::from(format!("{} Release Notes", "Long title ".repeat(16)));
        state.settings.sidebar.project_scope = Some(state.projects[0].path.clone());
        state.projects.push(Project {
            id: 2,
            name: "Other project".into(),
            path: state.projects[0].path.join("other-project"),
            projectless: false,
            sessions: vec![Session {
                kind: SessionKind::Terminal,
                id: 3,
                uid: paths::uid("s"),
                scratch_dir: None,
                display_title: truncate_title(&title),
                title,
                logo: logos::default_logo(),
                pane_tree: None,
                maximized_pane_id: None,
                panes: Vec::new(),
                status: SessionStatus::Idle,
            }],
            active_session_idx: 0,
            expanded: false,
            visible_session_count: 5,
        });
        state.rebuild_session_index();
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let search = cx.debug_bounds("sidebar-search-field").unwrap();
    assert!(cx.debug_bounds("session-row-3").is_none());
    cx.simulate_click(search.center(), Modifiers::default());

    cx.simulate_input("NOTESz");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar-search-empty").is_some());
    cx.simulate_keystrokes("backspace");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("session-row-3").is_some());
    assert!(cx.debug_bounds("session-row-1").is_none());
    cx.simulate_keystrokes("down enter");
    cx.draw_frame().unwrap();
    app_state.read_with(&cx, |state, cx| {
        assert!(state.sidebar_search_query(cx).is_empty());
        assert_eq!(state.active_session().unwrap().id, 3);
    });
}

#[test]
fn project_rename_flow() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);
    cx.draw_frame().expect("initial frame");

    let project_id = app_state.read_with(&cx, |state, _| state.projects[0].id);

    cx.update_window_entity(&app_state, |state, window, cx| {
        state.start_renaming_project(project_id, window, cx);
    });
    assert!(app_state.read_with(&cx, |state, _| state.renaming_project.is_some()));

    cx.draw_frame().expect("frame while renaming project");

    cx.update_window_entity(&app_state, |state, _, cx| {
        state.finish_renaming_project(project_id, SharedString::from("renamed-project"), cx);
    });

    let (name, is_renaming) = app_state.read_with(&cx, |state, _| {
        (
            state.projects[0].name.clone(),
            state.renaming_project.is_some(),
        )
    });
    assert_eq!(name, "renamed-project");
    assert!(!is_renaming);

    cx.draw_frame().expect("frame with renamed project");
}

#[test]
fn project_menu_and_remove_flow() {
    let mut cx = TestAppContext::new();
    let (mut cx, app_state) = open_app(&mut cx);

    let dir = scratch_project_dir("shob-menu-remove");
    cx.update_window_entity(&app_state, |state, window, cx| {
        state.open_project_path(dir, window, cx);
    });
    cx.draw_frame().expect("frame with two projects");

    let (count, project_id) =
        app_state.read_with(&cx, |state, _| (state.projects.len(), state.projects[1].id));
    assert_eq!(count, 2);

    cx.update_window_entity(&app_state, |state, _, cx| {
        state.project_menu = Some(project_id);
        cx.notify();
    });
    cx.draw_frame().expect("frame with project menu open");

    cx.update_window_entity(&app_state, |state, window, cx| {
        state.close_project(1, window, cx);
    });
    cx.draw_frame().expect("frame after removing project");

    let (final_count, menu) =
        app_state.read_with(&cx, |state, _| (state.projects.len(), state.project_menu));
    assert_eq!(final_count, 1);
    assert_eq!(menu, None);
}

#[test]
fn sidebar_project_filter_opens_as_modal_and_filters_scope() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let project = tempfile::Builder::new()
        .prefix("scope-target-")
        .tempdir()
        .unwrap();
    let target_path = project.path().to_path_buf();
    cx.update_window_entity(&state, |state, _, cx| {
        state.projects.push(Project {
            id: 2,
            name: "Scoped project".into(),
            path: target_path.clone(),
            projectless: false,
            sessions: Vec::new(),
            active_session_idx: 0,
            expanded: false,
            visible_session_count: 5,
        });
        state.next_id = 3;
        state.rebuild_session_index();
        cx.notify();
    });
    cx.simulate_resize(size(px(960.0), px(640.0)));
    cx.draw_frame().unwrap();

    let filter_btn = cx.debug_bounds("sidebar-project-filter").unwrap();
    let sidebar_bounds = cx.debug_bounds("sidebar-actions").unwrap();
    cx.simulate_click(filter_btn.center(), Modifiers::none());
    cx.draw_frame().unwrap();

    let modal_bounds = cx.debug_bounds("sidebar-project-picker").unwrap();
    let hints_bounds = cx.debug_bounds("sidebar-project-picker-hints").unwrap();
    assert!(modal_bounds.right() > sidebar_bounds.right());
    assert!(modal_bounds.contains(&hints_bounds.center()));
    assert!(cx.debug_bounds("sidebar-add-project").is_some());

    cx.simulate_input("Scoped");
    cx.draw_frame().unwrap();
    state.read_with(&cx, |state, _| {
        let picker = state.sidebar_project_picker.as_ref().unwrap();
        assert_eq!(picker.mode, SidebarProjectPickerMode::Scope);
        assert_eq!(picker.selected, 0);
    });

    cx.simulate_keystrokes("enter");
    cx.draw_frame().unwrap();
    state.read_with(&cx, |state, _| {
        assert!(state.sidebar_project_picker.is_none());
        assert_eq!(
            state.settings.sidebar.project_scope.as_ref(),
            Some(&target_path)
        );
    });

    let filter_btn = cx.debug_bounds("sidebar-project-filter").unwrap();
    cx.simulate_click(filter_btn.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    cx.simulate_input("Project folders");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("sidebar-project-picker-empty").is_some());
    cx.simulate_keystrokes("escape");
    cx.draw_frame().unwrap();
    state.read_with(&cx, |state, _| {
        assert!(state.sidebar_project_picker.is_none());
    });
}
