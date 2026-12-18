#[cfg(test)]
mod chat_render_isolation_tests {
    use super::*;
    use gpui::{VisualContext, VisualTestContext};
    use resize_tests::{TestAppContext, open_app};

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx);
        });
    }

    #[test]
    fn ordinary_deltas_render_only_chat_and_leave_composer_actionable() {
        use agent_bridge::AgentEvent;
        for focused_layout in [false, true] {
            let mut app = TestAppContext::new();
            let (mut cx, state) = open_app(&mut app);
            cx.update_window_entity(&state, |state, _, cx| {
                cx.set_reduce_motion(true);
                // A real shell can publish unrelated PID, title, and cwd updates
                // while the test is counting transcript/composer invalidations.
                let terminal = cx.new(|cx| {
                    TerminalView::new(
                        std::io::sink(),
                        std::io::empty(),
                        TerminalConfig::default(),
                        cx,
                    )
                });
                state.projects[0].sessions[0].kind = if focused_layout {
                    SessionKind::Agent
                } else {
                    SessionKind::Terminal
                };
                state.projects[0].sessions[0].status = SessionStatus::Working;
                let pane = state.pane_mut(1).unwrap();
                pane.terminal = terminal;
                pane.terminal_subscription = None;
                let chat = &mut pane.chat;
                chat.active = true;
                chat.running = true;
                chat.messages
                    .push(Arc::new(ChatMessage::new(ChatRole::User, "Hello".into())));
                cx.notify();
            });
            draw(&mut cx);
            let (view, input) = state.read_with(&cx, |state, _| {
                let pane = state.pane_ref(1).unwrap();
                (
                    pane.chat.view.borrow().as_ref().unwrap().clone(),
                    pane.input_state.as_ref().unwrap().clone(),
                )
            });
            cx.update(|window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
            draw(&mut cx);
            cx.run_until_parked();
            draw(&mut cx);
            let notifications = Rc::new(std::cell::Cell::new(0usize));
            let observed_notifications = notifications.clone();
            let _observer = cx.update(|_, cx| {
                cx.observe(&state, move |_, _| {
                    observed_notifications.set(observed_notifications.get() + 1);
                })
            });

            let frame_queued = Rc::new(std::cell::Cell::new(false));
            let mut typed = String::new();
            for event in [
                AgentEvent::Thinking("Considering ".into()),
                AgentEvent::Thinking("the request.".into()),
                AgentEvent::Text("An answer ".into()),
                AgentEvent::Text("with **formatting**.".into()),
            ] {
                let event_label = format!("{event:?}");
                let notifications_before = notifications.get();
                let roots_before = APP_ROOT_RENDERS.with(|count| count.get());
                let chat_before = view.read_with(&cx, |view, _| view.renders);
                cx.update_window_entity(&state, |state, window, cx| {
                    assert!(!PaneChat::event_updates_root(&event));
                    let chat = &mut state.pane_mut(1).unwrap().chat;
                    chat.observe_status(&event);
                    let (role, text) = match &event {
                        AgentEvent::Thinking(text) => (ChatRole::Thinking, text),
                        AgentEvent::Text(text) => (ChatRole::Assistant, text),
                        _ => unreachable!(),
                    };
                    if append_chat_stream_delta(&mut chat.messages, role, text, true) {
                        assert!(pending_chat_stream(chat.messages.last().unwrap()));
                        AppState::queue_chat_stream_frame(window, cx.weak_entity(), frame_queued.clone());
                    } else {
                        push_chat_event(&mut chat.messages, event);
                        chat.notify_content(cx);
                    }
                });
                cx.update(|window, cx| window.simulate_next_frame(cx));
                assert!(!frame_queued.get());
                draw(&mut cx);
                assert_eq!(
                    APP_ROOT_RENDERS.with(|count| count.get()),
                    roots_before,
                    "content-only redraw: layout={focused_layout}, event={event_label}, root_notifications={}",
                    notifications.get() - notifications_before
                );
                assert!(
                    view.read_with(&cx, |view, _| view.renders) > chat_before,
                    "the independent chat view must actually render"
                );
                cx.simulate_input("x");
                draw(&mut cx);
                typed.push('x');
                assert_eq!(
                    input.read_with(&cx, |input, _| input.value().to_string()),
                    typed,
                    "the retained composer must continue accepting real input"
                );
            }
            cx.update_window_entity(&state, |state, _, cx| {
                state.pane_mut(1).unwrap().chat.active = false;
                cx.notify();
            });
            draw(&mut cx);
            let roots_before = APP_ROOT_RENDERS.with(|count| count.get());
            let chat_before = view.read_with(&cx, |view, _| view.renders);
            cx.update_window_entity(&state, |state, _, cx| {
                let chat = &mut state.pane_mut(1).unwrap().chat;
                let event = AgentEvent::Text(" Background continuation.".into());
                chat.observe_status(&event);
                push_chat_event(&mut chat.messages, event);
                chat.notify_content(cx);
            });
            draw(&mut cx);
            assert_eq!(APP_ROOT_RENDERS.with(|count| count.get()), roots_before);
            assert_eq!(view.read_with(&cx, |view, _| view.renders), chat_before);
            cx.update_window_entity(&state, |state, _, cx| {
                let chat = &mut state.pane_mut(1).unwrap().chat;
                chat.active = true;
                assert!(
                    chat.messages
                        .last()
                        .unwrap()
                        .text
                        .ends_with(" Background continuation.")
                );
                assert_eq!(
                    chat.view.borrow().as_ref().unwrap().entity_id(),
                    view.entity_id()
                );
                cx.notify();
            });
            draw(&mut cx);
            assert!(view.read_with(&cx, |view, _| view.renders) > chat_before);
        }
    }

    #[test]
    fn inactive_idle_views_unload_and_restore_without_losing_conversation_state() {
        let mut app = TestAppContext::new();
        let (mut cx, state) = open_app(&mut app);
        cx.update_window_entity(&state, |state, _, cx| {
            let pane = state.pane_mut(1).unwrap();
            pane.chat.active = true;
            pane.chat.shob_session_id = Some("saved-session".into());
            pane.chat.agent_draft = "Unsent draft".into();
            pane.chat.messages.push(Arc::new(ChatMessage::new(
                ChatRole::Assistant,
                "A **saved** answer.".into(),
            )));
            cx.notify();
        });
        draw(&mut cx);
        let first_view = state.read_with(&cx, |state, _| {
            let chat = &state.pane_ref(1).unwrap().chat;
            assert!(!chat.row_cache.borrow().rows.is_empty());
            assert_eq!(chat.list_state.item_count(), 1);
            chat.view.borrow().as_ref().unwrap().entity_id()
        });
        cx.update_window_entity(&state, |state, window, cx| {
            state.release_inactive_resources(cx);
            assert!(state.pane_ref(1).unwrap().chat.view.borrow().is_some());
            state.create_project_session(0, SessionKind::Terminal, window, cx);
            let pane = state.pane_mut(1).unwrap();
            pane.chat.running = true;
            pane.status = SessionStatus::Working;
            state.release_inactive_resources(cx);
            assert!(state.pane_ref(1).unwrap().chat.view.borrow().is_some());
            let pane = state.pane_mut(1).unwrap();
            pane.chat.running = false;
            pane.status = SessionStatus::Blocked;
            state.release_inactive_resources(cx);
            assert!(state.pane_ref(1).unwrap().chat.view.borrow().is_some());
            let pane = state.pane_mut(1).unwrap();
            pane.status = SessionStatus::Done;
            pane.chat.follow_ups.push_back("Continue".into());
            state.release_inactive_resources(cx);
            assert!(state.pane_ref(1).unwrap().chat.view.borrow().is_some());
            state.pane_mut(1).unwrap().chat.follow_ups.clear();
            state.release_inactive_resources(cx);
            let pane = state.pane_ref(1).unwrap();
            assert!(pane.chat.view.borrow().is_none());
            assert!(pane.chat.row_cache.borrow().rows.is_empty());
            assert_eq!(pane.status, SessionStatus::Done);
            assert_eq!(pane.chat.shob_session_id.as_deref(), Some("saved-session"));
            assert_eq!(pane.chat.agent_draft, "Unsent draft");
        });
        draw(&mut cx);
        cx.update_window_entity(&state, |state, _, cx| {
            state.projects[0].active_session_idx = 0;
            cx.notify();
        });
        draw(&mut cx);
        state.read_with(&cx, |state, _| {
            let pane = state.pane_ref(1).unwrap();
            assert_ne!(
                pane.chat.view.borrow().as_ref().unwrap().entity_id(),
                first_view
            );
            assert!(!pane.chat.row_cache.borrow().rows.is_empty());
            assert_eq!(pane.chat.list_state.item_count(), 1);
            assert_eq!(pane.chat.messages[0].text, "A **saved** answer.");
            assert_eq!(pane.chat.shob_session_id.as_deref(), Some("saved-session"));
            assert_eq!(pane.chat.agent_draft, "Unsent draft");
        });
        cx.update_window_entity(&state, |state, _, cx| {
            state.projects[0].active_session_idx = 1;
            state.release_inactive_resources(cx);
            assert!(state.pane_ref(1).unwrap().chat.view.borrow().is_none());
        });
    }

    #[test]
    fn inactive_idle_unload_keeps_transcript_scroll_range_and_anchor() {
        let mut app = TestAppContext::new();
        let (mut cx, state) = open_app(&mut app);
        let count = 80;
        cx.update_window_entity(&state, |state, _, cx| {
            let pane = state.pane_mut(1).unwrap();
            pane.chat.active = true;
            pane.chat.messages.extend((0..count).map(|index| {
                Arc::new(ChatMessage::new(ChatRole::Status, format!("Status {index}")))
            }));
            cx.notify();
        });
        draw(&mut cx);
        let target = gpui::ListOffset {
            item_ix: 10,
            offset_in_item: px(4.0),
        };
        cx.update_window_entity(&state, |state, _, cx| {
            let chat = &state.pane_ref(1).unwrap().chat;
            chat.list_state.scroll_to(target);
            chat.notify_content(cx);
        });
        draw(&mut cx);
        let (anchor, max_before) = state.read_with(&cx, |state, _| {
            let list = &state.pane_ref(1).unwrap().chat.list_state;
            assert_eq!(list.item_count(), count);
            assert!(list.max_offset_for_scrollbar().y > px(0.0));
            (list.logical_scroll_top(), list.max_offset_for_scrollbar().y)
        });
        assert_eq!(anchor, target);

        for cycle in 0..3 {
            cx.update_window_entity(&state, |state, window, cx| {
                if cycle == 0 {
                    state.create_project_session(0, SessionKind::Terminal, window, cx);
                } else {
                    state.projects[0].active_session_idx = 1;
                }
                state.release_inactive_resources(cx);
                let pane = state.pane_ref(1).unwrap();
                assert!(pane.chat.view.borrow().is_none());
                assert!(pane.chat.row_cache.borrow().rows.is_empty());
            });
            draw(&mut cx);
            cx.update_window_entity(&state, |state, _, cx| {
                state.projects[0].active_session_idx = 0;
                cx.notify();
            });
            draw(&mut cx);
            state.read_with(&cx, |state, _| {
                let list = &state.pane_ref(1).unwrap().chat.list_state;
                assert_eq!(list.item_count(), count);
                assert_eq!(list.logical_scroll_top(), anchor);
                assert!((list.max_offset_for_scrollbar().y - max_before).abs() <= px(1.0));
            });
        }
    }

    #[test]
    fn quiet_background_pane_hibernates_and_wakes_without_touching_its_shell() {
        let mut app = TestAppContext::new();
        let (mut cx, state) = open_app(&mut app);
        cx.update_window_entity(&state, |state, window, cx| {
            // A pane that was looked at an hour ago and has been quiet since.
            let idle_since = std::time::Instant::now() - std::time::Duration::from_secs(3_600);
            let pane = state.pane_mut(1).unwrap();
            pane.lifecycle = session_lifecycle::PaneLifecycle::new(idle_since);
            pane.lifecycle.mark_seen(idle_since);
            // Hibernation must not start I/O that had not started yet, and must
            // not stop I/O that had: the shell outlives the grid either way.
            let started_before = pane.terminal.read(cx).is_started();

            state.create_project_session(0, SessionKind::Terminal, window, cx);
            state.release_inactive_resources(cx);

            let pane = state.pane_ref(1).unwrap();
            assert!(pane.terminal.read(cx).is_hibernated());
            assert_eq!(
                pane.lifecycle.state(),
                session_lifecycle::LifecycleState::Hibernated
            );
            assert_eq!(pane.terminal.read(cx).is_started(), started_before);

            // Waking rebuilds the grid in place. Driving it directly keeps the
            // test from starting a real shell.
            pane.terminal.update(cx, |terminal, cx| terminal.wake(cx));
            let pane = state.pane_ref(1).unwrap();
            assert!(!pane.terminal.read(cx).is_hibernated());

            // Selecting it again heals the policy state on the next tick.
            state.projects[0].active_session_idx = 0;
            state.release_inactive_resources(cx);
            assert_eq!(
                state.pane_ref(1).unwrap().lifecycle.state(),
                session_lifecycle::LifecycleState::Active
            );

            // And it can go back to sleep once it is quiet again: hibernation
            // is a state, not a one-way transition.
            state.projects[0].active_session_idx = 1;
            {
                let pane = state.pane_mut(1).unwrap();
                let quiet = std::time::Instant::now() - std::time::Duration::from_secs(3_600);
                pane.lifecycle = session_lifecycle::PaneLifecycle::new(quiet);
                pane.lifecycle.mark_seen(quiet);
            }
            state.release_inactive_resources(cx);
            assert!(state.pane_ref(1).unwrap().terminal.read(cx).is_hibernated());
        });
    }

    struct QueuedTerminalOutput {
        reads: Arc<std::sync::atomic::AtomicUsize>,
        queued: std::sync::mpsc::SyncSender<()>,
    }

    impl std::io::Read for QueuedTerminalOutput {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.reads.fetch_add(1, Ordering::SeqCst) == 0 {
                let data = b"live output\r\n";
                buf[..data.len()].copy_from_slice(data);
                return Ok(data.len());
            }
            // The reader enqueues each chunk before asking for the next.
            self.queued.send(()).unwrap();
            Ok(0)
        }
    }

    #[test]
    fn dormant_terminal_input_starts_io_and_completes_without_render() {
        struct Input(Arc<parking_lot::Mutex<Vec<u8>>>);
        impl std::io::Write for Input {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let cx = gpui::TestAppContext::single();
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let writes = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (queued, received) = std::sync::mpsc::sync_channel(1);
        // Cross the 128 KiB replay boundary and leave a recognizable tail.
        let line = format!("{}\r\n", "x".repeat(70));
        let seed = format!("saved start\r\n{}saved end\r\n", line.repeat(1_900));
        let terminal = cx.update(|cx| {
            cx.new(|cx| {
                TerminalView::new_with_scrollback(
                    Input(writes.clone()),
                    QueuedTerminalOutput {
                        reads: reads.clone(),
                        queued,
                    },
                    TerminalConfig::default(),
                    Some(seed.clone()),
                    cx,
                )
                .with_start_callback({
                    let starts = starts.clone();
                    move || {
                        starts.fetch_add(1, Ordering::SeqCst);
                    }
                })
            })
        });
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        assert_eq!(starts.load(Ordering::SeqCst), 0);
        terminal.read_with(&cx, |term, _| {
            assert_eq!(term.memory_usage().grid.history_lines, 0);
            assert!(term.buffer_text(2_000) == seed);
            assert_eq!(term.buffer_text(1), "saved end\r\n");
        });
        for text in ["first command\r", "second command\r"] {
            let completion = cx.update(|cx| {
                terminal.update(cx, |terminal, cx| {
                    terminal.release_idle_resources();
                    terminal.send_text_with_completion(text, cx).unwrap()
                })
            });
            if text == "first command\r" {
                // The pending snapshot must survive a save before replay runs.
                assert!(terminal.read_with(&cx, |term, _| term.buffer_text(2_000)) == seed);
                received.recv().unwrap();
            }
            cx.run_until_parked();
            cx.background_executor
                .advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
            smol::block_on(completion.wait()).unwrap();
        }
        terminal.read_with(&cx, |term, _| {
            assert!(term.memory_usage().grid.history_lines > 0);
            assert!(term.buffer_text(2_000) == format!("{seed}live output\r\n"));
        });
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(&*writes.lock(), b"first command\rsecond command\r");
    }

    #[test]
    fn terminal_hibernating_during_coalescing_replays_queued_output_once() {
        let cx = gpui::TestAppContext::single();
        let (queued, received) = std::sync::mpsc::sync_channel(1);
        let terminal = cx.update(|cx| {
            cx.new(|cx| {
                TerminalView::new_with_scrollback(
                    std::io::sink(),
                    QueuedTerminalOutput {
                        reads: Default::default(),
                        queued,
                    },
                    TerminalConfig::default(),
                    Some("old snapshot\r\n".into()),
                    cx,
                )
            })
        });
        cx.update(|cx| {
            terminal.update(cx, |term, cx| {
                assert!(term.hibernate().is_none());
                term.ensure_started();
                term.clear(cx);
            });
        });
        received.recv().unwrap();
        // Drain the queued chunk up to its coalescing timer, without advancing
        // the test clock. Clear must also have cancelled the scheduled replay.
        cx.run_until_parked();
        cx.update(|cx| {
            terminal.update(cx, |term, _| {
                assert_eq!(term.hibernate().as_deref(), Some(""));
            });
        });
        assert!(cx.dispatcher.advance_clock_to_next_timer());
        cx.run_until_parked();
        cx.update(|cx| {
            terminal.update(cx, |term, cx| {
                assert_eq!(term.memory_usage().backlog_bytes, b"live output\r\n".len());
                assert_eq!(term.buffer_text(2_000), "live output\r\n");
                term.wake(cx);
                // The fresh grid cursor is near the top; include all visible rows.
                assert_eq!(term.buffer_text(2_000), "live output\r\n");
            });
        });
    }

    #[test]
    #[ignore = "headless restored-pane memory and activation cost; no user shell"]
    fn terminal_dormant_restore_benchmark() {
        let line = format!("{}\r\n", "x".repeat(70));
        let seed = line.repeat(2_000);
        for count in [1, 5, 10] {
            let cx = gpui::TestAppContext::single();
            let started = std::time::Instant::now();
            let panes = cx.update(|cx| {
                (0..count)
                    .map(|_| {
                        cx.new(|cx| {
                            TerminalView::new_with_scrollback(
                                std::io::sink(),
                                std::io::empty(),
                                TerminalConfig::default(),
                                Some(seed.clone()),
                                cx,
                            )
                        })
                    })
                    .collect::<Vec<_>>()
            });
            cx.run_until_parked();
            let creation_us = started.elapsed().as_micros();
            let sample = || {
                cx.read(|cx| {
                    let mut grid = 0;
                    let mut compact = 0;
                    let mut rows = 0;
                    for pane in &panes {
                        let mem = pane.read(cx).memory_usage();
                        grid += mem.grid.grid_bytes;
                        compact += mem.hibernated_text_bytes;
                        rows += mem.grid.history_lines;
                    }
                    (grid, compact, rows)
                })
            };
            let dormant = sample();
            let activation = std::time::Instant::now();
            cx.update(|cx| panes[0].update(cx, |term, _| term.ensure_started()));
            cx.run_until_parked();
            let activate_us = activation.elapsed().as_micros();
            let first = sample();
            assert!(panes[0].read_with(&cx, |term, _| term.buffer_text(2_001)) == seed);
            println!(
                "panes={count} seed_bytes={} create_us={creation_us} first_start_us={activate_us} \
                 (grid_bytes,compact_bytes,history_rows) dormant={dormant:?} first={first:?}",
                seed.len()
            );
        }
    }
}

#[cfg(test)]
#[path = "chat_diff_tests.rs"]
mod chat_diff_tests;

#[cfg(test)]
#[path = "tests/resize_tests.rs"]
mod resize_tests;

#[cfg(test)]
mod xtgettcap_tests {
    //! End-to-end check of the terminal crate's XTGETTCAP passthrough: a
    //! capability query must produce a reply on the PTY writer and must never
    //! reach the grid as printable output.

    use alacritty_terminal::event::WindowSize;
    use parking_lot::Mutex;
    use std::sync::Arc;
    use terminal::{ColorPalette, GpuiEventProxy, PtyWriter, TerminalNotifier, TerminalState};

    /// Writer sink that records everything the terminal writes back.
    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A terminal with a real PTY writer installed, like the app has.
    fn terminal_with_capture() -> (TerminalState, Capture) {
        let (tx, _rx) = std::sync::mpsc::channel();
        let proxy = GpuiEventProxy::new(tx);
        // The notifier slot is shared with the proxy/Term, so installing the
        // writer after construction is exactly what `TerminalView` does.
        let slot = proxy.notifier_slot();
        let state = TerminalState::new(80, 24, proxy);

        let capture = Capture::default();
        let writer: PtyWriter = Arc::new(Mutex::new(
            Box::new(capture.clone()) as Box<dyn std::io::Write + Send>
        ));
        *slot.lock() = Some(TerminalNotifier::new(
            writer,
            Arc::new(Mutex::new(WindowSize {
                num_lines: 24,
                num_cols: 80,
                cell_width: 8,
                cell_height: 16,
            })),
            Arc::new(Mutex::new(ColorPalette::default())),
        ));

        (state, capture)
    }

    #[test]
    fn rgb_capability_is_answered_with_a_value() {
        let (mut state, capture) = terminal_with_capture();

        // "RGB" hex-encoded is `524742`.
        state.process_bytes(b"\x1bP+q524742\x1b\\");

        let reply = String::from_utf8_lossy(&capture.0.lock()).to_string();
        // `1` hex-encoded is `31`.
        assert_eq!(reply, "\x1bP1+r524742=31\x1b\\");
    }

    #[test]
    fn unknown_capability_gets_the_invalid_reply() {
        let (mut state, capture) = terminal_with_capture();

        // "XYZ" hex-encoded is `58595a`.
        state.process_bytes(b"\x1bP+q58595a\x1b\\");

        let reply = String::from_utf8_lossy(&capture.0.lock()).to_string();
        assert_eq!(reply, "\x1bP0+r58595a\x1b\\");
    }

    #[test]
    fn multiple_capabilities_get_one_reply_each() {
        let (mut state, capture) = terminal_with_capture();

        // "RGB;XYZ" -> `524742;58595a`
        state.process_bytes(b"\x1bP+q524742;58595a\x1b\\");

        let reply = String::from_utf8_lossy(&capture.0.lock()).to_string();
        assert_eq!(reply, "\x1bP1+r524742=31\x1b\\\x1bP0+r58595a\x1b\\");
    }

    #[test]
    fn query_is_not_printed_to_the_grid() {
        let (mut state, capture) = terminal_with_capture();

        state.process_bytes(b"before \x1bP+q524742\x1b\\ after\r\n");

        // Content starts on the top row, so read the whole visible screen.
        let screen = state.bottom_lines(usize::MAX).join("\n");
        assert!(
            screen.contains("before  after"),
            "query text leaked into the grid: {screen:?}"
        );
        assert!(
            !capture.0.lock().is_empty(),
            "the query should have been answered"
        );
    }
}

#[cfg(test)]
#[path = "tests/pane_tests.rs"]
mod pane_tests;

#[cfg(test)]
mod settings_and_theme_tests {
    use super::*;
    use gpui::{Modifiers, VisualContext, point};
    use resize_tests::{DrawFrame, TestAppContext, open_app};

    #[test]
    fn settings_back_button_returns_to_workspace() {
        let mut cx = TestAppContext::new();
        let (mut cx, app_state) = open_app(&mut cx);

        cx.update_window_entity(&app_state, |state, _window, cx| {
            state.active_view = ActiveView::Settings;
            cx.notify();
        });
        cx.draw_frame().expect("draw settings page frame");

        let bounds = cx
            .debug_bounds("settings-close-btn")
            .expect("settings back button bounds");
        let center = point(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height / 2.0,
        );
        cx.simulate_mouse_move(center, None, Modifiers::default());
        cx.simulate_click(center, Modifiers::default());

        assert_eq!(
            app_state.read_with(&cx, |state, _| state.active_view),
            ActiveView::Workspace,
            "clicking the back button must leave Settings"
        );
    }

    #[test]
    fn settings_page_toggle_and_render() {
        let mut cx = TestAppContext::new();
        let (mut cx, app_state) = open_app(&mut cx);

        // Initially on workspace
        let initial_view = app_state.read_with(&cx, |state, _| state.active_view);
        assert_eq!(initial_view, ActiveView::Workspace);

        // Switch to settings
        cx.update_window_entity(&app_state, |state, _window, cx| {
            state.active_view = ActiveView::Settings;
            cx.notify();
        });
        cx.draw_frame().expect("draw settings page frame");
        let in_settings = app_state.read_with(&cx, |state, _| state.active_view);
        assert_eq!(in_settings, ActiveView::Settings);

        // Switch back to workspace
        cx.update_window_entity(&app_state, |state, _window, cx| {
            state.active_view = ActiveView::Workspace;
            cx.notify();
        });
        cx.draw_frame().expect("draw workspace page frame");
        let back_to_workspace = app_state.read_with(&cx, |state, _| state.active_view);
        assert_eq!(back_to_workspace, ActiveView::Workspace);
    }

    #[test]
    fn settings_keyboard_shortcuts() {
        let mut cx = TestAppContext::new();
        let (mut cx, app_state) = open_app(&mut cx);

        cx.draw_frame().unwrap();
        cx.update_window_entity(&app_state, |state, window, cx| {
            state.focus_pane(1, window, cx);
        });
        let shortcut = if cfg!(target_os = "macos") { "cmd-," } else { "ctrl-," };
        for close in ["escape", shortcut] {
            cx.simulate_keystrokes(shortcut);
            cx.draw_frame().unwrap();
            assert_eq!(app_state.read_with(&cx, |s, _| s.active_view), ActiveView::Settings);

            cx.simulate_keystrokes(close);
            cx.draw_frame().unwrap();
            assert_eq!(app_state.read_with(&cx, |s, _| s.active_view), ActiveView::Workspace);
        }

        cx.update_window_entity(&app_state, |state, window, cx| {
            state.run_shortcut(Shortcut::Shortcuts, window, cx);
            state.shortcuts_ui.recording = Some((Shortcut::Settings, String::new()));
            cx.notify();
        });
        cx.simulate_keystrokes("escape");
        app_state.read_with(&cx, |state, _| {
            assert_eq!(state.active_view, ActiveView::Settings);
            assert!(state.shortcuts_ui.recording.is_none());
        });
        cx.update_window_entity(&app_state, |state, _, cx| {
            state.shortcuts_ui.recording = Some((Shortcut::Settings, String::new()));
            cx.notify();
        });
        cx.simulate_keystrokes("f6");
        app_state.read_with(&cx, |state, _| {
            assert!(state.shortcuts_ui.recording.is_some());
            assert!(state.shortcuts_ui.message.is_some());
        });
        cx.simulate_keystrokes("f8");
        app_state.read_with(&cx, |state, _| {
            assert_eq!(state.shortcut_map.display(Shortcut::Settings), "f8");
            assert_eq!(state.active_view, ActiveView::Settings);
        });
        cx.simulate_keystrokes("f8");
        assert_eq!(app_state.read_with(&cx, |s, _| s.active_view), ActiveView::Workspace);
        cx.simulate_keystrokes(shortcut);
        assert_eq!(app_state.read_with(&cx, |s, _| s.active_view), ActiveView::Workspace);

        let palette = if cfg!(target_os = "macos") { "cmd-shift-p" } else { "ctrl-shift-p" };
        cx.simulate_keystrokes(palette);
        cx.draw_frame().unwrap();
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        cx.simulate_input("open shortcut settings");
        cx.simulate_keystrokes("enter");
        assert_eq!(app_state.read_with(&cx, |s, _| (s.active_view, s.settings_section)),
            (ActiveView::Settings, SettingsSection::Shortcuts));
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    }

    #[test]
    fn terminal_pixels_follow_theme_after_returning_from_settings() {
        let mut cx = TestAppContext::new();
        let (mut cx, app_state) = open_app(&mut cx);
        cx.update_window_entity(&app_state, |state, window, cx| {
            state.split_pane(1, gpui::Axis::Horizontal, window, cx);
        });
        for (preference, light) in [
            (ThemePreference::Dark, false),
            (ThemePreference::Light, true),
            (ThemePreference::Dark, false),
            (ThemePreference::System, true),
        ] {
            cx.update_window_entity(&app_state, |state, window, cx| {
                state.active_view = ActiveView::Settings;
                state.set_theme_preference(preference, Some(window), cx);
            });
            cx.draw_frame().expect("draw settings");
            cx.update_window_entity(&app_state, |state, _, cx| {
                state.active_view = ActiveView::Workspace;
                cx.notify();
            });
            cx.draw_frame().expect("draw terminal");
            let bounds = app_state.read_with(&cx, |state, cx| {
                state.projects[0].sessions[0]
                    .panes
                    .iter()
                    .map(|pane| pane.terminal.read(cx).last_bounds())
                    .collect::<Vec<_>>()
            });
            assert_eq!(bounds.len(), 2);
            let pixels = cx.update(|window, _| {
                let image = window.render_to_image().expect("capture terminal");
                let scale = window.scale_factor();
                bounds
                    .iter()
                    .map(|bounds| {
                        let x = ((f32::from(bounds.origin.x) + f32::from(bounds.size.width) / 2.0)
                            * scale) as u32;
                        let y = ((f32::from(bounds.origin.y) + f32::from(bounds.size.height)
                            - 12.0)
                            * scale) as u32;
                        *image.get_pixel(x, y)
                    })
                    .collect::<Vec<_>>()
            });
            for pixel in pixels {
                if light {
                    assert!(
                        pixel[0] > 200 && pixel[1] > 200 && pixel[2] > 200,
                        "light terminal pixel: {pixel:?}"
                    );
                } else {
                    assert!(
                        pixel[0] < 60 && pixel[1] < 60 && pixel[2] < 60,
                        "dark terminal pixel: {pixel:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn session_or_pane_selection_resets_settings_view() {
        let mut cx = TestAppContext::new();
        let (mut cx, app_state) = open_app(&mut cx);

        // In settings, selecting session switches to workspace
        cx.update_window_entity(&app_state, |state, window, cx| {
            state.active_view = ActiveView::Settings;
            state.select_session(0, 0, window, cx);
        });
        assert_eq!(
            app_state.read_with(&cx, |state, _| state.active_view),
            ActiveView::Workspace
        );

        // In settings, focusing pane switches to workspace
        cx.update_window_entity(&app_state, |state, window, cx| {
            state.active_view = ActiveView::Settings;
            state.focus_pane(1, window, cx);
        });
        assert_eq!(
            app_state.read_with(&cx, |state, _| state.active_view),
            ActiveView::Workspace
        );
    }
}

#[cfg(test)]
#[path = "tests/shob_bottom_input_tests.rs"]
mod shob_bottom_input_tests;
