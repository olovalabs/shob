#[test]
fn compact_file_tool_activity_keeps_paths_errors_limits_and_expansion() {
    use crate::agent_bridge::AgentEvent;
    use serde_json::json;

    let mut test = TestAppContext::new();
    let (mut cx, state) = open_app(&mut test);
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    assert_eq!(pane_id, 1);
    cx.simulate_resize(gpui::size(px(1040.), px(930.)));
    cx.update_window_entity(&state, |s, window, cx| {
        s.sidebar_visible = false;
        s.set_chat_mode(pane_id, true, window, cx);
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        for (id, path) in ["src/main.rs:1-20", "src/missing.rs", "src/", "https://example.org/doc"].into_iter().enumerate() {
            let tool_id = Some(format!("read-{id}"));
            push_chat_event(&mut chat.messages, AgentEvent::ToolStart {
                id: tool_id.clone(), name: "read".into(), input: json!({ "path": path }).to_string(),
            });
            push_chat_event(&mut chat.messages, AgentEvent::ToolEnd {
                id: tool_id, name: "read".into(), output: "sample output".into(), failed: id == 1,
            });
        }
        push_chat_event(&mut chat.messages, AgentEvent::ToolStart {
            id: Some("glob".into()), name: "glob".into(),
            input: json!({ "path": "src", "pattern": "**/*.rs" }).to_string(),
        });
        let end = AgentEvent::ToolEnd {
            id: Some("glob".into()), name: "glob".into(),
            output: "raw result".into(), failed: false,
        };
        let files = (0..12).map(|n| format!("src/file-{n}.rs")).collect::<Vec<_>>();
        let details = tool_file_activity::supplement(&json!({
            "result":{"details":{"fileCount":12,"files":files,"scopePath":"src","resultLimitReached":12}}
        }), &end).unwrap();
        push_chat_event(&mut chat.messages, end);
        push_chat_event(&mut chat.messages, details);
        chat.mark_active_dirty();
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let grouped = cx.debug_bounds("read-group-0").unwrap();
    assert!(cx.debug_bounds("read-group-file-1-0").is_none());
    assert!(cx.debug_bounds("read-group-failures-0").is_some());
    assert!(cx.debug_bounds("tool-row-0").is_none());
    assert!(cx.debug_bounds("glob-file-1-4-0").is_none());
    assert!(cx.debug_bounds("glob-status-4").is_some());
    assert!(cx.debug_bounds("glob-warning-4").is_none());
    assert!(cx.debug_bounds("tool-output-4").is_none());
    capture_chat_test(&mut cx, "compact-file-tool-activity-collapsed.png");

    cx.simulate_click(grouped.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("read-group-file-1-0").is_some());
    assert!(cx.debug_bounds("read-group-status-1").is_some());
    assert!(cx.debug_bounds("tool-row-0").is_none());
    assert!(cx.debug_bounds("tool-row-1").is_none(), "expanded group draws only the compact paths");
    assert!(cx.debug_bounds("tool-output-0").is_none(), "no legacy output card under the path");
    let grouped = cx.debug_bounds("read-group-0").unwrap();
    cx.simulate_click(grouped.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("read-group-file-1-0").is_none());
    let grouped = cx.debug_bounds("read-group-0").unwrap();
    cx.simulate_click(grouped.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("read-group-file-1-0").is_some());

    let header = cx.debug_bounds("tool-row-4").unwrap();
    cx.simulate_click(header.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("glob-file-1-4-7").is_some());
    assert!(cx.debug_bounds("glob-file-1-4-8").is_none());
    assert!(cx.debug_bounds("glob-warning-4").is_some());
    assert!(cx.debug_bounds("script-output-4").is_none(), "expanded glob has no legacy disclosure");
    let more = cx.debug_bounds("glob-more-4").unwrap();
    cx.simulate_click(more.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("glob-file-1-4-8").is_some());
    assert!(cx.debug_bounds("glob-more-4").is_none());
    assert!(cx.debug_bounds("tool-output-4").is_none());
    let less = cx.debug_bounds("glob-less-4").unwrap();
    cx.simulate_click(less.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("glob-file-1-4-8").is_none());
    let header = cx.debug_bounds("tool-row-4").unwrap();
    cx.simulate_click(header.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("glob-file-1-4-0").is_none());
    let header = cx.debug_bounds("tool-row-4").unwrap();
    cx.simulate_click(header.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("glob-file-1-4-0").is_some());
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_theme_preference(ThemePreference::Dark, Some(window), cx);
    });
    cx.draw_frame().unwrap();
    capture_chat_test(&mut cx, "compact-file-tool-activity-dark.png");

    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        let tool = Arc::make_mut(&mut chat.messages[4]).tool.as_mut().unwrap();
        tool.display.view.query =
            Some(format!("src/{}/**/runtime.rs", "long-directory/".repeat(24)).into());
        let read = Arc::make_mut(&mut chat.messages[0]).tool.as_mut().unwrap();
        read.display.view.subtitle = format!("src/{}runtime.rs:1-20", "long-directory/".repeat(12));
        chat.mark_active_dirty();
        chat.notify_content(cx);
        cx.notify();
    });
    cx.simulate_resize(gpui::size(px(355.), px(720.)));
    cx.draw_frame().unwrap();
    let header = cx.debug_bounds("tool-row-4").unwrap();
    let count = cx.debug_bounds("glob-count-4").unwrap();
    assert!(header.contains(&count.center()));
    assert!(
        count.right() <= header.right() && count.size.width > px(22.),
        "the full count stays in the narrow header"
    );
    let transcript = cx.debug_bounds("agent-chat").unwrap();
    let path = cx.debug_bounds("read-group-file-1-0").unwrap();
    assert!(
        path.right() <= transcript.right(),
        "a long path stays in the transcript"
    );
    capture_chat_test(&mut cx, "compact-file-tool-activity-narrow.png");
}
