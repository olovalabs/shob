#[test]
fn runtime_ui_advice_is_not_an_agent_failure_or_a_repeated_start_frame() {
    use super::{AgentEvent, decode_event};
    use crate::runtime_ui::Notice;
    use serde_json::json;

    let message = json!({"role":"custom","customType":"advisor","display":true,
        "details":{"notes":[{"advisor":"Reviewer","severity":"blocker","note":"Missing check"},
                            {"severity":"concern","note":"Timeout"}]}});
    assert!(decode_event(&json!({"type":"message_start","message":message})).is_empty());
    let events = decode_event(&json!({"type":"message_end","message":message}));
    assert!(matches!(&events[..],
        [AgentEvent::Notice(Notice::Blocker, first), AgentEvent::Notice(Notice::Concern, second)]
        if first == "Reviewer: Missing check" && second == "Timeout"));
    let rules =
        decode_event(&json!({"type":"ttsr_triggered","rules":[{"name":"rule","content":"body"}]}));
    assert!(matches!(&rules[..], [AgentEvent::Notice(Notice::Rule, text)] if text == "rule\nbody"));
}

#[test]
fn automatic_approval_only_covers_existing_workspace_files() {
    let base = std::env::temp_dir().join(format!("shob-permissions-{}", std::process::id()));
    let workspace = base.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("file"), "test").unwrap();
    std::fs::write(base.join("outside"), "test").unwrap();
    let args = |path: &str| serde_json::json!({"path": path});
    assert!(super::workspace_edit("edit", &args("file"), &workspace));
    assert!(super::workspace_edit("write", &args("file"), &workspace));
    assert!(!super::workspace_edit(
        "ast_edit",
        &args("file"),
        &workspace
    ));
    assert!(!super::workspace_edit("bash", &args("file"), &workspace));
    assert!(!super::workspace_edit("write", &args("new"), &workspace));
    assert!(!super::workspace_edit(
        "edit",
        &args("../outside"),
        &workspace
    ));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(base.join("outside"), workspace.join("link")).unwrap();
        assert!(!super::workspace_edit("edit", &args("link"), &workspace));
    }
    std::fs::remove_dir_all(base).unwrap();
}
#[test]
fn browser_mentions_choose_native_or_installed_fallback_and_enrich_context() {
    let installed = std::path::Path::new("installed-agent-browser");
    for prompt in [
        "@browser open example.com",
        "Please use @browser, then summarize.",
    ] {
        assert_eq!(
            super::browser_prompt(prompt, None, false).unwrap_err(),
            crate::browser::INSTALL_REQUIRED,
        );
        let (prepared, context) = super::prepare_prompt(
            prompt,
            Some(format!("Prior conversation\n{prompt}")),
            Some(installed),
            false,
            None,
        )
        .unwrap();
        assert!(prepared.starts_with(prompt));
        assert!(prepared.contains("installed-agent-browser"));
        assert_eq!(context.unwrap(), format!("Prior conversation\n{prepared}"));
    }
    for prompt in ["@browser open example.com", "  @browser\nInspect the page."] {
        let (prepared, context) = super::prepare_prompt(
            prompt,
            Some(format!("Prior conversation\n{prompt}")),
            None,
            true,
            None,
        )
        .unwrap();
        assert!(prepared.starts_with(prompt));
        assert!(prepared.contains("preview_browser"));
        assert!(!prepared.contains("Settings"));
        assert_eq!(context.unwrap(), format!("Prior conversation\n{prepared}"));
    }
    let skill = "<skill>Use @browser.</skill>";
    let (prepared, context) = super::prepare_prompt(
        "/skill:review",
        Some(format!("Prior conversation\n{skill}")),
        None,
        false,
        Some(skill),
    )
    .unwrap();
    assert_eq!(prepared, skill);
    assert_eq!(context.unwrap(), format!("Prior conversation\n{skill}"));

    for prompt in [
        "hello",
        "user@browser.com",
        "@browser-extension",
        "@browser2",
    ] {
        for native in [true, false] {
            assert_eq!(super::browser_prompt(prompt, None, native).unwrap(), prompt);
        }
    }
    for prompt in [
        "Open a page with @browser.",
        "/project/path/@browser.png",
        r#""/project/path/file @browser bar.png""#,
    ] {
        assert_eq!(super::browser_prompt(prompt, None, true).unwrap(), prompt);
    }
}
use super::*;
use serde_json::json;

#[test]
fn subagent_rpc_keeps_parallel_workers_distinct_and_routes_positioned_updates() {
    let mut messages = Vec::new();
    let mut send = |record| {
        for event in decode_event(&record) {
            crate::push_chat_event(&mut messages, event);
        }
    };
    send(json!({"type":"tool_execution_start","toolName":"subagent","toolCallId":"a"}));
    send(
        json!({"type":"tool_execution_update","toolName":"subagent","toolCallId":"a",
        "partialResult":{"details":{"results":[
            {"agent":"scout","status":"running","messages":[]},
            {"agent":"scout","status":"pending","messages":[]}
        ]}}}),
    );
    send(
        json!({"type":"tool_execution_end","toolName":"subagent","toolCallId":"a",
        "result":{"details":{"results":[
            {"agent":"scout","status":"completed","messages":[{"role":"assistant","content":"first"}]},
            {"agent":"scout","status":"completed","messages":[{"role":"assistant","content":"second"}]}
        ]}}}),
    );
    let rows = crate::subagent_chat::rows(&messages);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].result, Some("first"));
    assert_eq!(rows[1].result, Some("second"));
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].tool.as_ref().unwrap().state,
        crate::ToolState::Completed
    );

    let events = decode_event(&json!({
        "type":"tool_execution_update","toolName":"subagent","toolCallId":"b",
        "partialResult":{"content":[{"text":"Explorer (turn 2)\n…text"}],
            "details":{"previewTurn":2,"previewBytes":2052}}
    }));
    assert!(
        matches!(&events[..], [AgentEvent::WorkerProgress { tool_id, output, position: (2, 2052) }]
        if tool_id == "b" && output.ends_with("…text"))
    );
}

#[test]
fn rpc_tool_diff_preserves_applied_files_without_echoing_snapshots() {
    let mut record = json!({
        "type": "tool_execution_end", "toolName": "apply_patch", "toolCallId": "call",
        "result": {"details": {
            "diff": "combined, without file boundaries",
            "perFileResults": [
                {"path": "new.rs", "sourcePath": "old.rs", "diff": "-2|old\n+2|new", "oldText": "private"},
                {"path": "failed.rs", "isError": true, "diff": "+1|not written"},
                {"path": "b.txt", "diff": "@@ -0,0 +1 @@\n+yes", "newText": "private"}
            ]
        }}
    });
    let events = decode_event(&record);
    let [
        AgentEvent::ToolDiff { tool_id, files },
        AgentEvent::ToolEnd { output, .. },
    ] = events.as_slice()
    else {
        panic!("unexpected events: {events:?}");
    };
    assert_eq!(tool_id, "call");
    assert_eq!(
        files,
        &[
            ("new.rs".into(), "-2|old\n+2|new".into()),
            ("b.txt".into(), "@@ -0,0 +1 @@\n+yes".into())
        ]
    );
    assert!(output.is_empty());

    record["isError"] = json!(true);
    assert!(matches!(
        decode_event(&record).as_slice(),
        [AgentEvent::ToolEnd { failed: true, .. }]
    ));
}

#[test]
fn rpc_tool_diff_bounds_multibyte_changes_and_keeps_result_text() {
    for (name, details, path) in [
        ("edit", json!({"diff": "+1|hello"}), ""),
        (
            "write",
            json!({"resolvedPath": "/tmp/a", "diff": "+1|hello"}),
            "/tmp/a",
        ),
        ("patch", json!({"path": "a", "diff": "+1|hello"}), "a"),
    ] {
        let mut record = json!({
            "type": "tool_execution_end", "toolName": name, "toolCallId": "a",
            "result": {"content": [{"text": "done"}], "details": details}
        });
        assert!(matches!(
            decode_event(&record).as_slice(),
            [AgentEvent::ToolDiff { files, .. }, AgentEvent::ToolEnd { output, .. }]
                if files == &[(path.to_owned(), "+1|hello".to_owned())] && output == "done"
        ));
        record["result"]["details"]["diff"] = json!(format!("+1|{}", "界".repeat(30_000)));
        let events = decode_event(&record);
        let AgentEvent::ToolDiff { files, .. } = &events[0] else {
            panic!("expected a truncated diff");
        };
        let diff = &files[0].1;
        assert!(diff.len() <= 64 * 1024 && diff.ends_with("\n… (truncated)"));
        assert!(events[0].queued_bytes() >= diff.len() + path.len());
    }
}

#[test]
fn rpc_tool_diff_marks_omitted_files_instead_of_claiming_a_complete_patch() {
    let files = (0..=crate::chat_diff::MAX_FILES)
        .map(|i| json!({"path": format!("{i}.rs"), "diff": "+1|hello"}))
        .collect::<Vec<_>>();
    let events = decode_event(&json!({
        "type": "tool_execution_end", "toolName": "edit", "toolCallId": "a",
        "result": {"details": {"perFileResults": files}}
    }));
    let AgentEvent::ToolDiff { files, .. } = &events[0] else {
        panic!("expected a multi-file diff");
    };
    assert_eq!(files.len(), crate::chat_diff::MAX_FILES);
    assert!(files.last().unwrap().1.ends_with("\n… (truncated)"));
}

#[test]
fn only_settled_or_handled_prompts_complete() {
    let report = format!("{}界", "a".repeat(65535));
    assert!(
        matches!(&decode_event(&json!({"type":"command_output","text":report}))[..],
        [AgentEvent::Status(text)] if text.starts_with(&report[..65535]) && text.ends_with("64 KiB]"))
    );
    assert!(decode_event(&json!({"type":"agent_end"})).is_empty());
    assert!(matches!(
        &decode_event(&json!({"type":"agent_settled"}))[..],
        [AgentEvent::Done]
    ));
    assert!(matches!(
        &decode_event(
            &json!({"type":"response","command":"prompt","success":true,"data":{"disposition":"handled"}})
        )[..],
        [AgentEvent::Done]
    ));
    assert!(matches!(
        &decode_event(&json!({"type":"response","command":"prompt","success":false,"error":"bad"}))
            [..],
        [AgentEvent::Error(_), AgentEvent::Done]
    ));
}

#[test]
fn a_settled_turn_closes_its_browser_channel_without_closing_the_bridge() {
    let cwd = tempfile::tempdir().unwrap();
    let mut bridge = AgentBridge::spawn_model(cwd.path(), None).unwrap();
    let (first, first_receiver) = smol::channel::bounded(1);
    bridge.set_browser_sender(Some(first));

    bridge.apply_polled_events(vec![AgentEvent::Text("in progress".into())]);
    assert!(!first_receiver.is_closed());
    bridge.apply_polled_events(vec![AgentEvent::Done]);
    assert!(first_receiver.is_closed());
    assert!(!bridge.has_browser_sender());

    let (next, next_receiver) = smol::channel::bounded(1);
    bridge.set_browser_sender(Some(next));
    assert!(!next_receiver.is_closed());
    assert!(bridge.has_browser_sender());
}

#[test]
fn full_and_delta_message_updates_apply_only_the_increment() {
    // Delta projection (`messageUpdates: "delta"`).
    let delta = json!({
        "type": "message_update",
        "message": {"role": "assistant"},
        "assistantMessageEvent": {"type": "text_delta", "delta": "abc"}
    });
    assert!(matches!(
        decode_message_update(&delta),
        Some(AgentEvent::Text(text)) if text == "abc"
    ));

    // Older/full projection: the accumulated message and partial are also
    // present. Re-applying them would duplicate the stream, so only the
    // increment is consumed.
    let full = json!({
        "type": "message_update",
        "message": {"role": "assistant", "content": [{"type": "text", "text": "abcdef"}]},
        "assistantMessageEvent": {
            "type": "text_delta",
            "delta": "def",
            "partial": {"role": "assistant", "content": [{"type": "text", "text": "abcdef"}]}
        }
    });
    assert!(matches!(
        decode_message_update(&full),
        Some(AgentEvent::Text(text)) if text == "def"
    ));

    let thinking = json!({
        "type": "message_update",
        "message": {"role": "assistant"},
        "assistantMessageEvent": {"type": "thinking_delta", "delta": "hmm"}
    });
    assert!(matches!(
        decode_message_update(&thinking),
        Some(AgentEvent::Thinking(text)) if text == "hmm"
    ));
}

#[test]
fn coalescing_merges_deltas_and_keeps_structural_events() {
    let out = coalesce_events(vec![
        AgentEvent::Text("a".into()),
        AgentEvent::Text("b".into()),
        AgentEvent::Thinking("c".into()),
        AgentEvent::Thinking("d".into()),
        AgentEvent::ToolStart {
            id: Some("t".into()),
            name: "bash".into(),
            input: "{}".into(),
        },
        AgentEvent::ToolUpdate {
            id: Some("t".into()),
            name: "bash".into(),
            output: "1".into(),
        },
        AgentEvent::ToolUpdate {
            id: Some("t".into()),
            name: "bash".into(),
            output: "12".into(),
        },
        AgentEvent::ToolEnd {
            id: Some("t".into()),
            name: "bash".into(),
            output: "12".into(),
            failed: false,
        },
        AgentEvent::Done,
    ]);
    assert_eq!(out.len(), 6);
    assert!(matches!(&out[0], AgentEvent::Text(text) if text == "ab"));
    assert!(matches!(&out[1], AgentEvent::Thinking(text) if text == "cd"));
    assert!(matches!(&out[2], AgentEvent::ToolStart { .. }));
    // Only the newest cumulative snapshot survives.
    assert!(matches!(&out[3], AgentEvent::ToolUpdate { output, .. } if output == "12"));
    assert!(matches!(&out[4], AgentEvent::ToolEnd { .. }));
    assert!(matches!(&out[5], AgentEvent::Done));
}

#[test]
fn coalescing_does_not_cross_structural_events_or_the_entry_cap() {
    let out = coalesce_events(vec![
        AgentEvent::Text("a".into()),
        AgentEvent::Status("s".into()),
        AgentEvent::Text("b".into()),
    ]);
    assert_eq!(out.len(), 3);

    let half = "x".repeat(COALESCE_TEXT_LIMIT / 2 + 1);
    let out = coalesce_events(vec![AgentEvent::Text(half.clone()), AgentEvent::Text(half)]);
    assert_eq!(out.len(), 2, "merged text must stay under the entry cap");

    let child = |id: &str, event| AgentEvent::WorkerEvent {
        id: id.into(),
        event: Box::new(event),
    };
    let update = |value: &str| AgentEvent::ToolUpdate {
        id: Some("shell".into()),
        name: "bash".into(),
        output: value.into(),
    };
    let out = coalesce_events(vec![
        child("a", AgentEvent::Text("a".into())),
        child("a", AgentEvent::Text("b".into())),
        child("b", AgentEvent::Text("c".into())),
        child("a", update("1")),
        child("b", update("2")),
        update("parent"),
        child("a", update("12")),
    ]);
    assert_eq!(out.len(), 5);
    assert!(matches!(&out[0], AgentEvent::WorkerEvent { event, .. }
        if matches!(event.as_ref(), AgentEvent::Text(text) if text == "ab")));
    assert!(matches!(&out[2], AgentEvent::WorkerEvent { id, .. } if id == "b"));
    assert!(matches!(&out[3], AgentEvent::ToolUpdate { output, .. } if output == "parent"));
    assert!(matches!(&out[4], AgentEvent::WorkerEvent { event, .. }
        if matches!(event.as_ref(), AgentEvent::ToolUpdate { output, .. } if output == "12")));
}

#[test]
fn unidentified_snapshots_and_structural_boundaries_are_lossless() {
    let update = |id: Option<&str>, output: &str| AgentEvent::ToolUpdate {
        id: id.map(str::to_owned),
        name: "bash".into(),
        output: output.into(),
    };
    let out = coalesce_events(vec![
        update(None, "first"),
        update(None, "second"),
        update(Some("a"), "old"),
        update(Some("b"), "peer"),
        update(Some("a"), "latest"),
        AgentEvent::Error("boundary".into()),
        update(Some("a"), "after"),
        AgentEvent::ToolEnd {
            id: Some("a".into()),
            name: "bash".into(),
            output: "final".into(),
            failed: false,
        },
        AgentEvent::Done,
    ]);
    let snapshots: Vec<_> = out
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolUpdate { output, .. } => Some(output.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(snapshots, ["first", "second", "peer", "latest", "after"]);
    assert!(matches!(&out[4], AgentEvent::Error(text) if text == "boundary"));
    assert!(matches!(&out[6], AgentEvent::ToolEnd { output, .. } if output == "final"));
    assert!(matches!(out.last(), Some(AgentEvent::Done)));
}

#[test]
fn interleaved_snapshots_keep_last_occurrence_order_at_scale() {
    let events = (0..4096)
        .map(|i| AgentEvent::ToolUpdate {
            id: Some((i % 256).to_string()),
            name: "grep".into(),
            output: i.to_string(),
        })
        .collect();
    let output = coalesce_events(events);
    assert_eq!(output.len(), 256);
    for (i, event) in output.iter().enumerate() {
        assert!(matches!(event, AgentEvent::ToolUpdate { output, .. }
            if output == &(3840 + i).to_string()));
    }
}

#[test]
fn rpc_glob_preserves_structured_paths_and_limits_without_rewriting_raw_output() {
    let mut record = json!({
        "type": "tool_execution_end", "toolName": "glob", "toolCallId": "call",
        "result": {
            "content": [{"text": "# src/\nmain.rs"}],
            "details": {
                "files": ["src/main.rs"], "fileCount": 1, "scopePath": "src",
                "resultLimitReached": 1, "cwd": "/workspace/project"
            }
        }
    });
    let events = decode_event(&record);
    assert!(matches!(
        events.as_slice(),
        [AgentEvent::ToolEnd { output, failed: false, .. }, AgentEvent::FileMatches { tool_id, matches }]
            if output == "# src/\nmain.rs" && tool_id == "call"
                && matches.summary() == "1 file · in src" && matches.status() == Some("Truncated")
    ));
    let restored: AgentEvent =
        serde_json::from_str(&serde_json::to_string(&events[1]).unwrap()).unwrap();
    assert!(
        matches!(restored, AgentEvent::FileMatches { matches, .. } if matches.status() == Some("Truncated"))
    );
    record["isError"] = json!(true);
    assert!(matches!(
        decode_event(&record).as_slice(),
        [AgentEvent::ToolEnd { failed: true, .. }]
    ));
}
