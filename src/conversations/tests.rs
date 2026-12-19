use super::*;

#[test]
fn delete_pane_waits_for_queued_writes_and_preserves_other_panes() {
    let root = std::env::temp_dir().join(crate::paths::uid("conversation-delete-test"));
    let deleted = root.join("deleted");
    let retained = root.join("retained");
    let mut first = Log::at_path(deleted.join("one.jsonl"), u64::MAX);
    let mut second = Log::at_path(retained.join("two.jsonl"), u64::MAX);
    first.append_user("private");
    second.append_user("keep");
    delete_directory(deleted.clone()).unwrap();
    assert!(!deleted.exists());
    assert!(retained.join("two.jsonl").exists());
    delete_directory(deleted).unwrap();
    drop(first);
    drop(second);
    let _ = fs::remove_dir_all(root);
}

fn temp_log(name: &str, max_bytes: u64) -> Log {
    let path = std::env::temp_dir().join(format!(
        "shob-conversations-{name}-{}.jsonl",
        paths::uid("t")
    ));
    Log::at_path(path, max_bytes)
}

#[test]
fn recovery_survives_before_transcript_and_after_rotation() {
    let root = tempfile::tempdir().unwrap();
    let mut log = Log::at_path(root.path().join("turn.jsonl"), 120);
    let prompts = RecoveryPrompts {
        turn: Some("Update the checkout".into()),
        follow_up: Some("Check the result".into()),
    };
    log.save_recovery(&prompts)
        .unwrap()
        .recv_blocking()
        .unwrap()
        .unwrap();
    let restored = restore(log.path());
    assert!(restored.messages.is_empty());
    assert_eq!(
        restored.recovery.turn.as_deref(),
        Some("Update the checkout")
    );
    assert_eq!(
        restored.recovery.follow_up.as_deref(),
        Some("Check the result")
    );

    log.append_user("Update the checkout");
    for _ in 0..4 {
        log.append_event(&AgentEvent::Text("x".repeat(85)));
    }
    log.flush();
    assert!(
        restore(log.path())
            .messages
            .iter()
            .all(|message| message.role != ChatRole::User)
    );
    assert_eq!(
        restore(log.path()).recovery.turn.as_deref(),
        Some("Update the checkout")
    );

    log.checkpoint_recovery(&RecoveryPrompts {
        turn: None,
        follow_up: prompts.follow_up,
    });
    log.flush();
    let restored = restore(log.path());
    assert!(restored.recovery.turn.is_none());
    assert_eq!(
        restored.recovery.follow_up.as_deref(),
        Some("Check the result")
    );

    let blocked = root.path().join("not-a-directory");
    std::fs::write(&blocked, "block recovery writes").unwrap();
    let blocked = Log::at_path(blocked.join("turn.jsonl"), MAX_FILE_BYTES);
    let ack = blocked
        .save_recovery(&RecoveryPrompts {
            turn: Some("Do not send without a checkpoint".into()),
            follow_up: None,
        })
        .unwrap();
    assert!(ack.recv_blocking().unwrap().is_err());
}

#[test]
fn legacy_recovery_needs_no_observed_tool_start_but_excludes_settled_turns() {
    let root = tempfile::tempdir().unwrap();
    for (name, terminal, recover) in [
        ("missing", vec![], true),
        ("closed", vec![AgentEvent::Closed], true),
        (
            "worker-loss",
            vec![
                AgentEvent::Error("worker stopped".into()),
                AgentEvent::Closed,
            ],
            true,
        ),
        (
            "failed",
            vec![
                AgentEvent::Error("provider failed".into()),
                AgentEvent::Done,
            ],
            true,
        ),
        (
            "complete",
            vec![AgentEvent::Done, AgentEvent::Closed],
            false,
        ),
        (
            "cancelled",
            vec![AgentEvent::Cancelled, AgentEvent::Closed],
            false,
        ),
    ] {
        let mut log = Log::at_path(root.path().join(format!("{name}.jsonl")), MAX_FILE_BYTES);
        log.append_user("Review the changes");
        for event in terminal {
            log.append_event(&event);
        }
        log.flush();
        assert_eq!(
            restore(log.path()).recovery.turn.as_deref(),
            recover.then_some("Review the changes"),
            "{name}",
        );
    }
}

#[test]
fn entries_roundtrip_as_json() {
    let Entry::Event { at_ms, .. } = serde_json::from_value::<Entry>(
        serde_json::json!({"t": "event", "event": AgentEvent::Text("legacy".into())}),
    )
    .unwrap() else {
        unreachable!()
    };
    assert_eq!(at_ms, None);
    let entries = vec![
        Entry::User {
            at_ms: None,
            text: "hello".into(),
        },
        Entry::Event {
            at_ms: Some(1234),
            event: AgentEvent::Text("hi".into()),
        },
        Entry::Event {
            at_ms: Some(1234),
            event: AgentEvent::ToolStart {
                id: Some("1".into()),
                name: "read".into(),
                input: "{}".into(),
            },
        },
        Entry::Local {
            role: ChatRole::Status,
            text: "/fast on".into(),
        },
    ];
    for entry in entries {
        let text = serde_json::to_string(&entry).unwrap();
        let _: Entry = serde_json::from_str(&text).unwrap();
        if let Entry::Event { at_ms, .. } = entry {
            let Entry::Event {
                at_ms: restored, ..
            } = serde_json::from_str::<Entry>(&text).unwrap()
            else {
                unreachable!()
            };
            assert_eq!(restored, at_ms);
        }
    }
}

#[test]
fn restores_only_prs_created_by_the_conversations_successful_shell_tool() {
    let fixture = tempfile::tempdir().unwrap();
    let url = "https://github.com/example/repo/pull/42";
    for (name, command, failed, end_id, output, recognized) in [
        (
            "create",
            "cd /repo && git push && gh pr create --title 'Update; docs' --body 'Changes'",
            false,
            "call",
            url,
            true,
        ),
        ("view", "gh pr view --json url", false, "call", url, false),
        ("failed", "gh pr create", true, "call", url, false),
        ("other-call", "gh pr create", false, "different", url, false),
        (
            "quoted",
            "git commit -m 'docs; gh pr create --title Example'",
            false,
            "call",
            url,
            false,
        ),
        (
            "fallback",
            "gh pr create || gh pr view --json url",
            false,
            "call",
            url,
            false,
        ),
        (
            "error-line",
            "gh pr create",
            false,
            "call",
            "already exists: https://github.com/example/repo/pull/42",
            false,
        ),
    ] {
        let mut log = Log::at_path(fixture.path().join(format!("{name}.jsonl")), MAX_FILE_BYTES);
        log.append_user("Open a PR");
        log.append_event(&AgentEvent::ToolStart {
            id: Some("call".into()),
            name: "bash".into(),
            input: serde_json::json!({"command": command}).to_string(),
        });
        log.append_event(&AgentEvent::ToolEnd {
            id: Some(end_id.into()),
            name: "bash".into(),
            output: output.into(),
            failed,
        });
        let outcome = crate::agent_bridge::ShellOutcome {
            duration_ms: Some(255),
            exit_code: Some(if failed { 1 } else { 0 }),
            ..Default::default()
        };
        log.append_event(&AgentEvent::ShellResult {
            tool_id: end_id.into(),
            outcome,
        });
        log.flush();
        let restored = restore(log.path());
        if end_id == "call" {
            assert_eq!(
                restored.messages[1].tool.as_ref().unwrap().shell,
                Some(outcome)
            );
        }
        let key = restored.created_pull_request;
        assert_eq!(
            key.as_ref().map(|key| key.number),
            recognized.then_some(42),
            "{name}"
        );
    }
}

#[test]
fn transcript_replays_user_and_agent_messages() {
    let mut log = temp_log("replay", MAX_FILE_BYTES);
    log.append_user("fix the bug");
    log.append_event(&AgentEvent::Text("looking".into()));
    log.append_event(&AgentEvent::Text(" soon".into()));
    log.append_event(&AgentEvent::CorrectText {
        previous_bytes: 5,
        text: " now".into(),
    });
    log.append_event(&AgentEvent::ToolStart {
        id: Some("t1".into()),
        name: "read".into(),
        input: "src/main.rs".into(),
    });
    log.append_event(&AgentEvent::ToolEnd {
        id: Some("t1".into()),
        name: "read".into(),
        output: "ok".into(),
        failed: false,
    });
    log.append_local(ChatRole::Status, "/fast on");
    let plan = crate::agent_plan::Proposal {
        id: "plan-1".into(),
        markdown: "# Fix\nRun the focused tests.".into(),
    };
    log.append_event(&AgentEvent::Plan(plan.clone()));
    log.flush();
    let messages = load(log.path());

    assert_eq!(messages.len(), 5);
    assert_eq!(messages[0].role, ChatRole::User);
    assert_eq!(messages[0].text, "fix the bug");
    // Consecutive text deltas coalesce into one assistant message.
    assert_eq!(messages[1].role, ChatRole::Assistant);
    assert_eq!(messages[1].text, "looking now");
    assert!(messages[1].source_timestamp.is_some());
    assert!(!messages[1].streaming);
    assert_eq!(messages[2].role, ChatRole::Tool);
    let tool = messages[2].tool.as_ref().unwrap();
    assert_eq!(tool.state, ToolState::Completed);
    assert_eq!(tool.output, "ok");
    assert_eq!(messages[3].role, ChatRole::Status);
    assert_eq!(messages[3].text, "/fast on");
    assert_eq!(messages[4].role, ChatRole::Plan);
    assert_eq!(messages[4].plan_id.as_ref(), Some(&plan.id));
    assert_eq!(messages[4].text, plan.markdown);
    assert_eq!(
        messages[1].worked_end, 0,
        "a completed planning turn keeps its artifact visible"
    );

    let path = log.path().to_path_buf();
    drop(log);
    let _ = fs::remove_file(path);
}

#[test]
fn applied_tool_diff_survives_replay_instead_of_the_requested_edit() {
    let fixture = tempfile::tempdir().unwrap();
    let mut log = Log::at_path(fixture.path().join("diff.jsonl"), MAX_FILE_BYTES);
    log.append_event(&AgentEvent::ToolStart {
        id: Some("save".into()),
        name: "write".into(),
        input: r#"{"path":"a.rs","content":"unformatted"}"#.into(),
    });
    log.append_event(&AgentEvent::ToolDiff {
        tool_id: "save".into(),
        files: vec![("a.rs".into(), "-8|before\n+8|formatted".into())],
    });
    log.append_event(&AgentEvent::ToolEnd {
        id: Some("save".into()),
        name: "write".into(),
        output: "saved".into(),
        failed: false,
    });
    log.flush();
    let messages = load(log.path());
    let tool = messages[0].tool.as_ref().unwrap();
    let file = &tool.display.diff.as_ref().unwrap().files[0];
    assert_eq!(tool.state, ToolState::Completed);
    assert_eq!(file.path, "a.rs");
    assert_eq!(file.counts, Some((1, 1)));
    assert!(
        file.rows
            .iter()
            .any(|row| row.number == Some(8) && row.text.as_ref() == "formatted")
    );
}

#[test]
fn usage_replays_multiple_finalized_messages() {
    let mut log = temp_log("usage-messages", MAX_FILE_BYTES);
    log.append_user("first");
    log.append_event(&AgentEvent::Text("answer".into()));
    log.append_event(&AgentEvent::Usage(crate::agent_protocol::AgentUsage {
        input: 100,
        output: 20,
        cache_read: 40,
        cache_write: 10,
        cost: Some(0.125),
        ..Default::default()
    }));
    log.append_event(&AgentEvent::Done);
    log.append_user("second");
    log.append_event(&AgentEvent::Text("another answer".into()));
    log.append_event(&AgentEvent::Usage(crate::agent_protocol::AgentUsage {
        input: 200,
        output: 30,
        cache_read: 80,
        cache_write: 15,
        cost: Some(0.25),
        ..Default::default()
    }));
    log.append_event(&AgentEvent::Done);
    log.flush();

    assert_eq!(
        load_usage(log.path()),
        Some(crate::agent_protocol::AgentUsage {
            input: 300,
            output: 50,
            cache_read: 120,
            cache_write: 25,
            cost: Some(0.375),
            ..Default::default()
        })
    );
    let messages = load(log.path());
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[1].text, "answer");
    assert_eq!(messages[3].text, "another answer");
    assert!(messages.iter().all(|message| !message.streaming));
    // Replaying is read-only and never adds the deltas a second time.
    assert_eq!(
        load_usage(log.path()),
        Some(crate::agent_protocol::AgentUsage {
            input: 300,
            output: 50,
            cache_read: 120,
            cache_write: 25,
            cost: Some(0.375),
            ..Default::default()
        })
    );

    let path = log.path().to_path_buf();
    drop(log);
    fs::remove_file(path).unwrap();
}

#[test]
fn usage_replay_preserves_unknown_cost() {
    for costs in [[Some(0.25), None, Some(0.5)], [None, Some(0.25), Some(0.5)]] {
        let mut log = temp_log("usage-unknown-cost", MAX_FILE_BYTES);
        for cost in costs {
            log.append_event(&AgentEvent::Usage(crate::agent_protocol::AgentUsage {
                input: 10,
                output: 2,
                cache_read: 3,
                cache_write: 4,
                cost,
                ..Default::default()
            }));
        }
        log.flush();
        assert_eq!(
            load_usage(log.path()),
            Some(crate::agent_protocol::AgentUsage {
                input: 30,
                output: 6,
                cache_read: 9,
                cache_write: 12,
                cost: None,
                ..Default::default()
            })
        );
        let path = log.path().to_path_buf();
        drop(log);
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn usage_replay_skips_corrupt_lines_and_absent_usage() {
    let mut log = temp_log("usage-corrupt", MAX_FILE_BYTES);
    assert_eq!(load_usage(log.path()), None);
    log.append_user("hello");
    log.flush();
    assert_eq!(load_usage(log.path()), None);

    let usage = crate::agent_protocol::AgentUsage {
        input: 15,
        output: 5,
        cache_read: 2,
        cache_write: 1,
        cost: Some(0.0),
        ..Default::default()
    };
    let entry = serde_json::to_string(&Entry::Event {
        at_ms: None,
        event: AgentEvent::Usage(usage),
    })
    .unwrap();
    fs::write(
        log.path(),
        format!("not json\n\n{entry}\n{{\"t\":\"event\",\"event\":null}}\n{entry}\n{{"),
    )
    .unwrap();
    assert_eq!(
        load_usage(log.path()),
        Some(crate::agent_protocol::AgentUsage {
            input: 30,
            output: 10,
            cache_read: 4,
            cache_write: 2,
            cost: Some(0.0),
            ..Default::default()
        })
    );
    assert!(load(log.path()).is_empty());

    let path = log.path().to_path_buf();
    drop(log);
    fs::remove_file(path).unwrap();
}

#[test]
fn transcript_snapshot_excludes_later_appends_and_keeps_complete_boundary_lines() {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(b"old\nretained\nlater\n").unwrap();
    file.rewind().unwrap();
    assert_eq!(read_snapshot(&mut file, 4, 12).unwrap(), "old\n");
    assert_eq!(read_snapshot(&mut file, 13, 9).unwrap(), "retained\n");
    assert_eq!(read_snapshot(&mut file, 13, 10).unwrap(), "retained\n");
    assert_eq!(read_snapshot(&mut file, 13, 8).unwrap(), "");
}

#[test]
fn usage_replay_uses_the_transcript_read_bound() {
    let log = temp_log("usage-bounded", MAX_FILE_BYTES);
    let usage = crate::agent_protocol::AgentUsage {
        input: 10,
        output: 2,
        cache_read: 3,
        cache_write: 4,
        cost: Some(0.125),
        ..Default::default()
    };
    let entry = serde_json::to_string(&Entry::Event {
        at_ms: None,
        event: AgentEvent::Usage(usage.clone()),
    })
    .unwrap();
    let mut file = File::create(log.path()).unwrap();
    writeln!(file, "{entry}").unwrap();
    // A sparse oversized line puts the first usage outside the read window.
    file.seek(SeekFrom::Start(MAX_FILE_BYTES + 1024)).unwrap();
    writeln!(file).unwrap();
    writeln!(file, "{entry}").unwrap();
    writeln!(
        file,
        "{}",
        serde_json::to_string(&Entry::User {
            at_ms: None,
            text: "retained".into(),
        })
        .unwrap()
    )
    .unwrap();
    drop(file);

    assert_eq!(load_usage(log.path()), Some(usage));
    let messages = load(log.path());
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].text, "retained");
    let path = log.path().to_path_buf();
    drop(log);
    fs::remove_file(path).unwrap();
}

#[test]
fn queued_writes_keep_per_conversation_order() {
    let mut first = temp_log("order-first", MAX_FILE_BYTES);
    let mut second = temp_log("order-second", MAX_FILE_BYTES);
    first.append_event(&AgentEvent::Text("one".into()));
    second.append_event(&AgentEvent::Text("other".into()));
    first.append_event(&AgentEvent::Text(" two".into()));
    first.flush();

    let first_messages = load(first.path());
    assert_eq!(first_messages.len(), 1);
    assert_eq!(first_messages[0].text, "one two");
    let second_messages = load(second.path());
    assert_eq!(second_messages.len(), 1);
    assert_eq!(second_messages[0].text, "other");

    let first_path = first.path().to_path_buf();
    let second_path = second.path().to_path_buf();
    drop(first);
    drop(second);
    let _ = fs::remove_file(first_path);
    let _ = fs::remove_file(second_path);
}

#[test]
fn running_tools_are_not_left_spinning() {
    let mut log = temp_log("running", MAX_FILE_BYTES);
    log.append_event(&AgentEvent::ToolStart {
        id: Some("t1".into()),
        name: "read".into(),
        input: "".into(),
    });
    let name = crate::agent_protocol::subagent_tool::NAME.to_owned();
    log.append_event(&AgentEvent::ToolStart {
        id: Some("t2".into()),
        name: name.clone(),
        input: "".into(),
    });
    log.append_event(&AgentEvent::ToolEnd {
        id: Some("t2".into()),
        name: name.clone(),
        output: "Started Explorer (task ID: child).".into(),
        failed: false,
    });
    log.append_event(&AgentEvent::ToolUpdate {
        id: Some("t2".into()),
        name,
        output: "Transitory preview".into(),
    });
    log.append_event(&AgentEvent::Subagents {
        tool_id: "t2".into(),
        workers: vec![crate::subagent_chat::Worker {
            id: "child".into(),
            title: "Explorer".into(),
            status: "running".into(),
            detached: false,
            activity: None,
            transcript: Some(PathBuf::from("child.jsonl")),
            result: None,
        }],
    });
    log.append_event(&AgentEvent::ToolEnd {
        id: Some("t3".into()),
        name: "task".into(),
        output: "Spawned agent `Detached`".into(),
        failed: false,
    });
    log.flush();
    let messages = load(log.path());
    let launch = messages[2].tool.as_ref().unwrap();
    assert_eq!(launch.state, ToolState::Completed);
    assert_eq!(launch.workers[0].status_label(), "Interrupted");
    assert_eq!(messages[0].tool.as_ref().unwrap().state, ToolState::Unknown);
    let worker_tool = messages[1].tool.as_ref().unwrap();
    assert_eq!(worker_tool.state, ToolState::Unknown);
    assert!(worker_tool.output.is_empty());
    assert_eq!(worker_tool.workers[0].status_label(), "Interrupted");
    assert_eq!(
        worker_tool.workers[0].transcript.as_deref(),
        Some(Path::new("child.jsonl"))
    );
    let path = log.path().to_path_buf();
    drop(log);
    let _ = fs::remove_file(path);
}

#[test]
fn rotated_turn_restores_workers_and_searches_across_the_boundary() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("pane");
    let path = dir.join("default.jsonl");
    let mut log = Log::at_path(path.clone(), MAX_FILE_BYTES);
    log.append_user_at("explore the project", Some(100));
    let workers = |status: &str| AgentEvent::Subagents {
        tool_id: "launch".into(),
        workers: (0..7)
            .map(|i| crate::subagent_chat::Worker {
                id: format!("worker{i}"),
                title: format!("Worker {i}"),
                status: status.into(),
                detached: false,
                transcript: Some(PathBuf::from(format!("worker{i}.jsonl"))),
                activity: None,
                result: (status == "completed").then(|| format!("report {i}")),
            })
            .collect(),
    };
    log.append_event(&workers("running"));
    log.append_event(&AgentEvent::ToolEnd {
        id: Some("launch".into()),
        name: "task".into(),
        output: String::new(),
        failed: false,
    });
    log.append_event(&AgentEvent::Text("Seven reports ".into()));
    log.flush();
    drop(log);
    fs::rename(&path, path.with_extension("jsonl.1")).unwrap();
    let interrupted = restore(&path);
    assert_eq!(
        interrupted.recovery.turn.as_deref(),
        Some("explore the project")
    );
    let (hit, failed) = MessageSearch::new("explore the project").search_panes(
        root.path(),
        &["pane".into()],
        || false,
    );
    assert!(!failed && hit.is_some());
    assert!(
        crate::subagent_chat::rows(&interrupted.messages)
            .iter()
            .all(|row| row.worker.status_label() == "Interrupted")
    );
    let mut log = Log::at_path(path.clone(), MAX_FILE_BYTES);
    log.append_event(&workers("completed"));
    log.append_event(&AgentEvent::Text("are ready.".into()));
    log.append_event_at(&AgentEvent::Done, Some(1100));
    log.flush();
    let restored = restore(&path);
    assert!(restored.recovery.is_empty());
    assert_eq!(restored.messages[0].text, "explore the project");
    assert_eq!(restored.messages[1].worked_ms, Some(1000));
    assert_eq!(
        restored.messages.last().unwrap().text,
        "Seven reports are ready."
    );
    let rows = crate::subagent_chat::rows(&restored.messages);
    assert_eq!(rows.len(), 7);
    assert!(
        rows.iter()
            .all(|row| row.worker.status_label() == "Completed")
    );
    assert_eq!(rows[6].result, Some("report 6"));
    for query in ["explore the project", "reports are ready"] {
        let (hit, failed) =
            MessageSearch::new(query).search_panes(root.path(), &["pane".into()], || false);
        assert!(!failed && hit.is_some());
    }
}

#[test]
fn large_logs_rotate_and_keep_complete_lines() {
    let mut log = temp_log("rotate", 300);
    for index in 0..20 {
        log.append_event(&AgentEvent::Text(format!("line {index}")));
    }
    log.flush();
    let rotated = log.path().with_extension("jsonl.1");
    assert!(rotated.exists(), "expected the first generation to rotate");
    let current = load(log.path());
    assert!(!current.is_empty());
    assert!(fs::metadata(log.path()).unwrap().len() <= 300);
    let path = log.path().to_path_buf();
    drop(log);
    let _ = fs::remove_file(path);
    let _ = fs::remove_file(rotated);
}

#[test]
fn conversation_keys_are_filesystem_safe() {
    let model = AgentModel {
        provider: "google/antigravity".into(),
        id: "gemini:3.1".into(),
        backend: ModelBackend::Shob,
    };
    let key = conversation_key(Some(&model));
    assert_eq!(key, "shob_google_antigravity_gemini_3.1");
    assert_eq!(conversation_key(None), "default");
    let embedded = AgentModel {
        backend: ModelBackend::Embedded,
        ..model
    };
    assert_eq!(
        conversation_key(Some(&embedded)),
        "embedded_google_antigravity_gemini_3.1"
    );
    assert_eq!(
        legacy_conversation_key(Some(&embedded)),
        "embedded_google_antigravity_gemini_3.1"
    );
}

#[test]
fn capped_text_respects_utf8_boundaries() {
    let text = "α".repeat(100);
    let capped = capped(&text, 10);
    assert!(capped.starts_with("ααααα"));
    assert!(capped.ends_with("(truncated)"));
}

#[test]
fn projection_caps_tool_results_without_changing_live_payload() {
    let event = AgentEvent::ToolEnd {
        id: Some("call".into()),
        name: "bash".into(),
        output: "α".repeat(2 * 1024 * 1024),
        failed: true,
    };
    let projected = project_event(&event);
    assert!(
        matches!(&event, AgentEvent::ToolEnd { output, .. } if output.len() == 4 * 1024 * 1024)
    );
    assert!(
        matches!(&projected, AgentEvent::ToolEnd { id, name, output, failed }
            if id.as_deref() == Some("call") && name == "bash" && *failed &&
                output.len() < MAX_ENTRY_BYTES + 32 && output.ends_with("(truncated)"))
    );
    assert!(matches!(project_event(&AgentEvent::Done), AgentEvent::Done));
    assert!(
        matches!(project_event(&AgentEvent::Error("error".into())), AgentEvent::Error(text) if text == "error")
    );
}

#[test]
fn stalled_history_writer_reports_backpressure_without_waiting() {
    let (sender, receiver) = mpsc::sync_channel(1);
    let bytes = Arc::new(AtomicUsize::new(0));
    let mut log = Log {
        path: PathBuf::from("stalled-history"),
        max_bytes: MAX_FILE_BYTES,
        writer: Writer {
            sender,
            bytes: Arc::clone(&bytes),
        },
        error: Arc::new(Mutex::new(None)),
    };
    log.append_event(&AgentEvent::Text("accepted".into()));
    let charged = bytes.load(Ordering::Relaxed);
    assert!(charged > 0);
    let start = std::time::Instant::now();
    log.append_event(&AgentEvent::Done);
    assert!(start.elapsed() < std::time::Duration::from_millis(50));
    assert!(log.take_error().unwrap().contains("queue is full"));
    assert!(log.take_error().is_none());
    assert_eq!(bytes.load(Ordering::Relaxed), charged);
    drop(receiver.recv().unwrap());
    assert_eq!(bytes.load(Ordering::Relaxed), 0);
    drop(receiver);
    log.append_user("disconnected");
    assert!(log.take_error().unwrap().contains("writer stopped"));
    assert_eq!(bytes.load(Ordering::Relaxed), 0);
}

#[test]
fn history_byte_budget_and_disk_errors_are_observable() {
    let (sender, receiver) = mpsc::sync_channel(MAX_QUEUED_ENTRIES);
    let bytes = Arc::new(AtomicUsize::new(0));
    let mut log = Log {
        path: PathBuf::from("byte-budget"),
        max_bytes: MAX_FILE_BYTES,
        writer: Writer {
            sender,
            bytes: Arc::clone(&bytes),
        },
        error: Arc::new(Mutex::new(None)),
    };
    let event = AgentEvent::Text("x".repeat(MAX_ENTRY_BYTES));
    for _ in 0..MAX_QUEUED_ENTRIES {
        log.append_event(&event);
    }
    assert!(bytes.load(Ordering::Relaxed) <= MAX_QUEUED_BYTES);
    assert!(log.take_error().unwrap().contains("queue is full"));
    drop(receiver);
    assert_eq!(bytes.load(Ordering::Relaxed), 0);

    let file = std::env::temp_dir().join(paths::uid("history-error"));
    fs::write(&file, "not a directory").unwrap();
    let mut failed = Log::at_path(file.join("history.jsonl"), MAX_FILE_BYTES);
    failed.append_user("hello");
    failed.flush();
    assert!(failed.take_error().unwrap().contains("Failed to append"));
    drop(failed);
    fs::remove_file(file).unwrap();
}

#[test]
#[ignore = "manual warmed-file transcript restore benchmark"]
fn transcript_replay_benchmark() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history.jsonl");
    eprintln!(
        "inline bytes: message={} tool={} stream={} pointer={}",
        size_of::<ChatMessage>(),
        size_of::<crate::ChatTool>(),
        size_of::<crate::StreamView>(),
        size_of::<Arc<ChatMessage>>(),
    );
    for (name, deltas) in [("rows", 0), ("answers", 1), ("fragmented", 32)] {
        let mut data = Vec::new();
        let mut append = |entry: Entry| {
            serde_json::to_writer(&mut data, &entry).unwrap();
            data.push(b'\n');
        };
        if deltas == 0 {
            for _ in 0..8192 {
                append(Entry::Local {
                    role: ChatRole::Status,
                    text: "x".repeat(128),
                });
            }
        } else {
            for _ in 0..256 {
                append(Entry::User {
                    text: "prompt".into(),
                    at_ms: Some(1),
                });
                for _ in 0..deltas {
                    append(Entry::Event {
                        event: AgentEvent::Text("x".repeat(4096 / deltas)),
                        at_ms: Some(2),
                    });
                }
                append(Entry::Event {
                    event: AgentEvent::Done,
                    at_ms: Some(3),
                });
            }
        }
        assert!(data.len() as u64 <= MAX_FILE_BYTES);
        fs::write(&path, &data).unwrap();
        let messages = load(&path);
        assert_eq!(messages.len(), if deltas == 0 { 8192 } else { 512 });
        let tails: usize = messages
            .iter()
            .filter_map(|m| m.stream.as_ref())
            .map(|v| v.tail.len())
            .sum();
        let canonical: usize = messages.iter().map(|m| m.text.len()).sum();
        assert_eq!(
            canonical,
            1024 * 1024 + if deltas == 0 { 0 } else { 256 * 6 }
        );
        drop(messages);

        let mut samples = [0; 21];
        for sample in &mut samples {
            let start = std::time::Instant::now();
            let result = std::hint::black_box(restore(&path));
            *sample = start.elapsed().as_micros();
            drop(result);
        }
        samples.sort_unstable();
        eprintln!(
            "{name} file={} text={canonical} retained_tail={tails} bytes; restore n=21 p50={}us p95={}us",
            data.len(),
            samples[10],
            samples[19],
        );
    }
}

#[test]
#[ignore = "manual transcript projection cost comparison"]
fn transcript_projection_benchmark() {
    let event = AgentEvent::ToolUpdate {
        id: Some("bench".into()),
        name: "bash".into(),
        output: "x".repeat(1024 * 1024),
    };
    let start = std::time::Instant::now();
    for _ in 0..1000 {
        std::hint::black_box(project_event(std::hint::black_box(&event)));
    }
    let capped = start.elapsed();
    let start = std::time::Instant::now();
    for _ in 0..1000 {
        std::hint::black_box(std::hint::black_box(&event).clone());
    }
    eprintln!(
        "transcript projection: capped={capped:?}, full_clone={:?}, retained_prefix_limit={MAX_ENTRY_BYTES}",
        start.elapsed()
    );
}

#[test]
fn worked_duration_covers_submission_through_completion_and_survives_replay() {
    let mut log = temp_log("worked-duration", MAX_FILE_BYTES);
    log.append_user_at("with tools", Some(1_000));
    log.append_event_at(&AgentEvent::Thinking("checking".into()), Some(1_100));
    log.append_event_at(&AgentEvent::Thinking(" λ".into()), Some(1_200));
    log.append_event_at(
        &AgentEvent::ToolStart {
            id: Some("read".into()),
            name: "read".into(),
            input: "{}".into(),
        },
        Some(2_000),
    );
    log.append_event_at(
        &AgentEvent::ToolEnd {
            id: Some("read".into()),
            name: "read".into(),
            output: "ok".into(),
            failed: false,
        },
        Some(3_000),
    );
    log.append_event_at(&AgentEvent::Text("a long answer".into()), Some(5_000));
    log.append_event_at(&AgentEvent::Done, Some(61_500));
    log.append_event_at(&AgentEvent::Closed, Some(90_000));
    log.append_user_at("text only", Some(100_000));
    log.append_event_at(&AgentEvent::Text("answer".into()), Some(100_100));
    log.append_event_at(&AgentEvent::Closed, Some(101_500));
    log.append_user_at("legacy", None);
    log.append_event_at(&AgentEvent::Text("old answer".into()), None);
    log.append_event_at(&AgentEvent::Done, None);
    log.flush();
    let messages = load(log.path());
    assert!(
        messages
            .iter()
            .all(|m| !m.streaming && m.stream.is_none() && m.markdown.get().is_none())
    );
    assert_eq!(messages[1].text, "checking λ");
    assert_eq!(messages[1].source_timestamp, Some(1_100));
    assert_eq!(messages[1].worked_ms, Some(60_500));
    assert_eq!(messages[1].worked_end, 4);
    assert_eq!(messages[1].worked_answer, Some(3));
    assert_eq!(messages[3].worked_ms, None);
    assert_eq!(messages[5].worked_ms, Some(1_500));
    assert_eq!(messages[7].worked_ms, None);
    assert_eq!(messages[7].worked_end, 8);
    assert_eq!(messages[7].worked_answer, Some(7));
    assert_eq!(
        messages
            .iter()
            .filter(|message| message.worked_ms.is_some())
            .count(),
        2
    );
    let mut live = vec![Arc::new(ChatMessage::new(ChatRole::User, "prompt".into()))];
    Arc::make_mut(&mut live[0]).source_timestamp = Some(1_000);
    crate::push_chat_event_at(&mut live, AgentEvent::Text("answer".into()), Some(5_000));
    assert!(
        live[1].stream.is_some(),
        "immediate events still publish a preview"
    );
    assert_eq!(live[1].worked_ms, None);
    let mut skewed = live.clone();
    assert_eq!(crate::finish_worked_turn(&mut skewed, Some(900)), Some(1));
    assert_eq!(skewed[1].worked_ms, None);
    assert_eq!(crate::finish_worked_turn(&mut live, Some(61_500)), Some(1));
    assert_eq!(live[1].worked_ms, messages[1].worked_ms);
    let path = log.path().to_path_buf();
    drop(log);
    let _ = fs::remove_file(path);
}
