#[test]
fn runtime_ui_preserves_drafts_and_displays_advice_and_rules() {
    use crate::runtime_ui::{Notice, Placement, Update};
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.simulate_resize(gpui::size(px(880.0), px(740.0)));
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.sidebar_visible = false;
        s.set_chat_mode(pane_id, true, window, cx);
        let pane = s.pane_mut(pane_id).unwrap();
        set_input_text(pane.input_state.as_ref().unwrap(), "Keep this".into(), window, cx);
        pane.chat.messages.push(Arc::new(ChatMessage::new(ChatRole::User, "Check the changes".into())));
        for kind in [Notice::Blocker, Notice::Rule] {
            push_chat_event(&mut pane.chat.messages, agent_bridge::AgentEvent::Notice(kind,
                if kind == Notice::Rule { "Validation\nValidate inputs before saving." } else { "Missing validation" }.into()));
        }
        pane.chat.extensions.apply(Update::Widget(Placement::Above, "progress".into(), "Reviewing changes".into()));
        pane.chat.extensions.apply(Update::Widget(Placement::Status, "checks".into(), "Checks pending".into()));
        pane.chat.extensions.apply(Update::Draft(" and add tests".into()));
        cx.notify();
    });
    cx.draw_frame().unwrap();
    for id in ["extension-above", "extension-below", "runtime-notice-1", "runtime-notice-2"] {
        assert!(cx.debug_bounds(id).is_some(), "{id}");
    }
    capture_chat_test(&mut cx, "runtime-ui.png");
    let insert = cx.debug_bounds("extension-insert").unwrap();
    cx.simulate_click(insert.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("extension-insert").is_none());
    state.read_with(&cx, |s, cx| {
        let pane = s.pane_ref(pane_id).unwrap();
        assert_eq!(pane.input_state.as_ref().unwrap().read(cx).value().as_str(), "Keep this and add tests");
        assert!(!pane.chat.running);
    });
}

#[test]
fn live_reasoning_and_tool_calls_are_both_visible() {
    let mut cx = TestAppContext::new();
    let (mut cx, state) = open_app(&mut cx);
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.simulate_resize(gpui::size(px(660.0), px(650.0)));
    cx.update_window_entity(&state, |s, window, cx| {
        s.sidebar_visible = false;
        s.set_chat_mode(pane_id, true, window, cx);
        let pane = s.pane_mut(pane_id).unwrap();
        pane.chat.running = true;
        let reasoning = (0..20)
            .map(|line| format!("reasoning line {line}\n"))
            .collect::<String>();
        push_chat_event(
            &mut pane.chat.messages,
            agent_bridge::AgentEvent::Thinking(reasoning),
        );
        push_chat_event(
            &mut pane.chat.messages,
            agent_bridge::AgentEvent::ToolStart {
                id: Some("t1".into()),
                name: "read".into(),
                input: r#"{"path":"src/main.rs"}"#.into(),
            },
        );
        push_chat_event(
            &mut pane.chat.messages,
            agent_bridge::AgentEvent::ToolUpdate {
                id: Some("t1".into()),
                name: "read".into(),
                output: "reading file…\nfile contents".into(),
            },
        );
        let command = format!("cargo check {}", "--package example-package ".repeat(30));
        let event = crate::acp_session::update_event(&serde_json::json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t2",
            "kind": "execute",
            "title": command,
            "rawInput": { "command": command },
        })).unwrap();
        let stored = serde_json::to_string(&event).unwrap();
        push_chat_event(&mut pane.chat.messages, serde_json::from_str(&stored).unwrap());
        let tool = pane.chat.messages.last().unwrap().tool.as_ref().unwrap();
        assert!(tool.display.activity() == ToolActivity::Shell);
        assert!(tool.display.view.title.starts_with("Cargo check"));
    });
    cx.draw_frame().expect("draw reasoning header");
    let reasoning = cx.debug_bounds("thinking-row-0").expect("reasoning header");
    cx.simulate_click(
        reasoning.origin + point(px(20.0), px(10.0)),
        Modifiers::default(),
    );
    cx.draw_frame()
        .expect("expand reasoning during tool execution");
    let body = cx
        .debug_bounds("thinking-body-0")
        .expect("expanded reasoning stays visible during tool execution");
    assert!(
        body.size.height > px(40.0),
        "the full reasoning body is laid out, not a one-line preview: {:?}",
        body.size.height
    );
    assert!(cx.debug_bounds("thinking-row-0").is_some());
    let read = cx.debug_bounds("tool-row-1").expect("read row");
    assert!(cx.debug_bounds("tool-result-preview-1").is_none(), "live results stay hidden until opened");
    assert!(cx.debug_bounds("tool-output-1").is_none());
    let shell = cx.debug_bounds("tool-row-2").expect("running shell row");
    let label = cx.debug_bounds("tool-label-2").expect("long shell label");
    assert_eq!(shell.right(), read.right());
    assert!(label.right() < shell.right(), "long tool title must leave room for status and disclosure: {label:?}, {shell:?}");
    capture_chat_test(&mut cx, "tool-row-truncated.png");

    cx.simulate_click(
        read.origin + point(px(20.0), px(10.0)),
        Modifiers::default(),
    );
    cx.draw_frame().expect("draw expanded read");
    assert!(cx.debug_bounds("tool-output-1").is_some());
    capture_chat_test(&mut cx, "tool-row-open.png");
    let read = cx.debug_bounds("tool-row-1").expect("expanded read header");
    let shell = cx
        .debug_bounds("tool-row-2")
        .expect("shell row after expanded read");
    assert!(shell.origin.y - read.origin.y > px(24.0));

    cx.update_window_entity(&state, |s, _, cx| {
        let pane = s.pane_mut(pane_id).unwrap();
        push_chat_event(
            &mut pane.chat.messages,
            agent_bridge::AgentEvent::ToolEnd {
                id: Some("t1".into()),
                name: "read".into(),
                output: "file contents".into(),
                failed: false,
            },
        );
        push_chat_event(
            &mut pane.chat.messages,
            agent_bridge::AgentEvent::ToolEnd {
                id: Some("t2".into()),
                name: "bash".into(),
                output: "Command exited with code 1".into(),
                failed: true,
            },
        );
        pane.chat.mark_active_dirty();
        cx.notify();
    });
    cx.draw_frame().expect("draw between requests");
    assert!(cx.debug_bounds("tool-row-2").is_some());
    capture_chat_test(&mut cx, "tool-failure-inline.png");
    cx.update_window_entity(&state, |s, _, cx| {
        let pane = s.pane_mut(pane_id).unwrap();
        push_chat_event(
            &mut pane.chat.messages,
            agent_bridge::AgentEvent::Text("Next step".into()),
        );
        pane.chat.mark_active_dirty();
        cx.notify();
    });
    cx.draw_frame().expect("draw completed section");
    let group = cx.debug_bounds("tool-group-0").expect("completed activity summary");
    assert!(cx.debug_bounds("tool-row-2").is_none());
    assert!(cx.debug_bounds("tool-output-1").is_none());
    cx.simulate_click(group.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("tool-output-1").is_none());
    let shell = cx.debug_bounds("tool-row-2").expect("reopened shell");
    assert!(cx.debug_bounds("tool-output-2").is_none());
    cx.simulate_click(shell.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("tool-output-2").is_some(), "one click shows its result");

    let group = cx.debug_bounds("tool-group-0").expect("activity section");
    cx.simulate_click(group.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("tool-row-1").is_none());
    assert!(cx.debug_bounds("tool-row-2").is_none());

    cx.simulate_click(
        group.origin + point(px(20.0), px(10.0)),
        Modifiers::default(),
    );
    cx.draw_frame().expect("draw reopened section");
    assert!(cx.debug_bounds("tool-row-1").is_some());
    assert!(cx.debug_bounds("tool-row-2").is_some());
}

#[test]
fn agent_tools_switches_panels_and_preserves_the_active_chat() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |s, _, cx| {
        s.projects[0].sessions[0].kind = SessionKind::Agent;
        let pane = &mut s.projects[0].sessions[0].panes[0];
        pane.chat.active = true;
        pane.one_mode = true;
        pane.chat.messages.push(Arc::new(ChatMessage::new(ChatRole::User, "Check the renderer".into())));
        push_chat_event(&mut pane.chat.messages, agent_bridge::AgentEvent::ToolStart {
            id: Some("read".into()), name: "read".into(), input: r#"{"path":"src/main.rs"}"#.into(),
        });
        push_chat_event(&mut pane.chat.messages, agent_bridge::AgentEvent::ToolEnd {
            id: Some("read".into()), name: "read".into(), output: "fn main() {}".into(), failed: false,
        });
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-tools-button").is_none());
    let open = cx.debug_bounds("open-tool-panel").unwrap();
    cx.simulate_click(open.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let context = cx.debug_bounds("tool-panel-choose-context").unwrap();
    cx.simulate_click(context.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let tools = cx.debug_bounds("context-tools").unwrap();
    cx.simulate_click(tools.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("tool-panel-context-tab").is_some());
    assert!(cx.debug_bounds("agent-context-surface").is_some());
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    for tab in ["tools-progress", "tools-jobs", "tools-history", "tools-dev", "tools-compare", "tools-manage"] {
        if matches!(tab, "tools-dev" | "tools-compare" | "tools-manage") {
            assert!(cx.debug_bounds(tab).is_none());
            let more = cx.debug_bounds("tools-more").unwrap();
            cx.simulate_click(more.center(), Modifiers::none());
            cx.draw_frame().unwrap();
            capture_chat_test(&mut cx, "tools-overflow.png");
        }
        let bounds = cx.debug_bounds(tab).expect(tab);
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.draw_frame().unwrap();
        let body = cx.debug_bounds("agent-tools-content").unwrap();
        let surface = cx.debug_bounds("agent-context-surface").unwrap();
        let chat = cx.debug_bounds("agent-chat").unwrap();
        assert!(surface.contains(&body.center()) && body.size.height > px(300.), "{tab}: {body:?}");
        assert!(chat.origin.x + chat.size.width <= body.origin.x);
        capture_chat_test(&mut cx, &format!("{tab}.png"));
    }
    let overview = cx.debug_bounds("context-overview").unwrap();
    cx.simulate_click(overview.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-tools-content").is_none());
    assert!(cx.debug_bounds("context-export").is_some());
    cx.simulate_resize(gpui::size(px(960.), px(720.)));
    cx.draw_frame().unwrap();
    let tools = cx.debug_bounds("context-tools").unwrap();
    cx.simulate_click(tools.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let surface = cx.debug_bounds("agent-context-surface").unwrap();
    assert!(surface.contains(&cx.debug_bounds("tools-more").unwrap().center()));
    let close = cx.debug_bounds("close-context-tab").unwrap();
    cx.simulate_click(close.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-tools-content").is_none());
    assert_eq!(state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].chat.messages[0].text.clone()), "Check the renderer");
}

#[test]
fn runtime_ui_eval_shows_progress_before_completion_and_retains_raw_output() {
    use agent_bridge::AgentEvent;
    use serde_json::json;
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.simulate_resize(gpui::size(px(880.0), px(740.0)));
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(pane_id, true, window, cx);
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        chat.running = true;
        push_chat_event(&mut chat.messages, AgentEvent::ToolStart {
            id: Some("cell".into()), name: "eval".into(), input: r#"{"language":"js","code":"phase('Inspect')"}"#.into(),
        });
        let event = AgentEvent::ToolUpdate { id: Some("cell".into()), name: "eval".into(), output: String::new() };
        let record = json!({"partialResult":{"details":{"cells":[{
            "status":"running","language":"js","index":0,"code":"phase('Inspect')",
            "statusEvents":[{"op":"phase","title":"Inspect"},{"op":"log","message":"Checking results"}]
        }]}}});
        push_chat_event(&mut chat.messages, tool_rich::supplements(&record, &event).unwrap());
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("eval-phase").is_some());
    assert!(cx.debug_bounds("eval-log").is_some());
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        let event = AgentEvent::ToolEnd { id: Some("cell".into()), name: "eval".into(), output: "summary".into(), failed: false };
        let record = json!({"result":{"details":{"cells":[{
            "status":"complete","language":"js","index":0,"output":"summary",
            "views":[{"text":"summary","view":{"kind":"json","value":{"passed":5}}}]
        }]}}});
        let details = tool_rich::supplements(&record, &event).unwrap();
        push_chat_event(&mut chat.messages, event);
        push_chat_event(&mut chat.messages, details);
        chat.mark_active_dirty();
        chat.notify_content(cx);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("eval-json").is_some());
    assert!(cx.debug_bounds("eval-phase").is_none());
    capture_chat_test(&mut cx, "eval-result.png");
    let disclosure = cx.debug_bounds("script-output-0").unwrap();
    cx.simulate_click(disclosure.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("tool-output-0").is_some());
}

#[test]
fn rich_tool_result_disclosure_preserves_original_output() {
    use agent_bridge::AgentEvent;
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| s.set_chat_mode(pane_id, true, window, cx));
    for (name, input, output, capture) in [
        ("read", r#"{"path":"src/main.rs"}"#, "[src/main.rs#ACDF]\n9:impl App {\n10:    fn render() {}\n11:}", "read"),
        ("grep", r#"{"pattern":"render"}"#, "# src/\n## main.rs#ACDF\n 9:impl App {\n*10:    fn render() {}\n## ui.rs#4EFA\n*8:fn render_text() {}", "grep"),
        ("glob", r#"{"pattern":"*.rs"}"#, "Cargo.toml\n# src/\nmain.rs\nui.rs\n## app/\nstate.rs", "glob"),
        ("web_search", r#"{"query":"Rust"}"#, "[1] Rust documentation (3d ago)\n    https://doc.rust-lang.org/book/\n    Learn Rust with the official book.\n[2] Rust by Example\n    https://doc.rust-lang.org/rust-by-example/\n    Runnable examples of Rust concepts.", "web"),
        ("bash", r#"{"command":"cargo test"}"#, "test result: ok. 34 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out", "tests"),
        ("bash", r#"{"command":"git status --short"}"#, " M src/main.rs\n?? src/tool_rich.rs", "git"),
        ("eval", r#"{"language":"py","code":"print([2,4,3,6])"}"#, "[2,4,3,6]", "eval"),
        ("mcp__docs__search", r#"{"query":"Rust"}"#, "Found 3 pages", "mcp"),
    ] {
        cx.update_window_entity(&state, |s, _, cx| {
            let chat = &mut s.pane_mut(pane_id).unwrap().chat;
            chat.messages.clear();
            push_chat_event(&mut chat.messages, AgentEvent::ToolStart {
                id: Some("call".into()), name: name.into(), input: input.into(),
            });
            push_chat_event(&mut chat.messages, AgentEvent::ToolEnd {
                id: Some("call".into()), name: name.into(), output: output.into(), failed: false,
            });
            chat.mark_active_dirty();
            chat.notify_content(cx);
            cx.notify();
        });
        cx.draw_frame().unwrap();
        let row = cx.debug_bounds("tool-row-0").expect(name);
        cx.simulate_click(row.origin + point(px(8.), px(12.)), Modifiers::none());
        cx.draw_frame().unwrap();
        cx.run_until_parked();
        cx.draw_frame().unwrap();
        capture_chat_test(&mut cx, &format!("agent-{capture}.png"));
        if name == "glob" {
            assert!(cx.debug_bounds("glob-file-1-0-0").is_some());
            assert!(cx.debug_bounds("script-output-0").is_none());
            assert_eq!(state.read_with(&cx, |s, _| {
                s.pane_ref(pane_id).unwrap().chat.messages[0].tool.as_ref().unwrap().output.clone()
            }).as_str(), output);
            continue;
        }
        let disclosure = cx.debug_bounds("script-output-0").expect(name);
        cx.simulate_click(disclosure.center(), Modifiers::none());
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("tool-output-0").is_some(), "{name}");
        state.read_with(&cx, |s, _| {
            let chat = &s.pane_ref(pane_id).unwrap().chat;
            let tool = chat.messages[0].tool.as_ref().unwrap();
            assert!(tool.expanded_output);
            assert_eq!(tool.output.as_str(), output);
        });
    }
}

#[test]
fn chat_diff_fast_write_shows_applied_code_then_joins_read_rows() {
    use agent_bridge::{AgentBridge, AgentEvent};
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_theme_preference(ThemePreference::Dark, Some(window), cx);
        s.set_chat_mode(id, true, window, cx);
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.running = true;
        chat.bridge = Some(AgentBridge::spawn_model(Path::new("."), None).unwrap());
        chat.notify_content(cx);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.bridge.as_mut().unwrap().queue_replay(vec![
            AgentEvent::ToolStart { id: Some("read".into()), name: "read".into(), input: r#"{"path":"src/main.rs"}"#.into() },
            AgentEvent::ToolEnd { id: Some("read".into()), name: "read".into(), output: "fn main() {}".into(), failed: false },
            AgentEvent::ToolStart { id: Some("write".into()), name: "write".into(), input: r#"{"path":"/project/src/app.rs","content":"pub fn start() {}"}"#.into() },
            AgentEvent::ToolDiff { tool_id: "write".into(), files: vec![("/project/src/app.rs".into(), "-1|fn start() {}\n+1|pub fn start() {}".into())] },
            AgentEvent::ToolEnd { id: Some("write".into()), name: "write".into(), output: "Saved".into(), failed: false },
        ]);
        s.poll_agent_events(cx);
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("diff-code-1-1").is_some());
    capture_chat_test(&mut cx, "write-preview.png");
    cx.background_executor.advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("diff-code-1-1").is_none());
    let read = cx.debug_bounds("tool-row-0").unwrap();
    let wrote = cx.debug_bounds("tool-row-1").unwrap();
    assert_eq!(wrote.origin.x, read.origin.x);
    assert_eq!(wrote.size.height, read.size.height);
    assert!(cx.debug_bounds("tool-file-1-1").unwrap().size.width < px(70.));
    assert!(cx.debug_bounds("tool-edit-stat").is_some());
    capture_chat_test(&mut cx, "write-inline.png");
    cx.simulate_click(wrote.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("diff-code-1-1").is_some());
}

#[test]
fn chat_diff_applied_changes_replace_input_and_copy_without_folding() {
    use agent_bridge::AgentEvent;

    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.simulate_resize(gpui::size(px(1120.0), px(800.0)));
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let patch = " 128|pub fn render(frame: Frame) {\n\n 148|\tlet image = Image {\n-149|\t\tdata: frame.bytes(),\n+149|\t\tdata: frame\n+150|\t\t\t.buffer()\n+151|\t\t\t.to_vec(),\n 150|\t};\n\n-155|\tif session.locked() {\n+157|\tif session.locked() || session.secure() {\n 156|\t\treturn;\n 157|\t}\n 158|}";
    cx.update_window_entity(&state, |state, window, cx| {
        state.set_theme_preference(ThemePreference::Dark, Some(window), cx);
        state.set_chat_mode(pane_id, true, window, cx);
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.messages.clear();
        push_chat_event(&mut chat.messages, AgentEvent::ToolStart {
            id: Some("edit".into()), name: "edit".into(),
            input: r#"{"path":"src/render/frame.rs","old_text":"before","new_text":"after"}"#.into(),
        });
        chat.mark_active_dirty();
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("diff-code-1-0").is_some());
    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        for event in [
            AgentEvent::ToolDiff { tool_id: "edit".into(), files: vec![(String::new(), patch.into())] },
            AgentEvent::ToolEnd { id: Some("edit".into()), name: "edit".into(), output: "Applied".into(), failed: false },
        ] {
            push_chat_event(&mut chat.messages, event);
        }
        chat.mark_active_dirty();
        chat.notify_content(cx);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("diff-code-1-0").is_none());
    assert!(cx.debug_bounds("tool-edit-stat").is_some());
    capture_chat_test(&mut cx, "chat-diff-collapsed.png");
    let header = cx.debug_bounds("tool-row-0").unwrap();
    cx.simulate_click(header.origin + point(px(8.0), px(15.0)), Modifiers::none());
    cx.draw_frame().unwrap();
    let copy = cx.debug_bounds("diff-copy-1-0").unwrap();
    cx.simulate_mouse_move(copy.center(), None, Modifiers::none());
    cx.draw_frame().unwrap();
    capture_chat_test(&mut cx, "chat-diff.png");
    cx.simulate_click(copy.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert_eq!(cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())).as_deref(), Some(patch));
    assert!(cx.debug_bounds("diff-code-1-0").is_some());
    assert!(cx.debug_bounds("tool-file-1-0").is_some());
    let output = cx.debug_bounds("script-output-0").unwrap();
    cx.simulate_click(output.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("tool-output-0").is_some());
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_theme_preference(ThemePreference::Light, Some(window), cx);
    });
    cx.draw_frame().unwrap();
    capture_chat_test(&mut cx, "chat-diff-light.png");
    let header = cx.debug_bounds("tool-row-0").unwrap();
    cx.simulate_click(header.origin + point(px(8.0), px(15.0)), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("diff-code-1-0").is_none());
    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        for event in [
            AgentEvent::ToolStart { id: Some("patch".into()), name: "apply_patch".into(), input: String::new() },
            AgentEvent::ToolDiff {
                tool_id: "patch".into(),
                files: vec![("first.rs".into(), "+1|first".into()), ("second.rs".into(), "+1|second".into())],
            },
            AgentEvent::ToolEnd { id: Some("patch".into()), name: "apply_patch".into(), output: "Applied".into(), failed: false },
        ] {
            push_chat_event(&mut chat.messages, event);
        }
        chat.mark_active_dirty();
        chat.notify_content(cx);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("diff-code-1-0").is_none());
    assert!(cx.debug_bounds("diff-code-1-1").is_none());
    let group = cx.debug_bounds("tool-group-0").unwrap();
    cx.simulate_click(group.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let patch = cx.debug_bounds("tool-row-1").unwrap();
    cx.simulate_click(patch.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("diff-code-1-1").is_some());
    assert!(cx.debug_bounds("diff-code-1-1-1").is_some());
}

#[test]
fn long_tool_activity_uses_the_transcripts_scroll_position() {
    use agent_bridge::AgentEvent;

    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let pane_id = state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |state, window, cx| {
        state.set_chat_mode(pane_id, true, window, cx);
        let directory = state.agent_working_directory(state.pane_ref(pane_id).unwrap());
        state.project_change_counts.insert(
            directory,
            Some(project_diff::ChangeSummary {
                files: 1,
                additions: 167,
                deletions: 3,
            }),
        );
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.running = true;
        for i in 0..16 {
            chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Status, format!("History {i}"))));
        }
        push_chat_event(
            &mut chat.messages,
            AgentEvent::Text("I’ll inspect the project first.".into()),
        );
        for index in 0..40 {
            let id = format!("read-{index}");
            let (name, input) = if index == 39 {
                (
                    "edit",
                    r#"{"path":"src/main.rs","old_text":"old","new_text":"new\nline"}"#.into(),
                )
            } else {
                ("read", format!(r#"{{"path":"src/module_{index}.rs"}}"#))
            };
            push_chat_event(
                &mut chat.messages,
                AgentEvent::ToolStart {
                    id: Some(id.clone()),
                    name: name.into(),
                    input,
                },
            );
            if index != 0 {
                push_chat_event(
                    &mut chat.messages,
                    AgentEvent::ToolEnd {
                        id: Some(id),
                        name: name.into(),
                        output: "contents".into(),
                        failed: false,
                    },
                );
            }
        }
        chat.mark_active_dirty();
        cx.notify();
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    let bounds = cx.debug_bounds("agent-chat").expect("transcript viewport");
    let last_call = cx.debug_bounds("tool-row-56").expect("followed tool tail");
    assert!(bounds.contains(&last_call.center()));
    assert!(cx.debug_bounds("tool-edit-stat").is_some());
    assert!(cx.debug_bounds("tool-row-17").is_none());
    assert!(cx.debug_bounds("agent-change-summary").is_none());
    capture_chat_test(&mut cx, "live-tool-activity.png");
    let outer_offset = state.read_with(&cx, |state, _| {
        state
            .pane_ref(pane_id)
            .unwrap()
            .chat
            .list_state
            .logical_scroll_top()
    });
    cx.simulate_event(gpui::ScrollEvent {
        position: last_call.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(750.0))),
        ..Default::default()
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("tool-row-56").is_none());
    let detached = state.read_with(&cx, |state, _| {
        let list = &state.pane_ref(pane_id).unwrap().chat.list_state;
        assert!(!list.is_following_tail(), "the gesture over a tool must detach the transcript itself");
        assert!(list.logical_scroll_top().item_ix < outer_offset.item_ix);
        list.logical_scroll_top()
    });
    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        let event = AgentEvent::ToolStart {
            id: Some("new-call".into()), name: "read".into(), input: r#"{"path":"README.md"}"#.into(),
        };
        chat.observe_status(&event);
        push_chat_event(&mut chat.messages, event);
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    state.read_with(&cx, |state, _| {
        let list = &state.pane_ref(pane_id).unwrap().chat.list_state;
        assert!(!list.is_following_tail());
        assert_eq!(list.logical_scroll_top(), detached, "new activity must not move the reader");
    });
    cx.simulate_event(gpui::ScrollEvent {
        position: bounds.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-2400.0))),
        ..Default::default()
    });
    cx.draw_frame().unwrap();
    assert!(state.read_with(&cx, |state, _| state.pane_ref(pane_id).unwrap().chat.list_state.is_following_tail()));
    let link = cx
        .debug_bounds("tool-file-1-56")
        .expect("editable file path link");
    cx.simulate_click(link.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(state.read_with(&cx, |state, _| {
        state.active_session().unwrap().panes.iter().any(|pane| {
            pane.preview_owner == Some(pane_id)
                && pane
                    .diff_preview
                    .as_ref()
                    .is_some_and(|diff| diff.file_only)
        })
    }));
}

#[test]
fn plan_mode_card_opens_a_right_tab_and_skip_does_not_implement() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let output = std::env::var_os("SHOB_CHAT_CAPTURE_DIR").map(PathBuf::from);
    let capture = |cx: &mut gpui::VisualTestContext, name: &str| {
        if let Some(output) = &output {
            std::fs::create_dir_all(output).unwrap();
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.render_to_image().unwrap().save(output.join(name)).unwrap();
                window.simulate_next_frame(cx);
            });
        }
    };
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        if output.is_some() {
            s.projects[0].sessions[0].kind = SessionKind::Agent;
            s.sidebar_visible = false;
            s.theme_preference = ThemePreference::Dark;
            s.apply_theme_preference(Some(window), cx);
        }
        s.set_chat_mode(id, true, window, cx);
    });
    capture(&mut cx, "plan-before.png");
    cx.update_window_entity(&state, |s, window, cx| {
        let input = s.pane_ref(id).unwrap().input_state.clone().unwrap();
        set_input_text(&input, "/plan".into(), window, cx);
        s.submit_agent_prompt(id, window, cx);
        let pane = s.pane_ref(id).unwrap();
        assert!(pane.chat.plan_mode);
        assert!(!pane.chat.running);
        assert!(pane.chat.messages.is_empty());
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("plan-mode-chip").is_some());
    capture(&mut cx, "plan-composer.png");
    cx.update_window_entity(&state, |s, _, cx| {
        let cwd = s.agent_working_directory(s.pane_ref(id).unwrap());
        let pane = s.pane_mut(id).unwrap();
        let proposal = agent_plan::Proposal {
            id: "plan-2".into(),
            markdown: "# Get started with Shob\n\n## Summary\nBuild Shob, try a native Agent chat in a scratch workspace, and verify workspace restore.\n\n## Steps\n1. Build with `cargo build --locked`.\n2. Run the focused workspace tests.\n3. Try an Agent chat in a scratch workspace.\n\n## Done when\nThe build and tests pass, and a native chat turn completes.".into(),
        };
        pane.chat.pending_plan = Some(agent_plan::Pending { id: proposal.id.clone(), cwd });
        pane.chat.messages.push(Arc::new(ChatMessage::new(ChatRole::User, "Make a plan to get started with Shob".into())));
        pane.chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Assistant, "Here’s a short plan for building and trying Shob.".into())));
        push_chat_event(&mut pane.chat.messages, agent_bridge::AgentEvent::Plan(proposal));
        AppState::update_plan_placeholder(pane, cx);
        assert!(finish_worked_turn(&mut pane.chat.messages, None).is_none());
        pane.chat.mark_active_dirty();
        s.decide_plan(id, "plan-1", false, cx);
        assert_eq!(s.pane_ref(id).unwrap().chat.pending_plan.as_ref().unwrap().id, "plan-2");
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("implement-plan").is_some());
    capture(&mut cx, "plan-proposal.png");
    let card = cx.debug_bounds("proposed-plan").unwrap();
    cx.simulate_click(card.origin + point(px(32.0), px(16.0)), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("plan-tab").is_some());
    assert!(cx.debug_bounds("plan-surface").is_some());
    assert!(cx.debug_bounds("proposed-plan").unwrap().size.height < card.size.height);
    capture(&mut cx, "plan-tab.png");
    let close = cx.debug_bounds("close-plan-tab").unwrap().center();
    cx.simulate_click(close, Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("plan-surface").is_none());
    assert!(cx.debug_bounds("implement-plan").is_some());
    let skip = cx.debug_bounds("skip-plan").unwrap().center();
    cx.simulate_click(skip, Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("implement-plan").is_none());
    state.read_with(&cx, |s, _| {
        let chat = &s.pane_ref(id).unwrap().chat;
        assert!(chat.plan_mode);
        assert!(chat.pending_plan.is_none());
        assert!(!chat.running);
    });
}

#[test]
fn reasoning_starts_folded_and_can_be_expanded_live_and_after_completion() {
    let mut cx = TestAppContext::new();
    let (mut cx, state) = open_app(&mut cx);
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(pane_id, true, window, cx);
        let pane = s.pane_mut(pane_id).unwrap();
        pane.chat.running = true;
        let reasoning = (0..120)
            .map(|line| format!("Reasoning paragraph {line}.\n\n"))
            .collect::<String>();
        push_chat_event(
            &mut pane.chat.messages,
            agent_bridge::AgentEvent::Thinking(reasoning),
        );
    });
    cx.draw_frame().expect("draw live reasoning header");
    assert!(cx.debug_bounds("thinking-body-0").is_none());
    let preview = cx.debug_bounds("thinking-live-preview-0").expect("compact live preview");
    let expected_height = cx.update(|_, cx| reasoning_preview_height(agent_appearance::content_size(cx)));
    assert_eq!(preview.size.height, expected_height);
    capture_chat_test(&mut cx, "reasoning-live.png");
    cx.update_window_entity(&state, |s, _, cx| {
        let pane = s.pane_mut(pane_id).unwrap();
        push_chat_event(
            &mut pane.chat.messages,
            agent_bridge::AgentEvent::Thinking("Latest reasoning at the bottom. ".repeat(128)),
        );
        pane.chat.invalidate_message_row(0);
        pane.chat.notify_content(cx);
        cx.notify();
    });
    cx.draw_frame().expect("draw another burst of reasoning");
    assert_eq!(cx.debug_bounds("thinking-live-preview-0"), Some(preview));
    let row = cx.debug_bounds("thinking-row-0").expect("thinking row");
    cx.simulate_click(row.origin + point(px(20.0), px(10.0)), Modifiers::default());
    cx.draw_frame().expect("expand live reasoning");
    cx.run_until_parked();
    cx.draw_frame().expect("draw parsed reasoning");
    assert!(cx.debug_bounds("thinking-body-0").is_some());
    assert_eq!(cx.debug_bounds("thinking-row-0").unwrap().top(), row.top());
    state.read_with(&cx, |s, _| {
        let list = &s.pane_ref(pane_id).unwrap().chat.list_state;
        assert!(!list.is_following_tail(), "opening tall output must not jump to its end");
    });
    cx.update_window_entity(&state, |s, _, cx| {
        let pane = s.pane_mut(pane_id).unwrap();
        let event = agent_bridge::AgentEvent::Thinking("another reasoning line\n".into());
        pane.chat.observe_status(&event);
        push_chat_event(&mut pane.chat.messages, event);
        assert!(pane.chat.messages[0].expanded);
        cx.notify();
    });
    cx.draw_frame().expect("draw expanded reasoning delta");
    assert!(cx.debug_bounds("thinking-body-0").is_some());
    cx.update_window_entity(&state, |s, _, cx| {
        let pane = s.pane_mut(pane_id).unwrap();
        let event = agent_bridge::AgentEvent::Text("Answer".into());
        pane.chat.observe_status(&event);
        push_chat_event(&mut pane.chat.messages, event);
        cx.notify();
    });
    cx.draw_frame().expect("draw completed reasoning header");
    capture_chat_test(&mut cx, "reasoning-settled.png");
    assert!(cx.debug_bounds("thinking-live-preview-0").is_none());
    assert!(cx.debug_bounds("thinking-body-0").is_none());
    let row = cx.debug_bounds("thinking-row-0").expect("thinking row");
    cx.simulate_click(row.origin + point(px(20.0), px(10.0)), Modifiers::default());
    cx.draw_frame().expect("expand completed reasoning");
    let body = cx
        .debug_bounds("thinking-body-0")
        .expect("completed reasoning is visible");
    assert!(
        body.size.height > px(40.0),
        "the visible body contains multiple lines: {:?}",
        body.size.height
    );
    let row = cx.debug_bounds("thinking-row-0").expect("thinking row");
    cx.simulate_click(row.origin + point(px(20.0), px(10.0)), Modifiers::default());
    cx.draw_frame().expect("draw folded reasoning");
    assert!(cx.debug_bounds("thinking-body-0").is_none());
}

#[test]
fn saved_model_inherits_pi_thinking_unless_fast_mode_is_enabled() {
    let mut chat = PaneChat {
        selected_model: Some(agent_auth::AgentModel {
            provider: "google-antigravity".into(),
            id: "gemini-3.8-flash".into(),
            backend: agent_auth::ModelBackend::Shob,
        }),
        ..PaneChat::default()
    };
    assert_eq!(chat.mode_thinking_level(), "inherit");
    assert_eq!(
        agent_model_selector(chat.selected_model.as_ref().unwrap()),
        "google-antigravity/gemini-3.8-flash"
    );
    chat.fast_mode = true;
    chat.selected_model.as_mut().unwrap().provider = "google".into();
    assert_eq!(chat.mode_thinking_level(), "low");
}

#[test]
fn reasoning_preferences_follow_the_selected_model() {
    let mut chat = PaneChat::default();
    let model = |id: &str| agent_auth::AgentModel {
        provider: "test".into(),
        id: id.into(),
        backend: agent_auth::ModelBackend::Embedded,
    };
    chat.thinking_by_model
        .insert("test/first".into(), "medium".into());
    chat.thinking_by_model
        .insert("test/second".into(), "high".into());
    chat.selected_model = Some(model("first"));
    assert_eq!(chat.mode_thinking_level(), "medium");
    chat.selected_model = Some(model("second"));
    assert_eq!(chat.mode_thinking_level(), "high");
    chat.selected_model = Some(model("third"));
    assert_eq!(chat.mode_thinking_level(), "inherit");
}

#[test]
fn first_response_provider_is_recorded_once_from_the_running_model() {
    load_provider_icons();
    let model = |provider: &str| agent_auth::AgentModel {
        provider: provider.into(),
        id: "model".into(),
        backend: agent_auth::ModelBackend::Shob,
    };
    let mut chat = PaneChat {
        bridge_model: Some(model("anthropic")),
        selected_model: Some(model("openai")),
        ..Default::default()
    };
    assert!(
        !chat
            .record_first_response_provider(&agent_bridge::AgentEvent::Thinking("thinking".into()))
    );
    assert!(!chat.record_first_response_provider(&agent_bridge::AgentEvent::Text(String::new())));
    assert!(chat.record_first_response_provider(&agent_bridge::AgentEvent::Text("Hello".into())));
    chat.bridge_model = Some(model("openai"));
    assert!(!chat.record_first_response_provider(&agent_bridge::AgentEvent::Text("Next".into())));
    assert_eq!(chat.first_response_provider.as_deref(), Some("anthropic"));
    assert_eq!(
        provider_icon_path(chat.first_response_provider.as_deref().unwrap()).as_ref(),
        "icons/provider/anthropic.svg"
    );
}

#[test]
fn reasoning_selection_is_saved_and_rejects_unsupported_levels() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, _, cx| {
        let model = agent_auth::AgentModel {
            provider: "google-antigravity".into(),
            id: "gemini-3.8-flash".into(),
            backend: agent_auth::ModelBackend::Embedded,
        };
        s.agent_catalog.data.set_levels(&model, &["off", "minimal", "medium"]);
        s.agent_catalog.data.publish();
        s.pane_mut(id).unwrap().chat.selected_model = Some(model);
        s.set_reasoning_effort(id, "medium", cx);
        s.set_reasoning_effort(id, "high", cx);
        s.set_reasoning_effort(id, "unsupported", cx);
        assert_eq!(s.pane_ref(id).unwrap().chat.mode_thinking_level(), "medium");
        assert_eq!(
            s.saved_workspace(cx).projects[0].sessions[0].panes[0]
                .chat
                .thinking_by_model
                .get("google-antigravity/gemini-3.8-flash")
                .map(String::as_str),
            Some("medium")
        );
    });
}

#[test]
fn explicit_effort_preserves_model_and_fast_deep_clears_override() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.draw_frame().unwrap();
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let model = agent_auth::AgentModel {
        provider: "google".into(),
        id: "gemini-3.8-flash".into(),
        backend: agent_auth::ModelBackend::Embedded,
    };
    let efforts = ["off", "auto", "minimal", "low", "medium", "high", "xhigh", "max", "persistent"];
    cx.update_window_entity(&state, |s, _, _| {
        s.agent_catalog.data.set_levels(&model, &efforts);
        s.agent_catalog.data.publish();
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.active = true;
        chat.selected_model = Some(model.clone());
    });
    for effort in std::iter::once("inherit").chain(efforts) {
        cx.update_window_entity(&state, |s, window, cx| {
            let input = s.pane_ref(id).unwrap().input_state.clone().unwrap();
            input.update(cx, |input, cx| {
                input.set_value(format!("/thinking {effort}"), window, cx)
            });
            s.submit_agent_prompt(id, window, cx);
        });
        state.read_with(&cx, |s, cx| {
            let chat = &s.pane_ref(id).unwrap().chat;
            assert_eq!(chat.selected_model.as_ref(), Some(&model));
            assert_eq!(chat.thinking_override.as_deref(), Some(effort));
            assert_eq!(chat.mode_thinking_level(), effort);
            assert_eq!(
                s.saved_workspace(cx).projects[0].sessions[0].panes[0]
                    .chat
                    .thinking_override
                    .as_deref(),
                Some(effort)
            );
        });
    }
    cx.update_window_entity(&state, |s, window, cx| {
        let input = s.pane_ref(id).unwrap().input_state.clone().unwrap();
        input.update(cx, |input, cx| {
            input.set_value("/thinking invalid", window, cx)
        });
        s.submit_agent_prompt(id, window, cx);
        assert_eq!(
            s.pane_ref(id).unwrap().chat.thinking_override.as_deref(),
            Some("persistent")
        );
        s.toggle_fast_mode(id, cx);
        assert!(s.pane_ref(id).unwrap().chat.thinking_override.is_none());
        assert_eq!(
            s.pane_ref(id).unwrap().chat.selected_model.as_ref(),
            Some(&model)
        );
        s.pane_mut(id).unwrap().chat.selected_model = None;
        input.update(cx, |input, cx| {
            input.set_value("/thinking high", window, cx)
        });
        s.submit_agent_prompt(id, window, cx);
        assert!(s.pane_ref(id).unwrap().chat.thinking_override.is_none());
    });
}

#[test]
fn agent_dynamic_autoscroll_and_user_lock() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_theme_preference(ThemePreference::Dark, Some(window), cx);
        s.set_chat_mode(id, true, window, cx);
        let pane = s.pane_mut(id).unwrap();
        assert!(pane.chat.list_state.is_following_tail());
        for i in 0..15 {
            pane.chat.messages.push(Arc::new(ChatMessage::new(
                if i % 2 == 0 {
                    ChatRole::User
                } else {
                    ChatRole::Assistant
                },
                format!("Message {i} with several lines of text to ensure vertical scrollability."),
            )));
        }
    });
    cx.draw_frame()
        .expect("draw chat frame with autoscroll pinned");
    state.read_with(&cx, |s, _| {
        let pane = s.pane_ref(id).unwrap();
        assert_eq!(
            pane.chat.list_state.is_scrolled_to_end(),
            Some(true),
            "autoscroll must follow the end of the transcript"
        );
    });

    cx.update_window_entity(&state, |s, _, cx| {
        let pane = s.pane_mut(id).unwrap();
        for i in 15..25 {
            pane.chat.messages.push(Arc::new(ChatMessage::new(
                ChatRole::Assistant,
                format!("New streamed chunk {i} making the conversation much taller!"),
            )));
        }
        cx.notify();
    });
    cx.draw_frame()
        .expect("draw frame after new streamed chunks");
    state.read_with(&cx, |s, _| {
        let pane = s.pane_ref(id).unwrap();
        assert_eq!(
            pane.chat.list_state.is_scrolled_to_end(),
            Some(true),
            "autoscroll must follow growing content to the new bottom"
        );
    });
    // A real scroll gesture must release following, not just a state change.
    let bounds = cx.debug_bounds("agent-chat").expect("chat viewport");
    cx.simulate_event(gpui::ScrollEvent {
        position: bounds.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(300.0))),
        modifiers: Default::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.draw_frame()
        .expect("draw chat frame with autoscroll unpinned");
    state.read_with(&cx, |s, _| {
        let pane = s.pane_ref(id).unwrap();
        assert!(!pane.chat.list_state.is_following_tail());
    });

    // Streaming must preserve the reader's position until they return to the end.
    let anchor = state.read_with(&cx, |s, _| {
        s.pane_ref(id).unwrap().chat.list_state.logical_scroll_top()
    });
    cx.update_window_entity(&state, |s, _, cx| {
        let pane = s.pane_mut(id).unwrap();
        pane.chat.messages.push(Arc::new(ChatMessage::new(
            ChatRole::Assistant,
            "More output while reading history".into(),
        )));
        cx.notify();
    });
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, _| {
        let chat = &s.pane_ref(id).unwrap().chat;
        assert!(!chat.list_state.is_following_tail());
        assert_eq!(chat.list_state.logical_scroll_top(), anchor);
    });

    cx.simulate_event(gpui::ScrollEvent {
        position: bounds.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-10000.0))),
        modifiers: Default::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, _| {
        assert!(
            s.pane_ref(id).unwrap().chat.list_state.is_following_tail(),
            "scrolling to the end resumes following"
        );
    });

    // Scrollbar moves must follow the same rules as wheel gestures.
    cx.update_window_entity(&state, |s, _, cx| {
        let list = &s.pane_ref(id).unwrap().chat.list_state;
        list.set_offset_from_scrollbar(gpui::point(px(0.0), px(0.0)));
        cx.notify();
    });
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, _| {
        let list = &s.pane_ref(id).unwrap().chat.list_state;
        assert_eq!(list.logical_scroll_top().item_ix, 0);
        assert!(!list.is_following_tail());
    });

    // The jump button restores following, even after content has grown.
    let button = cx
        .debug_bounds("scroll-to-bottom-btn")
        .expect("jump to bottom button");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    state.read_with(&cx, |s, _| {
        let pane = s.pane_ref(id).unwrap();
        assert!(
            pane.chat.list_state.is_following_tail(),
            "the list must resume following the tail"
        );
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("scroll-to-bottom-btn").is_none());

    cx.update_window_entity(&state, |s, _, cx| {
        let list = &s.pane_ref(id).unwrap().chat.list_state;
        list.set_offset_from_scrollbar(gpui::point(px(0.0), px(0.0)));
        list.set_offset_from_scrollbar(-list.max_offset_for_scrollbar());
        cx.notify();
    });
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, _| {
        let list = &s.pane_ref(id).unwrap().chat.list_state;
        assert!(list.is_following_tail(), "the bottom of the track must resume following");
    });
    assert!(cx.debug_bounds("scroll-to-bottom-btn").is_none());
}

#[test]
fn live_status_stays_above_composer_while_reading_history() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        window.set_scroll_layers(true);
        s.set_chat_mode(id, true, window, cx);
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.running = true;
        chat.messages.clear();
        chat.messages.push(Arc::new(ChatMessage::new(
            ChatRole::User,
            "Show the file tree.".into(),
        )));
        push_chat_event(
            &mut chat.messages,
            agent_bridge::AgentEvent::Text("```text\nshob/\n".into()),
        );
        cx.notify();
    });
    cx.draw_commands();
    cx.run_until_parked();
    cx.draw_commands();

    for delta in [
        "├── file.rs\n".repeat(5),
        "├── file.rs\n".repeat(12),
        "├── file.rs\n".repeat(23),
        "└── Cargo.toml\n```\n\nThis is the project root.".into(),
    ] {
        cx.update_window_entity(&state, |s, _, cx| {
            let chat = &mut s.pane_mut(id).unwrap().chat;
            let event = agent_bridge::AgentEvent::Text(delta);
            chat.observe_status(&event);
            push_chat_event(&mut chat.messages, event);
            chat.notify_content(cx);
        });
        for _ in 0..2 {
            cx.draw_commands();
            if let (Some(message), Some(activity)) = (
                cx.debug_bounds("chat-message-1"),
                cx.debug_bounds("agent-activity"),
            ) {
                assert!(
                    activity.top() >= message.bottom(),
                    "activity {activity:?} overlaps the streaming response {message:?}",
                );
            }
            cx.run_until_parked();
        }
    }

    cx.draw_commands();
    let activity = cx.debug_bounds("agent-activity").expect("live status");
    let composer = cx.debug_bounds("shob-input-bar").expect("composer");
    assert!(activity.bottom() <= composer.top());
    state.read_with(&cx, |s, _| {
        let list = &s.pane_ref(id).unwrap().chat.list_state;
        assert_eq!(list.item_count(), 2, "the status is not a transcript row");
        assert!(list.is_following_tail());
    });

    let transcript = cx.debug_bounds("agent-chat").expect("transcript");
    cx.simulate_event(gpui::ScrollEvent {
        position: transcript.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(10000.0))),
        modifiers: Default::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.draw_commands();
    assert_eq!(cx.debug_bounds("agent-activity"), Some(activity));
    assert!(cx.debug_bounds("scroll-to-bottom-btn").is_some());

    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(id).unwrap().chat;
        let event = agent_bridge::AgentEvent::Done;
        chat.observe_status(&event);
        push_chat_event(&mut chat.messages, event);
        chat.notify_content(cx);
    });
    cx.draw_commands();
    cx.run_until_parked();
    cx.draw_commands();
    assert!(cx.debug_bounds("agent-activity").is_none());
}

#[test]
fn streaming_remeasure_preserves_offset_inside_message() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(id, true, window, cx);
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.messages.clear();
        chat.running = true;
        push_chat_event(
            &mut chat.messages,
            agent_bridge::AgentEvent::Text("A long paragraph of streaming output.\n\n".repeat(100)),
        );
        cx.notify();
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    cx.draw_frame().unwrap();
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.list_state.scroll_to(gpui::ListOffset {
            item_ix: 0,
            offset_in_item: px(200.0),
        });
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let anchor = state.read_with(&cx, |s, _| {
        s.pane_ref(id).unwrap().chat.list_state.logical_scroll_top()
    });
    assert_eq!(anchor.item_ix, 0);
    assert!(anchor.offset_in_item > px(0.0));
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(id).unwrap().chat;
        push_chat_event(
            &mut chat.messages,
            agent_bridge::AgentEvent::Text("More streaming output".into()),
        );
        chat.mark_active_dirty();
        cx.notify();
    });
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, _| {
        let chat = &s.pane_ref(id).unwrap().chat;
        assert!(!chat.list_state.is_following_tail());
        assert_eq!(chat.list_state.logical_scroll_top(), anchor);
    });
}

#[test]
fn model_selection_does_not_reauthenticate_ready_provider() {
    use gpui::Modifiers;
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let model = agent_auth::AgentModel {
        provider: "google-antigravity".into(),
        id: "gemini-example".into(),
        backend: agent_auth::ModelBackend::Shob,
    };
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(id, true, window, cx);
        let input = s.pane_ref(id).unwrap().input_state.clone().unwrap();
        input.update(cx, |input, cx| input.set_value("/model", window, cx));
        s.execute_pane_input(id, window, cx);
        s.agent_catalog.data.providers = vec![agent_auth::Provider {
            name: Some("Google Antigravity".into()),
            custom: false,
            id: "google-antigravity".into(),
            ready: true,
            source: Some("stored".into()),
        }];
        s.agent_catalog.data.models = vec![model.clone()];
        s.agent_catalog.data.set_levels(&model, &["low", "medium", "high"]);
        s.agent_catalog.data.publish();
    });
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, _| {
        let auth = s.pane_ref(id).unwrap().chat.auth.as_ref().unwrap();
        assert!(matches!(auth.page, AgentDialogPage::Models));
        assert!(auth.login.is_none());
    });
    assert!(
        cx.debug_bounds("auth-provider-0").is_none(),
        "model page must not show login rows"
    );
    let bounds = cx.debug_bounds("agent-more-providers").unwrap();
    let center = point(
        bounds.origin.x + bounds.size.width / 2.0,
        bounds.origin.y + bounds.size.height / 2.0,
    );
    cx.simulate_mouse_move(center, None, Modifiers::default());
    cx.simulate_click(center, Modifiers::default());
    cx.draw_frame().unwrap();
    let bounds = cx.debug_bounds("auth-provider-0").unwrap();
    let center = point(
        bounds.origin.x + px(10.0),
        bounds.origin.y + bounds.size.height / 2.0,
    );
    cx.simulate_mouse_move(center, None, Modifiers::default());
    cx.simulate_click(center, Modifiers::default());
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, _| {
        let auth = s.pane_ref(id).unwrap().chat.auth.as_ref().unwrap();
        assert!(matches!(auth.page, AgentDialogPage::Models));
        assert!(
            auth.login.is_none(),
            "clicking a ready provider must not start a second login"
        );
    });
    let bounds = cx.debug_bounds("agent-model-0").unwrap();
    let center = point(
        bounds.origin.x + px(10.0),
        bounds.origin.y + bounds.size.height / 2.0,
    );
    cx.simulate_mouse_move(center, None, Modifiers::default());
    cx.simulate_click(center, Modifiers::default());
    state.read_with(&cx, |s, _| {
        let pane = s.pane_ref(id).unwrap();
        assert!(
            pane.chat.auth.is_some(),
            "the picker stays open to configure reasoning"
        );
        assert_eq!(pane.chat.selected_model.as_ref(), Some(&model));
    });
    cx.draw_frame().unwrap();
    assert!(
        cx.debug_bounds("picker-reasoning-provider-Google Antigravity")
            .is_some()
    );
    cx.simulate_keystrokes("escape");
    state.read_with(&cx, |s, _| {
        assert!(s.pane_ref(id).unwrap().chat.auth.is_none())
    });
}

#[test]
fn custom_provider_form_can_be_opened_and_cancelled_without_saving() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.open_agent_auth(id, AgentDialogPage::Auth, window, cx);
        let auth = s.pane_mut(id).unwrap().chat.auth.as_mut().unwrap();
        auth.selected = None;
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let button = cx.debug_bounds("add-compatible-provider").unwrap();
    let panel = cx.debug_bounds("agent-provider-panel").unwrap();
    assert!((button.center().x - panel.center().x).abs() < px(1.0));
    cx.simulate_click(button.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-dialog-filter").is_none());
    cx.simulate_input("my-gateway");
    state.read_with(&cx, |s, cx| {
        let auth = s.pane_ref(id).unwrap().chat.auth.as_ref().unwrap();
        let fields = auth.custom_provider.as_ref().unwrap();
        assert_eq!(fields[0].read(cx).value().as_str(), "my-gateway");
        assert!(auth.selected.is_none());
        assert!(auth.provider_operation.is_none());
    });
    cx.draw_frame().unwrap();
    let cancel = cx.debug_bounds("cancel-compatible-provider").unwrap();
    cx.simulate_click(cancel.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, _| {
        let auth = s.pane_ref(id).unwrap().chat.auth.as_ref().unwrap();
        assert!(auth.custom_provider.is_none());
        assert!(auth.provider_operation.is_none());
    });
    assert!(cx.debug_bounds("add-compatible-provider").is_some());
    cx.simulate_input("openai");
    state.read_with(&cx, |s, cx| {
        let auth = s.pane_ref(id).unwrap().chat.auth.as_ref().unwrap();
        assert_eq!(auth.filter.read(cx).value().as_str(), "openai");
    });
}

#[test]
fn test_api_key_input_typing() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);

    cx.update_window_entity(&state, |s, window, cx| {
        s.open_agent_auth(id, AgentDialogPage::Auth, window, cx);
        s.agent_catalog.data.set_auth_methods("commandcode", agent_auth::AuthMethods {
            api_key: true,
            oauth: false,
        });
        s.agent_catalog.data.publish();
        s.select_provider_for_auth(id, "commandcode".into(), window, cx);
    });
    cx.draw_frame().unwrap();

    let focused = state.read_with(&cx, |s, _| {
        let auth = s.pane_ref(id).unwrap().chat.auth.as_ref().unwrap();
        auth.selected.clone()
    });
    assert_eq!(focused.as_deref(), Some("commandcode"));
    cx.run_until_parked();
    cx.draw_frame().unwrap();

    cx.simulate_input("my-secret-key-123");
    cx.draw_frame().unwrap();

    let (auth_val, bottom_val) = state.read_with(&cx, |s, cx| {
        let pane = s.pane_ref(id).unwrap();
        let auth = pane.chat.auth.as_ref().unwrap();
        let auth_v = auth.input.read(cx).value().to_string();
        let bottom_v = pane
            .input_state
            .as_ref()
            .unwrap()
            .read(cx)
            .value()
            .to_string();
        (auth_v, bottom_v)
    });
    assert_eq!(auth_val, "my-secret-key-123");
    assert_eq!(bottom_val, "");

    // Saving and disconnecting use the real credential store. Exercise those
    // operations in isolated processes, never against the user's account.
}

#[test]
fn model_favorites_filter_the_list_without_hiding_models() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let model = agent_auth::AgentModel {
        provider: "openai".into(),
        id: "example-model".into(),
        backend: agent_auth::ModelBackend::Embedded,
    };
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(id, true, window, cx);
        s.open_agent_auth(id, AgentDialogPage::Models, window, cx);
        s.pane_mut(id).unwrap().chat.selected_model = Some(model.clone());
        s.agent_catalog.data.providers = vec![agent_auth::Provider {
            name: None,
            custom: false,
            id: "openai".into(),
            ready: true,
            source: None,
        }];
        s.agent_catalog.data.models = vec![model.clone()];
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-model-0").is_some());
    let favorites = cx.debug_bounds("model-picker-favorites").unwrap();
    let provider = cx.debug_bounds("model-provider-filter-openai").unwrap();
    cx.simulate_click(favorites.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-model-0").is_none());

    cx.simulate_click(provider.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    let star = cx.debug_bounds("favorite-model-0").unwrap();
    cx.simulate_click(star.center(), Modifiers::default());
    cx.simulate_click(favorites.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-model-0").is_some());
    state.read_with(&cx, |s, _| {
        assert_eq!(s.settings.favorite_agent_models, vec![model.clone()]);
        assert_eq!(
            s.pane_ref(id).unwrap().chat.selected_model.as_ref(),
            Some(&model)
        );
        let saved = serde_json::to_string(&s.saved_settings()).unwrap();
        let restored: settings::AppSettings = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.favorite_agent_models, vec![model.clone()]);
        let legacy = saved.replace("favorite_agent_models", "enabled_agent_models");
        let migrated: settings::AppSettings = serde_json::from_str(&legacy).unwrap();
        assert_eq!(migrated.favorite_agent_models, vec![model.clone()]);
    });

    cx.update_window_entity(&state, |s, _, cx| {
        s.settings.favorite_agent_models[0].backend = agent_auth::ModelBackend::Shob;
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let star = cx.debug_bounds("favorite-model-0").unwrap();
    cx.simulate_click(star.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-model-0").is_none());
    cx.simulate_click(provider.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("agent-model-0").is_some());
}

fn capture_chat_test(cx: &mut gpui::VisualTestContext, name: &str) {
    if let Ok(folder) = std::env::var("SHOB_CHAT_CAPTURE_DIR") {
        for _ in 0..8 {
            cx.run_until_parked();
            cx.draw_commands();
        }
        std::fs::create_dir_all(&folder).unwrap();
        let path = PathBuf::from(folder).join(name);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.render_to_image().unwrap().save(path).unwrap();
            window.simulate_next_frame(cx);
        });
    }
}

#[test]
fn streamed_chart_waits_for_the_fence_and_switches_views_inline() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.simulate_resize(gpui::size(px(860.0), px(750.0)));
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let open_chart = concat!(
        "Here is the measured activity.\n\n```shob-chart\n",
        r#"{"title":"Weekly merged PRs by model","series":["Model A","Model B","Model C"],"controls":[["PRs","Lines added"],["Count","Share"]],"views":[{"groups":[{"label":"Nov 1","values":[12,2,10]},{"label":"Nov 8","values":[18,6,14]},{"label":"Nov 15","values":[16,8,12]}],"annotation":{"at":1,"label":"Nov 8: New model enabled"}},{"scale":"percent","groups":[{"label":"Nov 1","values":[12,2,10]}]},{"groups":[{"label":"Nov 1","values":[40,20,50]}]},{"scale":"percent","groups":[{"label":"Nov 1","values":[40,20,50]}]}]}"#,
        "\n",
    );
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_theme_preference(ThemePreference::Dark, Some(window), cx);
        s.set_chat_mode(pane_id, true, window, cx);
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        push_chat_event(&mut chat.messages, agent_bridge::AgentEvent::Text(open_chart.into()));
        // Larger than a normal Markdown tail, but still within the chart schema's limit.
        push_chat_event(&mut chat.messages, agent_bridge::AgentEvent::Text(format!("{}\n", " ".repeat(STREAM_LIVE_BYTES + 100))));
        publish_chat_stream(chat.messages.last_mut().unwrap());
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("shob-chart").is_none());
    assert!(cx.debug_bounds("chat-stream-artifact-pending").is_some());
    assert!(cx.debug_bounds("stream-live-preview").is_none());

    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        push_chat_event(&mut chat.messages, agent_bridge::AgentEvent::Text("```\n\nAnd the rest continues.".into()));
        publish_chat_stream(chat.messages.last_mut().unwrap());
        let view = chat.messages.last().unwrap().stream.as_ref().unwrap();
        assert_eq!(view.tail.as_str(), "And the rest continues.");
        assert!(!view.artifact_pending && !view.plain_tail);
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("shob-chart-view-0").is_some());
    capture_chat_test(&mut cx, "shob-chart-dark.png");

    for (option, view) in [("shob-chart-option-1-1", "shob-chart-view-1"), ("shob-chart-option-0-1", "shob-chart-view-3")] {
        let button = cx.debug_bounds(option).expect("visible chart control");
        cx.simulate_click(button.center(), Modifiers::none());
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds(view).is_some());
    }

    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        finish_chat_streaming(&mut chat.messages);
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("shob-chart-view-3").is_some(), "completion must preserve the active chart");
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_theme_preference(ThemePreference::Light, Some(window), cx);
    });
    capture_chat_test(&mut cx, "shob-chart-light.png");
}

#[test]
fn streamed_rich_markdown_renders_carousel_math_tasks_and_disclosure() {
    use agent_bridge::AgentEvent;
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.simulate_resize(gpui::size(px(850.), px(920.)));
    let pane = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_theme_preference(ThemePreference::Dark, Some(window), cx);
        s.set_chat_mode(pane, true, window, cx);
        let chat = &mut s.pane_mut(pane).unwrap().chat;
        push_chat_event(&mut chat.messages, AgentEvent::Text(concat!(
            "### Results\n\n",
            "- [x] Measure `renderer`\n  - Nested bullet\n- [ ] Run again\n\n",
            "0. First item\n1. Second item\n\n",
            "$$\\frac{52,119,456}{1024^2} \\approx 49.70$$\n\n",
            "\\[\n\\begin{pmatrix}1 & 2 \\\\ 3 & 4\\end{pmatrix}\n\\]\n\n",
            "<details>\n<summary>Observed totals</summary>\n\n- **Blitz:** `7.79 MiB`\n\n</details>\n\n",
            "```carousel\n**Slide 1 — Blitz**\nHTML layout.\n<!-- slide -->\n**Slide 2 — Boa**\n- Runtime details\n<!-- slide -->\n**Slide 3 — Vello**\nRasterizes the scene.\n",
        ).into()));
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("chat-stream-artifact-pending").is_some());
    assert!(cx.debug_bounds("chat-carousel").is_none());
    for selector in ["markdown-task-true", "markdown-task-false", "markdown-list-bullet", "markdown-list-0", "markdown-list-1", "chat-markdown-math", "chat-markdown-math-grid", "chat-details-summary"] {
        assert!(cx.debug_bounds(selector).is_some(), "missing {selector}");
    }
    assert!(cx.debug_bounds("chat-details-body").is_none());
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane).unwrap().chat;
        push_chat_event(&mut chat.messages, AgentEvent::Text("```\n".into()));
        publish_chat_stream(chat.messages.last_mut().unwrap());
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("chat-carousel-slide-0").is_some());
    for (button, slide) in [("chat-carousel-next", "chat-carousel-slide-1"), ("chat-carousel-next", "chat-carousel-slide-2"), ("chat-carousel-prev", "chat-carousel-slide-1")] {
        let button = cx.debug_bounds(button).unwrap().center();
        cx.simulate_click(button, Modifiers::none());
        cx.draw_frame().unwrap();
        cx.run_until_parked();
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds(slide).is_some());
    }
    let summary = cx.debug_bounds("chat-details-summary").unwrap().center();
    cx.simulate_click(summary, Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("chat-details-body").is_some());
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane).unwrap().chat;
        finish_chat_streaming(&mut chat.messages);
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("chat-details-body").is_some());
    assert!(cx.debug_bounds("chat-carousel-slide-1").is_some());
    capture_chat_test(&mut cx, "chat-carousel-math-tasks.png");
}

#[test]
fn chat_media_pairs_images_and_keeps_video_players_lazy() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.simulate_resize(gpui::size(px(920.), px(1100.)));
    let pane = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let assets = url::Url::from_directory_path(env!("CARGO_MANIFEST_DIR")).unwrap();
    let empty = tempfile::tempdir().unwrap();
    let missing = url::Url::from_file_path(empty.path().join("demo.webm")).unwrap();
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(pane, true, window, cx);
        let chat = &mut s.pane_mut(pane).unwrap().chat;
        push_chat_event(&mut chat.messages, agent_bridge::AgentEvent::Text(format!(
            "![Workspace]({assets}assets/icons/shob.png)\n\n![Claude]({assets}assets/logos/claude.png)\n![Codex]({assets}assets/logos/codex.png)"
        )));
        chat.notify_content(cx);
    });
    for _ in 0..5 {
        cx.run_until_parked();
        cx.draw_frame().unwrap();
    }
    let full = cx.debug_bounds("chat-image-single").expect("single image");
    let tile = cx.debug_bounds("chat-image-tile").expect("grid cell");
    assert!(tile.size.width > px(100.) && tile.size.width <= full.size.width / 2.);
    assert!(cx.debug_bounds("chat-image-loaded").is_some());
    capture_chat_test(&mut cx, "chat-media-streaming.png");
    for delta in [
        "\n![Walkthrough](https://youtu.be/dQw".to_string(),
        format!("4w9WgXcQ \"poster:{assets}assets/logos/agy.png\")\n![Recording]({missing} \"poster:{assets}assets/icons/browser-color.png\")"),
        String::new(),
    ] {
        cx.update_window_entity(&state, |s, _, cx| {
            let chat = &mut s.pane_mut(pane).unwrap().chat;
            if delta.is_empty() {
                finish_chat_streaming(&mut chat.messages);
            } else {
                push_chat_event(&mut chat.messages, agent_bridge::AgentEvent::Text(delta));
                publish_chat_stream(chat.messages.last_mut().unwrap());
            }
            chat.notify_content(cx);
        });
        for _ in 0..4 {
            cx.run_until_parked();
            cx.draw_frame().unwrap();
        }
        assert_eq!(cx.debug_bounds("chat-image-tile").unwrap().size, tile.size);
        assert!(cx.debug_bounds("chat-image-loaded").is_some());
    }
    let video = cx.debug_bounds("chat-video").expect("video card");
    assert!(video.origin.y > tile.origin.y);
    assert!(cx.debug_bounds("browser-page").is_none());
    capture_chat_test(&mut cx, "chat-media.png");
    cx.simulate_click(tile.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    cx.background_executor.advance_clock(std::time::Duration::from_millis(300));
    cx.draw_frame().unwrap();
    let expanded = cx.debug_bounds("chat-media-preview").expect("image dialog");
    assert!(expanded.size.height > tile.size.height && expanded.size.width < px(920.));
    capture_chat_test(&mut cx, "chat-image-modal.png");
    cx.simulate_resize(gpui::size(px(460.), px(420.)));
    cx.draw_frame().unwrap();
    let small = cx.debug_bounds("chat-media-preview").unwrap();
    assert!(small.size.height < expanded.size.height);
    assert!(small.left() >= px(0.) && small.right() <= px(460.) && small.bottom() <= px(420.));
    capture_chat_test(&mut cx, "chat-image-modal-small.png");
    cx.simulate_keystrokes("escape");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("chat-media-preview").is_none());
    cx.simulate_resize(gpui::size(px(920.), px(1100.)));
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    #[cfg(embedded_browser)]
    {
        assert!(cx.debug_bounds("chat-video-poster").is_some());
        let local = cx.debug_bounds("chat-video-local").unwrap();
        let remote = cx.debug_bounds("chat-video-remote").unwrap();
        assert!(local.origin.x > remote.origin.x);
        cx.simulate_click(local.center(), Modifiers::none());
        cx.run_until_parked();
        cx.draw_frame().unwrap();
        cx.background_executor.advance_clock(std::time::Duration::from_millis(300));
        cx.draw_frame().unwrap();
        let player = cx.debug_bounds("chat-media-preview").expect("video dialog");
        assert!(player.size.width > local.size.width);
        assert!(cx.debug_bounds("chat-video-error").is_some());
        assert!(cx.debug_bounds("chat-video-remote").is_some());
        capture_chat_test(&mut cx, "chat-media-controls-light.png");
        cx.update_window_entity(&state, |s, window, cx| {
            s.set_theme_preference(ThemePreference::Dark, Some(window), cx);
        });
        cx.draw_frame().unwrap();
        capture_chat_test(&mut cx, "chat-media-controls-dark.png");
        let open = cx.debug_bounds("chat-media-open").unwrap();
        let close = cx.debug_bounds("chat-media-close").unwrap();
        assert_eq!(open.center().y, close.center().y);
        assert!(open.right() < close.left());
        cx.simulate_click(close.center(), Modifiers::none());
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("chat-media-preview").is_none());
        let single = cx.debug_bounds("chat-image-single").unwrap();
        cx.simulate_click(single.center(), Modifiers::none());
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("chat-media-preview").is_some());
        cx.simulate_click(point(px(35.), px(100.)), Modifiers::none());
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("chat-media-preview").is_none());
    }
}

#[test]
fn mermaid_reply_opens_a_larger_diagram_from_the_transcript() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.simulate_resize(gpui::size(px(900.0), px(720.0)));
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_theme_preference(ThemePreference::Dark, Some(window), cx);
        s.set_chat_mode(pane_id, true, window, cx);
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Assistant,
            "Session architecture\n\n```mermaid\nflowchart TD\n  A[Shob Desktop] & B[Remote Desktop] & C[Mobile / Browser] --> D[Shob Session Daemon]\n  D --> E[Terminal PTYs] & F[Agent Runtime Workers] & G[Session Storage] & H[Status Bus]\n```\n".into(),
        )));
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    for show_source in [true, false] {
        let toggle = cx.debug_bounds("mermaid-toggle-source").expect("source toggle");
        cx.simulate_click(toggle.center(), Modifiers::none());
        cx.draw_frame().unwrap();
        assert_eq!(cx.debug_bounds("mermaid-source").is_some(), show_source);
    }
    let expand = cx.debug_bounds("mermaid-expand").expect("diagram is ready to expand");
    capture_chat_test(&mut cx, "shob-mermaid-inline.png");
    cx.simulate_click(expand.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    cx.background_executor.advance_clock(std::time::Duration::from_millis(300));
    for (width, height, name) in [
        (1422., 980., "shob-mermaid-expanded.png"),
        (820., 360., "shob-mermaid-short.png"),
        (460., 640., "shob-mermaid-narrow.png"),
    ] {
        cx.simulate_resize(gpui::size(px(width), px(height)));
        cx.draw_frame().unwrap();
        let header = cx.debug_bounds("mermaid-header").unwrap();
        let diagram = cx.debug_bounds("mermaid-expanded").unwrap();
        assert!((diagram.center().x - px(width / 2.)).abs() <= px(1.));
        assert!((header.top() + diagram.bottom() - px(height)).abs() <= px(2.));
        assert!(header.top() > px(12.) && diagram.bottom() < px(height - 12.));
        capture_chat_test(&mut cx, name);
    }
    cx.simulate_keystrokes("escape");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("mermaid-expanded").is_none());
}

#[test]
fn worked_header_toggles_progress_and_keeps_the_answer_visible() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let pane_id = state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |state, window, cx| {
        state.projects[0].sessions[0].kind = SessionKind::Agent;
        state.sidebar_visible = false;
        state.theme_preference = ThemePreference::Dark;
        state.apply_theme_preference(Some(window), cx);
        state.set_chat_mode(pane_id, true, window, cx);
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        let mut user = ChatMessage::new(ChatRole::User, "prompt".into());
        user.source_timestamp = Some(1_000);
        chat.messages.push(Arc::new(user));
        push_chat_event(&mut chat.messages, agent_bridge::AgentEvent::Text("I will inspect the files.".into()));
        push_chat_event(&mut chat.messages, agent_bridge::AgentEvent::ToolStart { id: Some("script".into()), name: "codemode".into(), input: "{}".into() });
        push_chat_event(&mut chat.messages, agent_bridge::AgentEvent::Codemode {
            tool_id: "script".into(),
            report: crate::agent_protocol::CodemodeReport {
                calls: [("alpha.txt", "alpha contents"), ("beta.txt", "beta contents")].into_iter().map(|(path, text)| crate::agent_protocol::CodemodeCall {
                    state: crate::agent_protocol::CodemodeCallState::Completed,
                    preview: Some(text.into()),
                    ..crate::agent_protocol::CodemodeCall::running("read", Some(&serde_json::json!({ "path": path })))
                }).collect(),
                elapsed_ms: Some(2),
            },
        });
        push_chat_event(&mut chat.messages, agent_bridge::AgentEvent::ToolEnd { id: Some("script".into()), name: "codemode".into(), output: "combined contents".into(), failed: false });
        push_chat_event(&mut chat.messages, agent_bridge::AgentEvent::Text("The final answer.".into()));
        finish_chat_streaming(&mut chat.messages);
        finish_worked_turn(&mut chat.messages, Some(10_000));
        chat.mark_active_dirty();
        cx.notify();
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    let header = cx.debug_bounds("worked-turn-1").expect("completed turn header");
    assert_eq!(cx.debug_bounds("worked-turn-label").unwrap().left(), header.left());
    assert!(cx.debug_bounds("chat-message-1").is_none());
    assert!(cx.debug_bounds("chat-message-2").is_none());
    let copy = cx.debug_bounds("chat-copy-answer-3").expect("final answer stays actionable");
    cx.simulate_click(copy.center(), Modifiers::default());
    assert_eq!(
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())).as_deref(),
        Some("The final answer."),
    );
    cx.simulate_click(header.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("chat-message-1").is_some());
    assert!(cx.debug_bounds("chat-message-2").is_some());
    assert!(cx.debug_bounds("chat-message-3").is_some());
    capture_chat_test(&mut cx, "worked-expanded.png");
    assert!(cx.debug_bounds("tool-detail-output-2-1").is_none());
    assert!(cx.debug_bounds("tool-detail-2-1").is_none());
    let tools = cx.debug_bounds("tool-row-2").expect("completed codemode summary");
    cx.simulate_click(tools.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    let second = cx.debug_bounds("tool-detail-2-1").expect("second call after opening summary");
    cx.simulate_click(second.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("tool-detail-output-2-1").is_some());
    assert!(cx.debug_bounds("tool-detail-output-2-0").is_none());
    assert!(cx.debug_bounds("tool-output-2").is_none(), "combined output has its own disclosure");
    capture_chat_test(&mut cx, "codemode-call-expanded.png");
    let header = cx.debug_bounds("worked-turn-1").unwrap();
    cx.simulate_click(header.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("chat-message-1").is_none());
    assert!(cx.debug_bounds("chat-message-2").is_none());
    assert!(cx.debug_bounds("chat-message-3").is_some());
    capture_chat_test(&mut cx, "worked-collapsed.png");
    let header = cx.debug_bounds("worked-turn-1").unwrap();
    cx.simulate_click(header.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("tool-detail-output-2-1").is_some());

    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        for index in 0..160 {
            chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Assistant, format!("Later message {index}"))));
        }
        chat.list_state.scroll_to(gpui::ListOffset { item_ix: 1, offset_in_item: px(0.0) });
        cx.notify();
    });
    cx.draw_frame().unwrap();
    for _ in 0..2 {
        let header = cx.debug_bounds("worked-turn-1").unwrap();
        cx.simulate_click(header.center(), Modifiers::default());
        cx.draw_frame().unwrap();
        state.read_with(&cx, |state, _| {
            let list = &state.pane_ref(pane_id).unwrap().chat.list_state;
            assert_eq!(list.logical_scroll_top().item_ix, 1);
            assert_eq!(list.is_scrolled_to_end(), Some(false), "folding history must not discard the following rows' height map");
        });
    }
}

#[test]
fn worked_header_keeps_a_failed_command_visible_with_the_final_answer() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let pane_id = state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |state, window, cx| {
        state.sidebar_visible = false;
        state.set_chat_mode(pane_id, true, window, cx);
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        let mut user = ChatMessage::new(ChatRole::User, "Check the project".into());
        user.source_timestamp = Some(11_000);
        chat.messages.push(Arc::new(user));
        push_chat_event(&mut chat.messages, agent_bridge::AgentEvent::ToolEnd {
            id: Some("check".into()),
            name: "bash".into(),
            output: "Command exited with code 1".into(),
            failed: true,
        });
        push_chat_event(&mut chat.messages, agent_bridge::AgentEvent::Text("The check failed.".into()));
        finish_chat_streaming(&mut chat.messages);
        finish_worked_turn(&mut chat.messages, Some(43_000));
        chat.mark_active_dirty();
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("worked-turn-1").is_some());
    assert!(cx.debug_bounds("tool-row-1").is_some());
    assert!(cx.debug_bounds("chat-message-2").is_some());
    capture_chat_test(&mut cx, "worked-inline-failure.png");
}

#[test]
fn prompt_actions_move_undo_to_the_newest_message() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |app, window, cx| {
        app.projects[0].sessions[0].kind = SessionKind::Agent;
        app.set_chat_mode(1, true, window, cx);
        let chat = &mut app.pane_mut(1).unwrap().chat;
        chat.messages.push(Arc::new(ChatMessage::new(ChatRole::User, "Add a search field.".into())));
        chat.mark_active_dirty();
        chat.notify_content(cx);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("chat-undo-user-1-0").is_some());
    cx.update_window_entity(&state, |app, _, cx| {
        let chat = &mut app.pane_mut(1).unwrap().chat;
        chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Assistant, "Added search to the sidebar.".into())));
        chat.messages.push(Arc::new(ChatMessage::new(ChatRole::User, "Add a keyboard shortcut too.".into())));
        chat.mark_active_dirty();
        chat.notify_content(cx);
        cx.notify();
    });
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("chat-undo-user-1-0").is_none());
    assert!(cx.debug_bounds("chat-undo-user-1-2").is_some());
    assert!(cx.debug_bounds("chat-fork-user-1-0").is_some());
    let earlier = cx.debug_bounds("chat-revert-user-1-0").unwrap().center();
    cx.simulate_mouse_move(earlier, None, Modifiers::none());
    capture_chat_test(&mut cx, "prompt-toolbar.png");
    if std::env::var_os("SHOB_CHAT_CAPTURE_DIR").is_some() {
        cx.update_window_entity(&state, |app, window, cx| {
            app.set_theme_preference(ThemePreference::Dark, Some(window), cx);
        });
        capture_chat_test(&mut cx, "prompt-toolbar-dark.png");
    }
    cx.simulate_mouse_down(earlier, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(earlier, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    capture_chat_test(&mut cx, "prompt-actions.png");
}

#[test]
fn agent_pane_discloses_long_prompts_and_wraps_code() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let pane_id = state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |state, window, cx| {
        state.projects[0].sessions[0].kind = SessionKind::Agent;
        state.sidebar_visible = true;
        state.set_chat_mode(pane_id, true, window, cx);
        state.pane_mut(pane_id).unwrap().chat.info_open = Some(false);
        state.set_welcome_wallpaper(Some(settings::WelcomeWallpaper::RainyNightCat), window, cx);
        state.settings.match_wallpaper_colors = false;
        cx.notify();
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("welcome-wallpaper").is_some());
    let chrome_pixels = |cx: &mut gpui::VisualTestContext| {
        let sidebar = cx.debug_bounds("sidebar").unwrap();
        let composer = cx.debug_bounds("shob-input-bar").unwrap();
        cx.update(|window, _| {
            let image = window.render_to_image().unwrap();
            let scale = window.scale_factor();
            [
                point(sidebar.right() + px(180.0), window_chrome::titlebar_inset(window) + px(19.0)),
                point(sidebar.left() + px(5.0), sidebar.bottom() - px(120.0)),
                point(composer.center().x, composer.top() + px(6.0)),
            ].map(|pos| {
                let x = (f32::from(pos.x) * scale) as u32;
                let y = (f32::from(pos.y) * scale) as u32;
                *image.get_pixel(x, y)
            })
        })
    };
    let regular = chrome_pixels(&mut cx);
    capture_chat_test(&mut cx, "wallpaper-normal-chrome.png");
    cx.update_window_entity(&state, |state, _, cx| {
        state.settings.match_wallpaper_colors = true;
        cx.notify();
    });
    cx.draw_frame().unwrap();
    for (surface, (base, tinted)) in ["title bar", "sidebar", "composer"]
        .into_iter().zip(regular.into_iter().zip(chrome_pixels(&mut cx)))
    {
        assert_ne!(base, tinted, "{surface} should match the wallpaper");
    }
    let composer = cx.debug_bounds("shob-input-bar").unwrap();
    let welcome = cx.debug_bounds("agent-default-screen").unwrap();
    let header = cx.debug_bounds("agent-conversation-header").unwrap();
    let wallpaper = cx.debug_bounds("welcome-wallpaper").unwrap();
    assert_eq!(wallpaper.origin, header.origin, "the wallpaper should start behind the header");
    assert!(wallpaper.contains(&header.center()));
    let bottom = cx.update(|window, _| window.viewport_size().height);
    assert!(welcome.bottom() < composer.top());
    assert!((welcome.top() + composer.bottom() - header.bottom() - bottom).abs() <= px(12.0));
    capture_chat_test(&mut cx, "empty-agent-pane.png");
    if std::env::var_os("SHOB_CHAT_CAPTURE_DIR").is_some() {
        let preference = state.read_with(&cx, |s, _| s.theme_preference);
        cx.update_window_entity(&state, |s, window, cx| {
            s.set_theme_preference(ThemePreference::Dark, Some(window), cx);
        });
        capture_chat_test(&mut cx, "empty-agent-pane-dark.png");
        cx.update_window_entity(&state, |s, window, cx| {
            s.set_theme_preference(preference, Some(window), cx);
        });
    }
    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.messages.push(Arc::new(ChatMessage::new(
            ChatRole::User,
            "Please review this line.\n".repeat(20),
        )));
        chat.mark_active_dirty();
        chat.notify_content(cx);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let transcript_composer = cx.debug_bounds("shob-input-bar").unwrap();
    assert!(cx.debug_bounds("agent-default-screen").is_none());
    assert!(cx.debug_bounds("welcome-wallpaper").is_none());
    assert_eq!(chrome_pixels(&mut cx), regular, "conversation chrome should use the normal theme");
    assert!(transcript_composer.bottom() > composer.bottom());
    assert!((bottom - transcript_composer.bottom()).abs() <= px(16.0));
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    let undo = cx.debug_bounds("chat-undo-user-1-0").unwrap();
    cx.simulate_mouse_move(undo.center(), None, Modifiers::none());
    cx.draw_frame().unwrap();
    capture_chat_test(&mut cx, "folded-agent-prompt.png");
    let toggle = cx.debug_bounds("user-message-disclosure-0").unwrap();
    let viewport = cx.debug_bounds("agent-chat").unwrap();
    assert!(viewport.contains(&toggle.center()), "prompt disclosure is outside viewport: {toggle:?} vs {viewport:?}");
    let folded = cx.debug_bounds("chat-user-bubble").unwrap().size.height;
    cx.simulate_click(toggle.center(), Modifiers::none());
    state.read_with(&cx, |state, _| {
        assert!(state.pane_ref(pane_id).unwrap().chat.messages[0].expanded);
    });
    for _ in 0..4 {
        cx.run_until_parked();
        cx.draw_frame().unwrap();
    }
    assert!(cx.debug_bounds("chat-user-bubble").unwrap().size.height > folded);

    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.messages = vec![Arc::new(ChatMessage::new(
            ChatRole::Assistant,
            format!(
                "> [!NOTE]\n> Keep this visible.\n\n$$\n\\frac{{x^2}}{{2}}\n$$\n\n```text\n{}\n```",
                "long example ".repeat(18)
            ),
        ))];
        chat.mark_active_dirty();
        chat.notify_content(cx);
        cx.notify();
    });
    for _ in 0..8 {
        cx.run_until_parked();
        cx.draw_commands();
    }
    assert!(cx.debug_bounds("chat-markdown-alert").is_some());
    assert!(cx.debug_bounds("chat-markdown-math").is_some());
    let wrap = cx
        .debug_bounds("chat-code-wrap")
        .expect("code wrap control");
    cx.simulate_click(wrap.center(), Modifiers::none());
    for _ in 0..4 {
        cx.run_until_parked();
        cx.draw_commands();
    }
    assert!(cx.debug_bounds("chat-code-unwrap").is_some());
    capture_chat_test(&mut cx, "agent-rich-markdown.png");
}


#[test]
fn live_reasoning_preview_respects_published_utf8_boundaries() {
    let text = "Readable বাংলা 🦀   \nnot published";
    let unpublished = text.find("not published").unwrap();
    assert_eq!(&text[..preview_end(text, unpublished)], "Readable বাংলা 🦀");
    let emoji = text.find('🦀').unwrap();
    assert_eq!(&text[..preview_end(text, emoji + 2)], "Readable বাংলা");
}

#[test]
fn reasoning_scroll_only_moves_when_visual_lines_overflow() {
    use std::time::{Duration, Instant};
    let starts = &[0, 32, 80];
    let next = &[0, 32, 80, 112];
    let font_size = px(24.);
    let height = reasoning_preview_height(font_size).as_f32();
    let line_height = reasoning_line_height(font_size);
    assert_eq!(reasoning_scroll_distance(starts, starts, height, line_height), 0.0);
    assert_eq!(reasoning_scroll_distance(&[0], &[0, 32], height, line_height), 0.0);
    let distance = reasoning_scroll_distance(starts, next, height, line_height);
    assert!(distance > 0.0);
    assert_eq!(reasoning_scroll_distance(next, &[32, 80, 112], height, line_height), 0.0);
    assert_eq!(reasoning_scroll_distance(next, &[32, 80, 112, 144], height, line_height), line_height);

    let start = Instant::now();
    let mut scroll = ReasoningScroll::default();
    assert_eq!(scroll.sample(0.0, line_height, start, false), (0.0, false));
    let (initial, moving) = scroll.sample(distance, line_height, start, false);
    assert!(moving && initial <= line_height);
    let (later, moving) = scroll.sample(0.0, line_height, start + Duration::from_millis(60), false);
    assert!(moving && later < initial);
    assert_eq!(scroll.sample(0.0, line_height, start + Duration::from_secs(1), false), (0.0, false));
    assert_eq!(scroll.sample(distance, line_height, start + Duration::from_secs(1), true), (0.0, false));
}


#[test]
fn reasoning_viewport_waits_for_real_wraps_and_does_not_reuse_a_different_message() {
    let mut app = TestAppContext::new();
    let (mut cx, _) = open_app(&mut app);
    let mut view = ReasoningViewport::default();
    cx.update(|window, _| {
        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
        let line_height = reasoning_line_height(font_size);
        let viewport = gpui::size(px(200.0), reasoning_preview_height(font_size));
        let color = gpui::black();
        let begin = "Short draft";
        assert_eq!(view.update(begin, begin.len(), viewport, color, window, false), (0.0, false));
        let extended = "Short draft continues.";
        assert_eq!(view.update(extended, extended.len(), viewport, color, window, false), (0.0, false));
        let wrapped = "Short draft continues.\nChecking the implementation.\nReviewing the result.\nReady for the answer.";
        let (offset, moving) = view.update(wrapped, wrapped.len(), viewport, color, window, false);
        assert!(moving && offset > 0.0 && offset <= line_height);
        let replacement = "x".repeat(wrapped.len());
        assert_eq!(view.update(&replacement, replacement.len(), viewport, color, window, false), (0.0, false));
        assert_eq!(view.layout.as_ref().unwrap().source.as_ref(), replacement.as_str());
        let burst = format!("{replacement}{}", "বাংলা 🙂 lorem. ".repeat(900));
        view.update(&burst, burst.len(), viewport, color, window, false);
        assert!(view.layout.as_ref().unwrap().source.len() <= THINKING_PREVIEW_BYTES);

        // A single paragraph must behave the same way when actual native text
        // wrapping, rather than an explicit newline, creates extra rows.
        let mut flowing = ReasoningViewport::default();
        let narrow = gpui::size(px(128.0), reasoning_preview_height(font_size));
        assert_eq!(flowing.update(begin, begin.len(), narrow, color, window, false), (0.0, false));
        let paragraph = format!("{begin} {}", "checking the layout again ".repeat(8));
        let (offset, moving) = flowing.update(&paragraph, paragraph.len(), narrow, color, window, false);
        let layout = flowing.layout.as_ref().unwrap();
        assert_eq!(layout.lines.len(), 1);
        assert!(layout.starts.len() > 3);
        assert!(moving && offset > 0.0 && offset <= line_height);
    });
}

#[test]
fn thought_headings_format_live_completed_and_restored_chat_without_touching_source() {
    use agent_bridge::AgentEvent;

    let temp = tempfile::tempdir().unwrap();
    let mut log = conversations::Log::at_path(temp.path().join("thoughts.jsonl"), u64::MAX);
    let restored_thought = "\n<!-- -->\n\n**Read current route files**\n\nVisible detail.";
    log.append_event(&AgentEvent::Thinking(restored_thought.into()));
    log.append_event(&AgentEvent::Text("The route files are ready.".into()));
    log.flush();

    let mut test = TestAppContext::new();
    let (mut cx, state) = open_app(&mut test);
    cx.simulate_resize(size(px(880.0), px(680.0)));
    cx.update_window_entity(&state, |state, window, cx| {
        state.sidebar_visible = false;
        let session = &mut state.projects[0].sessions[0];
        session.kind = SessionKind::Agent;
        session.panes[0].one_mode = true;
        state.set_chat_mode(1, true, window, cx);
        let chat = &mut state.pane_mut(1).unwrap().chat;
        chat.messages = conversations::restore(log.path()).messages;
        chat.running = true;
        push_chat_event(&mut chat.messages, AgentEvent::Thinking("**Building work/".into()));
        push_chat_event(&mut chat.messages, AgentEvent::Thinking("FAQ pages**\n\nVisible details and `**code**`.".into()));
        chat.mark_active_dirty();
        chat.notify_content(cx);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("thinking-heading-0").is_some(), "restored summary is folded and visible");
    assert!(cx.debug_bounds("thinking-live-preview-2").is_some(), "live preview is unchanged");
    assert!(cx.debug_bounds("thinking-heading-2").is_none());
    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &mut state.pane_mut(1).unwrap().chat;
        push_chat_event(&mut chat.messages, AgentEvent::Text("The FAQ page is ready.".into()));
        chat.running = false;
        chat.mark_active_dirty();
        chat.notify_content(cx);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let heading = cx.debug_bounds("thinking-heading-2").expect("new folded summary");
    let restored = cx.debug_bounds("thinking-heading-0").expect("restored folded summary");
    assert_eq!(restored.size.height, heading.size.height);
    assert!(cx.debug_bounds("thinking-live-preview-2").is_none());
    state.read_with(&cx, |state, _| {
        let messages = &state.pane_ref(1).unwrap().chat.messages;
        assert_eq!(messages[0].text, restored_thought);
        assert_eq!(messages[0].thought_heading().text.as_str(), "Read current route files");
        assert_eq!(messages[2].text, "**Building work/FAQ pages**\n\nVisible details and `**code**`.");
        assert_eq!(messages[2].thought_heading().text.as_str(), "Building work/FAQ pages");
        assert!(Arc::ptr_eq(&messages[2].thought_heading(), &messages[2].thought_heading()));
    });
    capture_chat_test(&mut cx, "thought-headings-native.png");
    cx.simulate_click(heading.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("thinking-body-2").is_some(), "existing details still open");
    assert!(cx.debug_bounds("thinking-heading-2").is_none(), "heading doesn't duplicate expanded text");
    let row = cx.debug_bounds("thinking-row-2").unwrap();
    cx.simulate_click(row.origin + point(px(20.0), px(12.0)), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("thinking-heading-2").is_some(), "heading returns on collapse");
    assert!(cx.debug_bounds("thinking-body-2").is_none());
}
