fn measure_chat_frames(
    name: &str,
    pairs: usize,
    paragraphs: usize,
    deltas_per_frame: usize,
    live_paragraphs: usize,
    frame_batched: bool,
) {
    let mut cx = TestAppContext::new();
    let (mut cx, state) = open_app(&mut cx);
    let pane_id = state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
    let mut reply =
        "A settled paragraph with **formatting** and a code snippet.\n\n".repeat(paragraphs);
    reply.push_str("```rust\nlet ready = true;\n```");
    let mut turn_trace = None;
    cx.update_window_entity(&state, |state, window, cx| {
        state.set_chat_mode(pane_id, true, window, cx);
        state.projects[0].sessions[0].status = SessionStatus::Working;
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        chat.running = true;
        let messages = chat.visible_messages_mut();
        for pair in 0..pairs {
            messages.push(Arc::new(ChatMessage::new(ChatRole::User, "Prompt".into())));
            messages.push(Arc::new(ChatMessage::new(
                ChatRole::Assistant,
                reply.clone(),
            )));
            // Exercise the grouped-tool path in the visible window too.
            push_chat_event(
                messages,
                agent_bridge::AgentEvent::ToolEnd {
                    id: Some(format!("tool-{pair}")),
                    name: "read".into(),
                    output: "ok".into(),
                    failed: false,
                },
            );
        }
        messages.push(Arc::new(ChatMessage::new(
            ChatRole::User,
            "Another prompt".into(),
        )));
        let turn = crate::stream_timing::new_trace();
        turn_trace = Some(turn);
        crate::stream_timing::turn_sent(turn, false);
        push_chat_event(
            messages,
            agent_bridge::AgentEvent::Text("Starting. ".into()),
        );
        for _ in 0..live_paragraphs {
            push_chat_event(
                messages,
                agent_bridge::AgentEvent::Text(
                    "A streamed paragraph with **formatting** and `code`.\n\n".into(),
                ),
            );
        }
        if let Some(last) = messages.last_mut() {
            Arc::make_mut(last).turn =
                crate::stream_timing::turn_started_at(turn).map(|started| (turn, started));
        }
        crate::stream_timing::turn_delta_arrived(turn, crate::stream_timing::DeltaKind::Answer);
        crate::stream_timing::turn_delta_applied(turn, crate::stream_timing::DeltaKind::Answer);
    });
    cx.update_window_entity(&state, |state, window, cx| {
        let input = state
            .pane_ref(pane_id)
            .unwrap()
            .input_state
            .clone()
            .unwrap();
        input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
    });
    for _ in 0..8 {
        cx.run_until_parked();
        cx.draw_commands();
    }
    let rss_before = process_rss_kib();
    let built_before = state.read_with(&cx, |state, _| {
        state
            .pane_ref(pane_id)
            .unwrap()
            .chat
            .row_cache
            .borrow()
            .built_rows
    });
    let mut samples = Vec::new();
    let mut input_samples = Vec::new();
    let mut stream_updates = 0;
    for frame in 0..48 {
        cx.update_window_entity(&state, |state, _, cx| {
            let chat = &mut state.pane_mut(pane_id).unwrap().chat;
            for _ in 0..deltas_per_frame {
                let text = if frame % 4 == 3 { "x \n\n" } else { "x " };
                let event = agent_bridge::AgentEvent::Text(text.into());
                if frame_batched {
                    assert!(!chat.apply_stream_delta(event, turn_trace.unwrap(), false, true));
                } else {
                    chat.observe_status(&event);
                    push_chat_event(&mut chat.messages, event);
                }
            }
            if !frame_batched || pending_chat_stream(chat.messages.last().unwrap()) {
                stream_updates += 1;
            }
            if frame_batched {
                state.publish_chat_streams(cx);
            } else {
                chat.notify_content(cx);
            }
        });
        let start = std::time::Instant::now();
        cx.draw_commands();
        samples.push(start.elapsed().as_micros());
        if frame % 8 == 0 {
            let start = std::time::Instant::now();
            cx.simulate_input("x");
            cx.draw_commands();
            input_samples.push(start.elapsed().as_micros());
        }
        cx.run_until_parked();
    }
    let built_rows = state.read_with(&cx, |state, _| {
        state
            .pane_ref(pane_id)
            .unwrap()
            .chat
            .row_cache
            .borrow()
            .built_rows
            - built_before
    });
    state.read_with(&cx, |state, cx| {
        let input = state
            .pane_ref(pane_id)
            .unwrap()
            .input_state
            .as_ref()
            .unwrap();
        assert_eq!(input.read(cx).value().as_str(), "xxxxxx");
    });
    input_samples.sort_unstable();
    samples.sort_unstable();
    if let Some(turn) = turn_trace {
        crate::stream_timing::turn_settled(turn);
    }
    println!(
        "{name}: messages={} cpu_scene_us p50={} p95={} p99={} max={} rss_delta_kib={} built_rows={built_rows} stream_updates={stream_updates}",
        pairs * 3 + 2,
        benchmark_percentile(&samples, 50),
        benchmark_percentile(&samples, 95),
        benchmark_percentile(&samples, 99),
        samples.last().copied().unwrap_or_default(),
        process_rss_kib().saturating_sub(rss_before)
    );
    println!(
        "{name}: input_to_scene_us n={} p50={} p95={} p99={} max={}",
        input_samples.len(),
        benchmark_percentile(&input_samples, 50),
        benchmark_percentile(&input_samples, 95),
        benchmark_percentile(&input_samples, 99),
        input_samples.last().unwrap()
    );
    let capture =
        std::env::temp_dir().join(format!("shob-stream-{name}-{}.png", std::process::id()));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.render_to_image().unwrap().save(&capture).unwrap();
        window.simulate_next_frame(cx);
    });
    println!("{name}: screenshot={}", capture.display());
    crate::stream_timing::report_now();
}

#[test]
#[ignore = "prints timings for the headless chat view"]
fn streaming_chat_frame_benchmark() {
    // Force the metadata timings this test prints. Safe here: the ignored
    // benchmark runs alone and this happens before the first frame.
    unsafe {
        std::env::set_var("SHOB_STREAM_TIMINGS", "1");
    }
    measure_chat_frames("short", 24, 16, 1, 0, true);
    measure_chat_frames("long", 240, 3, 1, 0, true);
    measure_chat_frames("long-bursty-immediate", 240, 3, 8, 0, false);
    measure_chat_frames("long-bursty-frame-batched", 240, 3, 8, 0, true);
    measure_chat_frames("long-message", 1, 3, 1, 2_000, true);
}

fn benchmark_percentile(sorted: &[u128], percent: usize) -> u128 {
    let position = (sorted.len() - 1) * percent;
    let lower = position / 100;
    let upper = (lower + 1).min(sorted.len() - 1);
    sorted[lower] + ((sorted[upper] - sorted[lower]) * (position % 100) as u128 + 50) / 100
}

fn report_chat_scroll_samples(
    name: &str,
    samples: &mut [u128],
    stats: gpui::LayoutStats,
    built_rows: usize,
    sampled_peak_rss_kib: u64,
) {
    samples.sort_unstable();
    let measurements_over_budget = |micros| samples.iter().filter(|&&x| x > micros).count();
    println!(
        "{name}: input_to_cpu_scene_us n={} p50={} p95={} p99={} max={} over_8_33ms={} over_16_67ms={} sampled_peak_rss_kib={sampled_peak_rss_kib}",
        samples.len(),
        benchmark_percentile(samples, 50),
        benchmark_percentile(samples, 95),
        benchmark_percentile(samples, 99),
        samples.last().unwrap(),
        measurements_over_budget(8_333),
        measurements_over_budget(16_667),
    );
    println!(
        "{name}: cpu_layout frames={} built_rows={built_rows} measure_calls={} measurements_kept={} nodes_created={} nodes_reused={} layout_passes={} lines_shaped={} build_us={} measure_us={} layout_us={} prepaint_us={} paint_us={} layers_repainted={} layers_composited={}",
        stats.frames,
        stats.measure_calls,
        stats.measurements_kept,
        stats.nodes_created,
        stats.nodes_reused,
        stats.compute_layout_calls,
        stats.lines_shaped,
        stats.build_time.as_micros(),
        stats.measure_time.as_micros(),
        stats.compute_layout_time.as_micros(),
        stats.prepaint_time.as_micros(),
        stats.paint_time.as_micros(),
        stats.layer_frames_repainted,
        stats.layer_frames_composited,
    );
}

#[test]
#[ignore = "repeatable headless CPU timings; not compositor presentation"]
fn scrolling_chat_frame_benchmark() {
    use agent_bridge::AgentEvent;
    use std::time::Instant;

    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let pane = state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
    let trace = crate::stream_timing::new_trace();
    crate::stream_timing::turn_sent(trace, false);
    cx.update_window_entity(&state, |state, window, cx| {
        window.set_scroll_layers(true);
        state.set_chat_mode(pane, true, window, cx);
        state.projects[0].sessions[0].status = SessionStatus::Working;
        let chat = &mut state.pane_mut(pane).unwrap().chat;
        chat.running = true;
        let messages = chat.visible_messages_mut();
        for index in 0..240 {
            messages.push(Arc::new(ChatMessage::new(ChatRole::User, format!("History question {index}"))));
            let mut reply = format!("History answer {index}: **a checked value** and an [example](https://example.invalid).\n\n");
            if index % 3 == 0 {
                reply.push_str("- A list item\n  - A nested item\n\n");
                reply.push_str(&format!("\x60\x60\x60rust\nlet value_{index} = {index};\n\x60\x60\x60"));
            }
            push_chat_event(messages, AgentEvent::ToolEnd {
                id: Some(format!("history-tool-{index}")),
                name: if index % 3 == 0 { "bash" } else { "read" }.into(),
                output: format!("Result {index}\nvalue = {index}\n"),
                failed: false,
            });
            messages.push(Arc::new(ChatMessage::new(ChatRole::Assistant, reply)));
        }
        messages.push(Arc::new(ChatMessage::new(ChatRole::User, "A reply spanning many screens".into())));
        let mut reply = String::new();
        for index in 0..2_000 {
            use std::fmt::Write as _;
            if index % 20 == 0 {
                write!(reply, "\x60\x60\x60rust\nlet block_{index} = {index};\n\x60\x60\x60\n\n").unwrap();
            } else {
                write!(reply, "**Paragraph {index}** has a fixed position and some \x60inline code\x60.\n\n").unwrap();
            }
        }
        push_chat_event(messages, AgentEvent::Text(reply));
        chat.notify_content(cx);
    });
    for _ in 0..8 {
        cx.run_until_parked();
        cx.draw_commands();
    }
    let viewport = cx.debug_bounds("agent-chat").expect("chat viewport");
    let answer = state.read_with(&cx, |state, _| {
        state.pane_ref(pane).unwrap().chat.row_cache.borrow().rows.iter().rposition(|row| {
            matches!(row, ChatRow::Message { message, .. } if message.role == ChatRole::Assistant)
        }).expect("long reply row")
    });
    let place = |cx: &mut gpui::VisualTestContext, item_ix, offset| {
        cx.update_window_entity(&state, |state, _, cx| {
            let chat = &state.pane_ref(pane).unwrap().chat;
            chat.list_state.scroll_to(gpui::ListOffset {
                item_ix,
                offset_in_item: px(offset),
            });
            chat.notify_content(cx);
        });
        for _ in 0..3 {
            cx.run_until_parked();
            cx.draw_commands();
        }
    };
    let wheel = |cx: &mut gpui::VisualTestContext, delta| {
        cx.update(|window, cx| {
            window.dispatch_event(
                gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                    position: viewport.center(),
                    delta: gpui::ScrollDelta::Pixels(point(px(0.), px(delta))),
                    touch_phase: gpui::TouchPhase::Moved,
                    source: gpui::ScrollSource::Pointer,
                    ..Default::default()
                }),
                cx,
            );
        });
    };
    let mut append = |cx: &mut gpui::VisualTestContext, frame| {
        cx.update_window_entity(&state, |state, _, cx| {
            let chat = &mut state.pane_mut(pane).unwrap().chat;
            for delta in 0..8 {
                let text = if frame % 4 == 3 && delta == 7 {
                    "tail.\n\n"
                } else {
                    "x "
                };
                assert!(!chat.apply_stream_delta(
                    AgentEvent::Text(text.into()),
                    trace,
                    false,
                    true
                ));
            }
            state.publish_chat_streams(cx);
        });
    };
    let built_rows = |cx: &gpui::VisualTestContext| {
        state.read_with(cx, |state, _| {
            state
                .pane_ref(pane)
                .unwrap()
                .chat
                .row_cache
                .borrow()
                .built_rows
        })
    };
    let anchor = |cx: &gpui::VisualTestContext| {
        state.read_with(cx, |state, _| {
            state
                .pane_ref(pane)
                .unwrap()
                .chat
                .list_state
                .logical_scroll_top()
        })
    };

    // These budgets are comparisons of CPU input-to-scene work, not display deadlines.
    let phase = |cx: &mut gpui::VisualTestContext,
                 name,
                 frames,
                 action: &mut dyn FnMut(&mut gpui::VisualTestContext, usize)| {
        let before = built_rows(cx);
        let mut samples = Vec::with_capacity(frames);
        let mut rss = process_rss_kib();
        cx.update(|window, _| window.reset_layout_stats());
        for frame in 0..frames {
            let start = Instant::now();
            action(cx, frame);
            cx.draw_commands();
            samples.push(start.elapsed().as_micros());
            cx.run_until_parked();
            if frame % 8 == 0 {
                rss = rss.max(process_rss_kib());
            }
        }
        let stats = cx.update(|window, _| window.layout_stats());
        report_chat_scroll_samples(
            name,
            &mut samples,
            stats,
            built_rows(cx) - before,
            rss.max(process_rss_kib()),
        );
        crate::stream_timing::report_now();
    };

    place(&mut cx, answer / 2, 0.);
    phase(&mut cx, "mixed-history-wheel", 120, &mut |cx, i| {
        wheel(cx, [150., -120., -260., 175.][i % 4])
    });
    place(&mut cx, answer, 1200.);
    phase(&mut cx, "single-tall-reply-wheel", 120, &mut |cx, i| {
        wheel(cx, [-112., -192., 80., -240.][i % 4])
    });
    place(&mut cx, answer / 3, 0.);
    let old_anchor = anchor(&cx);
    phase(&mut cx, "detached-stationary-stream", 120, &mut append);
    assert_eq!(
        anchor(&cx),
        old_anchor,
        "offscreen deltas must not move the settled viewport"
    );
    phase(&mut cx, "detached-wheel-stream", 120, &mut |cx, i| {
        append(cx, i);
        wheel(cx, [150., -120., -260., 175.][i % 4]);
    });

    let mut jump_samples = Vec::with_capacity(12);
    let mut jump_rows = 0;
    let mut jump_stats = gpui::LayoutStats::default();
    let mut jump_rss = process_rss_kib();
    for frame in 0..12 {
        place(&mut cx, answer / 3, 0.);
        for i in 0..8 {
            append(&mut cx, frame * 8 + i);
        }
        cx.run_until_parked();
        cx.draw_commands();
        let jump = cx
            .debug_bounds("scroll-to-bottom-btn")
            .expect("detached jump control");
        let before = built_rows(&cx);
        cx.update(|window, _| window.reset_layout_stats());
        let start = Instant::now();
        cx.simulate_click(jump.center(), Modifiers::default());
        cx.draw_commands();
        jump_samples.push(start.elapsed().as_micros());
        let next = cx.update(|window, _| window.layout_stats());
        jump_rows += built_rows(&cx) - before;
        jump_stats.frames += next.frames;
        jump_stats.measure_calls += next.measure_calls;
        jump_stats.measurements_kept += next.measurements_kept;
        jump_stats.nodes_created += next.nodes_created;
        jump_stats.nodes_reused += next.nodes_reused;
        jump_stats.compute_layout_calls += next.compute_layout_calls;
        jump_stats.lines_shaped += next.lines_shaped;
        jump_stats.build_time += next.build_time;
        jump_stats.measure_time += next.measure_time;
        jump_stats.compute_layout_time += next.compute_layout_time;
        jump_stats.prepaint_time += next.prepaint_time;
        jump_stats.paint_time += next.paint_time;
        jump_stats.layer_frames_repainted += next.layer_frames_repainted;
        jump_stats.layer_frames_composited += next.layer_frames_composited;
        jump_rss = jump_rss.max(process_rss_kib());
        assert!(state.read_with(&cx, |state, _| {
            state
                .pane_ref(pane)
                .unwrap()
                .chat
                .list_state
                .is_following_tail()
        }));
    }
    report_chat_scroll_samples(
        "jump-to-latest-first-frame",
        &mut jump_samples,
        jump_stats,
        jump_rows,
        jump_rss,
    );
    crate::stream_timing::report_now();
    phase(&mut cx, "following-live-stream", 120, &mut append);
    assert!(state.read_with(&cx, |state, _| {
        state
            .pane_ref(pane)
            .unwrap()
            .chat
            .list_state
            .is_following_tail()
    }));
    crate::stream_timing::turn_settled(trace);
}

#[test]
#[ignore = "real PTY output through headless GPUI; enable SHOB_DIAGNOSTICS"]
fn terminal_stream_frame_benchmark() {
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.draw_frame().unwrap();
    // Exclude font/shader/session startup from steady-stream samples.
    for _ in 0..8 {
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(std::time::Duration::from_millis(16));
        cx.draw_frame().unwrap();
    }
    let id = state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
    let mut sampler = diagnostics::Sampler::new();
    let _ = sampler.report(); // reset startup counters and CPU baseline
    let started = std::time::Instant::now();
    cx.update_window_entity(&state, |state, window, cx| {
            let input = state.pane_ref(id).unwrap().input_state.clone().unwrap();
            input.update(cx, |input, cx| input.set_value(
                "bash -c 'for ((i=0;i<20000;i++)); do printf \"\\033[31mstream line %s\\033[0m\\n\" \"$i\"; done; printf \"SHOB_STREAM_%s\\n\" END'",
                window, cx,
            ));
            state.execute_pane_input(id, window, cx);
        });
    // Paint while input receipts and output are in flight. Waiting for
    // submission first would manufacture a foreground-consumer stall.
    let mut frames = Vec::new();
    loop {
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(std::time::Duration::from_millis(16));
        let frame = std::time::Instant::now();
        cx.draw_frame().unwrap();
        frames.push(frame.elapsed().as_micros());
        let complete = state.read_with(&cx, |state, cx| {
            state
                .pane_ref(id)
                .unwrap()
                .terminal
                .read(cx)
                .bottom_lines(8)
                .iter()
                .any(|line| line.trim() == "SHOB_STREAM_END")
        });
        if complete {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(15),
            "PTY output did not finish"
        );
        std::thread::yield_now();
    }
    frames.sort_unstable();
    println!(
        "pty_ansi_lines=20000 elapsed_ms={} frames={} frame_us_p50={} frame_us_max={}",
        started.elapsed().as_millis(),
        frames.len(),
        frames[frames.len() / 2],
        frames.last().unwrap()
    );
    println!("{}", sampler.report());
}

#[test]
fn batch_tool_row_stays_visible_after_completion() {
    use agent_bridge::AgentEvent;

    let mut test_app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut test_app);
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
            s.set_chat_mode(pane_id, true, window, cx);
            let messages = s.pane_mut(pane_id).unwrap().chat.visible_messages_mut();
            push_chat_event(
                messages,
                AgentEvent::ToolStart {
                    id: Some("batch-1".into()),
                    name: "batch".into(),
                    input: r#"{"calls":[{"tool":"read","path":"README.md"},{"tool":"grep","path":"src","pattern":"TODO"},{"tool":"read_file","path":"Cargo.toml"}]}"#.into(),
                },
            );
            assert_eq!(chat_activity(messages), "Running 3 tools…");
            assert_eq!(chat_batch::counts(messages[0].tool.as_ref().unwrap()).as_str(), "Read and searched files");
            let activity = chat_activity_tooltip(messages, "");
            assert!(activity.contains("Read · README.md"));
            assert!(activity.contains("rg · src"));
            assert!(activity.contains("TODO"));
            cx.notify();
        });
    cx.draw_frame().unwrap();
    assert!(
        cx.debug_bounds("tool-row-0").is_some(),
        "Batch group is visible"
    );
    assert!(
        cx.debug_bounds("tool-call-0-0").is_some(),
        "running calls start open"
    );
    assert!(
        cx.debug_bounds("tool-call-0-2").is_some(),
        "every call is visible"
    );
    cx.update_window_entity(&state, |s, _, cx| {
        let chat = &mut s.pane_mut(pane_id).unwrap().chat;
        let event = AgentEvent::ToolUpdate {
            id: Some("batch-1".into()),
            name: "batch".into(),
            output: r#"[{"index":2,"tool":"read","is_error":false,"result":{"content":[{"text":"[package]"}]}}]"#.into(),
        };
        chat.observe_status(&event);
        push_chat_event(chat.visible_messages_mut(), event);
        chat.notify_content(cx);
    });
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("tool-call-0-2").is_some());
    assert!(cx.debug_bounds("tool-call-preview-0-2").is_none());
    assert!(cx.debug_bounds("tool-call-output-0-2").is_none());
    cx.update_window_entity(&state, |s, _, cx| {
            let messages = s.pane_mut(pane_id).unwrap().chat.visible_messages_mut();
            push_chat_event(
                messages,
                AgentEvent::ToolEnd {
                    id: Some("batch-1".into()),
                    name: "batch".into(),
                    output: r#"[{"index":0,"tool":"read","is_error":false,"result":{"content":[{"type":"text","text":"Shob\n  **literal** <tag>"}]}},{"index":1,"tool":"grep","is_error":true,"error":"Permission denied"},{"index":2,"tool":"read_file","is_error":false,"result":{"content":[{"type":"text","text":"[package]\nname = \"shob\""}]}}]"#.into(),
                    failed: false,
                },
            );
            push_chat_event(messages, AgentEvent::Text("I read the README.".into()));
            push_chat_event(messages, AgentEvent::Done);
            cx.notify();
        });
    cx.draw_frame().unwrap();
    let summary = cx.debug_bounds("tool-row-0").expect("completed batch summary");
    assert!(cx.debug_bounds("tool-group-0").is_none());
    assert!(cx.debug_bounds("tool-call-0-0").is_none());
    assert!(cx.debug_bounds("tool-call-0-1").is_none());
    cx.simulate_click(summary.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    let first = cx.debug_bounds("tool-call-0-0").expect("reopened read");
    assert!(cx.debug_bounds("tool-call-0-1").is_some());
    assert!(cx.debug_bounds("tool-call-output-0-0").is_none());
    assert!(cx.debug_bounds("tool-call-output-0-1").is_none());
    cx.simulate_click(first.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("tool-call-output-0-0").is_some());
    assert!(cx.debug_bounds("tool-call-arguments-0-0").is_none());
    assert!(cx.debug_bounds("tool-call-output-0-1").is_none());
    let second = cx.debug_bounds("tool-call-0-1").unwrap();
    cx.simulate_click(second.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("tool-call-output-0-0").is_some());
    assert!(cx.debug_bounds("tool-call-output-0-1").is_some());
    if let Some(path) = std::env::var_os("SHOB_BENCH_SCREENSHOT") {
        cx.update(|window, _| window.render_to_image().unwrap().save(path).unwrap());
    }
    let first = cx.debug_bounds("tool-call-0-0").unwrap();
    cx.simulate_click(first.center(), Modifiers::none());
    cx.draw_frame().unwrap();
    assert!(cx.debug_bounds("tool-call-output-0-0").is_none());
    assert!(cx.debug_bounds("tool-call-output-0-1").is_some());
}

#[test]
fn shell_feedback_survives_reply() {
    replay_shell_feedback(1, 0);
}

#[test]
#[ignore = "run with SHOB_STREAM_TIMINGS=1 for headless tool feedback timings"]
fn tool_feedback_frame_benchmark() {
    replay_shell_feedback(20, 2000);
    crate::stream_timing::report_now();
}

fn replay_shell_feedback(samples: usize, history: usize) {
    use crate::stream_timing as timing;
    use agent_bridge::{AgentBridge, AgentEvent};

    let mut cx = TestAppContext::new();
    let (mut cx, state) = open_app(&mut cx);
    let pane_id = state.read_with(&cx, |s, _| s.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |s, window, cx| {
        s.set_chat_mode(pane_id, true, window, cx);
        let pane = s.pane_mut(pane_id).unwrap();
        pane.chat.bridge = Some(AgentBridge::spawn_model(Path::new("."), None).unwrap());
        let messages = pane.chat.visible_messages_mut();
        messages.extend((0..history).map(|index| {
            let role = if index % 2 == 0 { ChatRole::User } else { ChatRole::Assistant };
            Arc::new(ChatMessage::new(role, format!("History entry {index}")))
        }));
        cx.notify();
    });
    cx.draw_frame().unwrap();

    let noisy = "ready\n".to_owned() + &"shell output line\n".repeat(4096);
    for sample in 0..samples {
        let id = format!("feedback-{sample}");
        let row = (sample == 0).then_some(if history == 0 { "tool-row-1" } else { "tool-row-2001" });
        let start = AgentEvent::ToolStart {
            id: Some(id.clone()),
            name: "bash".into(),
            input: r#"{"command":"printf ready"}"#.into(),
        };
        timing::tool_arrived(&id);
        cx.update_window_entity(&state, |s, _, cx| {
            let pane = s.pane_mut(pane_id).unwrap();
            pane.chat.running = true;
            pane.chat.messages.push(Arc::new(ChatMessage::new(ChatRole::User, "Run shell".into())));
            pane.chat.bridge.as_mut().unwrap().queue_replay(vec![start]);
            s.poll_agent_events(cx);
        });
        cx.draw_frame().unwrap();
        if let Some(row) = row {
            assert!(cx.debug_bounds(row).is_some(), "running shell row");
            assert!(cx.debug_bounds("shell-output-preview").is_none());
        }

        let output = if sample % 2 == 0 { "ready" } else { &noisy };
        timing::tool_output_arrived(&id);
        cx.update_window_entity(&state, |s, _, cx| {
            s.pane_mut(pane_id).unwrap().chat.bridge.as_mut().unwrap().queue_replay(vec![
                AgentEvent::ToolUpdate {
                    id: Some(id.clone()),
                    name: "bash".into(),
                    output: output.into(),
                },
            ]);
            s.poll_agent_events(cx);
        });
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("shell-output-preview").is_none());
        if let Some(row) = row.filter(|_| history == 0) {
            let output_selector = "tool-output-1";
            let header = cx.debug_bounds(row).unwrap();
            assert!(cx.debug_bounds(output_selector).is_some());
            assert!(!timing::tool_paint_due(&id, true), "expanded output was painted");
            cx.simulate_click(header.center(), Modifiers::none());
            cx.draw_frame().unwrap();
            assert!(cx.debug_bounds(output_selector).is_none());
        }

        timing::tool_finished(&id);
        cx.update_window_entity(&state, |s, _, cx| {
            s.pane_mut(pane_id).unwrap().chat.bridge.as_mut().unwrap().queue_replay(vec![
                AgentEvent::ToolEnd {
                    id: Some(id.clone()),
                    name: "bash".into(),
                    output: output.into(),
                    failed: false,
                },
                AgentEvent::Text("Finished.".into()),
            ]);
            s.poll_agent_events(cx);
        });
        cx.draw_frame().unwrap();
        if let Some(row) = row {
            assert!(cx.debug_bounds(row).is_some(), "shell row survives the reply");
        }
        cx.update_window_entity(&state, |s, _, cx| {
            s.pane_mut(pane_id).unwrap().chat.bridge.as_mut().unwrap()
                .queue_replay(vec![AgentEvent::Done]);
            s.poll_agent_events(cx);
        });
        cx.draw_frame().unwrap();
        if sample == 0 {
            let worked = if history == 0 { "worked-turn-1" } else { "worked-turn-2001" };
            assert!(cx.debug_bounds(worked).is_some(), "settled turn summary");
            assert!(cx.debug_bounds("shell-output-preview").is_none());
        }
    }
}

#[test]
#[ignore = "requires two local provider fixtures"]
fn loopback_provider_switch_keeps_context() {
    use agent_bridge::AgentEvent;
    use std::time::Duration;

    let cwd = PathBuf::from(std::env::var_os("SHOB_BENCH_CWD").unwrap());
    let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel(1);
    agent_bridge::set_wake(Arc::new(move |_| {
        let _ = wake_tx.try_send(());
    }));
    let mut chat = PaneChat::default();
    let mut session_id = None;
    for (provider, model, prompt) in [
        ("bench", "fixture", "Remember the switch fixture."),
        (
            "bench-second",
            "switched",
            "Check switched provider history.",
        ),
    ] {
        chat.selected_model = Some(agent_auth::AgentModel {
            provider: provider.into(),
            id: model.into(),
            backend: agent_auth::ModelBackend::Embedded,
        });
        // Admit the first turn while the parked process may still be spawning.
        // The replacement must preserve the session, not reuse its old model.
        let parked = (provider == "bench").then(|| {
            ModelBridge::park_native(&cwd, None, "bench/fixture").unwrap()
        });
        let parked_trace = parked.as_ref().map(ModelBridge::trace_id);
        chat.ensure_agent(cwd.clone(), parked).unwrap();
        if let Some(trace) = parked_trace {
            assert_eq!(chat.bridge.as_ref().unwrap().trace_id(), trace);
        }
        let context = chat.context_prompt(prompt);
        let bridge = chat.bridge.as_mut().unwrap();
        bridge
            .send_prompt_with_context(prompt, chat.bridge_resume.as_deref(), context, None)
            .unwrap();
        chat.messages
            .push(Arc::new(ChatMessage::new(ChatRole::User, prompt.into())));
        let mut answer = String::new();
        'turn: loop {
            wake_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            for event in bridge.poll() {
                match &event {
                    AgentEvent::Text(text) => answer.push_str(text),
                    AgentEvent::Done => break 'turn,
                    AgentEvent::Error(error) => panic!("{error}"),
                    _ => {}
                }
                push_chat_event(&mut chat.messages, event);
            }
        }
        assert_eq!(answer, "x".repeat(16));
        finish_chat_streaming(&mut chat.messages);
        let actual_id = bridge.session_id().expect("durable shob session");
        if let Some(expected) = &session_id {
            assert_eq!(&actual_id, expected);
        }
        chat.shob_session_id = Some(actual_id.clone());
        session_id = Some(actual_id);
    }
    assert_eq!(chat.messages.len(), 4);
}

#[test]
#[ignore = "run with scripts/bench-agent-stream.py --plan-mode"]
fn loopback_plan_mode_blocks_writes_until_approval() {
    use agent_bridge::{AgentBridge, AgentEvent, PermissionMode, TurnMode, TurnPrompt};
    let cwd = PathBuf::from(std::env::var_os("SHOB_BENCH_CWD").unwrap());
    let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel(1);
    agent_bridge::set_wake(Arc::new(move |_| { let _ = wake_tx.try_send(()); }));
    let mut bridge = AgentBridge::spawn_with_permissions(&cwd, None, Some("bench/fixture"), PermissionMode::Full).unwrap();
    let mut run = |mode, text: &str, plan_revision: Option<&str>| {
        bridge.send_turn(TurnPrompt { text, enriched_input: None, resume: None, context: None, browser: None, system_prompt_suffix: None, mode, plan_revision, images: Default::default() }).unwrap();
        let mut events = Vec::new();
        loop {
            wake_rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
            assert!(bridge.poll_requests().is_empty());
            for event in bridge.poll() {
                match event {
                    AgentEvent::Done => return events,
                    AgentEvent::Closed => panic!("session closed"),
                    AgentEvent::Error(error) => panic!("{error}"),
                    event => events.push(event),
                }
            }
        }
    };
    let marker = cwd.join("plan-marker.txt");
    let plan_events = run(TurnMode::Plan, "Plan the fixture change.", None);
    assert!(!marker.exists());
    assert!(!cwd.join("direct-marker.txt").exists());
    assert_eq!(std::fs::read_to_string(cwd.join("fixture.txt")).unwrap(), "benchmark fixture\n");
    let transcript = cwd.join("plan-tools.jsonl");
    let mut log = conversations::Log::at_path(transcript.clone(), u64::MAX);
    for event in &plan_events {
        log.append_event(event);
    }
    log.flush();
    let restored = conversations::restore(&transcript);
    // Parallel reads can finish in any order. Check the live calls and
    // restored read cards by ID. The fixture server verifies denied write/edit
    // tool results at the Shob boundary, even when a call never starts in chat.
    for (tool, path, expected) in [
        ("read", "alpha.txt", "113"),
        ("read", "beta.txt", "127"),
        ("read", "fixture.txt", "benchmark fixture"),
    ] {
        let started = plan_events.iter().find_map(|event| match event {
            AgentEvent::ToolStart { id: Some(id), name, input } if name == tool => {
                let args: serde_json::Value = serde_json::from_str(input).unwrap();
                (args["path"] == path).then_some(id)
            }
            _ => None,
        }).unwrap_or_else(|| panic!("missing {tool} of {path}"));
        let output = plan_events.iter().find_map(|event| match event {
            AgentEvent::ToolEnd { id: Some(id), name, output, failed } if id == started => {
                assert_eq!(name, tool);
                assert!(!failed, "{tool} {path}: {output}");
                Some(output)
            }
            _ => None,
        }).expect("matching tool completion");
        assert_eq!(output.trim(), expected);
        let card = restored.messages.iter().filter_map(|message| message.tool.as_ref())
            .find(|card| card.id.as_ref() == Some(started)).expect("restored tool card");
        assert_eq!(card.name, tool);
        assert_eq!(card.state, ToolState::Completed);
        assert_eq!(card.output.as_ref(), output.as_str());
    }
    let mut plans = plan_events.iter().filter_map(|event| match event {
        AgentEvent::Plan(plan) => Some(plan),
        _ => None,
    });
    let plan = plans.next().expect("structured proposal received");
    assert!(plans.next().is_none(), "duplicate proposal");
    let answer: String = plan_events.iter().filter_map(|event| match event {
        AgentEvent::Text(text) => Some(text.as_str()),
        _ => None,
    }).collect();
    assert_eq!(answer, "Ready for approval.");
    assert!(agent_plan::native_revision(&plan.id));
    assert!(plan.markdown.contains("Write and verify the marker file."));
    let implementation = run(TurnMode::ImplementPlan, "Implement the approved plan.", Some(&plan.id));
    for request in [
        serde_json::json!({"type":"get_jobs"}),
        serde_json::json!({"type":"get_context_breakdown"}),
        serde_json::json!({"type":"shob_manage","action":"skills"}),
    ] {
        let reply = bridge.agent_query(request.clone()).unwrap();
        let result = smol::block_on(smol::future::race(
            async { reply.recv().await.unwrap().unwrap() },
            async {
                smol::Timer::after(std::time::Duration::from_secs(10)).await;
                panic!("no response for {request}");
            },
        ));
        assert!(result["fault"].is_null() && !result.is_null(), "{request}: {result}");
    }
    assert_eq!(implementation.iter().filter(|event| matches!(event, AgentEvent::ToolEnd { name, failed: false, .. } if name == "write")).count(), 2);
    for event in &implementation {
        log.append_event(event);
    }
    log.flush();
    let replay = conversations::restore(&transcript);
    for (path, text) in [("direct-marker.txt", "approved"), ("plan-marker.txt", "written")] {
        assert!(replay.messages.iter().filter_map(|message| message.tool.as_ref()).any(|tool| {
            tool.state == ToolState::Completed && !tool.expanded
                && tool.display.diff.as_ref().is_some_and(|diff| diff.files.iter().any(|file| {
                    Path::new(&file.path).ends_with(path) && file.counts == Some((1, 0))
                        && file.rows.iter().any(|row| row.number == Some(1) && row.text.as_ref() == text)
                }))
        }), "missing restored applied diff for {path}");
    }
    assert_eq!(std::fs::read_to_string(cwd.join("direct-marker.txt")).unwrap(), "approved");
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "written");
}

#[test]
#[ignore = "requires the Rust worker and the local streaming benchmark endpoint"]
fn loopback_rust_plan_uses_desktop_approval() {
    use agent_bridge::{AgentBridge, AgentEvent, PermissionMode, TurnMode, TurnPrompt};
    let cwd = PathBuf::from(std::env::var_os("SHOB_BENCH_CWD").unwrap());
    let file = cwd.join("rust-plan-marker.txt");
    let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel(1);
    agent_bridge::set_wake(Arc::new(move |_| { let _ = wake_tx.try_send(()); }));
    let mut bridge = AgentBridge::spawn_with_permissions(&cwd, None, Some("bench/fixture"), PermissionMode::Full).unwrap();
    let mut run = |mode, text: &str| {
        bridge.send_turn(TurnPrompt { text, enriched_input: None, resume: None, context: None, browser: None, system_prompt_suffix: None, mode, plan_revision: None, images: Default::default() }).unwrap();
        let mut proposal = None;
        loop {
            wake_rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
            assert!(bridge.poll_requests().is_empty());
            for event in bridge.poll() {
                match event {
                    AgentEvent::Done => return proposal,
                    AgentEvent::Plan(plan) => assert!(proposal.replace(plan).is_none()),
                    AgentEvent::Closed => panic!("session closed"),
                    AgentEvent::Error(error) => panic!("{error}"),
                    _ => {}
                }
            }
        }
    };
    let proposal = run(TurnMode::Plan, "Plan the Rust fixture change.").expect("desktop plan proposal");
    assert!(!file.exists(), "a write escaped Plan Mode");
    assert!(!agent_plan::native_revision(&proposal.id));
    assert_eq!(proposal.markdown, "# Rust fixture\n\nWrite and verify the Rust marker.");
    run(TurnMode::ImplementPlan, &proposal.implementation_prompt());
    assert_eq!(std::fs::read_to_string(file).unwrap(), "approved");
}

#[test]
#[ignore = "requires the local streaming benchmark endpoint"]
fn loopback_tool_latency_benchmark() {
    use crate::stream_timing as timing;
    use agent_bridge::{AgentBridge, AgentEvent};
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    const SAMPLES: usize = 5;
    let workloads = [
        ("short_shell", "Benchmark short shell.", "bash", 1, false),
        (
            "independent_reads",
            "Benchmark independent reads.",
            "read",
            2,
            false,
        ),
        ("noisy_failure", "Benchmark noisy failure.", "bash", 1, true),
        ("long_shell", "Benchmark long shell.", "bash", 1, false),
    ];
    let cwd = PathBuf::from(std::env::var_os("SHOB_BENCH_CWD").unwrap());
    let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel(1);
    agent_bridge::set_wake(Arc::new(move |_| {
        let _ = wake_tx.try_send(());
    }));
    for (workload, prompt, tool, calls, expect_failure) in workloads {
        let mut bridge = AgentBridge::spawn_model(&cwd, Some("bench/fixture")).unwrap();
        let trace = bridge.trace_id();
        for sample in 0..SAMPLES {
            timing::turn_sent(trace, sample > 0);
            let started = Instant::now();
            bridge.send_prompt(prompt).unwrap();
            let mut pending = HashMap::new();
            let mut results = Vec::new();
            let mut answer = String::new();
            let (mut first_start, mut first_output, mut last_end, mut first_text) =
                (None, None, None, None);
            let mut updates = 0;
            let settled = 'turn: loop {
                let remaining = Duration::from_secs(10)
                    .checked_sub(started.elapsed())
                    .unwrap_or_default();
                wake_rx.recv_timeout(remaining).unwrap_or_else(|error| {
                    panic!("{workload} sample {sample} did not settle: {error}")
                });
                for request in bridge.poll_requests() {
                    assert!(tool == "bash" && request.approval && request.title == "Allow bash?");
                    request
                        .reply
                        .try_send(crate::agent_interaction::Response::AllowOnce)
                        .unwrap();
                }
                for event in bridge.poll() {
                    let elapsed = started.elapsed();
                    match event {
                        AgentEvent::ToolStart { id, name, .. } => {
                            assert_eq!(name, tool);
                            assert!(pending.insert(id.unwrap(), name).is_none());
                            first_start.get_or_insert(elapsed);
                        }
                        AgentEvent::ToolUpdate { id, name, output } => {
                            assert_eq!(pending.get(&id.unwrap()), Some(&name));
                            if !output.is_empty() {
                                first_output.get_or_insert(elapsed);
                                updates += 1;
                            }
                        }
                        AgentEvent::ToolEnd {
                            id,
                            name,
                            output,
                            failed,
                        } => {
                            assert_eq!(pending.remove(&id.unwrap()), Some(name));
                            assert_eq!(failed, expect_failure, "{workload}: {output}");
                            if !output.is_empty() {
                                // Non-streaming tools expose their output with the end event.
                                first_output.get_or_insert(elapsed);
                            }
                            results.push(output);
                            last_end = Some(elapsed);
                        }
                        AgentEvent::Text(text) => {
                            first_text.get_or_insert(elapsed);
                            answer.push_str(&text);
                        }
                        AgentEvent::Done => break 'turn elapsed,
                        AgentEvent::Closed => panic!("{workload}: session closed"),
                        AgentEvent::Error(error) => panic!("{workload}: {error}"),
                        _ => {}
                    }
                }
            };
            assert!(pending.is_empty(), "{workload}: unfinished tools");
            assert_eq!(results.len(), calls, "{workload}");
            assert_eq!(answer, "x".repeat(16), "{workload}");
            match workload {
                "short_shell" | "long_shell" => {
                    // Shob appends a wall-time notice to runs of at least one second.
                    let output = results[0].trim();
                    let body = if let Some((body, timing)) = output.rsplit_once("\n[took ") {
                        let seconds = timing.strip_suffix("s]").unwrap().parse::<f64>().unwrap();
                        assert!(seconds >= 1.0);
                        body.trim_end()
                    } else {
                        output
                    };
                    assert_eq!(body, if workload == "short_shell" { "ready" } else { "started\nfinished" });
                }
                "independent_reads" => {
                    assert_ne!(results[0], results[1]);
                    for marker in ["113", "127"] {
                        assert!(
                            results.iter().any(|result| {
                                let (body, notice) = result.trim().split_once("\n\n").unwrap_or((result.trim(), ""));
                                body == marker && (notice.is_empty() || notice.starts_with("[You have received this identical output "))
                            }),
                            "{results:?}"
                        );
                    }
                }
                "noisy_failure" => {
                    for marker in ["stdout-0", "stdout-63", "stderr-0", "stderr-63"] {
                        assert!(results[0].contains(marker), "{results:?}");
                    }
                }
                _ => unreachable!(),
            }
            timing::turn_settled(trace);
            println!(
                "tools workload={workload} sample={sample} phase={} outcome=ok \
                 calls={calls} failed={} updates={updates} first_start_us={} first_output_us={} \
                 last_end_us={} ttft_us={} total_us={}",
                if sample == 0 { "cold" } else { "warm" },
                usize::from(expect_failure),
                first_start.unwrap().as_micros(),
                first_output.unwrap().as_micros(),
                last_end.unwrap().as_micros(),
                first_text.unwrap().as_micros(),
                settled.as_micros(),
            );
        }
        println!("tools workload={workload} passed={SAMPLES}/{SAMPLES}");
    }
    timing::report_now();
}

#[test]
#[ignore = "run with scripts/bench-agent-stream.py --tool-workflow"]
fn loopback_tool_workflow_benchmark() {
    use agent_bridge::{AgentBridge, AgentEvent};
    use std::time::{Duration, Instant};

    const SAMPLES: usize = 21;
    let cwd = PathBuf::from(std::env::var_os("SHOB_BENCH_CWD").unwrap());
    let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel(1);
    agent_bridge::set_wake(Arc::new(move |_| {
        let _ = wake_tx.try_send(());
    }));
    let mut workloads = [
        (
            "separate",
            "Benchmark separate search and read.",
            ["grep", "read", "read"].as_slice(),
        ),
        (
            "grouped",
            "Benchmark grouped search and read.",
            ["grep", "read", "read"].as_slice(),
        ),
        (
            "context",
            "Benchmark one-pass context search.",
            ["grep"].as_slice(),
        ),
        (
            "direct",
            "Benchmark direct context search.",
            ["grep"].as_slice(),
        ),
    ]
    .map(|(name, prompt, tools)| {
        let bridge = AgentBridge::spawn_model(&cwd, Some("bench/fixture")).unwrap();
        (name, prompt, tools, bridge, Vec::with_capacity(SAMPLES - 1), Vec::with_capacity(SAMPLES - 1))
    });
    for sample in 0..SAMPLES {
        let expected_answer = format!(
            "workflow-{sample:02}-alpha.txt:2 engine=113\nworkflow-{sample:02}-beta.txt:2 engine=127"
        );
        for (name, prompt, expected_tools, bridge, warm, first_tool) in &mut workloads {
            let prompt = format!("{prompt} {sample:02}");
            let start = Instant::now();
            bridge.send_prompt(&prompt).unwrap();
            let mut answer = String::new();
            let mut tools = Vec::new();
            let mut answer_time = None;
            let mut tool_time = None;
            'turn: loop {
                assert!(bridge.poll_requests().is_empty());
                for event in bridge.poll() {
                    match event {
                        AgentEvent::ToolStart { .. } => {
                            tool_time.get_or_insert_with(|| start.elapsed().as_micros());
                        }
                        AgentEvent::ToolEnd {
                            name, output, failed, ..
                        } => {
                            assert!(!failed, "{name}: {output}");
                            tools.push(name);
                        }
                        AgentEvent::Text(text) => {
                            answer.push_str(&text);
                            answer_time = Some(start.elapsed().as_micros());
                        }
                        AgentEvent::Done => break 'turn,
                        AgentEvent::Error(error) => panic!("{name}: {error}"),
                        AgentEvent::Closed => panic!("{name}: session closed"),
                        _ => {}
                    }
                }
                let remaining = Duration::from_secs(10).saturating_sub(start.elapsed());
                wake_rx.recv_timeout(remaining).unwrap_or_else(|error| {
                    panic!("{name} sample {sample} did not settle: {error}")
                });
            }
            tools.sort_unstable();
            assert_eq!(tools, *expected_tools);
            assert_eq!(answer, expected_answer);
            let elapsed = answer_time.unwrap();
            if sample == 0 {
                println!("workflow variant={name} cold_answer_us={elapsed}");
            } else {
                warm.push(elapsed);
                first_tool.push(tool_time.expect("tool start before the answer"));
            }
        }
    }
    for (name, _, _, _, mut warm, mut first_tool) in workloads {
        first_tool.sort_unstable();
        let first_tool_p50 = first_tool[first_tool.len().div_ceil(2) - 1];
        warm.sort_unstable();
        let p50 = warm[warm.len().div_ceil(2) - 1];
        let p95 = warm[(warm.len() * 95).div_ceil(100) - 1];
        println!(
            "workflow variant={name} warm_n={} first_tool_p50_us={first_tool_p50} answer_p50_us={p50} answer_p95_us={p95}",
            warm.len(),
        );
    }
}

#[test]
#[ignore = "requires an authorized Antigravity test account in the Shob credential store"]
fn live_native_antigravity_smoke() {
    use agent_bridge::AgentEvent;
    use std::time::{Duration, Instant};

    let cwd = std::env::current_dir().unwrap();
    let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel(1);
    agent_bridge::set_wake(Arc::new(move |_| {
        let _ = wake_tx.try_send(());
    }));
    let start = Instant::now();
    let mut bridge =
        agent_bridge::AgentBridge::spawn_model(&cwd, Some("google-antigravity/gemini-3.8-flash"))
            .unwrap();
    bridge.set_thinking_level("low").unwrap();
    crate::stream_timing::turn_sent(bridge.trace_id(), false);
    bridge
        .send_prompt("Reply with exactly OK. Answer directly without tools.")
        .unwrap();
    let mut answer = String::new();
    let mut first = None;
    'turn: loop {
        let remaining = Duration::from_secs(60)
            .checked_sub(start.elapsed())
            .expect("Antigravity response timed out");
        wake_rx.recv_timeout(remaining).unwrap();
        for event in bridge.poll() {
            match event {
                AgentEvent::Text(text) => {
                    first.get_or_insert_with(|| start.elapsed());
                    answer.push_str(&text);
                }
                AgentEvent::Done => break 'turn,
                AgentEvent::Error(error) => panic!("{error}"),
                _ => {}
            }
        }
    }
    assert_eq!(answer.trim(), "OK");
    println!(
        "Antigravity first_ms={} total_ms={}",
        first.unwrap().as_millis(),
        start.elapsed().as_millis()
    );
    crate::stream_timing::report_now();
}

#[test]
#[ignore = "requires scripts/bench-agent-stream.py local Gemini fixture"]
fn loopback_gemini_tool_round_trip() {
    use agent_bridge::AgentEvent;
    use std::time::{Duration, Instant};

    let cwd = PathBuf::from(std::env::var_os("SHOB_BENCH_CWD").unwrap());
    let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel(1);
    agent_bridge::set_wake(Arc::new(move |_| {
        let _ = wake_tx.try_send(());
    }));
    let mut chat = PaneChat {
        selected_model: Some(agent_auth::AgentModel {
            provider: "bench-gemini".into(),
            id: "gemini-3.8-flash".into(),
            backend: agent_auth::ModelBackend::Embedded,
        }),
        ..Default::default()
    };
    for phase in ["cold", "warm"] {
        let started = Instant::now();
        chat.ensure_agent(cwd.clone(), None).unwrap();
        let bridge = chat.bridge.as_mut().unwrap();
        bridge.set_thinking_level("low").unwrap();
        bridge.send_prompt("Run two benchmark tools.").unwrap();
        let mut first_answer = None;
        let mut reads = Vec::new();
        let mut answer = String::new();
        'turn: loop {
            assert!(started.elapsed() < Duration::from_secs(15));
            wake_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            for event in bridge.poll() {
                match event {
                    AgentEvent::ToolEnd {
                        name,
                        output,
                        failed,
                        ..
                    } => {
                        assert_eq!(name, "read");
                        assert!(!failed, "{output}");
                        reads.push(output);
                    }
                    AgentEvent::Text(text) => {
                        first_answer.get_or_insert_with(|| started.elapsed());
                        answer.push_str(&text);
                    }
                    AgentEvent::Done => break 'turn,
                    AgentEvent::Error(error) => panic!("{error}"),
                    _ => {}
                }
            }
        }
        assert_eq!(reads.len(), 2);
        assert!(reads.iter().any(|read| read.contains("113")));
        assert!(reads.iter().any(|read| read.contains("127")));
        assert_eq!(answer, "x".repeat(16));
        println!(
            "gemini {phase} first_us={} total_us={}",
            first_answer.unwrap().as_micros(),
            started.elapsed().as_micros()
        );
    }
}

#[test]
#[ignore = "renders deterministic agent chat comparison images"]
fn agent_chat_appearance_capture() {
    let output = std::env::var("SHOB_CHAT_CAPTURE_DIR").expect("SHOB_CHAT_CAPTURE_DIR");
    let codemode = std::env::var_os("SHOB_CHAT_CAPTURE_CODEMODE").is_some();
    std::fs::create_dir_all(&output).unwrap();
    for (width, height) in [(819., 684.), (955., 955.), (420., 800.)] {
        let mut app = TestAppContext::new();
        let (mut cx, state) = open_app(&mut app);
        cx.simulate_resize(gpui::size(px(width), px(height)));
        let pane_id = state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
        cx.update_window_entity(&state, |state, window, cx| {
            state.projects[0].sessions[0].kind = SessionKind::Agent;
            state.sidebar_visible = false;
            state.set_chat_mode(pane_id, true, window, cx);
            let chat = &mut state.pane_mut(pane_id).unwrap().chat;
            chat.messages = vec![
                Arc::new(ChatMessage::new(ChatRole::User, "Make the agent chat readable and consistent.".into())),
                Arc::new(ChatMessage::new(ChatRole::Assistant, "Implemented a shared **Markdown appearance** with readable spacing and `inline code`. User messages preserve line breaks, paths, and ~~strikethrough~~.\n\n### How Shob runs\n\nThe renderer uses `with_frame_cell_geometry` and `request_render_using_scroll_content()` to keep updates responsive when a long inline code span wraps onto another line.\n\n- **Native text** keeps selection and copying.\n- Nested lists stay aligned:\n  - Links open [source files](src/main.rs) or [documentation](https://example.com).\n- [x] Keep completed messages stable\n\n```rust\nlet ready = true;\nprintln!(\"Shob is ready\");\n```\n\n> Background parsing keeps the interface responsive.\n\n| Group | Bytes | MiB | Share of total |\n| :--- | ---: | ---: | ---: |\n| **Markdown** (`markdown`, `renderer`, `inline_code`) | `1,408,979` | `1.34 MiB` | `1.7%` |\n| **Streaming** (`coalesced_event_queue`) | `956,112` | `0.91 MiB` | `1.1%` |".into())),
            ];
            let mut answer = chat.messages.pop().unwrap();
            Arc::make_mut(&mut answer).source_timestamp = Some(3_500);
            push_chat_event_at(&mut chat.messages, agent_bridge::AgentEvent::Thinking("Checking the renderer and the composer layout.".into()), Some(1_000));
            let id = "appearance-read";
            let (name, input) = if codemode {
                chat.selected_model = Some(agent_auth::AgentModel {
                    provider: "openai".into(), id: "gpt-5".into(), backend: agent_auth::ModelBackend::Embedded,
                });
                ("codemode", r#"{"code":"return await Promise.all([tools.read({path: 'src/main.rs'}), tools.find({pattern: '*.rs'})]);"}"#)
            } else {
                ("read", r#"{"path":"src/main.rs"}"#)
            };
            push_chat_event_at(&mut chat.messages, agent_bridge::AgentEvent::ToolStart { id: Some(id.into()), name: name.into(), input: input.into() }, Some(1_500));
            push_chat_event_at(&mut chat.messages, agent_bridge::AgentEvent::ToolEnd { id: Some(id.into()), name: name.into(), output: "Read the agent chat entry point.".into(), failed: false }, Some(2_000));
            if codemode {
                push_chat_event_at(&mut chat.messages, agent_bridge::AgentEvent::Codemode {
                    tool_id: id.into(),
                    report: crate::agent_protocol::CodemodeReport {
                        calls: [
                            ("read", serde_json::json!({"path":"src/main.rs"})),
                            ("find", serde_json::json!({"pattern":"*.rs", "path":"src"})),
                        ].into_iter().map(|(name, args)| crate::agent_protocol::CodemodeCall {
                            state: crate::agent_protocol::CodemodeCallState::Completed, elapsed_ms: Some(12),
                            ..crate::agent_protocol::CodemodeCall::running(name, Some(&args))
                        }).collect(),
                        elapsed_ms: Some(18),
                    },
                }, Some(2_000));
            }
            chat.messages.push(answer);
            Arc::make_mut(&mut chat.messages[0]).source_timestamp = Some(1_000);
            finish_worked_turn(&mut chat.messages, Some(861_000));
            chat.info_open = Some(false);
            chat.notify_content(cx);
        });
        for dark in [true, false] {
            cx.update_window_entity(&state, |state, window, cx| {
                state.theme_preference = if dark { ThemePreference::Dark } else { ThemePreference::Light };
                state.apply_theme_preference(Some(window), cx);
            });
            for _ in 0..12 { cx.run_until_parked(); cx.draw_commands(); }
            let path = PathBuf::from(&output).join(format!("chat-{}x{}-{}.png", width as u32, height as u32, if dark { "dark" } else { "light" }));
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.render_to_image().unwrap().save(&path).unwrap();
                window.simulate_next_frame(cx);
            });
            println!("capture={}", path.display());
        }
    }
}

#[test]
#[ignore = "renders the exact supplied Codex Markdown reference"]
fn codex_markdown_reference_capture() {
    struct ReferenceView { owner: Entity<AppState>, pane_id: usize }
    impl Render for ReferenceView {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.owner.update(cx, |owner, cx| {
                let pane = owner.pane_ref(self.pane_id).unwrap();
                let tokens = owner.tokens(cx);
                let rows = AppState::build_chat_rows(&pane.chat, false);
                let count = rows.borrow().rows.len();
                let snapshot = ChatSnapshot {
                    native: true,
                    markdown: Some(gpui_component::text::AgentMarkdownContext {
                        pane_id: self.pane_id,
                        base: Arc::from(owner.agent_working_directory_ref(pane)),
                    }),
                    work_started_at: None,
                    focused_layout: true, pane_id: self.pane_id,
                    conversation: pane.chat.conversation_key.clone().into(), rows,
                    list_state: None,
                    preserve_anchor: false,
                    host: UiHost::new(cx.weak_entity()),
                };
                div().size_full().overflow_hidden().bg(tokens.chat().background)
                    .font_family(cx.theme().font_family.clone()).pt(px(2.))
                    .children((0..count).map(|index| AppState::render_chat_row(&snapshot, index, window, cx)).collect::<Vec<_>>())
            })
        }
    }
    let output = std::env::var("SHOB_CHAT_CAPTURE_DIR").expect("SHOB_CHAT_CAPTURE_DIR");
    std::fs::create_dir_all(&output).unwrap();
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.simulate_resize(gpui::size(px(819.), px(684.)));
    let pane_id = state.read_with(&cx, |state, _| state.projects[0].sessions[0].panes[0].id);
    cx.update_window_entity(&state, |state, window, cx| {
        state.theme_preference = ThemePreference::Dark;
        state.apply_theme_preference(Some(window), cx);
        state.set_chat_mode(pane_id, true, window, cx);
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        let mut thinking = ChatMessage::new(ChatRole::Thinking, "Inspecting the formatter.".into());
        thinking.source_timestamp = Some(1_000);
        thinking.worked_ms = Some(279_000);
        thinking.worked_end = 2;
        thinking.worked_answer = Some(1);
        let mut answer = ChatMessage::new(ChatRole::Assistant, "Implemented an initial agent Markdown formatter in [agent_markdown.rs](/home/nazmul/Desktop/shob/components/src/text/format/agent_markdown.rs) and connected it to the GPUI chat. User messages now render Markdown, preserve line breaks and literal HTML, and keep single tildes in paths while supporting `~~strikethrough~~`. Assistant messages use the new formatter entry point and retain the existing background streaming pipeline.\n\nFile-link chips, GitHub alerts, Mermaid, math, and media interactions are still pending.\n\n`cargo check --bin shob`, `cargo fmt --check`, and the focused streaming test passed. The new parser-specific test could not run: testing the component crate standalone resolves an incompatible GPUI version.".into());
        answer.source_timestamp = Some(280_000);
        chat.messages = vec![Arc::new(thinking), Arc::new(answer)];
    });
    let preview = cx.new(|_| ReferenceView { owner: state.clone(), pane_id });
    cx.replace_root_view(|window, cx| Root::new(preview, window, cx));
    for _ in 0..12 { cx.run_until_parked(); cx.draw_commands(); }
    let path = PathBuf::from(&output).join("codex-reference-shob.png");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.render_to_image().unwrap().save(&path).unwrap();
        window.simulate_next_frame(cx);
    });
    cx.simulate_resize(gpui::size(px(912.), px(664.)));
    cx.update_window_entity(&state, |state, _, cx| {
        use agent_bridge::AgentEvent;
        let chat = &mut state.pane_mut(pane_id).unwrap().chat;
        let mut progress = ChatMessage::new(ChatRole::Assistant,
            "I’ll check how the app handles workspace restore and whether each pane keeps its own working directory and command history.".into());
        progress.worked_ms = Some(26_000);
        progress.worked_end = 9;
        progress.worked_answer = Some(8);
        chat.toggled_rows.entry(chat.conversation_key.clone()).or_default().extend([
            ChatRowKey(0, ChatRowKind::Worked),
            ChatRowKey::tools(1, 7, false),
        ]);
        chat.messages = vec![Arc::new(progress)];
        for (name, input) in [
            ("grep", r#"{"pattern":"workspace|restore|pane_generation|cwd|history|scrollback|conversation|input_draft|session|state"}"#),
            ("read", r#"{"path":"src/workspace_state.rs"}"#),
            ("grep", r#"{"pattern":"saved_directory","path":"src/paths.rs"}"#),
            ("web_search", r#"{"query":"https://docs.rs/directories"}"#),
            ("read", r#"{"path":"src/paths.rs"}"#),
            ("read", r#"{"path":"src/conversations.rs"}"#),
            ("web_search", r#"{"query":"platform data directory"}"#),
        ] {
            push_chat_event(&mut chat.messages, AgentEvent::ToolStart {
                id: Some(input.into()), name: name.into(), input: input.into(),
            });
            push_chat_event(&mut chat.messages, AgentEvent::ToolEnd {
                id: Some(input.into()), name: name.into(), output: "Found".into(), failed: false,
            });
        }
        chat.messages.push(Arc::new(ChatMessage::new(ChatRole::Assistant, concat!(
            "Yes. Each pane keeps **its own working directory and command history**. ",
            "The workspace also stores the **input draft** so you can continue where you left off. ",
            "Scrollback and conversations are stored separately. [Workspace state](src/workspace_state.rs) and [client (line 41)](src/client.ts:41)\n\n",
            "```text\nWorkspace\n  Project → Tab → Pane\n  Saved directory, history and input draft\n```"
        ).into())));
        chat.mark_active_dirty();
        cx.notify();
    });
    capture_chat_test(&mut cx, "agent-activity.png");
    println!("capture={}", path.display());
}
