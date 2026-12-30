use super::*;
use crate::resize_tests::{DrawFrame, TestAppContext};
use gpui::{Modifiers, VisualContext, VisualTestContext, point};
use crate::{ChatMessage, ChatRole, ReadOnlyFileState, ToolState, agent_bridge::AgentEvent};
use crate::{project_diff::DiffLineKind, push_chat_event};

#[test]
fn shob_gpui_review_finding_drafts_a_targeted_fix_without_overwriting_input() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = crate::resize_tests::open_app(&mut app);
    cx.simulate_resize(size(px(1120.), px(800.)));
    cx.update_window_entity(&state, |state, window, cx| {
        state.set_chat_mode(1, true, window, cx);
        let pane = state.pane_mut(1).unwrap();
        let input = pane.input_state.clone().unwrap();
        crate::set_input_text(&input, "Keep my notes".into(), window, cx);
        let details = serde_json::json!({"results":[{"id":"Review","agent":"reviewer","exitCode":0,
            "resultText":"truncated", "structuredOutput":{"status":"valid","data":{
                "overall_correctness":"incorrect","explanation":"One blocker","confidence":0.97,
                "findings":[{"title":"Check length","priority":0,"confidence":1,
                    "file_path":"src/lib.rs","line_start":3,"line_end":5,"body":"Empty input panics."}]
            }}
        }]});
        let workers = crate::subagent_chat::structured("task", &details, None);
        push_chat_event(&mut pane.chat.messages, AgentEvent::Subagents { tool_id: "review".into(), workers });
        pane.chat.mark_active_dirty();
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("review-verdict").is_none());
    for selector in ["toggle-live-workers", "live-worker-Review"] {
        let target = cx.debug_bounds(selector).unwrap();
        cx.simulate_click(target.center(), Modifiers::none());
        cx.draw_frame().unwrap();
    }
    let action = cx.debug_bounds("review-address-Review-0").expect("action for structured finding");
    cx.simulate_click(action.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    state.read_with(&cx, |state, cx| {
        let pane = state.pane_ref(1).unwrap();
        let draft = pane.input_state.as_ref().unwrap().read(cx).value();
        assert!(draft.starts_with("Keep my notes\n\n"));
        assert!(draft.contains("[P0] Check length (src/lib.rs:3-5)\nEmpty input panics."));
        assert!(!pane.chat.running);
    });
}

#[test]
fn shob_gpui_chat_path_opens_the_exact_edit_in_the_right_panel() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().to_owned();
    let file = "src/routes/+layout.svelte";
    std::fs::create_dir_all(root.join("src/routes")).unwrap();
    std::fs::write(root.join(file), "<h1>Current disk contents</h1>\n").unwrap();
    let previous = concat!(
        " 14|    <header>Shob</header>\n",
        "-15|    <Widget state={old} />\n",
        "+15|    <Widget\n",
        "+16|        state={ready}\n",
        "+17|    />\n",
        " 16|    <main>{children}</main>\n",
    );
    let newer = "-15|    <Widget\n+15|    <Widget state={updated} />\n";
    let removed = "-1|export const obsolete = true;\n";

    let mut app = TestAppContext::new();
    app.executor().allow_parking();
    let (mut cx, state) = crate::resize_tests::open_app(&mut app);
    cx.simulate_resize(size(px(1290.0), px(820.0)));
    cx.update_window_entity(&state, |state, window, cx| {
        state.sidebar_visible = false;
        let session = &mut state.projects[0].sessions[0];
        session.kind = crate::SessionKind::Agent;
        session.panes[0].one_mode = true;
        state.set_theme_preference(crate::ThemePreference::Dark, Some(window), cx);
        state.set_chat_mode(1, true, window, cx);
        let chat = &mut state.pane_mut(1).unwrap().chat;
        chat.workspace_override = Some(root.clone());
        let record_edit =
            |messages: &mut Vec<std::sync::Arc<ChatMessage>>, id: &str, files, expanded| {
                push_chat_event(
                    messages,
                    AgentEvent::ToolStart {
                        id: Some(id.into()),
                        name: "edit".into(),
                        input: String::new(),
                    },
                );
                push_chat_event(
                    messages,
                    AgentEvent::ToolDiff {
                        tool_id: id.into(),
                        files,
                    },
                );
                push_chat_event(
                    messages,
                    AgentEvent::ToolEnd {
                        id: Some(id.into()),
                        name: "edit".into(),
                        output: String::new(),
                        failed: false,
                    },
                );
                let tool = std::sync::Arc::make_mut(messages.last_mut().unwrap())
                    .tool
                    .as_mut()
                    .unwrap();
                assert_eq!(tool.state, ToolState::Completed);
                tool.expanded = expanded;
            };
        chat.messages.push(std::sync::Arc::new(ChatMessage::new(
            ChatRole::User,
            "Update the layout and remove the obsolete flag".into(),
        )));
        record_edit(
            &mut chat.messages,
            "first",
            vec![
                (file.into(), previous.into()),
                ("src/obsolete.ts".into(), removed.into()),
            ],
            true,
        );
        chat.messages.push(std::sync::Arc::new(ChatMessage::new(
            ChatRole::User,
            "Update the widget again".into(),
        )));
        record_edit(
            &mut chat.messages,
            "second",
            vec![(file.into(), newer.into())],
            false,
        );
        chat.mark_active_dirty();
        chat.notify_content(cx);
        cx.notify();
    });
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        cx.draw_frame().unwrap();
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("missing widget: {selector}"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
        cx.draw_frame().unwrap();
    };
    let inspect = |cx: &VisualTestContext, path, patch, counts, kind| {
        state.read_with(cx, |state, _| {
            let owner = state.pane_ref(1).unwrap();
            let selected = state
                .active_tool_panel(owner)
                .expect("right panel selected");
            let view = selected.diff_preview.as_ref().unwrap();
            assert!(
                view.file_view.is_none(),
                "diff click must not read the current file"
            );
            let edit = view.chat_edit.as_ref().unwrap();
            let file = &edit.preview.files[edit.file];
            assert_eq!(file.path, path);
            assert_eq!(file.patch.as_str(), patch);
            assert_eq!(file.counts, counts);
            assert!(edit.preview.applied);
            assert!(file.rows.iter().any(|row| row.kind == kind));
            (selected.id, selected.preview_generation)
        })
    };
    let capture = |cx: &mut VisualTestContext, name| {
        if let Some(dir) = std::env::var_os("SHOB_CHAT_CAPTURE_DIR") {
            std::fs::create_dir_all(&dir).unwrap();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window
                    .render_to_image()
                    .unwrap()
                    .save(std::path::PathBuf::from(&dir).join(name))
                    .unwrap();
                window.simulate_next_frame(cx);
            });
        }
    };

    click(&mut cx, "tool-file-1-1");
    let panel = cx.debug_bounds("chat-edit-preview").expect("right diff preview");
    let (id, _) = inspect(&cx, file, previous, Some((3, 1)), DiffLineKind::Removed);
    let link = cx.debug_bounds("tool-file-1-1").unwrap();
    assert!(
        panel.left() > link.right(),
        "edit diff belongs on the right"
    );
    assert!(cx.debug_bounds("chat-edit-code").is_some());
    capture(&mut cx, "chat-edit-panel-unified.png");
    click(&mut cx, "chat-edit-layout");
    assert!(cx.debug_bounds("chat-edit-before").is_some());
    assert!(cx.debug_bounds("chat-edit-after").is_some());
    capture(&mut cx, "chat-edit-panel-split.png");

    // The second link in the same tool card points to a different, deleted path.
    click(&mut cx, "tool-file-1-1-1");
    assert_eq!(
        inspect(
            &cx,
            "src/obsolete.ts",
            removed,
            Some((0, 1)),
            DiffLineKind::Removed
        )
        .0,
        id
    );

    // The compact file link points to a different edit of the *same* file.
    assert!(cx.debug_bounds("diff-code-1-3").is_none());
    click(&mut cx, "tool-file-1-3");
    assert_eq!(
        inspect(&cx, file, newer, Some((1, 1)), DiffLineKind::Added).0,
        id
    );
    assert!(
        cx.debug_bounds("diff-code-1-3").is_none(),
        "link doesn't toggle the transcript card"
    );
    state.read_with(&cx, |state, cx| {
        let saved = state.saved_workspace(cx);
        let session = &saved.projects[0].sessions[0];
        assert!(
            session
                .panes
                .iter()
                .all(|pane| pane.id != id && pane.tool_panel_tab != Some(id))
        );
        assert!(!crate::restore_pane_tree(&session.tree).contains(id));
    });

    click(&mut cx, "chat-edit-open-file");
    let fg = cx.foreground_executor().clone();
    let loaded = smol::future::or(async {
        loop {
            cx.draw_commands();
            if state.read_with(&cx, |state, _| {
                state.pane_ref(1).and_then(|pane| state.active_tool_panel(pane))
                    .and_then(|pane| pane.diff_preview.as_ref())
                    .and_then(|view| view.file_view.as_ref())
                    .is_some_and(|file| matches!(file.state, ReadOnlyFileState::Ready { .. }))
            }) {
                return true;
            }
            smol::Timer::after(std::time::Duration::from_millis(20)).await;
        }
    }, async {
        smol::Timer::after(std::time::Duration::from_secs(6)).await;
        false
    });
    assert!(fg.block_test(loaded), "the ordinary file preview did not load");
    state.read_with(&cx, |state, cx| {
        let owner = state.pane_ref(1).unwrap();
        let selected = state.active_tool_panel(owner).unwrap();
        assert_ne!(
            selected.id, id,
            "the separate file action keeps the diff tab"
        );
        let view = selected.diff_preview.as_ref().unwrap();
        assert!(view.chat_edit.is_none());
        match &view.file_view.as_ref().unwrap().state {
            ReadOnlyFileState::Ready { input, .. } => {
                assert_eq!(
                    input.read(cx).value().to_string(),
                    "<h1>Current disk contents</h1>\n"
                );
            }
            _ => panic!("the ordinary file preview did not load"),
        }
        assert!(state.pane_ref(id).unwrap().has_chat_edit_preview());
    });
}

#[test]
fn shob_gpui_streams_tool_draft_in_card_then_reuses_it_for_applied_diff() {
    use serde_json::json;
    use std::time::{Duration, Instant};

    let now = Instant::now();
    let mut stream = crate::tool_draft::Stream::default();
    let path = "src/routes/work/+page.svelte";
    let start = |index: usize, id: &str, name: &str| {
        json!({"type":"message_update","messageId":"m","assistantMessageEvent":{
            "type":"toolcall_start","contentIndex":index,"block":{"type":"toolCall","id":id,"name":name,"arguments":{}}
        }})
    };
    let delta = |index: usize, payload: &str| {
        json!({"type":"message_update","messageId":"m","assistantMessageEvent":{
            "type":"toolcall_delta","contentIndex":index,"delta":payload
        }})
    };
    stream.observe(&start(0, "w", "write"), now);
    let first = stream
        .observe(
            &delta(
                0,
                r#"{"path":"src/routes/work/+page.svelte","content":"<h1>Work"#,
            ),
            now,
        )
        .unwrap();
    let second = stream
        .observe(
            &delta(
                0,
                r#"</h1>\n<section>\n  <p>Selected projects</p>\n</section>"#,
            ),
            now + Duration::from_millis(60),
        )
        .unwrap();
    let third = stream
        .observe(
            &delta(0, r#"\n<footer>Draft</footer>"#),
            now + Duration::from_millis(120),
        )
        .unwrap();
    stream.forget("w");

    let mut app = TestAppContext::new();
    let (mut cx, state) = crate::resize_tests::open_app(&mut app);
    cx.simulate_resize(size(px(1040.0), px(720.0)));
    cx.update_window_entity(&state, |state, window, cx| {
        state.sidebar_visible = false;
        let session = &mut state.projects[0].sessions[0];
        session.kind = crate::SessionKind::Agent;
        session.panes[0].one_mode = true;
        state.set_theme_preference(crate::ThemePreference::Dark, Some(window), cx);
        state.set_chat_mode(1, true, window, cx);
        let chat = &mut state.pane_mut(1).unwrap().chat;
        chat.messages.push(std::sync::Arc::new(ChatMessage::new(
            ChatRole::User,
            "Build the work page".into(),
        )));
        chat.running = true;
        push_chat_event(&mut chat.messages, first);
        assert!(
            chat.messages[1]
                .tool
                .as_ref()
                .is_some_and(|tool| tool.drafting && tool.expanded)
        );
        assert!(
            !chat.editing_files(),
            "a draft cannot show a working-tree changes indicator"
        );
        chat.mark_active_dirty();
        chat.notify_content(cx);
        cx.notify();
    });
    let push = |cx: &mut VisualTestContext, events: Vec<AgentEvent>| {
        cx.update_window_entity(&state, |state, _, cx| {
            let chat = &mut state.pane_mut(1).unwrap().chat;
            for event in events {
                chat.invalidate_event_rows(&event);
                push_chat_event(&mut chat.messages, event);
            }
            chat.notify_content(cx);
            cx.notify();
        });
        cx.draw_commands();
    };
    let capture = |cx: &mut VisualTestContext, name| {
        if let Some(dir) = std::env::var_os("SHOB_CHAT_CAPTURE_DIR") {
            std::fs::create_dir_all(&dir).unwrap();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window
                    .render_to_image()
                    .unwrap()
                    .save(std::path::PathBuf::from(dir).join(name))
                    .unwrap();
                window.simulate_next_frame(cx);
            });
        }
    };

    cx.draw_frame().unwrap();
    if cx.debug_bounds("diff-code-1-1").is_none() {
        capture(&mut cx, "tool-draft-first-frame.png");
    }
    let early = cx
        .debug_bounds("diff-code-1-1")
        .expect("first inline draft");

    assert!(cx.debug_bounds("tool-draft-1").is_some());
    assert!(
        cx.debug_bounds("tool-file-1-1").is_none(),
        "drafts don't open a historical diff"
    );
    assert!(
        cx.debug_bounds("tool-edit-stat").is_none(),
        "draft counts are not applied"
    );
    push(&mut cx, vec![second]);
    let later = cx.debug_bounds("diff-code-1-1").unwrap();
    assert!(later.size.height > early.size.height);
    capture(&mut cx, "write-streaming-in-card.png");
    let head = cx.debug_bounds("tool-row-1").unwrap();
    cx.simulate_click(head.origin + point(px(8.0), px(13.0)), Modifiers::none());
    cx.draw_commands();
    push(&mut cx, vec![third]);
    assert!(
        cx.debug_bounds("diff-code-1-1").is_none(),
        "new tokens keep the manual collapse"
    );
    assert!(cx.debug_bounds("tool-draft-1").is_some());

    let applied = "+1|<h1>Final work</h1>\n+2|<p>Applied result</p>";
    push(
        &mut cx,
        vec![
            AgentEvent::ToolStart {
                id: Some("w".into()),
                name: "write".into(),
                input: r#"{"path":"src/routes/work/+page.svelte","content":"<h1>Final work</h1>"}"#
                    .into(),
            },
            AgentEvent::ToolDiff {
                tool_id: "w".into(),
                files: vec![(path.into(), applied.into())],
            },
            AgentEvent::ToolEnd {
                id: Some("w".into()),
                name: "write".into(),
                output: "Saved".into(),
                failed: false,
            },
        ],
    );
    assert!(cx.debug_bounds("tool-draft-1").is_none());
    assert!(cx.debug_bounds("tool-file-1-1").is_some());
    assert!(cx.debug_bounds("tool-edit-stat").is_some());
    let head = cx.debug_bounds("tool-row-1").unwrap();
    cx.simulate_click(head.origin + point(px(8.0), px(13.0)), Modifiers::none());
    cx.draw_commands();
    assert!(
        cx.debug_bounds("diff-code-1-1").is_some(),
        "final patch expands in the same row"
    );
    state.read_with(&cx, |state, _| {
        let chat = &state.pane_ref(1).unwrap().chat;
        assert_eq!(chat.messages.len(), 2);
        let tool = chat.messages[1].tool.as_ref().unwrap();
        assert!(tool.visible_diff().unwrap().applied);
        assert_eq!(
            tool.visible_diff().unwrap().files[0].patch.as_str(),
            applied
        );
    });

    stream.observe(&start(1, "e", "edit"), now);
    let edit = stream.observe(&delta(1, r#"{"path":"src/routes/work/+page.svelte","old_text":"<h1>Final work</h1>","new_text":"<h1>Retitled"#), now).unwrap();
    push(&mut cx, vec![edit]);
    assert!(cx.debug_bounds("tool-draft-2").is_some());
    assert!(cx.debug_bounds("diff-code-1-2").is_some());
    capture(&mut cx, "edit-streaming-in-card.png");
    push(&mut cx, stream.abandon().collect());
    assert!(cx.debug_bounds("tool-draft-2").is_none());
    assert!(
        cx.debug_bounds("diff-code-1-2").is_none(),
        "interrupted arguments are never an applied diff"
    );
}

#[test]
fn native_shell_lsp_location_opens_the_right_panel_at_the_result_line() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("main.c");
    let source = "int square(int x) { return x * x; }\nint main(void) { return square(4); }\nint other(void) { return square(9); }\n";
    std::fs::write(&path, source).unwrap();
    let tests = tmp.path().join("tests/math_test.c");
    std::fs::create_dir_all(tests.parent().unwrap()).unwrap();
    std::fs::write(&tests, "#include <assert.h>\nint square(int);\nvoid test_square(void) { assert(square(3) == 9); }\n").unwrap();
    let mut app = TestAppContext::new();
    app.executor().allow_parking();
    // Test the actual GPUI chat and side-panel widgets without relying on
    // retained native-shell frame notifications from another visual test.
    let (mut cx, state) = crate::resize_tests::open_app(&mut app);
    cx.simulate_resize(size(px(1290.), px(820.)));
    cx.update_window_entity(&state, |state, window, cx| {
        state.sidebar_visible = false;
        state.projects[0].sessions[0].kind = crate::SessionKind::Agent;
        state.projects[0].sessions[0].panes[0].one_mode = true;
        state.set_theme_preference(crate::ThemePreference::Dark, Some(window), cx);
        state.set_chat_mode(1, true, window, cx);
        let chat = &mut state.pane_mut(1).unwrap().chat;
        chat.workspace_override = Some(tmp.path().into());
        chat.messages.push(std::sync::Arc::new(ChatMessage::new(
            ChatRole::User, "Find where square is used.".into(),
        )));
        push_chat_event(&mut chat.messages, AgentEvent::ToolStart {
            id: Some("ref".into()), name: "lsp".into(),
            input: r#"{"action":"references","file":"main.c","line":1,"symbol":"square"}"#.into(),
        });
        let end = AgentEvent::ToolEnd {
            id: Some("ref".into()), name: "lsp".into(),
            output: "Found 3 reference(s):\n  main.c:2:25\n    2: int main(void) { return square(4); }\n  tests/math_test.c:3:33\n    3: void test_square(void) { assert(square(3) == 9); }\n  main.c:3:26\n    3: int other(void) { return square(9); }".into(), failed: false,
        };
        let report = crate::tool_lsp::supplement(&serde_json::json!({"result":{"details":{
            "action":"references", "serverName":"clangd", "success":true,
            "locationCount":3, "fileCount":2, "request":{"symbol":"square","file":"main.c","line":1},
            "locations":[
                {"uri":url::Url::from_file_path(&path).unwrap().as_str(),"displayPath":"main.c","line":2,"column":25},
                {"uri":url::Url::from_file_path(&tests).unwrap().as_str(),"displayPath":"tests/math_test.c","line":3,"column":33},
                {"uri":url::Url::from_file_path(&path).unwrap().as_str(),"displayPath":"main.c","line":3,"column":26}
            ]
        }}}), &end).unwrap();
        push_chat_event(&mut chat.messages, end);
        push_chat_event(&mut chat.messages, report);
        chat.mark_active_dirty();
        chat.notify_content(cx);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let header = cx.debug_bounds("lsp-tool-1").expect("compact LSP header");
    assert!(cx.debug_bounds("lsp-location-1-0").is_none());
    cx.simulate_click(header.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let first_file = cx.debug_bounds("lsp-file-group-1-0").expect("first result file");
    let second_file = cx.debug_bounds("lsp-file-group-1-1").expect("second result file");
    let first_hit = cx.debug_bounds("lsp-location-1-0").expect("first result in main.c");
    let next_hit = cx.debug_bounds("lsp-location-1-2").expect("second result in main.c");
    let location = cx.debug_bounds("lsp-location-1-1").expect("clickable test reference");
    assert!(first_file.bottom() <= first_hit.top() && first_hit.bottom() <= next_hit.top());
    assert!(next_hit.bottom() <= second_file.top() && second_file.bottom() <= location.top());
    cx.simulate_click(location.center(), Modifiers::none());
    let foreground = cx.foreground_executor().clone();
    let loaded = smol::future::or(async {
        loop {
            cx.draw_commands();
            if state.read_with(&cx, |state, cx| {
                state.pane_ref(1).and_then(|pane| state.active_tool_panel(pane))
                    .and_then(|pane| pane.diff_preview.as_ref())
                    .and_then(|view| view.file_view.as_ref())
                    .is_some_and(|file| {
                        if let ReadOnlyFileState::Ready { input, .. } = &file.state {
                            let position = input.read(cx).cursor_position();
                            assert_eq!((position.line, position.character), (2, 32));
                            assert!(file.path.ends_with("tests/math_test.c"));
                            true
                        } else { false }
                    })
            }) {
                return true;
            }
            smol::Timer::after(std::time::Duration::from_millis(20)).await;
        }
    }, async {
        smol::Timer::after(std::time::Duration::from_secs(8)).await;
        false
    });
    assert!(foreground.block_test(loaded), "LSP click should load the source");
    if let Some(dir) = std::env::var_os("SHOB_CHAT_CAPTURE_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.render_to_image().unwrap()
                .save(std::path::PathBuf::from(dir).join("lsp-result-right-panel.png")).unwrap();
            window.simulate_next_frame(cx);
        });
    }
}
