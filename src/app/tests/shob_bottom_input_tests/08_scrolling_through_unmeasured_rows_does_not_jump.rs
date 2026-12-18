#[test]
fn scrolling_through_unmeasured_rows_does_not_jump_to_top_or_bottom() {
    // Only the viewport is measured. Cold rows still need a dense pixel map.
    let mut cx = TestAppContext::new();
    let (mut cx, state) = open_app(&mut cx);
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(pane_id, true, window, cx);
        let pane = s.pane_mut(pane_id).unwrap();
        for i in 0..40 {
            pane.chat.messages.push(Arc::new(ChatMessage::new(
                ChatRole::Assistant,
                format!("Warm-up message {i} fills the first measured stretch."),
            )));
        }
    });
    cx.draw_frame().expect("draw warm-up transcript");

    // Add a long stretch in one step; only a few new rows fit in the viewport.
    cx.update_window_entity(&state, |s, _, cx| {
        let pane = s.pane_mut(pane_id).unwrap();
        for i in 40..220 {
            let mut text = format!("Stretch message {i} sits in the unmeasured region.");
            if i % 5 == 0 {
                for _ in 0..16 {
                    text.push_str("\n\n- A nested list\n  - A child item\n\n```rust\nlet value = 1;\n```\n\n| Name | Value |\n| --- | --- |\n| Long identifier | `example_value` |\n");
                }
            }
            pane.chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Assistant, text)));
        }
        cx.notify();
    });
    cx.draw_frame().expect("draw tall transcript");
    let count = state.read_with(&cx, |s, _| s.pane_ref(pane_id).unwrap().chat.list_state.item_count());
    assert!(count >= 220);

    let bounds = cx.debug_bounds("agent-chat").expect("chat viewport");
    cx.simulate_event(gpui::ScrollEvent {
        position: bounds.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(1500.0))),
        modifiers: Default::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.draw_frame().expect("layout after the fling");

    let anchor = state.read_with(&cx, |s, _| {
        s.pane_ref(pane_id).unwrap().chat.list_state.logical_scroll_top()
    });
    assert!(
        anchor.item_ix > 0 && anchor.item_ix < count,
        "a fast scroll through unmeasured rows must land mid-transcript, not snap to row 0 or the tail (anchor {anchor:?} of {count})"
    );
    assert!(
        !state.read_with(&cx, |s, _| s.pane_ref(pane_id).unwrap().chat.list_state.is_following_tail()),
        "the upward fling must detach from tail-following"
    );

    // Small follow-up ticks keep moving in the same direction even as uneven rows are measured.
    let mut moved = anchor;
    for _ in 0..4 {
        cx.simulate_event(gpui::ScrollEvent {
            position: bounds.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(300.0))),
            modifiers: Default::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        cx.draw_frame().expect("layout after an upward tick");
        let current = state.read_with(&cx, |s, _| {
            s.pane_ref(pane_id).unwrap().chat.list_state.logical_scroll_top()
        });
        assert!(
            (current.item_ix, current.offset_in_item) < (moved.item_ix, moved.offset_in_item),
            "an upward tick must not bounce back down (from {moved:?} to {current:?})"
        );
        assert!(current.item_ix > 0, "small ticks must not collapse to the top");
        moved = current;
    }

    // Scroll back down a little: it must move down a bounded amount and
    // never overshoot into the tail on hinted rows.
    for delta in [-80.0, -600.0, -1400.0, 80.0, 1400.0] {
        cx.simulate_event(gpui::ScrollEvent {
            position: bounds.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(delta))),
            modifiers: Default::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        cx.draw_frame().expect("layout after changing scroll speed or direction");
        let current = state.read_with(&cx, |s, _| {
            let list = &s.pane_ref(pane_id).unwrap().chat.list_state;
            assert!(!list.is_following_tail());
            list.logical_scroll_top()
        });
        let previous = (moved.item_ix, moved.offset_in_item);
        let next = (current.item_ix, current.offset_in_item);
        assert!(current.item_ix > 0 && current.item_ix < count);
        assert!(
            if delta < 0.0 { next > previous } else { next < previous },
            "wheel motion must not reverse when measuring Markdown (delta {delta}, from {moved:?} to {current:?})"
        );
        moved = current;
    }
}

#[test]
fn long_tool_output_pages_without_intercepting_transcript_scroll() {
    use agent_bridge::AgentEvent;

    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(id, true, window, cx);
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.messages.extend((0..60).map(|i| Arc::new(ChatMessage::new(ChatRole::Status, format!("Status {i}")))));
        push_chat_event(&mut chat.messages, AgentEvent::ToolStart {
            id: Some("console".into()), name: "bash".into(), input: r#"{"command":"example"}"#.into(),
        });
        push_chat_event(&mut chat.messages, AgentEvent::ToolEnd {
            id: Some("console".into()), name: "bash".into(), output: "output\n".repeat(100), failed: false,
        });
        let tool = Arc::make_mut(chat.messages.last_mut().unwrap()).tool.as_mut().unwrap();
        tool.expanded = true;
        tool.show_full = true;
        chat.mark_active_dirty();
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    let viewport = cx.debug_bounds("agent-chat").unwrap();
    let next = cx.debug_bounds("chat-tool-output-next").expect("large output is paged");
    let inside_output = next.center() - point(px(0.0), px(40.0));
    assert!(viewport.contains(&inside_output));
    let offset = |cx: &gpui::VisualTestContext| state.read_with(cx, |s, _| {
        -s.pane_ref(id).unwrap().chat.list_state.scroll_px_offset_for_scrollbar().y
    });
    let wheel = |cx: &mut gpui::VisualTestContext, delta| {
        cx.simulate_event(gpui::ScrollEvent {
            position: inside_output,
            delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(delta))),
            source: gpui::ScrollSource::Pointer,
            touch_phase: gpui::TouchPhase::Moved,
            ..Default::default()
        });
    };
    let bottom = offset(&cx);
    assert!(bottom > px(1000.0));
    wheel(&mut cx, 80.0);
    assert!(offset(&cx) < bottom, "output text must scroll with the transcript immediately");
    wheel(&mut cx, -5000.0);
    cx.draw_frame().unwrap();
    let next = cx.debug_bounds("chat-tool-output-next").unwrap();
    cx.simulate_click(next.center(), Modifiers::none());
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("chat-tool-output-previous").is_some());
    assert!(cx.debug_bounds("chat-tool-output-next").is_none());
}

#[test]
fn wheel_reverses_immediately_after_hitting_a_chat_boundary_between_frames() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(id, true, window, cx);
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.messages.extend((0..60).map(|i| Arc::new(ChatMessage::new(ChatRole::Status, format!("Status {i}")))));
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    let viewport = cx.debug_bounds("agent-chat").unwrap();
    let wheel = |cx: &mut gpui::VisualTestContext, deltas: &[f32]| {
        cx.update(|window, cx| {
            for &y in deltas {
                window.dispatch_event(gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                    position: viewport.center(),
                    delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(y))),
                    touch_phase: gpui::TouchPhase::Moved,
                    ..Default::default()
                }), cx);
            }
        });
    };
    let offset = |cx: &gpui::VisualTestContext| state.read_with(cx, |s, _| {
        -s.pane_ref(id).unwrap().chat.list_state.scroll_px_offset_for_scrollbar().y
    });
    let bottom = offset(&cx);
    assert!(bottom > px(1000.0));
    wheel(&mut cx, &[100.0, -40.0]);
    assert_eq!(offset(&cx), bottom - px(60.0), "two opposite events in one frame must both count");

    wheel(&mut cx, &[-5000.0, 0.25]);
    // Scrolling into unmeasured rows can change the extent between event batches.
    let tail = state.read_with(&cx, |s, _| {
        s.pane_ref(id).unwrap().chat.list_state.max_offset_for_scrollbar().y
    });
    assert_eq!(tail - offset(&cx), px(0.25), "the first upward event must leave the tail, even below one pixel");

    cx.draw_commands();
    assert!(!state.read_with(&cx, |s, _| s.pane_ref(id).unwrap().chat.list_state.is_following_tail()),
        "a subpixel gesture away from the end must stay detached after layout");
    wheel(&mut cx, &[60.0, -52.0]);
    assert!(state.read_with(&cx, |s, _| s.pane_ref(id).unwrap().chat.list_state.is_following_tail()),
        "a gesture toward the tail within the follow threshold must reattach");

    wheel(&mut cx, &[5000.0, -60.0]);
    assert_eq!(offset(&cx), px(60.0), "overscroll at the top must not eat a reversal either");
    cx.draw_frame().unwrap();
    assert_eq!(offset(&cx), px(60.0), "layout must keep the corrected position");
}

#[test]
fn short_unmeasured_history_does_not_inflate_the_scroll_range() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let count = 500;
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(id, true, window, cx);
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.messages.extend((0..count).map(|i| Arc::new(ChatMessage::new(ChatRole::Status, format!("Status {i}")))));
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, _| {
        let list = &s.pane_ref(id).unwrap().chat.list_state;
        let row_height = list.bounds_for_item(count - 2).unwrap().size.height;
        let virtual_height = list.max_offset_for_scrollbar().y + list.viewport_bounds().size.height;
        assert!(virtual_height <= row_height * (count as f32 * 1.35),
            "cold scroll map reserves {virtual_height:?} for {count} rows measuring {row_height:?} each");
    });

    cx.update_window_entity(&state, |s, _, _| {
        let chat = &mut s.pane_mut(id).unwrap().chat;
        let measured = chat.list_state.bounds_for_item(count - 2).unwrap().size;
        chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Status, "New status".into())));
        chat.mark_active_dirty();
        let rows = AppState::build_chat_rows(chat, false);
        rows.borrow_mut().sync_scroll_rows(&chat.list_state, count + 1, false);
        assert_eq!(chat.list_state.bounds_for_item(count - 2).map(|row| row.size), Some(measured),
            "appending a row must not invalidate measurements of unchanged history");
    });
}

#[test]
fn ordinary_markdown_reply_does_not_expand_the_scroll_range_when_revealed() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let paragraph = "The scroll range should account for the wrapped text before the reader reaches this paragraph. ".repeat(9);
    let text = (0..8).map(|index| format!("**Section {index}.** {paragraph}\n\n")).collect::<String>();
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(id, true, window, cx);
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Assistant, text)));
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    cx.draw_frame().unwrap();
    let range = |cx: &gpui::VisualTestContext| state.read_with(cx, |s, _| {
        s.pane_ref(id).unwrap().chat.list_state.max_offset_for_scrollbar().y
    });
    let before = range(&cx);
    assert!(before > px(100.0));
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.list_state.scroll_to(gpui::ListOffset::default());
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.draw_frame().unwrap();
    let after = range(&cx);
    assert!((after - before).abs() <= px(1.0), "revealing the top of an ordinary reply changed the scroll range from {before:?} to {after:?}");
}

#[test]
fn long_virtualized_code_reserves_its_scroll_extent_before_measuring_offscreen_blocks() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    let lines = 2_000;
    let code: String = (0..lines).map(|i| format!("line_{i:04}\n")).collect();
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(id, true, window, cx);
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Assistant, format!("```text\n{code}```"))));
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.list_state.scroll_to(gpui::ListOffset { item_ix: 0, offset_in_item: px(0.0) });
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("markdown-flow-block-0").is_some());
    assert!(cx.debug_bounds("markdown-flow-block-12").is_none(), "the scroll range must not require building distant blocks");
    let range = state.read_with(&cx, |s, _| s.pane_ref(id).unwrap().chat.list_state.max_offset_for_scrollbar().y);
    let minimum = px(lines as f32 * 20.0) - cx.debug_bounds("agent-chat").unwrap().size.height;
    assert!(range >= minimum - px(80.0), "scroll range {range:?} falls short of {minimum:?}, so the end will move as code is revealed");

    let bounds = cx.debug_bounds("agent-chat").unwrap();
    cx.simulate_event(gpui::ScrollEvent {
        position: bounds.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), -range - px(120.0))),
        ..Default::default()
    });
    cx.draw_frame().unwrap();
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, _| {
        let list = &s.pane_ref(id).unwrap().chat.list_state;
        assert!(list.is_following_tail());
        assert!((list.max_offset_for_scrollbar().y - range).abs() <= px(80.0), "revealing the end must not add another screen of scroll travel");
    });
}

#[test]
fn folding_a_live_turn_keeps_the_visible_answer_at_the_same_scroll_offset() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(id, true, window, cx);
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.running = true;
        let mut prompt = ChatMessage::new(ChatRole::User, "Inspect the project".into());
        prompt.source_timestamp = Some(1000);
        chat.messages.push(Arc::new(prompt));
        for i in 0..12 {
            chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Assistant, format!("Progress {i}"))));
        }
        chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Assistant, "Findings in the final answer.\n\n".repeat(120))));
        chat.mark_active_dirty();
        cx.notify();
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    cx.update_window_entity(&state, |s, _, cx| {
        s.pane_ref(id).unwrap().chat.list_state.scroll_to(gpui::ListOffset {
            item_ix: 13,
            offset_in_item: px(120.0),
        });
        cx.notify();
    });
    cx.draw_frame().unwrap();
    let old = state.read_with(&cx, |s, _| s.pane_ref(id).unwrap().chat.list_state.logical_scroll_top());
    assert_eq!(old.item_ix, 13);
    assert!(old.offset_in_item > px(0.0));

    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.observe_status(&agent_bridge::AgentEvent::Done);
        let start = finish_worked_turn(&mut chat.messages, Some(5000)).unwrap();
        chat.invalidate_message_row(start);
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    cx.update_window_entity(&state, |s, _, cx| {
        let list = &s.pane_ref(id).unwrap().chat.list_state;
        assert_eq!(list.logical_scroll_top().item_ix, 2);
        assert_eq!(list.logical_scroll_top().offset_in_item, old.offset_in_item);
        s.toggle_chat_fold(id, false, ChatRowKey(1, ChatRowKind::Worked), false, cx);
    });
    cx.draw_frame().unwrap();
    cx.run_until_parked();
    cx.draw_frame().unwrap();
    state.read_with(&cx, |s, _| {
        let list = &s.pane_ref(id).unwrap().chat.list_state;
        assert!(!list.is_following_tail());
        assert_eq!(list.item_count(), 15);
        let new = list.logical_scroll_top();
        assert_eq!(new.item_ix, 14);
        assert_eq!(new.offset_in_item, old.offset_in_item);
    });
}

#[test]
fn rapid_wheel_inside_one_large_reply_reveals_new_blocks_with_scroll_layers_enabled() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        window.set_scroll_layers(true);
        s.set_chat_mode(id, true, window, cx);
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.messages.extend((0..8_000).map(|i| {
            Arc::new(ChatMessage::new(ChatRole::Status, format!("History {i}")))
        }));
        let reply: String = (0..2_000)
            .map(|i| format!("**Paragraph {i}** has a unique position.\n\n"))
            .collect();
        chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Assistant, reply)));
        chat.notify_content(cx);
    });
    cx.draw_commands();
    cx.run_until_parked();
    cx.draw_commands();
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &s.pane_ref(id).unwrap().chat;
        chat.list_state.scroll_to(gpui::ListOffset {
            item_ix: 8_000,
            offset_in_item: px(0.),
        });
        chat.notify_content(cx);
    });
    cx.draw_commands();
    let bounds = cx.debug_bounds("agent-chat").unwrap();
    macro_rules! markers {
        ($($index:literal),* $(,)?) => { [$(concat!("markdown-flow-block-", stringify!($index))),*] };
    }
    let markers = markers![
        0, 8, 16, 24, 32, 40, 48, 56, 64, 72, 80, 88, 96, 104, 112, 120, 128, 136,
        144, 152, 160, 168, 176, 184, 192, 200, 208, 216, 224, 232, 240, 248, 256,
    ];
    let visible_block = |cx: &mut gpui::VisualTestContext| {
        markers
            .iter()
            .position(|key| cx.debug_bounds(key).is_some_and(|block| {
                block.bottom() > bounds.top() && block.top() < bounds.bottom()
            }))
            .expect("the visible slice of the long reply must be painted")
    };
    let mut previous = visible_block(&mut cx);
    for _ in 0..12 {
        cx.update(|window, cx| {
            for delta in [-120., -80., 40., -240.] {
                window.dispatch_event(gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                    position: bounds.center(),
                    delta: gpui::ScrollDelta::Pixels(point(px(0.), px(delta))),
                    ..Default::default()
                }), cx);
            }
        });
        cx.draw_commands();
        let current = visible_block(&mut cx);
        assert!(current > previous, "wheel burst did not expose a later marker: {previous} -> {current}");
        previous = current;
    }
    let block = markers[previous];
    let top = cx.debug_bounds(block).unwrap().top();
    cx.draw_frame().unwrap();
    assert!((cx.debug_bounds(block).unwrap().top() - top).abs() <= px(1.));
    assert!(cx.debug_bounds("markdown-flow-block-1999").is_none());
    capture_chat_test(&mut cx, "long-chat-scrolled.png");
}

#[test]
fn detached_streaming_saves_output_without_publishing_until_the_reader_returns() {
    use agent_bridge::AgentEvent;

    const HISTORY: usize = 180;
    const TAIL: usize = HISTORY + 1;
    let fixture = tempfile::tempdir().unwrap();
    let journal = fixture.path().join("scrolling.jsonl");
    let seed = "A live paragraph below the reader.\n\n".repeat(24);
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        window.set_scroll_layers(true);
        s.set_chat_mode(id, true, window, cx);
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.messages.clear();
        chat.messages.extend(
            (0..HISTORY)
                .map(|i| Arc::new(ChatMessage::new(ChatRole::Status, format!("History {i}")))),
        );
        chat.messages.push(Arc::new(ChatMessage::new(
            ChatRole::User,
            "Keep writing".into(),
        )));
        chat.conversation = Some(conversations::Log::at_path(journal.clone(), 1024 * 1024));
        chat.running = true;
        chat.apply_stream_delta(AgentEvent::Text(seed.clone()), 0, true, true);
        chat.mark_active_dirty();
        cx.notify();
    });
    cx.draw_commands();
    cx.run_until_parked();
    cx.draw_commands();

    let viewport = cx.debug_bounds("agent-chat").expect("chat viewport");
    let distance = state.read_with(&cx, |s, _| {
        let chat = &s.pane_ref(id).unwrap().chat;
        assert!(chat.list_state.is_following_tail());
        viewport.top() - chat.list_state.bounds_for_item(80).unwrap().top() - px(7.)
    });
    assert!(distance > px(0.));
    cx.simulate_event(gpui::ScrollEvent {
        position: viewport.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), distance)),
        source: gpui::ScrollSource::Pointer,
        touch_phase: gpui::TouchPhase::Moved,
        ..Default::default()
    });
    cx.draw_commands();
    let (anchor, top, raw_identity, built) = state.read_with(&cx, |s, _| {
        let chat = &s.pane_ref(id).unwrap().chat;
        let list = &chat.list_state;
        let anchor = list.logical_scroll_top();
        assert!(!list.is_following_tail());
        assert!(anchor.item_ix > 0 && anchor.item_ix < HISTORY, "{anchor:?}");
        assert!(!list.visible_items().contains(&TAIL));
        (
            anchor,
            list.bounds_for_item(anchor.item_ix).unwrap().top(),
            Arc::as_ptr(&chat.messages[TAIL]) as usize,
            chat.row_cache.borrow().built_rows,
        )
    });

    let mut expected = seed.clone();
    let mixed = " বাংলা, 世界, 😺, next lines.\n\n".repeat(3);
    for delta in ["An offscreen paragraph.\n\n", "The newest durable text: বাংলা."]
        .into_iter()
        .chain(std::iter::repeat_n(mixed.as_str(), 12))
    {
        expected.push_str(delta);
        cx.update_window_entity(&state, |s, _, cx| {
            let chat = &mut s.pane_mut(id).unwrap().chat;
            assert!(!chat.apply_stream_delta(AgentEvent::Text(delta.into()), 0, true, true));
            assert!(pending_chat_stream(&chat.messages[TAIL]));
            assert!(
                !chat.stream_tail_pending(),
                "offscreen output must not request a publish frame"
            );
            let rows = AppState::build_chat_rows(chat, true);
            let rows = rows.borrow();
            assert_eq!(rows.built_rows, built, "a forced projection must reuse the tail row");
            let ChatRow::DeferredAssistant { index, preview } = &rows.rows[TAIL] else {
                panic!("missing index-only offscreen reply");
            };
            assert_eq!(*index, TAIL);
            assert_eq!(preview.as_str(), chat_minimap::preview_prefix(&expected));
            assert_eq!(Arc::as_ptr(&chat.messages[TAIL]) as usize, raw_identity);
            assert_eq!(Arc::strong_count(&chat.messages[TAIL]), 1);
            drop(rows);
            // A frame queued before the reader detached can still fire.
            s.publish_chat_streams(cx);
        });
        cx.draw_commands();
        state.read_with(&cx, |s, _| {
            let chat = &s.pane_ref(id).unwrap().chat;
            let list = &chat.list_state;
            assert_eq!(chat.messages[TAIL].text, expected);
            assert_eq!(
                chat.messages[TAIL].stream.as_ref().unwrap().shown,
                seed.len()
            );
            assert!(!list.is_following_tail());
            assert!(!list.visible_items().contains(&TAIL));
            assert_eq!(list.logical_scroll_top(), anchor);
            assert_eq!(list.bounds_for_item(anchor.item_ix).unwrap().top(), top);
        });
    }
    conversations::flush_pending();
    let replay = conversations::restore(&journal);
    assert_eq!(replay.messages.last().unwrap().text, expected);

    let jump = cx
        .debug_bounds("scroll-to-bottom-btn")
        .expect("jump to latest");
    cx.simulate_click(jump.center(), Modifiers::none());
    cx.draw_commands();
    state.read_with(&cx, |s, _| {
        let chat = &s.pane_ref(id).unwrap().chat;
        assert!(chat.list_state.is_following_tail());
        assert!(chat.list_state.visible_items().contains(&TAIL));
        let cache = chat.row_cache.borrow();
        let ChatRow::Message { message, .. } = &cache.rows[TAIL] else {
            panic!("missing live reply in the destination frame");
        };
        assert_eq!(message.text, expected);
        assert_eq!(message.stream.as_ref().unwrap().shown, expected.len());
    });

    let next = " Still following.";
    expected.push_str(next);
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.apply_stream_delta(AgentEvent::Text(next.into()), 0, true, true);
        assert!(
            chat.stream_tail_pending(),
            "following must publish the next delta normally"
        );
        s.publish_chat_streams(cx);
    });
    cx.draw_commands();
    state.read_with(&cx, |s, _| {
        let chat = &s.pane_ref(id).unwrap().chat;
        assert!(chat.list_state.is_following_tail());
        assert!(chat.list_state.visible_items().contains(&TAIL));
        assert_eq!(chat.messages[TAIL].text, expected);
        assert_eq!(
            chat.messages[TAIL].stream.as_ref().unwrap().shown,
            expected.len()
        );
    });

    cx.simulate_event(gpui::ScrollEvent {
        position: viewport.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(0.25))),
        source: gpui::ScrollSource::Pointer,
        touch_phase: gpui::TouchPhase::Moved,
        ..Default::default()
    });
    cx.draw_commands();
    let visible_anchor = state.read_with(&cx, |s, _| {
        let list = &s.pane_ref(id).unwrap().chat.list_state;
        assert!(!list.is_following_tail());
        assert!(list.visible_items().contains(&TAIL));
        list.logical_scroll_top()
    });
    let visible_delta = " Visible.";
    expected.push_str(visible_delta);
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(id).unwrap().chat;
        chat.apply_stream_delta(AgentEvent::Text(visible_delta.into()), 0, true, true);
        assert!(
            chat.stream_tail_pending(),
            "the visible part of a live answer must still update"
        );
        s.publish_chat_streams(cx);
    });
    cx.draw_commands();
    state.read_with(&cx, |s, _| {
        let chat = &s.pane_ref(id).unwrap().chat;
        assert!(!chat.list_state.is_following_tail());
        assert_eq!(chat.list_state.logical_scroll_top(), visible_anchor);
        assert_eq!(chat.messages[TAIL].text, expected);
        assert_eq!(
            chat.messages[TAIL].stream.as_ref().unwrap().shown,
            expected.len()
        );
    });
}
