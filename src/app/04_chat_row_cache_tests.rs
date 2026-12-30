#[cfg(test)]
mod chat_row_cache_tests {
    use super::*;
    use agent_bridge::AgentEvent;

    fn apply(chat: &mut PaneChat, event: AgentEvent) {
        chat.observe_status(&event);
        match event {
            AgentEvent::Done | AgentEvent::Closed => {
                finish_chat_tools(&mut chat.messages);
                finish_chat_streaming(&mut chat.messages);
            }
            event => push_chat_event(&mut chat.messages, event),
        }
    }

    fn build(chat: &PaneChat) -> Rc<std::cell::RefCell<ChatRowCache>> {
        AppState::build_chat_rows(chat, chat.running)
    }

    #[test]
    fn chat_error_shows_the_provider_message() {
        let mut chat = PaneChat::default();
        for (error, expected) in [
            (
                r#"http error 403: {"error":{"code":"forbidden_api_key","message":"[code=forbidden_api_key] query api key by digest: api key revoked","type":"forbidden_api_key"}}"#,
                "[code=forbidden_api_key] query api key by digest: api key revoked",
            ),
            (
                r#"{"error":{"message":"Try again\nshortly."}}"#,
                "Try again\nshortly.",
            ),
            (
                r#"http error: {"message":"Rate limit exceeded."}"#,
                "Rate limit exceeded.",
            ),
            ("The agent session closed unexpectedly.", "The agent session closed unexpectedly."),
            (
                r#"http error 502: {"error":{"code":"bad_gateway","message":""}}"#,
                r#"http error 502: {"error":{"code":"bad_gateway","message":""}}"#,
            ),
        ] {
            apply(&mut chat, AgentEvent::Error(error.into()));
            let message = chat.messages.last().unwrap();
            assert_eq!(message.text, expected);
        }
    }

    #[test]
    fn cancelled_pi_turn_does_not_release_work_as_successful() {
        let mut chat = PaneChat { running: true, status: SessionStatus::Working, ..Default::default() };
        apply(&mut chat, AgentEvent::Text("partial".into()));
        chat.stop_requested = true;
        apply(&mut chat, AgentEvent::Text(" in flight".into()));
        chat.finish_requested_stop(false);
        apply(&mut chat, AgentEvent::Cancelled);
        chat.finish_requested_stop(false);
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(chat.messages[0].text, "partial in flight");
        assert_eq!(chat.messages[1].text, STOPPED_TURN_STATUS);
        assert!(chat.running);
        apply(&mut chat, AgentEvent::Done);
        assert_eq!(chat.status, SessionStatus::Idle);
        assert!(!chat.running && chat.follow_ups_paused && chat.turn_cancelled);
    }

    #[test]
    fn completed_turn_disclosure_hides_progress_and_keeps_final_answer() {
        let mut chat = PaneChat { running: true, ..Default::default() };
        let mut user = ChatMessage::new(ChatRole::User, "prompt".into());
        user.source_timestamp = Some(1_000);
        chat.messages.push(Arc::new(user));
        apply(&mut chat, AgentEvent::Text("progress".into()));
        apply(&mut chat, AgentEvent::ToolStart { id: Some("read".into()), name: "read".into(), input: "{}".into() });
        apply(&mut chat, AgentEvent::ToolEnd { id: Some("read".into()), name: "read".into(), output: "contents".into(), failed: true });
        apply(&mut chat, AgentEvent::ToolStart { id: Some("check".into()), name: "bash".into(), input: r#"{"command":"cargo check"}"#.into() });
        apply(&mut chat, AgentEvent::ToolEnd { id: Some("check".into()), name: "bash".into(), output: "finished".into(), failed: false });
        apply(&mut chat, AgentEvent::ToolStart { id: Some("script".into()), name: "codemode".into(), input: "{}".into() });
        apply(&mut chat, AgentEvent::Codemode {
            tool_id: "script".into(),
            report: crate::agent_protocol::CodemodeReport {
                calls: [("read", crate::agent_protocol::CodemodeCallState::Completed), ("write", crate::agent_protocol::CodemodeCallState::Failed)]
                    .into_iter().map(|(name, state)| crate::agent_protocol::CodemodeCall { state, elapsed_ms: Some(1), ..crate::agent_protocol::CodemodeCall::running(name, None) }).collect(),
                elapsed_ms: Some(2),
            },
        });
        apply(&mut chat, AgentEvent::ToolEnd { id: Some("script".into()), name: "codemode".into(), output: "output".into(), failed: true });
        apply(&mut chat, AgentEvent::Text("final answer".into()));
        let cache = build(&chat);
        assert!(cache.borrow().rows.iter().any(|row| matches!(row, ChatRow::Message { message, .. } if message.text == "progress")));
        finish_worked_turn(&mut chat.messages, Some(10_000));
        apply(&mut chat, AgentEvent::Done);
        build(&chat);
        assert!(matches!(&cache.borrow().rows[1], ChatRow::Worked { open: true, has_details: true, elapsed_ms: Some(9_000), calls: 4, .. }));
        assert!(matches!(&cache.borrow().rows[2], ChatRow::Message { message, .. } if message.text == "progress"));
        assert!(matches!(&cache.borrow().rows[3], ChatRow::ToolGroup { start: 2, messages, open: false, .. }
            if messages.len() == 2));
        chat.toggled_rows.entry(chat.conversation_key.clone()).or_default().insert(ChatRowKey::tools(2, 2, false));
        chat.invalidate_message_row(2);
        build(&chat);
        assert!(matches!(&cache.borrow().rows[4], ChatRow::ToolCall { index: 2, message, .. }
            if message.tool.as_ref().unwrap().state == ToolState::Failed));
        let built = cache.borrow().built_rows;
        build(&chat);
        assert_eq!(cache.borrow().built_rows, built);
        chat.toggled_rows.get_mut(&chat.conversation_key).unwrap().insert(ChatRowKey(1, ChatRowKind::Worked));
        chat.invalidate_message_row(1);
        build(&chat);
        assert_eq!(cache.borrow().rows.len(), 3);
        assert!(matches!(&cache.borrow().rows[2], ChatRow::Message { index: 5, message, .. } if message.text == "final answer"));
        assert_eq!(chat.messages[1].text, "progress");
        chat.conversation_key = "another-conversation".into();
        assert!(matches!(&build(&chat).borrow().rows[1], ChatRow::Worked { open: true, .. }));
    }

    #[test]
    fn unchanged_frames_and_bursty_deltas_reuse_history_without_cloning_live_text() {
        let mut chat = PaneChat::default();
        for _ in 0..200 {
            chat.messages
                .push(Arc::new(ChatMessage::new(ChatRole::User, "prompt".into())));
            chat.messages.push(Arc::new(ChatMessage::new(
                ChatRole::Assistant,
                "answer".into(),
            )));
        }
        chat.messages
            .push(Arc::new(ChatMessage::new(ChatRole::User, "next".into())));
        chat.running = true;
        apply(&mut chat, AgentEvent::Text("streaming ".repeat(100)));
        let snapshot = build(&chat);
        let built = snapshot.borrow().built_rows;
        let activity = snapshot.borrow().activity.clone().unwrap();
        build(&chat);
        assert_eq!(snapshot.borrow().built_rows, built);
        let last = chat.messages.len() - 1;
        let address = Arc::as_ptr(&chat.messages[last]);
        for _ in 0..8 {
            let event = AgentEvent::Text("more ".into());
            chat.observe_status(&event);
            assert_eq!(Arc::strong_count(&chat.messages[last]), 1);
            push_chat_event(&mut chat.messages, event);
            assert_eq!(Arc::as_ptr(&chat.messages[last]), address);
        }
        build(&chat);
        let cache = snapshot.borrow();
        assert_eq!(cache.built_rows - built, 2);
        assert_eq!(cache.activity.as_ref(), Some(&activity));
        assert!(matches!(&cache.rows[cache.rows.len() - 2],
            ChatRow::Message { message, .. } if message.text.ends_with("more more more more more more more more ")));
    }

    fn grouped_reasoning(calls: usize) -> PaneChat {
        let mut chat = PaneChat { running: true, ..Default::default() };
        for _ in 0..calls {
            apply(&mut chat, AgentEvent::ToolEnd {
                id: None, name: "read".into(), output: "contents".into(), failed: false,
            });
        }
        apply(&mut chat, AgentEvent::Thinking("Checking".into()));
        build(&chat);
        chat
    }

    #[test]
    fn grouped_reasoning_refreshes_only_the_tail_until_a_role_change() {
        let mut chat = grouped_reasoning(64);
        let snapshot = build(&chat);
        let built = snapshot.borrow().built_rows;
        for _ in 0..3 {
            chat.apply_stream_delta(AgentEvent::Thinking(" λ".into()), 0, false, false);
            assert_eq!(Arc::strong_count(&chat.messages[64]), 1);
        }
        assert!(chat.publish_stream_tail(None));
        build(&chat);
        assert_eq!(snapshot.borrow().built_rows - built, 2);
        assert!(matches!(&snapshot.borrow().rows[65],
            ChatRow::ToolCall { index: 64, message, live: true } if message.text == "Checking λ λ λ"));
        // A structural event before the next frame must discard the fast path.
        chat.apply_stream_delta(AgentEvent::Thinking(" done".into()), 0, false, false);
        chat.apply_stream_delta(AgentEvent::Text("Answer".into()), 0, false, false);
        build(&chat);
        assert!(matches!(&snapshot.borrow().rows[..], [
            ChatRow::ToolGroup { open: false, live: false, .. },
            ChatRow::Message { index: 65, message, .. }, ChatRow::Running(_),
        ] if message.text == "Answer"));
        assert_eq!(chat.messages[64].text, "Checking λ λ λ done");
    }

    #[test]
    #[ignore = "manual grouped reasoning row-cache comparison"]
    fn grouped_reasoning_row_benchmark() {
        for calls in [16, 512] {
            for rewind in [true, false] {
                let mut samples = [0; 11];
                let mut rebuilt = 0;
                for sample in &mut samples {
                    let mut chat = grouped_reasoning(calls);
                    let cache = build(&chat);
                    let before = cache.borrow().built_rows;
                    let start = std::time::Instant::now();
                    for _ in 0..128 {
                        chat.apply_stream_delta(AgentEvent::Thinking(" λ".into()), 0, false, false);
                        if rewind {
                            chat.invalidate_message_row(calls);
                            publish_chat_stream(&mut chat.messages[calls]);
                        } else {
                            chat.publish_stream_tail(None);
                        }
                        std::hint::black_box(build(&chat));
                    }
                    *sample = start.elapsed().as_micros();
                    rebuilt = cache.borrow().built_rows - before;
                    assert_eq!(chat.messages[calls].text, format!("Checking{}", " λ".repeat(128)));
                    assert_eq!(cache.borrow().rows.len(), calls + 3);
                }
                samples.sort_unstable();
                eprintln!("grouped reasoning calls={calls} force_rewind={rewind} updates=128 rows={rebuilt} n=11 p50={}us", samples[5]);
            }
        }
    }

    #[test]
    fn completed_read_group_closes_without_displacing_next_activity() {
        let mut chat = PaneChat { running: true, ..Default::default() };
        for n in 0..8 {
            apply(&mut chat, AgentEvent::ToolStart {
                id: Some(n.to_string()), name: "read".into(),
                input: format!(r#"{{"path":"src/module_{n}.rs"}}"#),
            });
        }
        let end = |n: usize| AgentEvent::ToolEnd {
            id: Some(n.to_string()), name: "read".into(),
            output: "contents".into(), failed: n == 3,
        };
        for n in 0..7 { apply(&mut chat, end(n)); }
        apply(&mut chat, AgentEvent::Text("Next step".into()));

        let snapshot = build(&chat);
        assert!(matches!(&snapshot.borrow().rows[0], ChatRow::ReadGroup { summary, .. }
            if summary.count == 8 && summary.active == 1 && summary.failed == 1 && summary.open
        ));
        assert!(snapshot.borrow().rows[1..9].iter().all(|row| matches!(row, ChatRow::ReadPath { .. })));
        let row_count = snapshot.borrow().rows.len();
        snapshot.borrow_mut().sync_scroll_rows(&chat.list_state, row_count, false);
        chat.list_state.scroll_to(gpui::ListOffset { item_ix: 9, offset_in_item: px(7.) });

        apply(&mut chat, end(7));
        build(&chat);
        assert!(matches!(&snapshot.borrow().rows[0], ChatRow::ReadGroup { summary, .. }
            if summary.count == 8 && summary.active == 0 && summary.failed == 1 && !summary.open
        ));
        assert!(matches!(&snapshot.borrow().rows[1], ChatRow::Message { message, .. }
            if message.text == "Next step"));
        let row_count = snapshot.borrow().rows.len();
        snapshot.borrow_mut().sync_scroll_rows(&chat.list_state, row_count, false);
        assert_eq!(chat.list_state.logical_scroll_top(), gpui::ListOffset {
            item_ix: 1, offset_in_item: px(7.),
        });

        chat.toggled_rows.entry(chat.conversation_key.clone()).or_default()
            .insert(ChatRowKey(0, ChatRowKind::ReadGroup));
        chat.invalidate_message_row(0);
        apply(&mut chat, AgentEvent::Thinking("Continuing".into()));
        build(&chat);
        assert!(matches!(&snapshot.borrow().rows[0], ChatRow::ReadGroup { summary, .. } if summary.open));
        assert!(snapshot.borrow().rows[1..9].iter().all(|row| matches!(row, ChatRow::ReadPath { .. })));
    }

    #[test]
    fn glob_completion_keeps_explicit_open_and_closed_choices() {
        let mut chat = PaneChat { running: true, ..Default::default() };
        for (index, choice) in [None, Some(true), Some(false)].into_iter().enumerate() {
            apply(&mut chat, AgentEvent::ToolStart {
                id: Some(index.to_string()), name: "glob".into(), input: "{}".into(),
            });
            if let Some(opened) = choice {
                Arc::make_mut(&mut chat.messages[index]).set_user_expanded(opened);
            }
            apply(&mut chat, AgentEvent::ToolEnd {
                id: Some(index.to_string()), name: "glob".into(), output: "src/lib.rs".into(), failed: false,
            });
            let tool = chat.messages[index].tool.as_ref().unwrap();
            assert_eq!(tool.expanded, choice.unwrap_or(false));
            assert!(tool.file_matches.is_some());
        }
    }

    #[test]
    fn activity_stays_open_between_requests_until_the_group_ends() {
        let mut chat = PaneChat { running: true, ..Default::default() };
        for id in ["one", "two", "three"] {
            apply(&mut chat, AgentEvent::ToolStart {
                id: Some(id.into()), name: "read".into(), input: "{}".into(),
            });
            build(&chat);
            apply(&mut chat, AgentEvent::ToolEnd {
                id: Some(id.into()), name: "read".into(), output: "contents".into(), failed: false,
            });
            if id != "one" {
                assert!(matches!(&build(&chat).borrow().rows[0],
                    ChatRow::ToolGroup { open: true, summary, .. } if summary.running == 0));
            }
        }
        apply(&mut chat, AgentEvent::Text("Next step".into()));
        assert!(matches!(&build(&chat).borrow().rows[0], ChatRow::ToolGroup { open: false, .. }));
        apply(&mut chat, AgentEvent::Thinking("Checking".into()));
        apply(&mut chat, AgentEvent::ToolStart {
            id: Some("four".into()), name: "read".into(), input: "{}".into(),
        });
        let snapshot = build(&chat);
        assert!(matches!(&snapshot.borrow().rows[..], [
            ChatRow::ToolGroup { open: false, .. },
            ChatRow::Message { .. },
            ChatRow::ToolGroup { open: true, .. }, ..
        ]));
        apply(&mut chat, AgentEvent::Done);
        assert!(matches!(&build(&chat).borrow().rows[2], ChatRow::ToolGroup { open: false, .. }));
    }

    #[test]
    fn parallel_tools_folding_and_running_transitions_refresh_cached_rows() {
        let mut chat = PaneChat {
            running: true,
            ..Default::default()
        };
        chat.messages
            .push(Arc::new(ChatMessage::new(ChatRole::User, "prompt".into())));
        apply(&mut chat, AgentEvent::Text("first".into()));
        for id in ["one", "two"] {
            apply(
                &mut chat,
                AgentEvent::ToolStart {
                    id: Some(id.into()),
                    name: "read".into(),
                    input: "{}".into(),
                },
            );
            if id == "one" {
                build(&chat).borrow_mut().sync_scroll_rows(&chat.list_state, 3, true);
                chat.list_state.scroll_to(gpui::ListOffset { item_ix: 2, offset_in_item: px(7.0) });
            }
        }
        let snapshot = build(&chat);
        let built = snapshot.borrow().built_rows;
        let address = Arc::as_ptr(&chat.messages[3]);
        apply(&mut chat, AgentEvent::ToolUpdate {
            id: Some("two".into()), name: "read".into(), output: "in progress".into(),
        });
        assert_eq!(Arc::as_ptr(&chat.messages[3]), address);
        assert_eq!(Arc::strong_count(&chat.messages[3]), 1);
        build(&chat);
        assert_eq!(snapshot.borrow().built_rows - built, 2);
        assert!(matches!(&snapshot.borrow().rows[4], ChatRow::ToolCall { message, .. }
            if message.tool.as_ref().unwrap().output == "in progress"));
        assert!(snapshot.borrow().activity.as_ref().unwrap().tooltip.contains("in progress"));
        apply(&mut chat, AgentEvent::Text("answer".into()));
        build(&chat);
        snapshot.borrow_mut().sync_scroll_rows(&chat.list_state, 6, false);
        assert_eq!(chat.list_state.logical_scroll_top(), gpui::ListOffset { item_ix: 3, offset_in_item: px(7.0) },
            "the first call remains the reader's anchor when a summary is inserted above it");
        assert!(matches!(&snapshot.borrow().rows[3], ChatRow::ToolCall { index: 2, .. }));
        apply(
            &mut chat,
            AgentEvent::ToolEnd {
                id: Some("one".into()),
                name: "read".into(),
                output: "contents".into(),
                failed: false,
            },
        );
        build(&chat);
        assert!(matches!(&snapshot.borrow().rows[2..5], [
            ChatRow::ToolGroup { live: true, open: true, .. },
            ChatRow::ToolCall { message: first, .. },
            ChatRow::ToolCall { message: second, .. },
        ] if first.tool.as_ref().unwrap().output.as_ref() == "contents"
            && second.tool.as_ref().unwrap().state == ToolState::Running));
        apply(&mut chat, AgentEvent::ToolEnd {
            id: Some("two".into()),
            name: "read".into(),
            output: "second result".into(),
            failed: false,
        });
        build(&chat);
        assert!(matches!(&snapshot.borrow().rows[2], ChatRow::ToolGroup { open: false, .. }));
        assert!(matches!(&snapshot.borrow().rows[3], ChatRow::Message { index: 4, .. }));
        apply(&mut chat, AgentEvent::Done);
        build(&chat);
        {
            let cache = snapshot.borrow();
            assert!(matches!(
                &cache.rows[2],
                ChatRow::ToolGroup {
                    live: false,
                    open: false,
                    ..
                }
            ));
            assert!(matches!(
                &cache.rows[3],
                ChatRow::Message {
                    live: false,
                    copy_range: Some((1, 4)),
                    ..
                }
            ));
            assert!(matches!(
                &cache.rows[1],
                ChatRow::Message {
                    copy_range: None,
                    ..
                }
            ));
            assert!(
                !cache
                    .rows
                    .iter()
                    .any(|row| matches!(row, ChatRow::Running(_)))
            );
        }
        chat.toggled_rows.entry(chat.conversation_key.clone()).or_default().insert(ChatRowKey::tools(2, 2, false));
        chat.invalidate_message_row(2);
        build(&chat);
        assert!(matches!(
            &snapshot.borrow().rows[2],
            ChatRow::ToolGroup { open: true, .. }
        ));
        let messages = chat.visible_messages_mut();
        Arc::make_mut(&mut messages[2])
            .tool
            .as_mut()
            .unwrap()
            .expanded = true;
        chat.invalidate_message_row(2);
        build(&chat);
        assert!(
            matches!(&snapshot.borrow().rows[3], ChatRow::ToolCall { message, .. }
            if message.tool.as_ref().unwrap().expanded)
        );
        chat.running = true;
        build(&chat);
        assert!(matches!(
            &snapshot.borrow().rows[5],
            ChatRow::Message {
                copy_range: None,
                ..
            }
        ));
        chat.running = false;
        build(&chat);
        assert!(matches!(
            &snapshot.borrow().rows[5],
            ChatRow::Message {
                copy_range: Some((1, 4)),
                ..
            }
        ));
    }

    #[test]
    fn cross_turn_worker_updates_refresh_the_original_deduplicated_row() {
        let mut chat = PaneChat::default();
        let mut worker = subagent_chat::Worker {
            id: "worker".into(),
            title: "FirstTitle".into(),
            status: "running".into(),
            detached: false,
            activity: None,
            transcript: Some(PathBuf::from("/sessions/worker.jsonl")),
            result: None,
        };
        chat.messages
            .push(Arc::new(ChatMessage::new(ChatRole::User, "first".into())));
        apply(
            &mut chat,
            AgentEvent::Subagents {
                tool_id: "first".into(),
                workers: vec![worker.clone()],
            },
        );
        apply(&mut chat, AgentEvent::Text("response".into()));
        let snapshot = build(&chat);
        chat.messages
            .push(Arc::new(ChatMessage::new(ChatRole::User, "second".into())));
        worker.status = "completed".into();
        worker.title = "UpdatedTitle".into();
        apply(
            &mut chat,
            AgentEvent::Subagents {
                tool_id: "second".into(),
                workers: vec![worker.clone()],
            },
        );
        build(&chat);
        {
            let cache = snapshot.borrow();
            assert!(matches!(cache.workers.as_slice(), [row]
                if row.title == "Updated Title" && row.status == "finished"));
            assert!(matches!(cache.rows.as_slice(), [
                ChatRow::Message { index: 0, .. }, ChatRow::Subagents { start: 1, running: 0, total: 1, .. },
                ChatRow::Message { index: 2, .. }, ChatRow::Message { index: 3, .. }
            ]));
        }
        worker.status = "failed".into();
        apply(
            &mut chat,
            AgentEvent::Subagents {
                tool_id: "first".into(),
                workers: vec![worker],
            },
        );
        build(&chat);
        // The later completed report still wins, exactly as subagent_chat::rows specifies.
        assert_eq!(snapshot.borrow().workers[0].status, "finished");
    }

    #[test]
    fn folded_turn_keeps_worker_batches_at_their_launch_positions() {
        let mut chat = PaneChat::default();
        chat.messages.push(Arc::new(ChatMessage::new(ChatRole::User, "prompt".into())));
        for batch in ["a", "b"] {
            apply(&mut chat, AgentEvent::Text(batch.into()));
            apply(&mut chat, AgentEvent::ToolEnd {
                id: Some(batch.into()),
                name: "wait".into(),
                output: format!("## Completed (2)\n### {batch}1 [task] — completed\n### {batch}2 [task] — completed"),
                failed: false,
            });
        }
        apply(&mut chat, AgentEvent::Text("answer".into()));
        finish_worked_turn(&mut chat.messages, Some(100));
        let cache = build(&chat);
        assert!(matches!(cache.borrow().rows.as_slice(), [
            ChatRow::Message { .. }, ChatRow::Worked { open: false, .. },
            ChatRow::Message { index: 1, .. }, ChatRow::Subagents { start: 2, total: 2, .. },
            ChatRow::Message { index: 3, .. }, ChatRow::Subagents { start: 4, total: 2, .. },
            ChatRow::Message { index: 5, .. },
        ]));
    }

    #[test]
    fn tool_placeholder_does_not_split_reads_or_discard_real_replies() {
        let mut chat = PaneChat { running: true, ..Default::default() };
        for id in ["a", "b"] {
            apply(&mut chat, AgentEvent::Text(" .\n".into()));
            build(&chat);
            apply(&mut chat, AgentEvent::ToolStart {
                id: Some(id.into()), name: "read".into(), input: format!(r#"{{"path":"{id}.rs"}}"#),
            });
            build(&chat);
            apply(&mut chat, AgentEvent::ToolEnd {
                id: Some(id.into()), name: "read".into(), output: "ok".into(), failed: false,
            });
            build(&chat);
        }
        assert!(matches!(&build(&chat).borrow().rows[..], [ChatRow::ReadGroup { .. }, ChatRow::Running(_)]));
        apply(&mut chat, AgentEvent::Text(".".into()));
        build(&chat);
        apply(&mut chat, AgentEvent::Text("gitignore".into()));
        apply(&mut chat, AgentEvent::ToolStart {
            id: Some("c".into()), name: "read".into(), input: r#"{"path":"c.rs"}"#.into(),
        });
        assert_eq!(chat.messages[2].text, ".gitignore");
        apply(&mut chat, AgentEvent::Text(".".into()));
        apply(&mut chat, AgentEvent::Done);
        assert!(matches!(build(&chat).borrow().rows.last(), Some(ChatRow::Message { message, .. }) if message.text == "."));
    }

    #[test]
    fn restored_workers_keep_the_original_prompt_and_final_answer() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("default.jsonl");
        let mut log = conversations::Log::at_path(path.clone(), u64::MAX);
        log.append_user("Explore the project");
        for n in 0..7 {
            log.append_event(&AgentEvent::Subagents {
                tool_id: "launch".into(),
                workers: subagent_chat::runtime_workers(&serde_json::json!({
                    "id": format!("worker-{n}"), "status": "completed"
                }), None),
            });
        }
        log.flush();
        drop(log);
        std::fs::rename(&path, path.with_extension("jsonl.1")).unwrap();
        let mut log = conversations::Log::at_path(path.clone(), u64::MAX);
        log.append_event(&AgentEvent::Text("Report".into()));
        log.append_event(&AgentEvent::Done);
        log.flush();
        let chat = PaneChat { messages: conversations::restore(&path).messages, ..Default::default() };
        let cache = build(&chat);
        let cache = cache.borrow();
        assert!(matches!(cache.rows.as_slice(), [
            ChatRow::Message { message: prompt, .. }, ChatRow::Worked { open: false, .. },
            ChatRow::Subagents { total: 7, running: 0, expanded: false, .. },
            ChatRow::Message { message: reply, .. }
        ] if prompt.role == ChatRole::User && reply.role == ChatRole::Assistant));
        assert_eq!(cache.workers.len(), 7);
        assert!(cache.workers.iter().all(|row| row.status == "finished"));
    }

    #[test]
    fn worker_tree_tracks_out_of_order_completion_at_the_launch() {
        let mut chat = PaneChat { running: true, ..Default::default() };
        let update = |id: usize, status: &str| AgentEvent::Subagents {
            tool_id: "launch".into(),
            workers: subagent_chat::runtime_workers(&serde_json::json!({
                "id": format!("worker-{id}"), "status": status
            }), None),
        };
        for id in 0..7 {
            apply(&mut chat, update(id, "running"));
        }
        build(&chat);
        for (n, id) in [1, 5, 0, 4, 3, 2, 6].into_iter().enumerate() {
            apply(&mut chat, update(id, "completed"));
            let cache = build(&chat);
            let cache = cache.borrow();
            let rows = &cache.workers;
            assert_eq!(rows[id].status, "finished");
            assert!(matches!(cache.rows[0], ChatRow::Subagents { running, total: 7, .. } if running == 6 - n));
            let displayed = cache.rows.iter().filter_map(|row| match row {
                ChatRow::Worker { slot, .. } => Some(*slot),
                _ => None,
            });
            assert!(displayed.eq((0..7).filter(|&i| rows[i].is_active()).take(3)));
            assert!(matches!(cache.rows.last(), Some(ChatRow::Running(_))));
        }
    }

    #[test]
    fn starting_worker_calls_do_not_join_adjacent_tool_activity() {
        let mut chat = PaneChat { running: true, ..Default::default() };
        for name in ["shell", "task", "wait", "grep"] {
            apply(&mut chat, AgentEvent::ToolStart {
                id: Some(name.into()), name: name.into(), input: "{}".into(),
            });
        }
        let cache = build(&chat);
        assert!(matches!(cache.borrow().rows.as_slice(), [
            ChatRow::Message { index: 0, .. }, ChatRow::Message { index: 3, .. },
            ChatRow::Running(_)
        ]));
    }

    #[test]
    fn parallel_subagents_update_in_place_while_parent_streams() {
        let mut chat = PaneChat { running: true, ..Default::default() };
        let name = crate::agent_protocol::subagent_tool::NAME;
        let details = |call: &str, status: &str, path: bool| AgentEvent::Subagents {
            tool_id: call.into(),
            workers: vec![subagent_chat::Worker {
                id: format!("child-{call}"),
                title: "Explorer".into(),
                status: status.into(),
                detached: false,
                activity: None,
                transcript: path.then(|| PathBuf::from(format!("{call}.jsonl"))),
                result: (status != "running").then(|| format!("report {call}")),
            }],
        };
        let preview = |call: &str, text: &str| AgentEvent::ToolUpdate {
            id: Some(call.into()), name: name.into(), output: text.into(),
        };
        for call in ["a", "b"] {
            let start = AgentEvent::ToolStart {
                id: Some(call.into()), name: name.into(), input: format!(r#"{{"task":"Inspect {call}"}}"#),
            };
            apply(&mut chat, start.clone());
            apply(&mut chat, start);
            if call == "b" {
                apply(&mut chat, preview(call, "Already working"));
                apply(&mut chat, details(call, "running", true));
            }
            apply(&mut chat, AgentEvent::ToolEnd {
                id: Some(call.into()), name: name.into(), output: format!("Started Explorer (task ID: child-{call})."),
                failed: false,
            });
            apply(&mut chat, details(call, "running", false));
        }
        let cache = build(&chat);
        let progress = |chat: &PaneChat, index: usize| {
            let worker = &cache.borrow().workers[index];
            worker_progress(chat.messages[worker.index].tool.as_ref().unwrap())
        };
        assert!(matches!(cache.borrow().rows.as_slice(), [
            ChatRow::Subagents { running: 2, .. }, ChatRow::Worker { slot: 0, .. },
            ChatRow::Worker { slot: 1, .. }, ChatRow::Running(_)
        ]));
        assert!(cache.borrow().workers.iter().all(WorkerRowSnapshot::is_active));
        assert_eq!(progress(&chat, 0).as_deref(), Some("Inspect a"));
        assert_eq!(progress(&chat, 1).as_deref(), Some("Already working"));
        apply(&mut chat, AgentEvent::Thinking("Plan".into()));
        apply(&mut chat, preview("a", "Searching"));
        assert!(chat.messages.last().unwrap().streaming);
        apply(&mut chat, details("a", "running", true));
        apply(&mut chat, AgentEvent::Text("Parent ".into()));
        build(&chat);
        for text in ["Reading", "Checking"] {
            apply(&mut chat, preview("a", text));
            build(&chat);
            assert_eq!(progress(&chat, 0).as_deref(), Some(text));
        }
        apply(&mut chat, details("b", "completed", true));
        apply(&mut chat, preview("b", "Stale"));
        apply(&mut chat, details("b", "running", false));
        assert_eq!(chat_activity(&chat.messages), "Writing a response…");
        assert!(append_chat_stream_delta(&mut chat.messages, ChatRole::Assistant, "answer", true));
        apply(&mut chat, details("a", "failed", true));
        assert_eq!(chat.messages.len(), 4);
        assert_eq!(chat.messages[3].text, "Parent answer");
        assert!(chat.messages[3].streaming);
        assert_eq!(chat.messages[0].tool.as_ref().unwrap().state, ToolState::Failed);
        assert_eq!(chat.messages[1].tool.as_ref().unwrap().state, ToolState::Completed);
        apply(&mut chat, AgentEvent::Done);
        build(&chat);
        assert!(matches!(cache.borrow().workers.as_slice(), [a, b]
            if a.id == "child-a" && a.status == "failed" && b.id == "child-b"
            && b.status == "finished" && b.detail.as_deref() == Some("report b")));
    }

    #[test]
    fn joined_worker_shows_progress_and_does_not_stay_running_without_a_final_report() {
        let mut chat = PaneChat { running: true, ..Default::default() };
        let name = crate::agent_protocol::subagent_tool::NAME.to_owned();
        let id = "delegation".to_owned();
        let mut worker = subagent_chat::Worker {
            id: "worker".into(),
            title: "Reviewer".into(),
            status: "running".into(),
            detached: false,
            activity: None,
            transcript: None,
            result: None,
        };
        apply(&mut chat, AgentEvent::ToolStart { id: Some(id.clone()), name: name.clone(), input: "{}".into() });
        apply(&mut chat, AgentEvent::Subagents { tool_id: id.clone(), workers: vec![worker.clone()] });
        let snapshot = build(&chat);
        apply(&mut chat, AgentEvent::ToolUpdate {
            id: Some(id.clone()), name: name.clone(), output: "Reviewer (turn 2): Running read\npartial text".into(),
        });
        build(&chat);
        let index = snapshot.borrow().workers[0].index;
        assert_eq!(worker_progress(chat.messages[index].tool.as_ref().unwrap()).as_deref(),
            Some("Reviewer (turn 2): Running read"));

        apply(&mut chat, AgentEvent::ToolEnd { id: Some(id.clone()), name, output: "Worker disconnected".into(), failed: true });
        apply(&mut chat, AgentEvent::Subagents { tool_id: id.clone(), workers: vec![worker.clone()] });
        build(&chat);
        assert_eq!(snapshot.borrow().workers[0].status, "was interrupted");
        assert!(matches!(snapshot.borrow().rows[0], ChatRow::Subagents { running: 0, .. }));

        worker.status = "failed".into();
        worker.result = Some("Worker exceeded its turn budget\npartial findings".into());
        apply(&mut chat, AgentEvent::Subagents { tool_id: id, workers: vec![worker] });
        build(&chat);
        assert!(matches!(snapshot.borrow().workers.as_slice(), [row]
            if row.status == "failed" && row.detail.as_deref() == Some("Worker exceeded its turn budget")));
    }

    #[test]
    fn restores_switches_and_panes_never_reuse_stale_content_or_folding() {
        let mut chat = PaneChat::default();
        apply(&mut chat, AgentEvent::Text("old".into()));
        let snapshot = build(&chat);
        *chat.visible_messages_mut() = vec![Arc::new(ChatMessage::new(
            ChatRole::Assistant,
            "restored".into(),
        ))];
        build(&chat);
        assert!(
            matches!(&snapshot.borrow().rows[0], ChatRow::Message { message, .. }
            if message.text == "restored")
        );
        let original = chat.conversation_key.clone();
        chat.toggled_rows
            .entry(original.clone())
            .or_default()
            .insert(ChatRowKey::tools(0, 2, false));
        chat.conversation_key = "another".into();
        *chat.visible_messages_mut() = Vec::new();
        for id in ["one", "two"] {
            apply(
                &mut chat,
                AgentEvent::ToolEnd {
                    id: Some(id.into()),
                    name: "read".into(),
                    output: "new".into(),
                    failed: false,
                },
            );
        }
        build(&chat);
        assert!(matches!(
            &snapshot.borrow().rows[0],
            ChatRow::ToolGroup { open: false, .. }
        ));
        chat.conversation_key = original;
        build(&chat);
        assert!(matches!(
            &snapshot.borrow().rows[0],
            ChatRow::ToolGroup { open: true, .. }
        ));
        let other = PaneChat::default();
        let other_rows = build(&other);
        assert!(!Rc::ptr_eq(&snapshot, &other_rows));
        assert!(other_rows.borrow().rows.is_empty());
        chat.visible_messages_mut().clear();
        build(&chat);
        assert!(snapshot.borrow().rows.is_empty());
    }

    #[test]
    fn releasing_row_cache_preserves_list_count_and_scroll_anchor() {
        let mut chat = PaneChat::default();
        let fixture = tempfile::tempdir().unwrap();
        let mut log = conversations::Log::at_path(fixture.path().join("anchor.jsonl"), u64::MAX);
        log.append_user("prompt");
        log.append_event(&AgentEvent::Text("first".into()));
        let thought = "λ".repeat(STREAM_LIVE_BYTES);
        log.append_event(&AgentEvent::Thinking(thought.clone()));
        log.append_event(&AgentEvent::Thinking(" done".into()));
        log.append_event(&AgentEvent::Text("interrupted".into()));
        log.flush();
        chat.messages = conversations::restore(log.path()).messages;
        let key = 42;
        build(&chat);
        chat.list_source(false).sync_rows(4, key);
        let anchor = gpui::ListOffset {
            item_ix: 2,
            offset_in_item: px(9.0),
        };
        chat.list_state.scroll_to(anchor);

        let dropped = chat.row_cache.borrow_mut().release_cached();
        assert_eq!(dropped.rows.len(), 4);
        drop(dropped);
        assert!(chat.row_cache.borrow().rows.is_empty());

        let rows = build(&chat);
        let anchored = &chat.messages[anchor.item_ix];
        assert!(matches!(&rows.borrow().rows[anchor.item_ix], ChatRow::Message { message, .. }
            if Arc::ptr_eq(message, anchored) && message.role == ChatRole::Thinking));
        assert_eq!(anchored.text, format!("{thought} done"));
        assert!(anchored.stream.is_none() && !anchored.expanded);
        assert_eq!(anchored.markdown().len(), anchored.text.len());
        assert!(chat.messages[3].stream.is_none());
        chat.list_source(false).sync_rows(4, key);
        assert_eq!(chat.list_state.item_count(), 4);
        assert_eq!(chat.list_state.logical_scroll_top(), anchor);

        // Appending while cached rows are released splices only the new rows.
        drop(chat.row_cache.borrow_mut().release_cached());
        chat.messages.push(Arc::new(ChatMessage::new(
            ChatRole::Status,
            "Status 4".into(),
        )));
        build(&chat);
        chat.list_source(false).sync_rows(5, key);
        assert_eq!(chat.list_state.item_count(), 5);
        assert_eq!(chat.list_state.logical_scroll_top(), anchor);

        // Replacing the cache without changing list_key resets instead of prepending duplicates.
        *chat.row_cache.borrow_mut() = ChatRowCache::default();
        build(&chat);
        chat.list_source(false).sync_rows(5, key);
        assert_eq!(chat.list_state.item_count(), 5);
    }
}

fn worker_status_label(label: &str) -> &'static str {
    match label {
        "Starting" => "is starting",
        "Running" => "is working",
        "Completed" => "finished",
        "Failed" => "failed",
        "Cancelled" => "was cancelled",
        "Interrupted" => "was interrupted",
        "Idle" => "is idle",
        "Parked" => "is parked",
        _ => "reported",
    }
}

fn script_activity(tool: &ChatTool) -> &'static str {
    tool.codemode_report.as_ref()
        .and_then(|report| report.calls.iter().rev().find(|call| call.state == crate::agent_protocol::CodemodeCallState::Running))
        .map_or("Running tools…", |call| tool_activity(&call.name))
}

/// Describe only activity supported by events from the current turn.
fn chat_activity_label(messages: &[Arc<ChatMessage>]) -> (String, bool) {
    if let Some(message) = messages.last().filter(|message| message.streaming) {
        match message.role {
            ChatRole::Thinking => return ("Thinking…".into(), false),
            ChatRole::Assistant => return ("Writing a response…".into(), false),
            _ => {}
        }
    }
    let mut tools = messages
        .iter()
        .rev()
        .take_while(|message| message.role != ChatRole::User)
        .filter_map(|message| message.tool.as_ref());
    let latest = tools.clone().next();
    if let Some(tool) = tools.find(|tool| tool.state == ToolState::Running) {
        if tool.name == "codemode" {
            return (script_activity(tool).into(), false);
        }
        if let Some(count) = chat_batch::known_count(tool) {
            return (
                format!(
                    "Running {count} {}",
                    if count == 1 { "tool…" } else { "tools…" }
                ),
                false,
            );
        }
        return (format!("{}…", tool_activity_sentence(tool)), false);
    }
    if let Some(tool) = latest.filter(|tool| tool.state == ToolState::Failed) {
        return (
            format!(
                "{} · {}",
                tool_activity_sentence(tool),
                chat_tool_failure(tool)
            ),
            true,
        );
    }
    ("Waiting for the agent…".into(), false)
}

#[cfg(test)]
fn chat_activity(messages: &[Arc<ChatMessage>]) -> String {
    chat_activity_label(messages).0
}

fn chat_activity_tooltip(messages: &[Arc<ChatMessage>], label: &str) -> String {
    let tools: Vec<_> = messages
        .iter()
        .rev()
        .take_while(|message| message.role != ChatRole::User)
        .filter_map(|message| {
            message
                .tool
                .as_ref()
                .filter(|tool| tool.state == ToolState::Running)
        })
        .take(10)
        .collect();
    if tools.is_empty() {
        return label.to_owned();
    }
    tools
        .iter()
        .map(|tool| {
            if chat_batch::is_batch(&tool.name) {
                return chat_batch::activity_details(tool);
            }
            if tool.name == "codemode" {
                return script_activity(tool).to_owned();
            }
            let detail = tool
                .display
                .activity_detail
                .as_deref()
                .filter(|_| {
                    matches!(
                        tool_activity(&tool.name),
                        "Reading files…" | "Editing files…"
                    )
                })
                .unwrap_or_else(|| {
                    let view = &tool.display.view;
                    if view.subtitle.is_empty() {
                        view.query.as_deref().unwrap_or_default()
                    } else {
                        &view.subtitle
                    }
                });
            let detail = clip_tool_text(first_line(detail), 300).0;
            let mut line = format!(
                "{} · {}",
                clip_tool_text(first_line(&tool.name), 60).0,
                tool_activity(&tool.name).trim_end_matches('…'),
            );
            if !detail.is_empty() {
                line.push_str(" · ");
                line.push_str(&detail);
            }
            if let Some(output) = tool.preview.lines().map(str::trim).find(|line| !line.is_empty()) {
                line.push_str("\n  Output: ");
                line.push_str(&clip_tool_text(output, 120).0);
            }
            line
        })
        .chain((tools.len() > 10).then(|| format!("And {} more active tools", tools.len() - 10)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn tool_activity(name: &str) -> &'static str {
    match name.to_ascii_lowercase().as_str() {
        "batch" => "Running tools…",
        "read" | "read_file" | "cat" => "Reading files…",
        "edit" | "write" | "write_file" | "create_file" | "str_replace" | "str_replace_editor"
        | "patch" | "apply_patch" => "Editing files…",
        "grep" | "glob" | "ast_grep" | "search" | "rg" | "find" | "list" | "ls" | "list_dir" => {
            "Searching files…"
        }
        "bash" | "shell" | "sh" | "command" | "execute" | "exec" | "eval" | "run"
        | "run_command" | "terminal" => "Running commands…",
        "web_search" | "websearch" | "search_web" | "web_fetch" | "webfetch" | "fetch"
        | "browser" => "Browsing the web…",
        "task" | "agent" | "subagent" | "delegate" | "spawn_agent" | "spawn_subagent" => {
            "Working with subagents…"
        }
        _ => "Running a tool…",
    }
}

#[cfg(test)]
mod chat_activity_tests {
    use super::*;

    #[test]
    fn activity_tracks_current_turn_and_parallel_tools() {
        use agent_bridge::AgentEvent;
        let mut messages = vec![Arc::new(ChatMessage::new(ChatRole::User, "hello".into()))];
        assert_eq!(chat_activity(&messages), "Waiting for the agent…");
        push_chat_event(&mut messages, AgentEvent::Thinking("hmm".into()));
        assert_eq!(chat_activity(&messages), "Thinking…");
        push_chat_event(
            &mut messages,
            AgentEvent::ToolStart {
                id: Some("1".into()),
                name: "read".into(),
                input: r#"{"path":"src/main.rs"}"#.into(),
            },
        );
        assert_eq!(chat_activity(&messages), "Reading src/main.rs…");
        push_chat_event(
            &mut messages,
            AgentEvent::ToolStart {
                id: Some("2".into()),
                name: "edit".into(),
                input: r#"{"path":"src/theme.rs"}"#.into(),
            },
        );
        assert_eq!(chat_activity(&messages), "Editing src/theme.rs…");
        assert_eq!(
            chat_activity_tooltip(&messages, ""),
            "edit · Editing files · src/theme.rs\nread · Reading files · src/main.rs"
        );
        push_chat_event(
            &mut messages,
            AgentEvent::ToolUpdate {
                id: Some("2".into()),
                name: "edit".into(),
                output: "Applying changes\nmore detail".into(),
            },
        );
        assert!(chat_activity_tooltip(&messages, "").contains("Output: Applying changes\nread"));
        push_chat_event(
            &mut messages,
            AgentEvent::ToolEnd {
                id: Some("1".into()),
                name: "read".into(),
                output: String::new(),
                failed: false,
            },
        );
        assert_eq!(chat_activity(&messages), "Editing src/theme.rs…");
        push_chat_event(
            &mut messages,
            AgentEvent::ToolEnd {
                id: Some("2".into()),
                name: "edit".into(),
                output: String::new(),
                failed: false,
            },
        );
        assert_eq!(chat_activity(&messages), "Waiting for the agent…");
        push_chat_event(&mut messages, AgentEvent::Text("answer".into()));
        assert_eq!(chat_activity(&messages), "Writing a response…");
        messages.push(Arc::new(ChatMessage::new(ChatRole::User, "next".into())));
        assert_eq!(chat_activity(&messages), "Waiting for the agent…");
        push_chat_event(&mut messages, AgentEvent::Text("answer".into()));
        assert_eq!(chat_activity(&messages), "Writing a response…");
        push_chat_event(
            &mut messages,
            AgentEvent::ToolEnd {
                id: Some("shell".into()),
                name: "bash".into(),
                output: "Command exited with code 7".into(),
                failed: true,
            },
        );
        let (activity, failed) = chat_activity_label(&messages);
        assert!(failed);
        assert!(activity.ends_with("Failed · exit 7"));
    }
}

fn reasoning_effort_label(level: &str) -> &str {
    match level {
        "inherit" => "Default",
        "off" => "Off",
        "minimal" => "Minimal",
        "low" => "Light",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra high",
        "max" => "Maximum",
        _ => level,
    }
}

#[derive(Default)]
struct AgentChecklist {
    list: Option<crate::agent_protocol::task_list::TaskList>,
    dismissal: Option<gpui::Task<()>>,
    scroll: gpui::ScrollHandle,
    browsing: bool,
}

struct WorkerTab {
    key: usize,
    index: usize,
    id: String,
    title: SharedString,
    avatar: usize,
    composer: WorkerComposer,
    focus_pending: std::cell::Cell<bool>,
}

struct PaneChat {
    /// Retained render boundary: token delivery never invalidates the app shell.
    view: std::cell::RefCell<Option<Entity<AgentChatView>>>,
    transcript_focus: std::cell::OnceCell<gpui::FocusHandle>,
    focused_scrollbar: std::cell::RefCell<Option<Entity<FocusedChatScrollbar>>>,
    scrollbar_metrics: Rc<std::cell::Cell<(Point<Pixels>, Point<Pixels>)>>,
    view_visible: std::cell::Cell<bool>,
    worker_view: Option<WorkerView>,
    worker_tabs: Vec<WorkerTab>,
    worker_selected: bool,
    next_worker_key: usize,
    worker_panel: std::cell::OnceCell<Entity<WorkerPanel>>,
    worker_streams: HashMap<String, WorkerStream>,
    detached_workers: HashSet<String>,
    worker_hub: subagent_chat::Hub,
    worker_hub_error: Option<SharedString>,
    worker_poll: std::cell::RefCell<Option<gpui::Task<()>>>,
    active: bool,
    info_open: Option<bool>,
    info_open_compact: bool,
    bridge: Option<ModelBridge>,
    bridge_model: Option<agent_auth::AgentModel>,
    extensions: runtime_ui::Extensions,
    tool_images: std::collections::VecDeque<Arc<String>>,
    edit_previews: Vec<(usize, std::time::Instant)>,
    edit_fold: Option<gpui::Task<()>>,

    bridge_resume: Option<String>,
    bridge_needs_context: bool,
    cwd: Option<PathBuf>,
    messages: Vec<Arc<ChatMessage>>,
    running: bool,
    plan_mode: bool,
    plan_transition: bool,
    pending_plan: Option<agent_plan::Pending>,
    // Like expanded transcript rows, the open artifact tab is presentation state.
    plan_tab: Option<(usize, Arc<ChatMessage>)>,
    plan_view: agent_plan::View,
    plan_tab_selected: bool,
    checklist: AgentChecklist,
    requests: std::collections::VecDeque<agent_interaction::Request>,
    follow_ups: std::collections::VecDeque<String>,
    native_follow_up: Option<String>,
    follow_ups_paused: bool,
    // Runtime-only disposition for delegate waiters; the transcript retains Cancelled.
    turn_cancelled: bool,
    stop_requested: bool,
    thread_origin: Option<crate::thread_tools::Origin>,
    redo: Option<time_travel::Redo>,
    traveling: bool,
    thread_result_pending: bool,
    deferred_delegation: Option<DeferredDelegation>,
    thread_waiters: Vec<(smol::channel::Sender<crate::thread_tools::Reply>, bool)>,
    follow_ups_collapsed: bool,
    recovery: Option<String>,
    recovery_prompts: conversations::RecoveryPrompts,
    staged_turn: Option<gpui::Task<()>>,
    staged_follow_up: Option<gpui::Task<()>>,
    workspace_override: Option<PathBuf>,
    pull_request: Option<git_hosting::ChatPullRequest>,
    pull_request_scope: Option<git_hosting::PullRequestScope>,
    /// Native agent lifecycle, independent of the pane's hidden shell.
    status: SessionStatus,
    /// Completed turns in this conversation.
    completed_turns: u64,
    usage: Option<crate::agent_protocol::AgentUsage>,
    context_usage: session_context::ContextUsage,
    // Live attribution only; restored usage is not assigned to an agent by the current selection.
    acp_usage: Option<(&'static str, u64, Option<u64>)>,
    context_counts: std::cell::Cell<session_context::MessageCounts>,
    context_view: session_context::ContextView,
    created_at: Option<u64>,
    usage_label: SharedString,
    usage_detail: SharedString,
    terminal_draft: String,
    agent_draft: String,
    /// Virtualized transcript state. Only rows near the viewport are built.
    list_state: TranscriptListState,
    list_key: std::cell::Cell<u64>,
    row_cache: std::rc::Rc<std::cell::RefCell<ChatRowCache>>,
    auth_refresh_pending: bool,
    auth: Option<AuthModal>,
    selected_model: Option<agent_auth::AgentModel>,
    permission_mode: agent_bridge::PermissionMode,
    first_response_provider: Option<String>,
    /// Retained for compatibility with older saved workspaces.
    model_explicit: bool,
    agent_title: Option<String>,
    prompt_title: Option<String>,
    automatic_title: Option<crate::agent_tasks::SessionTitleRequest>,
    conversation_key: String,
    legacy_models: Vec<workspace_state::SavedModelChat>,
    fast_mode: bool,
    thinking_override: Option<String>,
    thinking_by_model: HashMap<String, String>,
    acp_effort: Option<crate::acp_session::Effort>,
    // Only exceptions to the default disclosure state live here, per conversation.
    toggled_rows: HashMap<String, HashSet<ChatRowKey>>,
    shob_session_id: Option<String>,
    conversation: Option<conversations::Log>,
    startup_error: Option<String>,
}

impl Default for PaneChat {
    fn default() -> Self {
        Self {
            view: Default::default(),
            transcript_focus: Default::default(),
            focused_scrollbar: Default::default(),
            scrollbar_metrics: Rc::default(),
            view_visible: std::cell::Cell::new(false),
            active: false,
            info_open: None,
            info_open_compact: false,
            worker_view: None,
            worker_tabs: Vec::new(),
            worker_selected: false,
            next_worker_key: 1,
            worker_panel: Default::default(),
            worker_streams: HashMap::new(),
            detached_workers: HashSet::new(),
            worker_hub: Default::default(),
            worker_hub_error: None,
            worker_poll: Default::default(),
            bridge: None,
            bridge_model: None,
            extensions: runtime_ui::Extensions::default(),
            tool_images: Default::default(),
            edit_previews: Vec::new(),
            edit_fold: None,

            bridge_resume: None,
            bridge_needs_context: false,
            cwd: None,
            messages: Vec::new(),
            running: false,
            plan_mode: false,
            plan_transition: false,
            pending_plan: None,
            plan_tab: None,
            plan_view: agent_plan::View::default(),
            plan_tab_selected: false,
            checklist: AgentChecklist::default(),
            requests: Default::default(),
            follow_ups: Default::default(),
            native_follow_up: None,
            follow_ups_paused: false,
            turn_cancelled: false,
            stop_requested: false,
            thread_origin: None,
            redo: None,
            traveling: false,
            thread_result_pending: false,
            deferred_delegation: None,
            thread_waiters: Vec::new(),
            follow_ups_collapsed: false,
            recovery: None,
            recovery_prompts: Default::default(),
            staged_turn: None,
            staged_follow_up: None,
            workspace_override: None,
            pull_request: None,
            pull_request_scope: None,
            status: SessionStatus::Idle,
            completed_turns: 0,
            usage: None,
            context_usage: Default::default(),
            acp_usage: None,
            context_counts: Default::default(),
            context_view: Default::default(),
            created_at: None,
            usage_label: SharedString::default(),
            usage_detail: SharedString::default(),
            terminal_draft: String::new(),
            agent_draft: String::new(),
            list_state: new_chat_list(),
            list_key: std::cell::Cell::new(0),
            row_cache: Default::default(),
            auth_refresh_pending: false,
            auth: None,
            selected_model: None,
            permission_mode: agent_bridge::PermissionMode::Ask,
            first_response_provider: None,
            model_explicit: false,
            agent_title: None,
            prompt_title: None,
            automatic_title: None,
            conversation_key: conversations::conversation_key(None),
            legacy_models: Vec::new(),
            fast_mode: false,
            thinking_override: None,
            thinking_by_model: HashMap::new(),
            acp_effort: None,
            toggled_rows: HashMap::new(),
            shob_session_id: None,
            conversation: None,
            startup_error: None,
        }
    }
}

/// Renders against the owner only while constructing elements. Event/list
/// callbacks retain weak handles, not an AppState borrow or transcript snapshot.
struct AgentChatView {
    app: gpui::WeakEntity<AppState>,
    pane_id: usize,
    minimap: Option<Entity<ChatMinimap>>,
    #[cfg(test)]
    renders: usize,
}

impl Render for AgentChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        self.app
            .update(cx, |app, cx| {
                if let Some(pane) = app.pane_mut(self.pane_id) {
                    pane.chat.publish_stream_tail(Some(window.viewport_size().height));
                }
                let Some(pane) = app.pane_ref(self.pane_id) else {
                    return div().into_any_element();
                };
                app.render_agent_chat_body(pane, &mut self.minimap, window, cx)
            })
            .unwrap_or_else(|_| div().into_any_element())
    }
}

struct WorkerPanel {
    app: gpui::WeakEntity<AppState>,
    pane_id: usize,
    focus: gpui::FocusHandle,
}

impl Render for WorkerPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.app
            .update(cx, |app, cx| {
                if let Some(view) = app.pane_mut(self.pane_id).and_then(|pane| pane.chat.worker_view.as_mut()) {
                    view.publish_live_tail();
                }
                let Some(pane) = app.pane_ref(self.pane_id) else {
                    return div().into_any_element();
                };
                let Some(view) = pane.chat.worker_view.as_ref() else {
                    return div().into_any_element();
                };
                let visible = pane.chat.visible_messages();
                if let Some(row) = view.live_row(visible) {
                    return app.render_worker_view(pane, view, &row, window, cx);
                }
                let mut rows = subagent_chat::rows(visible);
                if view.index == usize::MAX {
                    pane.chat.worker_hub.supplement(&mut rows);
                }
                if let Some(row) = rows.iter().find(|row| row.index == view.index && row.worker.id == view.id) {
                    return app.render_worker_view(pane, view, row, window, cx);
                }
                div()
                    .p(px(12.))
                    .child("This subagent is no longer available.")
                    .into_any_element()
            })
            .unwrap_or_else(|_| div().into_any_element())
    }
}
