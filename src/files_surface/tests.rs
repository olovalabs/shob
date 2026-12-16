use super::*;

#[test]
fn indentation_follows_the_draft_before_language_defaults() {
    for (language, text, hard_tabs, width) in [
        ("rust", "fn main() {}", false, 4),
        ("rust", "fn main() {\n  run();\n}", false, 2),
        ("javascript", "if (ok) {\n    run();\n        \n}", false, 4),
        ("make", "all:\n", true, 4),
        ("json", "{\n\t\"key\": true\n}", true, 4),
    ] {
        let indent = editor_indent(language, text);
        assert_eq!((indent.hard_tabs, indent.tab_size), (hard_tabs, width));
    }
}

#[test]
fn tree_sorts_directories_first_and_expands_only_requested_directories() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "").unwrap();
    std::fs::write(dir.path().join(".hidden"), "").unwrap();
    std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
    let (rows, truncated) = tree(dir.path(), &BTreeSet::new()).unwrap();
    assert!(!truncated);
    assert_eq!(
        rows.iter().map(|e| e.path.as_path()).collect::<Vec<_>>(),
        [
            Path::new("src"),
            Path::new(".hidden"),
            Path::new("Cargo.toml")
        ]
    );
    let (rows, _) = tree(dir.path(), &BTreeSet::from([PathBuf::from("src")])).unwrap();
    assert_eq!(rows[1].path, Path::new("src/main.rs"));
    assert_eq!(rows[1].depth, 1);
    assert!(read_text(dir.path(), Path::new("src")).is_err());
    assert!(read_text(dir.path(), Path::new("../outside")).is_err());
}

#[test]
fn saves_preserve_text_and_reject_external_changes_binary_and_oversized_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = Path::new("file.rs");
    let original = "// original\r\nfn main() {}\r\n";
    std::fs::write(dir.path().join(path), original).unwrap();
    let edited = "// edited\r\nfn main() {}\r\n";
    save(dir.path(), path, original, edited).unwrap();
    assert_eq!(read_text(dir.path(), path).unwrap(), edited);
    assert!(
        save(dir.path(), path, original, "overwrite")
            .unwrap_err()
            .contains("changed on disk")
    );
    assert_eq!(read_text(dir.path(), path).unwrap(), edited);
    std::fs::write(dir.path().join(path), [0, 1]).unwrap();
    assert!(read_text(dir.path(), path).unwrap_err().contains("Binary"));
    std::fs::File::create(dir.path().join(path))
        .unwrap()
        .set_len(MAX_FILE_BYTES as u64 + 1)
        .unwrap();
    assert!(read_text(dir.path(), path).unwrap_err().contains("1 MiB"));
}

#[test]
fn git_status_and_operations_preserve_literal_paths_and_worktree_contents() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    run(root, &["init", "-q"]).unwrap();
    run(root, &["config", "user.name", "Test"]).unwrap();
    run(root, &["config", "user.email", "test@example.com"]).unwrap();
    let name = "[literal] file.txt";
    std::fs::write(root.join(name), "initial\n").unwrap();
    run(root, &["add", "--", name]).unwrap();
    let repo = repository(root).unwrap();
    assert!(repo.changes[0].staged);
    run(root, &["rm", "--cached", "--", name]).unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join(name)).unwrap(),
        "initial\n"
    );
    run(root, &["add", "--", name]).unwrap();
    run(root, &["commit", "-qm", "initial"]).unwrap();
    std::fs::write(root.join(name), "staged\n").unwrap();
    run(root, &["add", "--", name]).unwrap();
    std::fs::write(root.join(name), "working\n").unwrap();
    let repo = repository(root).unwrap();
    assert_eq!(repo.changes[0].path, Path::new(name));
    assert!(repo.changes[0].staged && repo.changes[0].unstaged);
    run(root, &["reset", "-q", "HEAD", "--", name]).unwrap();
    assert!(!repository(root).unwrap().changes[0].staged);
    assert_eq!(
        std::fs::read_to_string(root.join(name)).unwrap(),
        "working\n"
    );
    let renamed = parse_status("R  new name\0old name\0?? new\nfile\0").unwrap();
    assert_eq!(renamed.len(), 2);
    assert_eq!(renamed[1].path, Path::new("new\nfile"));
    assert!(parse_status("M  ../outside\0").is_err());
}

#[test]
fn remote_sync_targets_the_selected_branch_and_refuses_divergence() {
    let fixture = tempfile::tempdir().unwrap();
    let directory = fixture.path();
    run(directory, &["init", "--bare", "-qb", "main", "remote"]).unwrap();
    run(directory, &["init", "-qb", "main", "local"]).unwrap();
    let local = directory.join("local");
    let identity = |root: &Path| {
        run(root, &["config", "user.name", "Test"]).unwrap();
        run(root, &["config", "user.email", "test@example.com"]).unwrap();
    };
    let commit =
        |root: &Path, title: &str| run(root, &["commit", "--allow-empty", "-qm", title]).unwrap();
    let sha = |root: &Path| run(root, &["rev-parse", "HEAD"]).unwrap();
    let sync = |action, branch, tracking| {
        smol::block_on(sync_remote(&local, Some(branch), tracking, action))
    };
    identity(&local);
    commit(&local, "initial");
    run(&local, &["remote", "add", "origin", "../remote"]).unwrap();
    assert!(sync(RemoteAction::Push, "different", false).is_err());
    sync(RemoteAction::Push, "main", false).unwrap();
    assert!(repository(&local).unwrap().has_upstream);

    run(directory, &["clone", "-q", "remote", "other"]).unwrap();
    let other = directory.join("other");
    identity(&other);
    commit(&other, "remote change");
    run(&other, &["push", "-q"]).unwrap();
    sync(RemoteAction::Fetch, "main", true).unwrap();
    sync(RemoteAction::Pull, "main", true).unwrap();
    assert_eq!(sha(&local), sha(&other));

    commit(&other, "another remote change");
    run(&other, &["push", "-q"]).unwrap();
    commit(&local, "local change");
    let local_sha = sha(&local);
    assert!(sync(RemoteAction::Pull, "main", true).is_err());
    assert!(sync(RemoteAction::Push, "main", true).is_err());
    assert_eq!(sha(&local), local_sha);
    assert_eq!(sha(&directory.join("remote")), sha(&other));
}

#[cfg(target_os = "linux")]
fn measure_files_editor(rows: usize, rust_tabs: bool) {
    use crate::SessionKind;
    use crate::resize_tests::{DrawFrame as _, TestAppContext, open_app};

    fn sample() -> [u64; 4] {
        let stats = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap();
        let kib = |name: &str| {
            stats
                .lines()
                .find_map(|line| {
                    line.strip_prefix(name)?
                        .split_whitespace()
                        .next()?
                        .parse::<u64>()
                        .ok()
                })
                .unwrap()
        };
        [
            kib("Pss:"),
            kib("Pss_Anon:"),
            kib("Pss_File:"),
            kib("Private_Clean:") + kib("Private_Dirty:"),
        ]
    }

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().to_path_buf();
    let (line, extension, tabs) = if rust_tabs {
        (
            "fn example() { let n = 1234; }\n".to_owned(),
            "rs",
            MAX_TABS,
        )
    } else {
        (" ".repeat(131_072 / rows - 1) + "\n", "txt", 1)
    };
    let mut source = line.repeat(rows);
    source.pop();
    for tab in 0..tabs {
        std::fs::write(root.join(format!("fixture{tab}.{extension}")), &source).unwrap();
    }
    let bytes = source.len();
    drop(source);
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    cx.update_window_entity(&state, |state, window, cx| {
        state.projects[0].path = root.clone();
        state.projects[0].sessions[0].kind = SessionKind::Agent;
        let chat = &mut state.pane_mut(1).unwrap().chat;
        chat.active = true;
        chat.workspace_override = Some(root);
        state.open_tool_panel(1, window, cx);
    });
    cx.draw_commands();
    cx.update_window_entity(&state, |state, window, cx| {
        state.open_files_surface(state.focused_pane_id.unwrap(), window, cx);
    });
    cx.run_until_parked();
    cx.draw_commands();
    assert!(cx.debug_bounds("files-workspace").is_some());
    let view = state.read_with(&cx, |state, _| {
        state
            .pane_ref(state.focused_pane_id.unwrap())
            .unwrap()
            .files_surface
            .as_ref()
            .unwrap()
            .0
            .clone()
    });
    let before = sample();
    let start = std::time::Instant::now();
    cx.update_window_entity(&view, |view, window, cx| {
        view.pending = (0..tabs)
            .map(|tab| SavedFile {
                path: format!("fixture{tab}.{extension}").into(),
                ..Default::default()
            })
            .collect();
        view.restore_next(window, cx);
    });
    cx.run_until_parked();
    cx.draw_commands();
    cx.run_until_parked();
    cx.draw_commands();
    let open_us = start.elapsed().as_micros();
    let input = view.read_with(&cx, |view, cx| {
        assert_eq!(view.editors.len(), tabs);
        if rust_tabs {
            assert_eq!(
                view.editors[0].input.read(cx).syntax_language().as_deref(),
                Some("rust")
            );
            assert!(
                view.editors[1..]
                    .iter()
                    .all(|e| e.input.read(cx).syntax_language().is_none())
            );
        }
        let input = view.editors[0].input.clone();
        assert_eq!(input.read(cx).text().len(), bytes);
        input
    });
    let mut samples = Vec::new();
    for step in 0..33 {
        let start = std::time::Instant::now();
        cx.update_window_entity(&input, |input, window, cx| {
            let row = (rows - 1 - (step % 2)) as u32;
            input.set_cursor_position(gpui_component::input::Position::new(row, 0), window, cx);
            assert_eq!(input.cursor_position().line, row);
        });
        cx.draw_commands();
        if step > 0 {
            samples.push(start.elapsed().as_micros());
        }
    }
    samples.sort_unstable();
    let after = sample();
    eprintln!(
        "files_editor rows={rows} before_kib={before:?} after_kib={after:?} open_us={open_us} eof_cursor_draw_p50_us={} p95_us={} samples=32 [pss,anon,file,private]",
        samples[15], samples[30]
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "run each editor benchmark alone in a fresh process"]
fn files_editor_memory_1024_rows() {
    measure_files_editor(1024, false);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "run each editor benchmark alone in a fresh process"]
fn files_editor_memory_rust_tabs() {
    measure_files_editor(2048, true);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "run each editor benchmark alone in a fresh process"]
fn files_editor_memory_65536_rows() {
    measure_files_editor(65_536, false);
}

#[test]
fn files_workspace_restores_drafts_and_renders_both_themes() {
    use crate::SessionKind;
    use crate::resize_tests::{DrawFrame as _, TestAppContext, open_app};
    #[cfg(unix)]
    use std::os::unix::ffi::OsStringExt;
    let fixture = tempfile::tempdir().unwrap();
    let captures = tempfile::tempdir().unwrap();
    std::fs::create_dir(fixture.path().join("src")).unwrap();
    std::fs::write(fixture.path().join("src/main.rs"), "fn main() {}\n").unwrap();
    let other_checkout = tempfile::tempdir().unwrap();
    std::fs::create_dir(other_checkout.path().join("src")).unwrap();
    std::fs::write(other_checkout.path().join("src/main.rs"), "fn main() {}\n").unwrap();
    let mut app = TestAppContext::new();
    let (mut cx, state) = open_app(&mut app);
    let root = fixture.path().to_path_buf();
    run(&root, &["init", "-q"]).unwrap();
    run(&root, &["config", "user.name", "Test"]).unwrap();
    run(&root, &["config", "user.email", "test@example.com"]).unwrap();
    run(&root, &["add", "."]).unwrap();
    run(&root, &["commit", "-qm", "initial"]).unwrap();
    cx.update_window_entity(&state, |state, window, cx| {
        state.projects[0].path = root.clone();
        state.projects[0].sessions[0].kind = SessionKind::Agent;
        let chat = &mut state.pane_mut(1).unwrap().chat;
        chat.active = true;
        chat.workspace_override = Some(root.clone());
        state.open_tool_panel(1, window, cx);
    });
    cx.draw_frame().unwrap();
    cx.update(|window, _| {
        window
            .render_to_image()
            .unwrap()
            .save(captures.path().join("before.png"))
            .unwrap()
    });
    cx.update_window_entity(&state, |state, window, cx| {
        let panel = state.focused_pane_id.unwrap();
        state.open_files_surface(panel, window, cx);
    });
    cx.run_until_parked();
    let view = state.read_with(&cx, |state, _| {
        state
            .pane_ref(state.focused_pane_id.unwrap())
            .unwrap()
            .files_surface
            .as_ref()
            .unwrap()
            .0
            .clone()
    });
    cx.update_window_entity(&view, |view, window, cx| {
        view.expanded.insert("src".into());
        view.refresh(cx);
        view.open(
            SavedFile {
                path: "src/main.rs".into(),
                ..Default::default()
            },
            true,
            window,
            cx,
        );
    });
    cx.run_until_parked();
    cx.update_window_entity(&view, |view, window, cx| {
        view.editors[0].input.update(cx, |input, cx| {
            input.set_value("fn main() { println!(\"draft\"); }\n", window, cx);
            let before = input.value();
            let oversized = "é".repeat(MAX_FILE_BYTES);
            use gpui::EntityInputHandler as _;
            input.replace_text_in_range(None, &oversized, window, cx);
            assert_eq!(input.value(), before);
            input.replace_and_mark_text_in_range(None, &oversized, None, window, cx);
            assert_eq!(input.value(), before);
        });
    });
    cx.run_until_parked();
    cx.update_window_entity(&view, |view, _, cx| assert!(!view.prepare_close(cx)));
    cx.update_window_entity(&state, |state, window, cx| {
        state.close_project(0, window, cx);
        assert_eq!(
            state.projects.len(),
            1,
            "a dirty Files draft blocks project close"
        );
    });
    let saved = view.read_with(&cx, |view, cx| view.snapshot(cx));
    assert_eq!(saved.tabs[0].baseline.as_deref(), Some("fn main() {}\n"));
    assert!(saved.tabs[0].draft.as_ref().unwrap().contains("draft"));
    let mut saved: SavedFiles =
        serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
    saved.selected = Some("missing.rs".into());
    saved.tabs.insert(
        0,
        SavedFile {
            path: "missing.rs".into(),
            ..Default::default()
        },
    );
    #[cfg(unix)]
    saved.tabs.insert(
        0,
        SavedFile {
            path: std::ffi::OsString::from_vec(vec![0xff]).into(),
            ..Default::default()
        },
    );
    cx.update_window_entity(&state, |state, window, cx| {
        let panel = state.focused_pane_id.unwrap();
        state.projects[0].path = other_checkout.path().to_path_buf();
        let pane = state.pane_mut(panel).unwrap();
        pane.files_surface = None;
        pane.files_restore = Some(saved);
        state.ensure_panes_input_state(window, cx);
    });
    cx.run_until_parked();
    for (preference, name) in [
        (crate::ThemePreference::Dark, "dark"),
        (crate::ThemePreference::Light, "light"),
    ] {
        cx.update_window_entity(&state, |state, window, cx| {
            state.theme_preference = preference;
            state.apply_theme_preference(Some(window), cx);
        });
        cx.run_until_parked();
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("files-workspace").is_some());
        cx.update(|window, _| {
            window
                .render_to_image()
                .unwrap()
                .save(captures.path().join(format!("after-{name}.png")))
                .unwrap()
        });
    }
    state.read_with(&cx, |state, cx| {
        let pane = state.pane_ref(state.focused_pane_id.unwrap()).unwrap();
        let restored = pane.files_surface.as_ref().unwrap().0.read(cx);
        assert_eq!(
            restored.editors[0].input.read(cx).value(),
            "fn main() { println!(\"draft\"); }\n"
        );
        assert!(restored.expanded.contains(Path::new("src")));
        assert_eq!(
            std::fs::read_to_string(root.join("src/main.rs")).unwrap(),
            "fn main() {}\n"
        );
    });
    cx.draw_frame().unwrap();
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(root.join("src/main.rs")).unwrap(),
        "fn main() { println!(\"draft\"); }\n"
    );
    assert_eq!(
        std::fs::read_to_string(other_checkout.path().join("src/main.rs")).unwrap(),
        "fn main() {}\n"
    );
    let restored = state.read_with(&cx, |state, _| {
        state
            .pane_ref(state.focused_pane_id.unwrap())
            .unwrap()
            .files_surface
            .as_ref()
            .unwrap()
            .0
            .clone()
    });
    cx.update_window_entity(&restored, |view, _, cx| {
        view.git = true;
        view.refresh(cx);
    });
    cx.run_until_parked();
    cx.update_window_entity(&restored, |view, window, cx| {
        assert!(!view.editors[0].dirty);
        assert!(view.prepare_close(cx));
        assert_eq!(
            view.editors[0].input.read(cx).syntax_language().as_deref(),
            Some("rust")
        );
        let change = view.repository.as_ref().unwrap().changes[0].clone();
        view.show_diff(change, window, cx);
    });
    cx.run_until_parked();
    restored.read_with(&cx, |view, cx| {
        assert!(
            view.diff
                .as_ref()
                .unwrap()
                .input
                .read(cx)
                .value()
                .contains("+fn main()")
        )
    });
    cx.draw_frame().unwrap();
    cx.update(|window, _| {
        window
            .render_to_image()
            .unwrap()
            .save(captures.path().join("git.png"))
            .unwrap()
    });
    cx.run_until_parked();
    cx.draw_commands();
    restored.read_with(&cx, |view, cx| {
        assert!(view.editors[0].input.read(cx).syntax_language().is_none());
        assert_eq!(
            view.diff
                .as_ref()
                .unwrap()
                .input
                .read(cx)
                .syntax_language()
                .as_deref(),
            Some("diff")
        );
    });

    cx.update_window_entity(&restored, |view, window, cx| {
        view.show_diff(
            Change {
                path: "nonexistent.txt".into(),
                status: "??".into(),
                staged: false,
                unstaged: true,
            },
            window,
            cx,
        );
    });
    cx.run_until_parked();
    restored.read_with(&cx, |view, cx| {
        let displayed = view.diff.as_ref().unwrap();
        assert_eq!(displayed.repository_path, Path::new("src/main.rs"));
        assert_eq!(
            displayed.edit_path.as_deref(),
            Some(Path::new("src/main.rs"))
        );
        assert!(displayed.input.read(cx).value().contains("+fn main()"));
    });

    cx.update_window_entity(&restored, |view, window, cx| {
        let change = view.repository.as_ref().unwrap().changes[0].clone();
        view.show_diff(change, window, cx);
        view.select_editor("src/main.rs".into(), window, cx);
    });
    cx.run_until_parked();
    restored.read_with(&cx, |view, _| {
        assert_eq!(view.selected.as_deref(), Some(Path::new("src/main.rs")));
        assert!(view.diff.is_none());
    });

    // Find must not keep the editor (and its buffer and syntax tree) alive after closing the tab.
    let editor = restored.read_with(&cx, |view, _| view.editors[0].input.downgrade());
    cx.draw_commands();
    cx.run_until_parked();
    restored.read_with(&cx, |view, cx| {
        let input = view.editors[0].input.read(cx);
        assert_eq!(input.syntax_language().as_deref(), Some("rust"));
        assert!(input.value().contains("draft"));
    });
    cx.update(|window, cx| {
        assert!(
            editor
                .upgrade()
                .unwrap()
                .read(cx)
                .focus_handle()
                .is_focused(window)
        );
    });
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    });
    cx.run_until_parked();
    cx.draw_commands();
    cx.update(|window, cx| {
        assert!(
            !editor
                .upgrade()
                .unwrap()
                .read(cx)
                .focus_handle()
                .is_focused(window)
        );
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert!(
            editor
                .upgrade()
                .unwrap()
                .read(cx)
                .focus_handle()
                .is_focused(window)
        );
    });
    let limit = gpui_component::highlighter::SyntaxHighlighter::MAX_BYTES;
    for bytes in [limit, limit + 1, limit - 1] {
        let input = editor.upgrade().unwrap();
        cx.update_window_entity(&input, |input, window, cx| {
            input.set_value(format!("//{}", "a".repeat(bytes - 2)), window, cx);
        });
        cx.draw_commands();
        cx.run_until_parked();
        input.read_with(&cx, |input, _| {
            assert_eq!(input.text().len(), bytes);
            assert_eq!(input.syntax_language().is_some(), bytes <= limit);
        });
    }
    cx.update_window_entity(&restored, |view, _, cx| {
        view.editors.clear();
        view.selected = None;
        cx.notify();
    });
    cx.draw_commands();
    cx.draw_commands();
    cx.run_until_parked();
    editor.assert_released();
}
