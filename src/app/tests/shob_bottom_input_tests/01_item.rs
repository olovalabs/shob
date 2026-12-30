use super::*;
use gpui::{Modifiers, VisualContext, point};
use resize_tests::{DrawFrame, TestAppContext, open_app};

fn wait_for_terminal_submission(
    cx: &mut gpui::VisualTestContext,
    state: &Entity<AppState>,
    pane_id: usize,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if !state.read_with(cx, |state, _| {
            state.pane_ref(pane_id).unwrap().input_submitting
        }) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "PTY submission did not settle"
        );
        cx.background_executor
            .advance_clock(std::time::Duration::from_millis(50));
        std::thread::yield_now();
    }
}

#[test]
fn failed_physical_pty_write_keeps_draft_and_never_sends_enter() {
    struct FailingWriter(Arc<std::sync::atomic::AtomicUsize>);
    impl std::io::Write for FailingWriter {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "closed test PTY",
            ))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut cx = TestAppContext::new();
    let (mut cx, app) = open_app(&mut cx);
    cx.draw_frame().unwrap();
    let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let pane_id = app.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&app, |state, window, cx| {
        let pane = state.pane_mut(pane_id).unwrap();
        pane.terminal = cx.new(|cx| {
            TerminalView::new(
                FailingWriter(writes.clone()),
                std::io::empty(),
                TerminalConfig::default(),
                cx,
            )
        });
        pane.input_state.as_ref().unwrap().update(cx, |input, cx| {
            input.set_value("do not lose this", window, cx)
        });
        state.execute_pane_input(pane_id, window, cx);
    });
    wait_for_terminal_submission(&mut cx, &app, pane_id);
    app.read_with(&cx, |state, cx| {
        let pane = state.pane_ref(pane_id).unwrap();
        assert_eq!(
            pane.input_state.as_ref().unwrap().read(cx).value().as_str(),
            "do not lose this"
        );
        assert!(pane.command_history.is_empty());
    });
    assert_eq!(
        writes.load(Ordering::Relaxed),
        1,
        "failed input must not be replayed or followed by Enter"
    );
    cx.draw_frame().unwrap();
}

#[test]
fn entering_agent_mode_without_a_model_does_not_start_a_backend() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(pane_id, true, window, cx);
        let chat = &s.pane_ref(pane_id).unwrap().chat;
        assert!(chat.active);
        assert!(chat.selected_model.is_none());
        assert!(chat.bridge.is_none());
    });
}

#[test]
fn streamed_thinking_and_answers_keep_their_boundaries() {
    use agent_bridge::AgentEvent;
    let mut messages = Vec::new();
    push_chat_event(&mut messages, AgentEvent::Thinking("Checking ".into()));
    push_chat_event(&mut messages, AgentEvent::Thinking("files".into()));
    push_chat_event(&mut messages, AgentEvent::Text("Found ".into()));
    push_chat_event(&mut messages, AgentEvent::Text("the issue".into()));
    push_chat_event(&mut messages, AgentEvent::Tool("read finished".into()));
    push_chat_event(&mut messages, AgentEvent::Text("Fixed it".into()));
    assert_eq!(messages.len(), 4);
    assert!(messages[0].role == ChatRole::Thinking && messages[0].text == "Checking files");
    assert!(messages[1].role == ChatRole::Assistant && messages[1].text == "Found the issue");
    assert!(messages[2].role == ChatRole::Tool && messages[2].text == "read finished");
    assert!(messages[3].role == ChatRole::Assistant && messages[3].text == "Fixed it");
}

#[test]
fn streaming_split_keeps_fenced_blocks_whole() {
    let text = "intro\n\n```rust\nfn a() {}\n\nfn b() {}\n```\n\ntail";
    let (settled, tail) = split_streaming_markdown(text);
    assert_eq!(
        settled.trim_end(),
        "intro\n\n```rust\nfn a() {}\n\nfn b() {}\n```"
    );
    assert_eq!(tail, "tail");

    let (settled, tail) = split_streaming_markdown("Equation\n\n$$\n\\frac{1}{2}\n\n");
    assert_eq!(settled, "Equation\n\n");
    assert!(tail.starts_with("$$\n"));
    let (settled, tail) = split_streaming_markdown("Equation\n\n$$\n\\frac{1}{2}\n$$\nResult");
    assert!(settled.ends_with("$$\n"));
    assert_eq!(tail, "Result");

    let (settled, tail) = split_streaming_markdown("first\n\nsecond");
    assert_eq!(settled.trim_end(), "first");
    assert_eq!(tail, "second");

    let (settled, tail) = split_streaming_markdown("```rust\nf();\n```\n**Next**");
    assert_eq!(settled, "```rust\nf();\n```\n");
    assert_eq!(tail, "**Next**");

    // A list still being written stays whole so numbering/nesting keep context.
    let (settled, tail) = split_streaming_markdown("Intro\n\n- one\n- two\n- three");
    assert_eq!(settled.trim_end(), "Intro");
    assert_eq!(tail, "- one\n- two\n- three");

    let (settled, tail) = split_streaming_markdown("Intro\n\n```\n    ```\n\ninside");
    assert_eq!(settled.trim_end(), "Intro");
    assert!(tail.contains("inside"));
    for code_line in ["\t```", "```\u{00a0}"] {
        let text = format!("Intro\n\n```\n{code_line}\n\ninside");
        let (settled, tail) = split_streaming_markdown(&text);
        assert_eq!(settled.trim_end(), "Intro");
        assert!(tail.contains("inside"));
    }

    for list in [
        "7. first\n8. second\n   - nested\n\n     continuation\n9. third",
        "- first\n\n  ```rust\n  let x = 1;\n  ```\n\n- second\n\nafter",
        "- first\n  - nested\n\n    paragraph\nlazy continuation\n\n- last",
    ] {
        let text = format!("Intro\n\n{list}");
        let (settled, tail) = split_streaming_markdown(&text);
        assert_eq!(settled.trim_end(), "Intro");
        assert_eq!(
            tail, list,
            "list numbering/nesting must share one parser input"
        );
    }
}

#[test]
fn streaming_frame_publishes_latest_utf8_markdown_and_flushes_on_tool_start() {
    use agent_bridge::AgentEvent;

    let mut messages = Vec::new();
    let intro = "Intro\n\n";
    let delta = format!("**{}**\n\n```rust\nlet value = \"世界🦀\";\n```\n", "世界🦀".repeat(12));
    push_chat_event(&mut messages, AgentEvent::Text(intro.into()));
    assert!(append_chat_stream_delta(&mut messages, ChatRole::Assistant, &delta, true));
    assert!(append_chat_stream_delta(&mut messages, ChatRole::Assistant, "Full text", true));

    let expected = format!("{intro}{delta}Full text");
    assert_eq!(messages[0].text, expected);
    assert_eq!(messages[0].stream.as_ref().unwrap().shown, intro.len());
    assert!(publish_chat_stream(&mut messages[0]));
    let view = messages[0].stream.as_ref().unwrap();
    assert_eq!(view.shown, expected.len());
    let settled: String = (0..)
        .map_while(|index| view.settled.chunk(index))
        .map(|chunk| chunk.to_string())
        .collect();
    assert_eq!(settled + view.tail.as_str(), expected);
    assert!(!publish_chat_stream(&mut messages[0]));
    assert!(append_chat_stream_delta(&mut messages, ChatRole::Assistant, " before the tool", true));
    push_chat_event(&mut messages, AgentEvent::ToolStart {
        id: Some("first".into()),
        name: "read".into(),
        input: "{}".into(),
    });
    assert!(messages[0].stream.is_none());
    assert!(messages[0].text.ends_with("Full text before the tool"));
    assert_eq!(messages[0].markdown().len(), messages[0].text.len());
}

#[test]
fn oversized_streaming_markdown_bounds_live_work_and_preserves_final_code() {
    use agent_bridge::AgentEvent;
    for (delta, multiline) in [("let value = \"世界🦀\";\n", true), ("世界🦀", false)] {
        let mut messages = Vec::new();
        push_chat_event(&mut messages, AgentEvent::Text("Intro\n\n```rust\n".into()));
        for _ in 0..2_048 {
            push_chat_event(&mut messages, AgentEvent::Text(delta.into()));
            let message = messages.last().unwrap();
            let view = message.stream.as_ref().unwrap();
            assert!(view.tail.len() <= STREAM_LIVE_BYTES);
            assert!(message.text.ends_with(view.tail.as_ref()));
            assert_eq!(view.settled.chunk(0).as_deref(), Some("Intro\n\n"));
        }
        let view = messages[0].stream.as_ref().unwrap();
        assert_eq!(view.plain_tail, !multiline);
        if multiline {
            assert!(view.code_tail.is_some());
            assert!(view.settled.len() > STREAM_LIVE_BYTES);
            assert!(view.tail.len() <= delta.len() * STREAM_CODE_CHUNK_LINES);
        }
        push_chat_event(&mut messages, AgentEvent::Text("\n```\n\nAfter".into()));
        let view = messages[0].stream.as_ref().unwrap();
        assert_eq!(view.plain_tail, !multiline);
        if multiline {
            assert!(view.code_tail.is_none());
            assert_eq!(view.tail.as_str(), "After");
        }
        let complete = messages[0].text.clone();
        finish_chat_streaming(&mut messages);
        assert!(!messages[0].streaming);
        assert!(messages[0].stream.is_none());
        assert_eq!(messages[0].text, complete);
        let code = pulldown_cmark::Parser::new(&complete)
            .filter_map(|event| match event {
                pulldown_cmark::Event::Text(text) => Some(text.into_string()),
                _ => None,
            })
            .collect::<String>();
        assert_eq!(code, format!("Intro{}After", delta.repeat(2_048) + "\n"));
    }

    let mut list = Vec::new();
    push_chat_event(&mut list, AgentEvent::Text("7. first\n".into()));
    for _ in 0..512 {
        push_chat_event(
            &mut list,
            AgentEvent::Text("8. next\n   - nested 世界🦀\n".into()),
        );
        assert!(list[0].stream.as_ref().unwrap().tail.len() <= STREAM_LIVE_BYTES);
    }
    assert!(list[0].stream.as_ref().unwrap().plain_tail);
    finish_chat_streaming(&mut list);
    let lists = pulldown_cmark::Parser::new(&list[0].text)
        .filter_map(|event| match event {
            pulldown_cmark::Event::Start(pulldown_cmark::Tag::List(start)) => Some(start),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(lists.first(), Some(&Some(7)));
    assert_eq!(lists.iter().filter(|start| start.is_some()).count(), 1);
    assert_eq!(lists.iter().filter(|start| start.is_none()).count(), 512);

    // A single large bridge batch must also avoid an initial unbounded scan.
    let mut message = ChatMessage::new(ChatRole::Assistant, "🦀".repeat(STREAM_LIVE_BYTES));
    refresh_stream_view(&mut message, true);
    let view = message.stream.as_ref().unwrap();
    assert!(view.plain_tail);
    assert!(view.settled.is_empty());
    assert!(view.tail.len() <= STREAM_LIVE_BYTES);
}

#[test]
fn streaming_code_batch_recognizes_only_top_level_fence_delimiters() {
    let code = "let value = \"世界🦀\";\r\n".repeat(600);
    let source = format!("Intro\r\n~~~~rust example\r\n{code}~~~\r\n    ~~~~\r\n ~~~~~ \t\r\n\r\n**After**\r\n\r\n```text\r\nNext");
    let mut message = ChatMessage::new(ChatRole::Assistant, source.clone());
    refresh_stream_view(&mut message, true);
    let view = message.stream.as_ref().unwrap();
    assert!(!view.plain_tail);
    assert!(view.code_tail.is_some());
    assert_eq!(view.tail.as_str(), "Next");
    let prefix: String = (0..)
        .map_while(|index| view.settled.chunk(index))
        .map(|chunk| chunk.to_string())
        .collect();
    assert_eq!(prefix + view.tail.as_str(), source);

    for source in [
        "Intro\n\n- item\n\n  ```text\n  nested\n  ```\n",
        "Intro\n\n-\titem\n\n  ```text\n  nested\n  ```\n",
        "Intro\n\n<pre>\n\n```text\nliteral\n```\n</pre>\n",
        "Intro\n\n<div>\n```text\nliteral\n```\n</div>\n",
        "Intro\n\n> ```text\n> quoted\n> ```\n",
        "Intro\n\n$$\n\\frac{x}{2}\n$$\n",
    ] {
        let (_, fence) = scan_streaming_markdown(source, true);
        assert!(fence.is_none(), "{source}");
    }
}

#[test]
fn oversized_live_preview_copies_full_message_and_finalizes_to_markdown() {
    use agent_bridge::AgentEvent;
    let mut cx = TestAppContext::new();
    let (mut cx, state) = open_app(&mut cx);
    let pane_id = state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
    let text = format!("```rust\n{}\n```", "let x = 1; ".repeat(1_000));
    cx.update_window_entity(&state, |state, window, cx| {
        state.set_chat_mode(pane_id, true, window, cx);
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        let event = AgentEvent::Text(text.clone());
        chat.observe_status(&event);
        push_chat_event(&mut chat.messages, event);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("stream-live-preview").is_some());
    let copy = cx
        .debug_bounds("stream-copy-full-message")
        .expect("complete live copy action");
    let viewport = cx.debug_bounds("agent-chat").unwrap();
    assert!(
        copy.size.height > px(0.0)
            && copy.center().y >= viewport.top()
            && copy.center().y < viewport.bottom(),
        "live copy action must be reachable: copy={copy:?}, viewport={viewport:?}"
    );
    cx.simulate_click(copy.center(), Modifiers::default());
    assert_eq!(
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some(text.clone())
    );
    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.observe_status(&AgentEvent::Done);
        finish_chat_streaming(&mut chat.messages);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.list_state.scroll_to(gpui::ListOffset {
            item_ix: 0,
            offset_in_item: px(0.0),
        });
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let code_copy = cx
        .debug_bounds("chat-code-copy")
        .expect("final fenced code has a copy action");
    let viewport = cx.debug_bounds("agent-chat").unwrap();
    assert!(
        code_copy.center().y >= viewport.top()
            && code_copy.center().y < viewport.bottom()
            && code_copy.center().x >= viewport.left()
            && code_copy.center().x < viewport.right(),
        "code copy action must be reachable: copy={code_copy:?}, viewport={viewport:?}"
    );
    cx.simulate_click(code_copy.center(), Modifiers::default());
    assert_eq!(
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some("let x = 1; ".repeat(1_000))
    );
    assert!(cx.debug_bounds("stream-live-preview").is_none());
    assert!(cx.debug_bounds("stream-copy-full-message").is_none());
    state.read_with(&cx, |state, _| {
        let message = &state.pane_ref(pane_id).unwrap().chat.visible_messages()[0];
        assert_eq!(message.text, text);
        assert!(message.stream.is_none());
    });
}

#[test]
fn streaming_prose_grows_on_the_frame_that_publishes_it() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let pane_id = state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |state, window, cx| {
        state.set_chat_mode(pane_id, true, window, cx);
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.running = true;
        push_chat_event(&mut chat.messages, agent_bridge::AgentEvent::Text("Before ".into()));
        cx.notify();
    });
    cx.draw_commands();
    cx.run_until_parked();
    cx.draw_commands();
    let initial = cx.debug_bounds("agent-chat-row").expect("live reply row").size.height;

    cx.update_window_entity(&state, |state, window, cx| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        assert!(append_chat_stream_delta(
            &mut chat.messages, ChatRole::Assistant, &"more plain text ".repeat(80), true,
        ));
        AppState::queue_chat_stream_frame(window, cx.weak_entity(), Rc::new(std::cell::Cell::new(false)));
    });
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.draw_commands();
    let updated = cx.debug_bounds("agent-chat-row").expect("same reply row").size.height;
    assert!(updated > initial, "new words should wrap before the parser runs again");
}

#[test]
fn streaming_fence_stays_visible_while_the_settled_parse_is_pending() {
    use agent_bridge::AgentEvent;
    let mut cx = TestAppContext::new();
    let (mut cx, state) = open_app(&mut cx);
    let pane_id = state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |state, window, cx| {
        state.set_chat_mode(pane_id, true, window, cx);
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.running = true;
        push_chat_event(&mut chat.messages, AgentEvent::Text("```rust\nlet ready = true;\n```".into()));
        cx.notify();
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("chat-code-copy").is_some(), "rich live fence");

    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        push_chat_event(&mut chat.messages, AgentEvent::Text("\n".into()));
        let view = chat.messages.last().unwrap().stream.as_ref().unwrap();
        assert!(view.tail.is_empty());
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("chat-code-copy").is_some(), "do not unmount the old fence before the parse commits");
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("chat-code-copy").is_some(), "the settled fence replaces the old result");
}

#[test]
fn streaming_fence_virtualizes_long_code_and_copies_the_latest_published_body() {
    use agent_bridge::AgentEvent;
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let pane_id = state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
    let code = "let value = \"世界🦀\";\r\n".repeat(420);
    cx.update_window_entity(&state, |state, window, cx| {
        state.set_chat_mode(pane_id, true, window, cx);
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.running = true;
        push_chat_event(&mut chat.messages, AgentEvent::Text(format!("```rust\r\n{code}")));
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.list_state.scroll_to(gpui::ListOffset { item_ix: 0, offset_in_item: px(0.) });
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("stream-live-preview").is_none());
    assert!(cx.debug_bounds("markdown-flow-block-0").is_some());
    assert!(cx.debug_bounds("markdown-flow-block-20").is_none(), "offscreen code must not build elements");
    let wrap = cx.debug_bounds("chat-code-wrap").expect("live fence wrap action");
    cx.simulate_click(wrap.center(), Modifiers::default());
    cx.draw_frame().unwrap();

    // Publish more code without rendering again before pressing the retained header.
    cx.update_window_entity(&state, |state, _, _| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        push_chat_event(&mut chat.messages, AgentEvent::Text("let newest = true;\r\n```".into()));
    });
    let copy = cx.debug_bounds("chat-code-copy").expect("live fence copy action");
    cx.simulate_click(copy.center(), Modifiers::default());
    assert_eq!(
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some(code.replace("\r\n", "\n") + "let newest = true;")
    );
    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        finish_chat_streaming(&mut chat.messages);
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("chat-code-unwrap").is_some(), "completion preserves wrap even if the closing fence has no newline");
    capture_chat_test(&mut cx, "streaming-code.png");
}

#[test]
fn completed_long_message_virtualizes_blocks_in_the_outer_chat_scroll() {
    let mut cx = TestAppContext::new();
    let (mut cx, state) = open_app(&mut cx);
    let pane_id = state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
    let text: String = (0..2_000)
        .map(|index| format!("Paragraph {index} **bold**.\n\n"))
        .collect();
    cx.update_window_entity(&state, |state, window, cx| {
        state.set_chat_mode(pane_id, true, window, cx);
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.messages.push(Arc::new(ChatMessage::new(
            ChatRole::Assistant,
            text.clone(),
        )));
        chat.notify_content(cx);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.list_state.scroll_to(gpui::ListOffset {
            item_ix: 0,
            offset_in_item: px(0.),
        });
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("markdown-flow-block-0").is_some());
    assert!(
        cx.debug_bounds("markdown-flow-block-1999").is_none(),
        "offscreen blocks must not build elements in a long message"
    );
    state.read_with(&cx, |state, _| {
        let chat = &state.pane_ref(pane_id).unwrap().chat;
        assert_eq!(
            chat.list_state.item_count(),
            1,
            "one outer scroll, not a nested list"
        );
        assert_eq!(chat.messages[0].text, text);
    });

    // Jump to the same unmeasured paragraph as the content font scales.
    let old_estimate = cx.update(|_, cx| agent_appearance::content_size(cx) * (16_000.0 / 14.0));
    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &state.pane_ref(pane_id).unwrap().chat;
        chat.list_state.scroll_to(gpui::ListOffset { item_ix: 0, offset_in_item: old_estimate });
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    let viewport = cx.debug_bounds("agent-chat").unwrap();
    let (key, y) = [
        "markdown-flow-block-496",
        "markdown-flow-block-504",
        "markdown-flow-block-512",
        "markdown-flow-block-520",
        "markdown-flow-block-528",
    ]
        .into_iter()
        .find_map(|key| {
            let bounds = cx.debug_bounds(key)?;
            (bounds.bottom() > viewport.top() && bounds.top() < viewport.bottom())
                .then_some((key, bounds.top()))
        })
        .expect("a block intersects the viewport after a jump into unmeasured Markdown");
    state.read_with(&cx, |state, _| {
        let list = &state.pane_ref(pane_id).unwrap().chat.list_state;
        assert_ne!(list.logical_scroll_top().offset_in_item, old_estimate, "height deltas above the anchor must reach the outer list");
    });
    cx.draw_frame().unwrap();
    assert!((cx.debug_bounds(key).unwrap().top() - y).abs() <= px(1.0));

    let inset = y - viewport.top();
    for width in [640., 800., 650.] {
        cx.simulate_resize(size(px(width), px(720.)));
        cx.draw_frame().unwrap();
        let viewport = cx.debug_bounds("agent-chat").unwrap();
        let block = cx.debug_bounds(key).expect("same Markdown block after resize");
        assert!((block.top() - viewport.top() - inset).abs() <= px(1.0));
    }
}

#[test]
fn long_markdown_stays_above_the_following_prompt_during_reflow() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let text = format!(
        "# First section\n\n```rust\n{}```\n\n## Second section\n\n{}\n\nFinal paragraph.",
        "let value = 42;\n".repeat(16),
        "Words that wrap to another line at narrow widths. ".repeat(10),
    );
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(pane_id, true, window, cx);
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        chat.messages.extend([
            Arc::new(ChatMessage::new(ChatRole::Assistant, text)),
            Arc::new(ChatMessage::new(ChatRole::User, "do we have to?".into())),
        ]);
        chat.notify_content(cx);
        cx.notify();
    });

    let check_stacking = |cx: &mut gpui::VisualTestContext| {
        let prompt = cx
            .debug_bounds("chat-user-bubble")
            .expect("following prompt");
        for key in [
            "markdown-flow-block-0",
            "markdown-flow-block-1",
            "markdown-flow-block-2",
            "markdown-flow-block-3",
            "markdown-flow-block-4",
        ] {
            if let Some(block) = cx.debug_bounds(key) {
                assert!(
                    block.top() < prompt.top(),
                    "{key} starts below the prompt: {block:?} vs {prompt:?}"
                );
            }
        }
        prompt
    };
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    check_stacking(&mut cx);
    cx.draw_frame().unwrap();
    let prompt = check_stacking(&mut cx);
    let last = cx.debug_bounds("markdown-flow-block-4").expect("final paragraph");
    assert!(last.bottom() < prompt.top());

    for width in [640., 860., 660.] {
        cx.simulate_resize(size(px(width), px(920.)));
        cx.draw_frame().unwrap();
        check_stacking(&mut cx);
        cx.draw_frame().unwrap();
        let prompt = check_stacking(&mut cx);
        let last = cx
            .debug_bounds("markdown-flow-block-4")
            .expect("final paragraph after resize");
        assert!(last.bottom() < prompt.top());
        cx.draw_frame().unwrap();
        assert_eq!(check_stacking(&mut cx), prompt);
    }

    cx.simulate_resize(size(px(660.), px(560.)));
    cx.draw_frame().unwrap();
    let before_scroll = check_stacking(&mut cx);
    let position = cx.debug_bounds("agent-chat").unwrap().center();
    for delta in [28., -28.] {
        cx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(delta))),
            ..Default::default()
        });
        cx.draw_frame().unwrap();
        let prompt = check_stacking(&mut cx);
        let last = cx.debug_bounds("markdown-flow-block-4").expect("final paragraph while scrolling");
        assert!(last.bottom() < prompt.top());
        if delta > 0. {
            assert!(prompt.top() > before_scroll.top());
        } else {
            assert_eq!(prompt, before_scroll);
        }
    }
}

#[test]
fn wide_markdown_table_scrolls_without_moving_the_transcript() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let pane = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let headings = (0..12).map(|i| format!("Column {i}")).collect::<Vec<_>>().join(" | ");
    let row = (0..12).map(|i| format!("`very_long_unbroken_identifier_in_cell_{i:02}`")).collect::<Vec<_>>().join(" | ");
    let markdown = format!("Here are the results.\n\n| {headings} |\n| {} |\n| {row} |\n", ["---"; 12].join(" | "));
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(pane, true, window, cx);
        let chat = &mut s.pane_mut(pane).unwrap().chat;
        chat.running = true;
        push_chat_event(&mut chat.messages, agent_bridge::AgentEvent::Text(markdown));
        assert!(chat.messages.last().unwrap().streaming);
        cx.notify();
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();

    let viewport = cx.debug_bounds("markdown-table-scroll").expect("table scroll viewport");
    let first = cx.debug_bounds("markdown-table-column-0").unwrap();
    let second = cx.debug_bounds("markdown-table-column-1").unwrap();
    let right = cx.debug_bounds("markdown-table-column-11").unwrap();
    assert!(first.size.width >= px(96.0));
    assert!(first.right() <= second.left());
    assert!(first.size.height >= px(48.0), "the identifier wraps within its cell");
    assert!(right.right() > viewport.right());
    cx.simulate_event(gpui::ScrollEvent {
        position: viewport.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(-8_000.0), px(0.0))),
        ..Default::default()
    });
    cx.draw_frame().unwrap();
    let revealed = cx.debug_bounds("markdown-table-column-11").unwrap();
    let header = cx.debug_bounds("markdown-table-header-11").unwrap();
    assert!(revealed.right() <= viewport.right());
    assert!(revealed.left() >= viewport.left());
    assert_eq!(revealed.left(), header.left(), "header and body must scroll together");
    assert_eq!(revealed.top(), right.top());

    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane).unwrap().chat;
        finish_chat_streaming(&mut chat.messages);
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert_eq!(cx.debug_bounds("markdown-table-column-11"), Some(revealed), "completion must not reformat or reset the table");

    cx.simulate_event(gpui::ScrollEvent {
        position: viewport.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(8_000.0))),
        modifiers: gpui::Modifiers { shift: true, ..Default::default() },
        ..Default::default()
    });
    cx.draw_frame().unwrap();
    assert_eq!(cx.debug_bounds("markdown-table-column-0"), Some(first));
}

#[test]
fn text_events_stream_until_the_next_boundary() {
    use agent_bridge::AgentEvent;
    let mut messages = Vec::new();
    push_chat_event(&mut messages, AgentEvent::Text("Work".into()));
    assert!(messages[0].streaming);
    push_chat_event(&mut messages, AgentEvent::Tool("read".into()));
    assert!(!messages[0].streaming);
    push_chat_event(&mut messages, AgentEvent::Text("Done".into()));
    assert!(messages[2].streaming);
    finish_chat_streaming(&mut messages);
    assert!(!messages[2].streaming);
}

#[test]
fn starting_a_tool_finalizes_the_streaming_assistant_message() {
    use agent_bridge::AgentEvent;
    let mut messages = Vec::new();
    push_chat_event(&mut messages, AgentEvent::Text("answer".into()));
    assert!(messages[0].streaming);
    push_chat_event(
        &mut messages,
        AgentEvent::ToolStart {
            id: Some("t1".into()),
            name: "read".into(),
            input: "{}".into(),
        },
    );
    assert!(
        !messages[0].streaming,
        "the prior assistant text stops streaming when a tool starts"
    );
    assert!(messages[0].stream.is_none());
}

#[test]
fn streamed_markdown_preserves_content_and_block_boundaries_across_chunkings() {
    let examples = [
        "intro\n\n```rust\nfn a() {}\n\nfn b() {}\n```\n\ntail",
        "Intro\n\n- one\n- two\n\n  continuation\n\nafter\n\nnext",
        "a\n\n~~~\nx\n\n~~~\n\nnext",
        "# title\n\n|a|b|\n|-|-|\n|x|y|\n\nnext",
        "hello\r\n\r\n世界\n\nemoji 🦀",
    ];
    for text in examples {
        let chars: Vec<_> = text.chars().collect();
        for size in 1..=chars.len() {
            let mut message = ChatMessage::new(ChatRole::Assistant, String::new());
            refresh_stream_view(&mut message, true);
            for chunk in chars.chunks(size) {
                let delta: String = chunk.iter().collect();
                message.text.push_str(&delta);
                refresh_stream_view(&mut message, delta.contains('\n'));
                let view = message.stream.as_ref().unwrap();
                let settled: String = (0..)
                    .map_while(|index| view.settled.chunk(index))
                    .map(|chunk| chunk.to_string())
                    .collect();
                assert_eq!(format!("{settled}{}", view.tail), message.text);
                if delta.contains('\n') && view.code_tail.is_none() {
                    let (_, tail) = split_streaming_markdown(&message.text);
                    assert_eq!(
                        view.tail.as_ref(),
                        tail,
                        "size={size}, text={:?}",
                        message.text
                    );
                }
            }
            assert_eq!(message.text, text);
        }
    }
}

#[test]
fn streaming_gallery_publishes_pairs_before_the_live_tail_limit() {
    let mut message = ChatMessage::new(ChatRole::Assistant, String::new());
    for index in 0..600 {
        message.text.push_str(&format!("![Frame {index}](frames/{index}.png)\n"));
        refresh_stream_view(&mut message, true);
        let view = message.stream.as_ref().unwrap();
        assert!(!view.plain_tail);
        assert_eq!(view.tail.lines().count(), (index + 1) % 2);
        assert_eq!(view.settled.len() + view.tail.len(), message.text.len());
    }
    let view = message.stream.as_ref().unwrap();
    let settled: String = (0..)
        .map_while(|index| view.settled.chunk(index))
        .map(|chunk| chunk.to_string())
        .collect();
    assert_eq!(settled, message.text);
}

#[test]
fn streaming_settled_chunks_are_append_only_across_thousands_of_paragraphs() {
    let mut message = ChatMessage::new(ChatRole::Assistant, String::new());
    message.streaming = true;
    let mut first = None;
    for index in 0..4_000 {
        message
            .text
            .push_str(&format!("paragraph {index} **bold** 世界🦀\n\n"));
        refresh_stream_view(&mut message, true);
        let view = message.stream.as_ref().unwrap();
        let chunk = view.settled.chunk(0).unwrap();
        let address = chunk.as_ptr();
        assert_eq!(*first.get_or_insert(address), address);
        assert_eq!(view.settled.len() + view.tail.len(), message.text.len());
        assert!(view.tail.len() <= STREAM_LIVE_BYTES);
    }
    let view = message.stream.as_ref().unwrap();
    let settled: String = (0..)
        .map_while(|index| view.settled.chunk(index))
        .map(|chunk| chunk.to_string())
        .collect();
    assert_eq!(format!("{settled}{}", view.tail), message.text);
    let expected = message.text.clone();
    let mut messages = vec![Arc::new(message)];
    finish_chat_streaming(&mut messages);
    assert_eq!(messages[0].text, expected);
    assert!(!messages[0].streaming);
}

#[test]
fn deterministic_replay_matches_the_live_transcript() {
    use agent_bridge::AgentEvent;
    let batch = vec![
        AgentEvent::Thinking("plan ".into()),
        AgentEvent::Thinking("carefully".into()),
        AgentEvent::Text("hello ".into()),
        AgentEvent::Text("world".into()),
        AgentEvent::ToolStart {
            id: Some("t1".into()),
            name: "bash".into(),
            input: r#"{"command":"printf hi"}"#.into(),
        },
        AgentEvent::ToolUpdate {
            id: Some("t1".into()),
            name: "bash".into(),
            output: "h".into(),
        },
        AgentEvent::ToolUpdate {
            id: Some("t1".into()),
            name: "bash".into(),
            output: "hi".into(),
        },
        AgentEvent::ToolEnd {
            id: Some("t1".into()),
            name: "bash".into(),
            output: "hi\n".into(),
            failed: false,
        },
        AgentEvent::Text("done".into()),
        AgentEvent::Done,
        AgentEvent::Closed,
    ];

    let mut live = Vec::new();
    for event in batch.iter().cloned() {
        match event {
            AgentEvent::Done | AgentEvent::Closed => {
                finish_chat_tools(&mut live);
                finish_chat_streaming(&mut live);
            }
            other => apply_chat_event(&mut live, other, None, true),
        }
    }

    let mut replay = Vec::new();
    for event in agent_bridge::coalesce_events(batch) {
        match event {
            AgentEvent::Done | AgentEvent::Closed => {
                finish_chat_tools(&mut replay);
                finish_chat_streaming(&mut replay);
            }
            other => push_chat_event(&mut replay, other),
        }
    }

    assert_eq!(live.len(), replay.len());
    for (live_message, replay_message) in live.iter().zip(&replay) {
        assert_eq!(live_message.role, replay_message.role);
        assert_eq!(live_message.text, replay_message.text);
        assert_eq!(live_message.streaming, replay_message.streaming);
        match (&live_message.tool, &replay_message.tool) {
            (Some(live_tool), Some(replay_tool)) => {
                assert_eq!(live_tool.name, replay_tool.name);
                assert_eq!(live_tool.output, replay_tool.output);
                assert_eq!(live_tool.state, replay_tool.state);
                assert!(live_tool.feedback_at.is_some());
                assert!(replay_tool.feedback_at.is_none());
                assert_eq!(live_tool.display.view.title, replay_tool.display.view.title);
            }
            (None, None) => {}
            _ => panic!("tool shape differs between live and replayed transcript"),
        }
    }

    let tool = replay
        .iter()
        .find_map(|message| message.tool.as_ref())
        .expect("the tool card replays");
    assert_eq!(tool.output.as_ref(), "hi\n");
    assert_eq!(tool.state, ToolState::Completed);
    assert!(
        replay
            .iter()
            .any(|message| message.role == ChatRole::Assistant && message.text == "done"),
        "text after a tool call starts a new message"
    );
}

#[test]
fn web_sources_extracts_unique_sites_from_results() {
    let output = "[first](https://www.example.com/a) https://example.com/b \"https://news.example.org/story\"";
    assert_eq!(
        web_sources("web_search", output),
        ["example.com", "news.example.org"]
    );
    assert_eq!(
        web_sources("web_fetch", "https://example.com/page"),
        ["example.com"]
    );
    assert!(web_sources("shell", output).is_empty());
}

#[test]
fn oversized_tool_output_is_previewed_without_losing_the_full_text() {
    let text = "line\n".repeat(1_000);
    let (preview_len, truncated) = output_preview_len(&text);
    assert!(truncated);
    assert!(preview_len <= TOOL_OUTPUT_PREVIEW_BYTES);
    assert!(preview_len < text.len());

    let (full, preview, truncated) = tool_output_fields(text.clone());
    assert!(truncated);
    assert_eq!(full.len(), text.len());
    assert_eq!(preview.len(), preview_len);

    let (_, preview, truncated) = tool_output_fields("ok".to_string());
    assert!(!truncated);
    assert_eq!(preview.as_ref(), "ok");
}

#[test]
fn tool_headers_summarize_inputs_without_losing_session_context() {
    let input = format!(r#"{{"payload":"{}"}}"#, "x".repeat(20_000));
    let display = ToolDisplay::new("custom_tool", &input);
    assert_eq!(display.input.as_ref(), input);
    assert!(display.view.subtitle.is_empty());

    let shell = ToolDisplay::new("bash", r#"{"command":"false"}"#);
    assert_eq!(shell.shell_command.as_deref(), Some("false"));
    assert_eq!(tool_failure_label("Shell", "output\n\nCommand exited with code 1"), "Failed · exit 1");
    assert_eq!(tool_failure_label("Read", "Command exited with code 1"), "Failed");
    let long_command = "printf λ\n".repeat(2_000);
    let shell = ToolDisplay::new(
        "bash",
        &serde_json::json!({"command": long_command}).to_string(),
    );
    assert_eq!(shell.shell_command.as_deref(), Some(long_command.as_str()));
    assert_eq!(shell.view.subtitle, "printf λ");
    assert!(ToolDisplay::new("shell", r#"{"unsupported":"value"}"#).view.subtitle.is_empty());

    let described = ToolDisplay::new(
        "powershell",
        r#"{"command":"Get-ChildItem","description":"Inspect project files"}"#,
    );
    assert_eq!(described.shell_command.as_deref(), Some("Get-ChildItem"));
    assert_eq!(described.view.subtitle, "Inspect project files");
    let metadata = ToolDisplay::new(
        "shell",
        r#"{"metadata":{"command":"printf ok","title":"Check output"}}"#,
    );
    assert_eq!(metadata.shell_command.as_deref(), Some("printf ok"));
    assert_eq!(metadata.view.subtitle, "Check output");
    assert_eq!(
        ToolDisplay::new("bash", r#"{"command":null,"cmd":"echo ok"}"#)
            .shell_command
            .as_deref(),
        Some("echo ok")
    );

    let write = ToolDisplay::new(
        "write_file",
        r##"{"file_path":"a.rs","content":"# literal\n\tx < y"}"##,
    );
    assert_eq!(write.view.subtitle, "a.rs");
    let edit = ToolDisplay::new(
        "edit",
        r#"{"path":"a.rs","edits":[{"oldText":"old\nline","newText":"new\nline"},{"oldText":"gone","newText":""}]}"#,
    );
    assert_eq!(edit.diff.unwrap().files[0].counts, Some((1, 2)));
    let patch = ToolDisplay::new(
        "apply_patch",
        "*** Begin Patch\n*** Update File: a.rs\n@@\n-old\n+new\n*** End Patch",
    );
    assert_eq!(patch.diff.unwrap().files[0].path, "a.rs");
}

#[test]
fn shell_status_metadata_does_not_replace_output() {
    use agent_bridge::AgentEvent;

    let metadata = r#"{"metadata":{"status":"completed","truncated":false,"exit":0}}"#;
    for (name, streamed, expected) in [
        ("shell", "", ""),
        ("shell", "project files", "project files"),
        ("read", "", metadata),
    ] {
        let mut messages = Vec::new();
        let id = Some("call".into());
        push_chat_event(
            &mut messages,
            AgentEvent::ToolStart {
                id: id.clone(),
                name: name.into(),
                input: String::new(),
            },
        );
        if !streamed.is_empty() {
            push_chat_event(
                &mut messages,
                AgentEvent::ToolUpdate {
                    id: id.clone(),
                    name: "ACP tool".into(),
                    output: streamed.into(),
                },
            );
        }
        push_chat_event(
            &mut messages,
            AgentEvent::ToolEnd {
                id,
                name: "ACP tool".into(),
                output: metadata.into(),
                failed: false,
            },
        );
        let tool = messages[0].tool.as_ref().unwrap();
        assert!(tool.state == ToolState::Completed);
        assert_eq!(tool.output.as_ref(), expected);
    }
}

#[test]
fn concurrent_tool_snapshots_stay_with_their_original_calls() {
    use agent_bridge::AgentEvent;
    let mut messages = Vec::new();
    for id in ["a", "b"] {
        push_chat_event(
            &mut messages,
            AgentEvent::ToolStart {
                id: Some(id.into()),
                name: "read".into(),
                input: format!("input {id}"),
            },
        );
    }
    push_chat_event(&mut messages, AgentEvent::Thinking("Checking".into()));
    push_chat_event(
        &mut messages,
        AgentEvent::ToolUpdate {
            id: Some("b".into()),
            name: "read".into(),
            output: "partial".into(),
        },
    );
    push_chat_event(
        &mut messages,
        AgentEvent::ToolEnd {
            id: Some("a".into()),
            name: "read".into(),
            output: "result a".into(),
            failed: false,
        },
    );
    push_chat_event(
        &mut messages,
        AgentEvent::ToolEnd {
            id: Some("b".into()),
            name: "read".into(),
            output: String::new(),
            failed: true,
        },
    );
    assert_eq!(messages.len(), 3);
    let a = messages[0].tool.as_ref().unwrap();
    let b = messages[1].tool.as_ref().unwrap();
    assert!(a.output.as_ref() == "result a" && a.state == ToolState::Completed);
    assert!(b.output.as_ref() == "partial" && b.state == ToolState::Failed);
    assert!(messages[2].role == ChatRole::Thinking);
}

#[test]
fn completed_reasoning_collapses_when_the_answer_starts() {
    use agent_bridge::AgentEvent;
    let mut messages = Vec::new();
    push_chat_event(&mut messages, AgentEvent::Thinking("Looking ".into()));
    push_chat_event(&mut messages, AgentEvent::Thinking("closely".into()));
    assert_eq!(messages.len(), 1);
    assert!(!messages[0].expanded, "live reasoning starts folded");
    assert_eq!(messages[0].text, "Looking closely");
    push_chat_event(&mut messages, AgentEvent::Text("Done".into()));
    assert!(
        !messages[0].expanded,
        "completed reasoning folds when the answer begins"
    );
    assert!(!messages[0].streaming);
}

#[test]
fn acp_subagent_rows_switch_the_selected_child_beside_the_parent() {
    use agent_bridge::AgentEvent;
    use crate::acp_session::ToolKind;

    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("default.jsonl");
    let mut log = conversations::Log::at_path(path.clone(), u64::MAX);
    let mut send = |event: AgentEvent| {
        log.append_event(&event);
        cx.update_window_entity(&state, |s, _, cx| {
            let chat = &mut s.pane_mut(pane_id).unwrap().chat;
            chat.invalidate_event_rows(&event);
            push_chat_event(&mut chat.messages, event);
            chat.sync_worker_preview();
            chat.notify_content(cx);
            chat.notify_worker_view(cx);
        });
    };
    let start = |id: String, name: &str, kind| AgentEvent::AcpToolStart {
        id: Some(id), name: name.into(), input: "{}".into(), kind,
    };
    let end = |id: String, output: String| AgentEvent::ToolEnd {
        id: Some(id), name: "ACP tool".into(), output, failed: false,
    };
    send(AgentEvent::Text("Spawning four named subagents.".into()));
    send(start("edit".into(), "edit", ToolKind::Edit));
    send(end("edit".into(), "Edited the plan".into()));
    let roles = ["Architect", "Frontend", "Backend", "Reviewer"];
    for n in 0..4 {
        send(start(format!("launch-{n}"), "subagent", ToolKind::Think));
    }
    for n in [1, 3, 2, 0] {
        send(end(format!("launch-{n}"), format!("The subagent is working in the background (sessionID: ses_{n}).")));
        send(start(format!("ses_{n}:tool"), &format!("{}: inspect files: shell", roles[n]), ToolKind::Execute));
        send(end(format!("ses_{n}:tool"), format!("{} output", roles[n])));
    }
    log.flush();
    cx.update_window_entity(&state, |s, _, cx| {
        s.projects[0].sessions[0].kind = SessionKind::Agent;
        let pane = s.pane_mut(pane_id).unwrap();
        pane.chat.active = true;
        assert_eq!(pane.chat.messages.len(), 6);
        cx.notify();
    });
    cx.draw_frame().expect("measure the virtualized parent rows");
    cx.run_until_parked();
    cx.draw_frame().expect("position rows after measuring the edit card");
    capture_chat_test(&mut cx, "acp-subagent-launches.png");
    let selectors = ["live-worker-launch-0", "live-worker-launch-1", "live-worker-launch-2"];
    for n in [2, 1, 0] {
        let row = cx.debug_bounds(selectors[n]).unwrap();
        cx.simulate_click(row.center(), Modifiers::default());
        cx.draw_frame().expect("open the selected transcript");
        let transcript = cx.debug_bounds("subagent-transcript").unwrap();
        assert!(cx.debug_bounds("live-workers").unwrap().right() <= transcript.left());
        state.read_with(&cx, |s, _| {
            let chat = &s.pane_ref(pane_id).unwrap().chat;
            let view = chat.worker_view.as_ref().unwrap();
            assert_eq!(view.messages.len(), 1);
            assert_eq!(view.messages[0].tool.as_ref().unwrap().output.as_ref(), format!("{} output", roles[n]));
        });
    }
    for close in ["close-subagent-tab-launch-0", "close-subagent-tab-launch-1", "close-subagent-tab-launch-2"] {
        let target = cx.debug_bounds(close).unwrap();
        cx.simulate_click(target.center(), Modifiers::default());
        cx.draw_frame().unwrap();
    }
    assert!(cx.debug_bounds("subagent-panel").is_none());
    let restored = conversations::restore(&path);
    let rows = subagent_chat::rows(&restored.messages);
    assert_eq!(rows.len(), 4);
    for (row, role) in rows.iter().zip(roles) {
        assert!(row.worker.title.starts_with(role));
    }
    cx.update_window_entity(&state, |s, _, cx| {
        s.projects[0].sessions[0].kind = SessionKind::Terminal;
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        *chat.visible_messages_mut() = restored.messages;
        chat.notify_content(cx);
        cx.notify();
    });
    cx.draw_frame().expect("measure the restored terminal chat");
    cx.run_until_parked();
    cx.draw_frame().expect("position the restored worker rows");
    let toggle = cx.debug_bounds("toggle-live-workers").unwrap();
    cx.simulate_click(toggle.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    let reviewer = cx.debug_bounds("live-worker-launch-3").unwrap();
    cx.simulate_click(reviewer.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("subagent-transcript").is_some());
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        for event in [
            start("ses_3:read".into(), "Reviewer: inspect files: read", ToolKind::Read),
            end("ses_3:read".into(), "Review details".into()),
        ] {
            chat.invalidate_event_rows(&event);
            push_chat_event(&mut chat.messages, event);
        }
        chat.sync_worker_preview();
        let view = chat.worker_view.as_ref().unwrap();
        assert_eq!(view.messages.len(), 2);
        assert_eq!(view.messages[1].tool.as_ref().unwrap().output.as_ref(), "Review details");
        chat.notify_worker_view(cx);
    });
    cx.draw_frame().unwrap();
    capture_chat_test(&mut cx, "acp-subagent-terminal.png");
}

#[test]
fn subagent_rows_open_a_separate_view_and_return_to_parent() {
    use agent_bridge::AgentEvent;

    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let screenshot = std::env::var_os("SHOB_SUBAGENT_PROGRESS_SCREENSHOT");
    cx.update_window_entity(&state, |state, window, cx| {
        if screenshot.is_some() {
            state.set_theme_preference(ThemePreference::Dark, Some(window), cx);
            state.set_palette_scheme(PaletteScheme::Codex, Some(window), cx);
        }
        let pane = state.pane_mut(pane_id).unwrap();
        pane.chat.active = true;
        for (id, name, output) in [
            (
                "spawn",
                "task",
                "Spawned 2 background agents using scout.
- `FirstWorker` (job `FirstWorker`)
- `SecondWorker` (job `SecondWorker`)",
            ),
            (
                "wait",
                "wait",
                "## Completed (1)

### FirstWorker [task] — completed
<task-result id=\"FirstWorker\">
<output>
First report
</output>
</task-result>

## Still Running (1)
- `SecondWorker` [task] — SecondWorker",
            ),
        ] {
            push_chat_event(
                &mut pane.chat.messages,
                AgentEvent::ToolEnd {
                    id: Some(id.into()),
                    name: name.into(),
                    output: output.into(),
                    failed: false,
                },
            );
        }
        let rows = subagent_chat::rows(&pane.chat.messages);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].worker.status_label(), "Completed");
        assert_eq!(rows[0].result, Some("First report"));
        assert_eq!(rows[1].worker.status_label(), "Running");
        cx.notify();
    });
    cx.draw_frame().expect("draw parent chat");
    assert!(cx.debug_bounds("tool-row-0").is_none());
    assert!(cx.debug_bounds("live-worker-FirstWorker").is_none());
    assert!(cx.debug_bounds("live-worker-SecondWorker").is_some());
    assert!(cx.debug_bounds("subagent-row-FirstWorker").is_none());
    assert!(cx.debug_bounds("subagent-list-0").is_none());
    if let Some(path) = screenshot {
        cx.update(move |window, _| {
            window.render_to_image().unwrap().save(PathBuf::from(path)).unwrap();
        });
    }

    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        let event = AgentEvent::Subagents {
            tool_id: "spawn".into(),
            workers: vec![subagent_chat::Worker {
                id: "SecondWorker".into(),
                title: "SecondWorker".into(),
                status: "completed".into(),
                detached: false,
                activity: None,
                transcript: None,
                result: Some("Second report".into()),
            }],
        };
        chat.observe_status(&event);
        push_chat_event(&mut chat.messages, event);
        chat.notify_content(cx);
        cx.notify();
    });
    cx.draw_frame().expect("draw updated workers");
    assert!(cx.debug_bounds("live-worker-SecondWorker").is_none());
    let header = cx.debug_bounds("toggle-live-workers").unwrap();
    cx.simulate_click(header.center(), Modifiers::default());
    cx.draw_frame().expect("expand completed worker history");
    let row = cx.debug_bounds("live-worker-FirstWorker").unwrap();
    assert!(cx.debug_bounds("live-worker-SecondWorker").unwrap().top() < row.top());
    capture_chat_test(&mut cx, "subagent-group-finished.png");

    cx.simulate_click(row.origin + point(px(20.0), px(10.0)), Modifiers::default());
    cx.draw_frame().expect("draw worker chat");
    assert!(cx.debug_bounds("subagent-transcript").is_some());
    assert!(cx.debug_bounds("live-worker-FirstWorker").is_some());
    let close = cx.debug_bounds("close-subagent-tab-FirstWorker").unwrap();
    cx.simulate_click(close.center(), Modifiers::default());
    cx.draw_frame().expect("draw parent chat again");
    assert!(cx.debug_bounds("subagent-transcript").is_none());
    assert!(cx.debug_bounds("toggle-live-workers").is_some());
}

#[test]
fn subagent_workflow_expands_in_chat_and_opens_the_selected_worker_on_the_right() {
    use agent_bridge::AgentEvent;
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.simulate_resize(gpui::size(px(1160.), px(840.)));
    cx.update_window_entity(&state, |s, window, cx| {
        let pane = &mut s.projects[0].sessions[0].panes[0];
        let id = pane.id;
        pane.chat.active = true;
        pane.chat.running = true;
        push_chat_event(&mut pane.chat.messages, AgentEvent::ToolStart {
            id: Some("launch".into()), name: "task".into(),
            input: r#"{"context":"Implement and verify the native Rust SDK. Keep the public API stable."}"#.into(),
        });
        push_chat_event(&mut pane.chat.messages, AgentEvent::Subagents {
            tool_id: "launch".into(),
            workers: [("Wire", "Implement protocol framing"), ("Transport", "Read transport configuration"),
                ("Discovery", "Check routing rules"), ("Wallet", "Verify payment handling")]
                .into_iter().map(|(name, activity)| subagent_chat::Worker {
                    id: name.into(), title: name.into(), status: "running".into(), detached: false,
                    activity: Some(activity.into()), transcript: None, result: None,
                }).collect(),
        });
        AppState::apply_task_list(pane, serde_json::from_value(serde_json::json!({
            "phases":[{"name":"Build","start":0},{"name":"Verify","start":2}],
            "tasks":[{"text":"Create workspace","status":"completed"},
                     {"text":"Implement SDK modules","status":"in_progress"},
                     {"text":"Verify interoperability","status":"pending"}]
        })).unwrap(), cx);
        s.focus_pane_input(id, window, cx);
    });
    cx.draw_frame().unwrap();
    let panel = cx.debug_bounds("live-workers").unwrap();
    let chat = cx.debug_bounds("agent-chat").unwrap();
    assert!(panel.top() >= chat.top() && panel.bottom() <= chat.bottom());
    assert!(chat.bottom() <= cx.debug_bounds("agent-task-list").unwrap().top());
    assert!(cx.debug_bounds("live-worker-Discovery").is_some());
    assert!(cx.debug_bounds("live-worker-Wallet").is_none());
    capture_chat_test(&mut cx, "subagent-workflow.png");
    cx.simulate_keystrokes("alt-a");
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("live-worker-Wallet").is_some());
    let toggle = cx.debug_bounds("toggle-live-workers").unwrap().center();
    cx.simulate_click(toggle, Modifiers::default());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("live-worker-Wallet").is_none());
    let worker = cx.debug_bounds("live-worker-Transport").unwrap();
    cx.simulate_click(worker.center(), Modifiers::default());
    cx.draw_frame().unwrap();
    let transcript = cx.debug_bounds("subagent-transcript").unwrap();
    assert!(cx.debug_bounds("live-worker-Transport").unwrap().right() <= transcript.left());
    let parent = cx.debug_bounds("agent-composer-input").unwrap();
    let child = cx.debug_bounds("subagent-composer-input").unwrap();
    assert!(parent.right() <= child.left());
    assert!(child.top() >= transcript.bottom());
    assert!(cx.debug_bounds("agent-task-list").is_some());
    capture_chat_test(&mut cx, "subagent-right.png");
    state.read_with(&cx, |s, _| {
        assert_eq!(s.projects[0].sessions[0].panes[0].chat.worker_view.as_ref().unwrap().id, "Transport");
    });
}

#[test]
fn subagent_tabs_keep_their_own_drafts_across_switch_close_and_restore() {
    use agent_bridge::AgentEvent;
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.simulate_resize(gpui::size(px(1560.), px(900.)));
    cx.update_window_entity(&state, |s, window, cx| {
        s.settings.restore.agent_history = true;
        let session = &mut s.projects[0].sessions[0];
        session.kind = SessionKind::Agent;
        let pane = &mut session.panes[0];
        pane.one_mode = true;
        pane.chat.active = true;
        set_input_text(pane.input_state.as_ref().unwrap(), "Parent notes".into(), window, cx);
        push_chat_event(&mut pane.chat.messages, AgentEvent::Subagents {
            tool_id: "launch".into(),
            workers: ["Wire", "Transport"].into_iter().map(|name| subagent_chat::Worker {
                id: name.into(), title: name.into(), status: "running".into(), detached: false,
                activity: Some(format!("Inspect {name}")), transcript: None, result: None,
            }).collect(),
        });
        cx.notify();
    });
    let click = |cx: &mut gpui::VisualTestContext, selector: &'static str| {
        let target = cx.debug_bounds(selector).unwrap_or_else(|| panic!("missing {selector}"));
        cx.simulate_click(target.center(), Modifiers::none());
        cx.run_until_parked();
        cx.draw_frame().unwrap();
    };
    cx.draw_frame().unwrap();
    click(&mut cx, "live-worker-Wire");
    click(&mut cx, "subagent-composer-input");
    cx.simulate_input("First line");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("Next line");
    cx.simulate_keystrokes("enter");
    cx.draw_frame().unwrap();
    click(&mut cx, "live-worker-Transport");
    click(&mut cx, "subagent-composer-input");
    cx.simulate_input("Other draft");
    cx.update_window_entity(&state, |s, _, cx| {
        s.edit_shortcut(Shortcut::Newline, Some("ctrl+enter".into()), cx);
    });
    cx.simulate_keystrokes("ctrl-enter");
    cx.simulate_input("Transport only");
    cx.draw_frame().unwrap();
    click(&mut cx, "subagent-tab-Wire");
    let panel = cx.debug_bounds("subagent-panel").unwrap();
    assert!(cx.debug_bounds("agent-composer-input").unwrap().right() <= panel.left());
    assert!(cx.debug_bounds("subagent-composer-input").unwrap().left() >= panel.left());
    assert!(cx.debug_bounds("tool-panel-tabs").unwrap().bottom() <= panel.top());
    assert!(cx.debug_bounds("tool-panel-chat-divider").is_some());
    capture_chat_test(&mut cx, "subagent-tabs.png");
    let check_drafts = |cx: &gpui::VisualTestContext| state.read_with(cx, |s, cx| {
        let pane = &s.projects[0].sessions[0].panes[0];
        assert_eq!(pane.chat.worker_tabs.len(), 2);
        assert_eq!(pane.chat.worker_view.as_ref().unwrap().id, "Wire");
        assert_eq!(pane.chat.worker_tabs[0].composer.draft(cx), "First line\nNext line");
        assert_eq!(pane.chat.worker_tabs[1].composer.draft(cx), "Other draft\nTransport only");
        assert_eq!(pane.input_state.as_ref().unwrap().read(cx).value().as_ref(), "Parent notes");
    });
    check_drafts(&cx);
    click(&mut cx, "hide-tool-panel");
    assert!(cx.debug_bounds("subagent-panel").is_none());
    click(&mut cx, "open-tool-panel");
    check_drafts(&cx);
    cx.update_window_entity(&state, |s, _, cx| {
        let pane = &s.projects[0].sessions[0].panes[0];
        let key = transcript_key(&pane.uid, &pane.chat.conversation_key);
        let restored = conversations::RestoredConversation {
            messages: pane.chat.messages.clone(), ..Default::default()
        };
        s.settings.default_agent_model = None;
        s.projects[0].sessions[0].panes[0].chat.shob_session_id = Some("worker-tab-resume".into());
        let workspace = serde_json::from_str(&serde_json::to_string(&s.saved_workspace(cx)).unwrap()).unwrap();
        s.apply_saved_workspace(RestoreData {
            workspace, scrollbacks: HashMap::new(), transcripts: HashMap::from([(key, restored)]),
        }, cx);
        cx.notify();
    });
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    check_drafts(&cx);
    assert!(cx.debug_bounds("subagent-panel").is_some());
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    let resumed = state.read_with(&cx, |s, _| {
        let pane = &s.projects[0].sessions[0].panes[0];
        let chat = &pane.chat;
        assert_eq!(chat.shob_session_id.as_deref(), Some("worker-tab-resume"));
        assert_eq!(chat.bridge_resume.as_deref(), Some("worker-tab-resume"),
            "active={}, selected={}, hidden={}, running={}, error={:?}, bridge={}",
            chat.active, chat.worker_selected, pane.tool_panel_hidden, chat.running,
            chat.worker_hub_error, chat.bridge.is_some());
        assert!(!chat.running);
        chat.bridge.as_ref().unwrap().trace_id()
    });
    click(&mut cx, "close-subagent-tab-Wire");
    state.read_with(&cx, |s, _| {
        assert_eq!(s.projects[0].sessions[0].panes[0].chat.bridge.as_ref().unwrap().trace_id(), resumed);
    });
    assert!(cx.debug_bounds("subagent-tab-Wire").is_none());
    assert!(cx.debug_bounds("subagent-composer-input").is_some());
    state.read_with(&cx, |s, _| {
        assert_eq!(s.projects[0].sessions[0].panes[0].chat.worker_view.as_ref().unwrap().id, "Transport");
    });
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.projects[0].sessions[0].panes[0].chat;
        chat.bridge.as_mut().unwrap().queue_replay(vec![AgentEvent::Closed]);
        s.poll_agent_events(cx);
    });
    cx.draw_frame().unwrap();
    assert!(state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].chat.bridge.is_none()));
    click(&mut cx, "worker-retry");
    state.read_with(&cx, |s, cx| {
        let chat = &s.projects[0].sessions[0].panes[0].chat;
        assert!(chat.bridge.is_some());
        assert_eq!(chat.worker_tabs[0].composer.draft(cx), "Other draft\nTransport only");
    });
    click(&mut cx, "close-subagent-tab-Transport");
    assert!(cx.debug_bounds("subagent-panel").is_none());
    assert!(cx.debug_bounds("agent-composer-input").is_some());
}

#[test]
fn subagent_stream_paints_before_completion_and_survives_switching() {
    use agent_bridge::{AgentBridge, AgentEvent};
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.simulate_resize(gpui::size(px(1160.), px(760.)));
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let child = |event| AgentEvent::WorkerEvent { id: "Explorer".into(), event: Box::new(event) };
    let history = tempfile::tempdir().unwrap();
    cx.update_window_entity(&state, |s, window, cx| {
        s.settings.restore.agent_history = true;
        s.set_chat_mode(pane_id, true, window, cx);
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        chat.conversation = Some(conversations::Log::at_path(history.path().join("default.jsonl"), 1024 * 1024));
        chat.bridge = Some(AgentBridge::spawn_model(Path::new("."), None).unwrap());
        chat.running = true;
        chat.bridge.as_mut().unwrap().queue_replay(vec![
            AgentEvent::Subagents {
                tool_id: "launch".into(),
                workers: vec![subagent_chat::Worker {
                    id: "Explorer".into(), title: "Explorer".into(), status: "running".into(),
                    detached: false, activity: None, transcript: None, result: None,
                }],
            },
            child(AgentEvent::WorkerPrompt("Check the workspace".into())),
            child(AgentEvent::Thinking("Checking".into())),
        ]);
        s.poll_agent_events(cx);
        assert!(s.attach_worker_view(pane_id, 0, "Explorer", cx));
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("thinking-row-1").is_some());
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        chat.bridge.as_mut().unwrap().queue_replay(vec![
            child(AgentEvent::Thinking(" the current directory".into())),
            child(AgentEvent::Text(".".into())),
            child(AgentEvent::Done),
            child(AgentEvent::ToolStart {
                id: Some("shell".into()), name: "bash".into(), input: r#"{"command":"pwd"}"#.into(),
            }),
            child(AgentEvent::ToolUpdate {
                id: Some("shell".into()), name: "bash".into(), output: "/workspace".into(),
            }),
        ]);
        s.poll_agent_events(cx);
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("tool-output-2").is_some());
    capture_chat_test(&mut cx, "subagent-live.png");
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        let messages = &chat.worker_view.as_ref().unwrap().messages;
        assert_eq!(messages[1].text, "Checking the current directory");
        let tool = messages[2].tool.as_ref().unwrap();
        assert_eq!(tool.state, ToolState::Running);
        assert_eq!(tool.output.as_ref(), "/workspace");
        chat.park_worker_view();
        chat.bridge.as_mut().unwrap().queue_replay(vec![
            child(AgentEvent::ToolEnd {
                id: Some("shell".into()), name: "bash".into(), output: "/workspace/shob".into(), failed: false,
            }),
            AgentEvent::WorkerEvent { id: "Sibling".into(), event: Box::new(AgentEvent::Text("unrelated".into())) },
            child(AgentEvent::Text("The workspace".into())),
        ]);
        s.poll_agent_events(cx);
        assert!(s.attach_worker_view(pane_id, 0, "Explorer", cx));
        cx.notify();
    });
    cx.draw_frame().unwrap();
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        chat.bridge.as_mut().unwrap().queue_replay(vec![child(AgentEvent::Text(" is ready.".into()))]);
        s.poll_agent_events(cx);
    });
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, _| {
        let chat = &s.pane_ref(pane_id).unwrap().chat;
        assert!(chat.running);
        assert_eq!(chat.messages.len(), 1);
        let messages = &chat.worker_view.as_ref().unwrap().messages;
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[2].tool.as_ref().unwrap().state, ToolState::Completed);
        assert_eq!(messages[3].text, "The workspace is ready.");
        assert!(messages[3].streaming && !pending_chat_stream(&messages[3]));
    });
    capture_chat_test(&mut cx, "subagent-reply.png");
    cx.simulate_resize(gpui::size(px(1480.), px(800.)));
    cx.update_window_entity(&state, |s, _, cx| {
        s.projects[0].sessions[0].kind = SessionKind::Agent;
        cx.notify();
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("subagent-transcript").is_some());
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        chat.bridge.as_mut().unwrap().queue_replay(vec![
            child(AgentEvent::Text(" Verified.".into())),
            AgentEvent::Text("Parent response".into()),
        ]);
        s.poll_agent_events(cx);
    });
    cx.draw_frame().unwrap();
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        let journal = chat.conversation.as_ref().unwrap();
        journal.flush();
        let path = journal.path().to_owned();
        let before = std::fs::metadata(&path).unwrap().len();
        chat.bridge.as_mut().unwrap().queue_replay(vec![AgentEvent::Subagents {
            tool_id: "launch".into(),
            workers: subagent_chat::runtime_workers(&serde_json::json!({"id":"Explorer","status":"running",
                "stage":"Checking files","toolCount":3,"completionPercent":60}), None),
        }]);
        s.poll_agent_events(cx);
        conversations::flush_pending();
        assert_eq!(std::fs::metadata(path).unwrap().len(), before, "live-only status was written to history");
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("subagent-progress").is_some());
    capture_chat_test(&mut cx, "worker-progress.png");
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        let view = chat.worker_view.as_ref().unwrap();
        assert_eq!(view.messages[3].text, "The workspace is ready. Verified.");
        assert!(!pending_chat_stream(&view.messages[3]));
        assert_eq!(chat.messages.last().unwrap().text, "Parent response");
        chat.bridge.as_mut().unwrap().queue_replay(vec![
            child(AgentEvent::Done),
            AgentEvent::Subagents {
                tool_id: "launch".into(),
                workers: subagent_chat::runtime_workers(&serde_json::json!({"id":"Explorer","status":"completed",
                    "toolCount":4,"durationMs":12500,"resultText":"The workspace is ready. Verified."}), None),
            },
        ]);
        s.poll_agent_events(cx);
    });
    cx.draw_frame().unwrap();
    capture_chat_test(&mut cx, "worker-complete.png");
    for showing_result in [true, false] {
        let toggle = cx.debug_bounds("subagent-result-toggle").expect("worker result toggle");
        cx.simulate_click(toggle.center(), Modifiers::none());
        cx.draw_frame().unwrap();
        state.read_with(&cx, |s, _| {
            let view = s.pane_ref(pane_id).unwrap().chat.worker_view.as_ref().unwrap();
            assert_eq!(view.show_result, showing_result);
        });
    }
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        assert!(chat.running);
        let rows = subagent_chat::rows(&chat.messages);
        assert_eq!(rows[0].worker.status_label(), "Completed");
        assert_eq!(rows[0].worker.activity.as_deref(), Some("4 tools · 12s"));
        let journal = chat.conversation.as_ref().unwrap();
        journal.flush();
        let restored = conversations::restore(journal.path());
        let workers = subagent_chat::rows(&restored.messages);
        assert_eq!(workers.len(), 1);
        assert_eq!(workers[0].worker.status_label(), "Completed");
        assert_eq!(workers[0].worker.activity.as_deref(), Some("4 tools · 12s"));
        chat.bridge.as_mut().unwrap().queue_replay(vec![AgentEvent::Done]);
        s.poll_agent_events(cx);
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        assert!(!chat.apply_worker_event("Explorer".into(), AgentEvent::Text("new launch".into())));
        let reply = &chat.worker_view.as_ref().unwrap().messages[3];
        assert!(!reply.streaming);
        assert_eq!(reply.text, "The workspace is ready. Verified.");
    });
    crate::stream_timing::report_now();
}

#[test]
fn subagent_view_matches_main_chat_column_width_and_row_grouping() {
    use agent_bridge::AgentEvent;

    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.simulate_resize(gpui::size(px(1400.0), px(800.0)));
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |state, _, cx| {
        state.projects[0].sessions[0].kind = SessionKind::Agent;
        let pane = state.pane_mut(pane_id).unwrap();
        pane.chat.active = true;
        push_chat_event(
            &mut pane.chat.messages,
            AgentEvent::ToolStart {
                id: Some("sub-1".into()),
                name: crate::agent_protocol::subagent_tool::NAME.into(),
                input: r#"{"task":"Inspect terminal hot path"}"#.into(),
            },
        );
        push_chat_event(
            &mut pane.chat.messages,
            AgentEvent::ToolEnd {
                id: Some("sub-1".into()),
                name: crate::agent_protocol::subagent_tool::NAME.into(),
                output: "Started Explorer (task ID: Explorer).".into(),
                failed: false,
            },
        );
        push_chat_event(
            &mut pane.chat.messages,
            AgentEvent::Subagents {
                tool_id: "sub-1".into(),
                workers: vec![subagent_chat::Worker {
                    id: "Explorer".into(),
                    title: "Explorer".into(),
                    status: "running".into(),
                    detached: false,
                    activity: None,
                    transcript: None,
                    result: None,
                }],
            },
        );
        cx.notify();
    });
    cx.draw_frame().expect("draw parent chat");
    let row = cx
        .debug_bounds("live-worker-Explorer")
        .expect("explorer worker");
    cx.simulate_click(row.origin + point(px(20.0), px(10.0)), Modifiers::default());
    cx.update_window_entity(&state, |state, _, cx| {
        let pane = state.pane_mut(pane_id).unwrap();
        push_chat_event(&mut pane.chat.messages, AgentEvent::Text("I’m reviewing the renderer ".into()));
        let preview = "Checking how the parser handles bursts of output.";
        let update = AgentEvent::WorkerProgress {
            tool_id: "sub-1".into(),
            position: (2, preview.len()),
            output: format!("Explorer (turn 2)\n{preview}"),
        };
        pane.chat.observe_status(&update);
        push_chat_event(&mut pane.chat.messages, update);
        assert!(append_chat_stream_delta(&mut pane.chat.messages, ChatRole::Assistant,
            "while Explorer checks the parser.", true));
        publish_chat_stream(pane.chat.messages.last_mut().unwrap());
        pane.chat.notify_content(cx);
        let view = pane.chat.worker_view.as_mut().expect("worker view open");
        let mut messages = vec![Arc::new(ChatMessage::new(
            ChatRole::User,
            "Inspect terminal hot path".into(),
        ))];
        push_chat_event(
            &mut messages,
            AgentEvent::ToolStart {
                id: Some("t1".into()),
                name: "bash".into(),
                input: "{\"command\":\"cat Cargo.toml\"}".into(),
            },
        );
        push_chat_event(
            &mut messages,
            AgentEvent::ToolEnd {
                id: Some("t1".into()),
                name: "bash".into(),
                output: "ok".into(),
                failed: false,
            },
        );
        push_chat_event(
            &mut messages,
            AgentEvent::Text("Docs read. Confirming caps.".into()),
        );
        push_chat_event(
            &mut messages,
            AgentEvent::ToolStart {
                id: Some("t2".into()),
                name: "read".into(),
                input: "{\"path\":\"src/main.rs\"}".into(),
            },
        );
        AppState::sync_worker_messages(view, 0, messages);
        pane.chat.sync_worker_preview();
        pane.chat.notify_worker_view(cx);
        cx.notify();
    });
    cx.draw_frame().expect("draw worker transcript");
    assert!(cx.debug_bounds("tool-panel-subagents-tab").is_none());
    assert!(cx.debug_bounds("live-worker-Explorer").is_some());
    assert!(cx.debug_bounds("subagent-progress").is_some());
    assert!(cx.debug_bounds("agent-follow-up-panel").is_none());
    state.read_with(&cx, |state, _| {
        let chat = &state.pane_ref(pane_id).unwrap().chat;
        let view = chat.worker_view.as_ref().unwrap();
        let cache = view.row_cache.borrow();
        assert!(matches!(&cache.rows[cache.list_item_count() - 1],
            ChatRow::Message { message, live: true, .. }
            if message.streaming && message.role == ChatRole::Assistant
                && message.text == "Checking how the parser handles bursts of output."));
        assert_eq!(chat.messages.last().unwrap().text, "I’m reviewing the renderer while Explorer checks the parser.");
    });
    if let Some(dir) = std::env::var_os("SHOB_CHAT_SPLIT_SCREENSHOT_DIR") {
        cx.update(|window, _| {
            window.render_to_image().unwrap().save(PathBuf::from(&dir).join("subagent-stream.png")).unwrap();
        });
        for scheme in PaletteScheme::ALL {
            for preference in [ThemePreference::Dark, ThemePreference::Light] {
                cx.update_window_entity(&state, |s, window, cx| {
                    s.theme_preference = preference;
                    s.palette_scheme = scheme;
                    s.settings.theme_colors = theme::ThemeColors::complete_defaults(scheme);
                    s.apply_theme_preference(Some(window), cx);
                });
                cx.run_until_parked();
                cx.draw_commands();
                cx.update(|window, _| {
                    let path = PathBuf::from(&dir).join(format!("{scheme:?}-{preference:?}.png"));
                    window.render_to_image().unwrap().save(path).unwrap();
                });
            }
        }
    }
    let transcript = cx.debug_bounds("subagent-transcript").expect("subagent transcript");
    let row_bounds = cx
        .debug_bounds("subagent-chat-row")
        .expect("subagent chat row");
    assert!(
        row_bounds.size.width <= agent_appearance::COLUMN_WIDTH + px(1.0),
        "subagent row width {} should match COLUMN_WIDTH {}",
        row_bounds.size.width,
        agent_appearance::COLUMN_WIDTH
    );
    assert!(
        row_bounds.origin.x >= transcript.origin.x
            && row_bounds.right() <= transcript.right() + px(1.0),
        "subagent row ({:?}) should stay aligned inside transcript ({:?})",
        row_bounds,
        transcript,
    );
    let tabs = cx.debug_bounds("tool-panel-tabs").unwrap();
    assert!(tabs.bottom() <= transcript.top());
    assert!(
        cx.debug_bounds("tool-row-1").is_some(),
        "a standalone shell result stays visible like in the main agent UI"
    );
    assert!(
        cx.debug_bounds("tool-row-3").is_some(),
        "live running tool should stay visible like main agent UI"
    );

    let worker_tool = cx.debug_bounds("tool-row-1").expect("worker shell tool");
    cx.simulate_click(worker_tool.center(), Modifiers::default());
    cx.draw_frame().expect("draw expanded worker tool");
    state.read_with(&cx, |state, _| {
        let pane = state.pane_ref(pane_id).unwrap();
        let worker = pane.chat.worker_view.as_ref().unwrap();
        assert!(worker.messages[1].tool.as_ref().unwrap().expanded);
        assert!(!pane.chat.messages[0].tool.as_ref().unwrap().expanded);
    });
    cx.update_window_entity(&state, |state, _, cx| {
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        let worker = chat.worker_view.as_mut().unwrap();
        let first = "Checking how the parser handles bursts of output.\n\n";
        let initial = format!("{first}A longer");
        worker.sync_preview(Some(&initial), Some((2, initial.len())));
        let chunk = worker.messages[4].stream.as_ref().unwrap().settled.chunk(0).unwrap();
        let next = format!("{first}A longer **reply**");
        worker.sync_preview(Some(&next), Some((2, next.len())));
        let full = format!("{first}A longer **reply** with UTF-8: 世界");
        worker.sync_preview(Some("…longer **reply** with UTF-8: 世界"), Some((2, full.len())));
        assert_eq!(worker.messages.len(), 5);
        assert_eq!(worker.messages[4].text, full);
        assert_eq!(worker.messages[4].stream.as_ref().unwrap().settled.chunk(0).unwrap().as_ptr(),
            chunk.as_ptr(), "the previously laid-out paragraph must survive later snapshots");
        let saved = vec![Arc::new(ChatMessage::new(ChatRole::Assistant, full.clone()))];
        AppState::sync_worker_messages(worker, 4, saved);
        worker.sync_preview(Some("…longer **reply** with UTF-8: 世界"), Some((2, full.len())));
        assert_eq!(worker.messages.len(), 5);
        assert!(!worker.messages[4].streaming);
        assert!(worker.messages[1].tool.as_ref().unwrap().expanded);
        worker.sync_preview(Some("New turn"), Some((3, full.len() + 8)));
        assert_eq!(worker.messages[5].text, "New turn");
        worker.sync_preview(None, None);
        assert_eq!(worker.messages.last().unwrap().text, full);
        worker.list_state.follow_tail();
        for index in 0..40 {
            worker.messages.push(Arc::new(ChatMessage::new(
                ChatRole::Assistant,
                format!("Worker update {index}"),
            )));
        }
        chat.notify_worker_view(cx);
    });
    cx.draw_frame().unwrap();
    let follows = |cx: &gpui::VisualTestContext| {
        state.read_with(cx, |state, _| {
            let chat = &state.pane_ref(pane_id).unwrap().chat;
            assert!(
                chat.list_state.is_following_tail(),
                "worker scrolling must not move the parent"
            );
            chat.worker_view
                .as_ref()
                .unwrap()
                .list_state
                .is_following_tail()
        })
    };
    assert!(follows(&cx));
    for (delta, following) in [(300.0, false), (-10_000.0, true)] {
        cx.simulate_event(gpui::ScrollEvent {
            position: transcript.center(),
            delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(delta))),
            ..Default::default()
        });
        cx.draw_frame().unwrap();
        cx.run_until_parked();
        cx.draw_frame().unwrap();
        assert_eq!(follows(&cx), following);
        assert_eq!(cx.debug_bounds("scroll-to-bottom-btn").is_none(), following);
        let anchor = |cx: &gpui::VisualTestContext| state.read_with(cx, |state, _| {
            state.pane_ref(pane_id).unwrap().chat.worker_view.as_ref().unwrap()
                .list_state.logical_scroll_top()
        });
        let before = anchor(&cx);
        let snapshots = if following {
            // Growing the last line without wrapping must not move the viewport.
            ["Another paragraph.\n\nNext line.", "Another paragraph.\n\nNext line. A", "Another paragraph.\n\nNext line. And"]
        } else {
            ["Another paragraph", "Another paragraph.\n\nNext", "Another paragraph.\n\nNext line"]
        };
        for text in snapshots {
            cx.update_window_entity(&state, |state, _, cx| {
                let chat = &mut state.pane_mut(pane_id).unwrap().chat;
                chat.worker_view.as_mut().unwrap().sync_preview(Some(text), Some((4, text.len())));
                chat.notify_worker_view(cx);
            });
            cx.draw_frame().unwrap();
            assert_eq!(anchor(&cx), before, "worker streaming moved the reader (following={following})");
        }
    }

    let close = cx.debug_bounds("close-subagent-tab-Explorer").unwrap();
    cx.simulate_click(close.center(), Modifiers::default());
    cx.draw_frame().expect("close the worker transcript");
    assert!(cx.debug_bounds("subagent-transcript").is_none());
    assert!(cx.debug_bounds("live-worker-Explorer").is_some());
    assert!(cx.debug_bounds("subagent-row-Explorer").is_none());
}

