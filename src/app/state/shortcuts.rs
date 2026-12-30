use crate::shortcuts::{Command as Shortcut, Match as ShortcutMatch, Scope as ShortcutScope};

#[derive(Default)]
struct ShortcutsUi {
    search: Option<Entity<InputState>>,
    recording: Option<(Shortcut, String)>,
    recent: Option<Shortcut>,
    message: Option<String>,
    chord_focus: Option<gpui::FocusHandle>,
    theme_switcher_geometry: std::rc::Weak<std::cell::Cell<(Pixels, Pixels)>>,
    consumed: bool,
    interceptor: Option<gpui::Subscription>,
    search_subscriptions: Vec<gpui::Subscription>,
    save_generation: Arc<AtomicU64>,
    io_task: Option<gpui::Task<()>>,
    needs_save: bool,
}

impl AppState {
    fn install_shortcuts(&mut self, window: &Window, cx: &mut Context<Self>) {
        let owner = cx.entity().downgrade();
        let window_id = window.window_handle().window_id();
        self.shortcuts_ui.interceptor = Some(cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle().window_id() == window_id {
                let _ = owner.update(cx, |this, cx| this.dispatch_shortcut(event, window, cx));
            }
        }));
    }

    fn dispatch_shortcut(
        &mut self,
        event: &gpui::KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shortcuts_ui.consumed = false;
        let escape = event.keystroke.key == "escape" && !event.keystroke.modifiers.modified();
        let focused = window.focused(cx);
        if self.shortcuts_ui.chord_focus != focused {
            self.shortcut_map.cancel();
            self.shortcuts_ui.chord_focus = focused;
        }
        if self.shortcuts_ui.theme_switcher_geometry.upgrade().is_some() {
            match self.shortcut_map.dispatch(
                &event.keystroke,
                std::time::Instant::now(),
                |command, _| command == Shortcut::ThemeSwitcher,
            ) {
                ShortcutMatch::Run(_) => {
                    self.shortcuts_ui.theme_switcher_geometry = Default::default();
                    window.close_dialog(cx);
                    self.consume_shortcut(cx);
                }
                ShortcutMatch::Pending => self.consume_shortcut(cx),
                ShortcutMatch::None => {}
            }
            return;
        }
        if self.voice_dictation.desktop.shortcut_capture.is_some()
            && self.active_view == ActiveView::Settings
            && self.settings_section == SettingsSection::Voice
            && self.voice_models.tab == VoiceTab::Desktop
            && self.settings_focus.is_focused(window)
        {
            self.consume_shortcut(cx);
            if escape {
                self.voice_dictation.desktop.shortcut_capture = None;
            } else if event.keystroke.key == "enter" && !event.keystroke.modifiers.modified() {
                self.apply_desktop_dictation_shortcut(cx);
            } else if let Some(binding) = desktop_shortcut_from_keystroke(&event.keystroke) {
                match crate::desktop_dictation::validate_shortcut(&binding) {
                    Ok(()) => {
                        self.voice_dictation.desktop.shortcut_capture =
                            Some(DesktopShortcutCapture::Ready(binding));
                    }
                    Err(error) => {
                        self.voice_dictation.desktop.shortcut_capture =
                            Some(DesktopShortcutCapture::Waiting(Some(format!("{error:#}"))));
                    }
                }
            }
            cx.notify();
            return;
        }
        if self.active_view == ActiveView::Settings
            && self.settings_section == SettingsSection::Shortcuts
            && let Some((command, prefix)) = self.shortcuts_ui.recording.clone()
        {
            self.consume_shortcut(cx);
            let stroke = &event.keystroke;
            if stroke.modifiers == gpui::Modifiers::default() && stroke.key == "escape" {
                self.stop_shortcut_recording();
            } else if stroke.modifiers == gpui::Modifiers::default() && stroke.key == "backspace" {
                if prefix.is_empty() {
                    self.edit_shortcut(command, Some("none".into()), cx);
                } else if let Some((_, prefix)) = self.shortcuts_ui.recording.as_mut() {
                    prefix.truncate(prefix.rfind(' ').unwrap_or(0));
                }
            } else if let Some(stroke) = shortcuts::Stroke::record(stroke) {
                let binding = if prefix.is_empty() {
                    stroke
                } else {
                    format!("{prefix} {stroke}")
                };
                match self.shortcut_map.validate(command, &binding) {
                    Ok(()) => {
                        self.edit_shortcut(command, Some(binding), cx);
                        self.shortcuts_ui.recent = Some(command);
                    }
                    Err(error) => self.shortcuts_ui.message = Some(error),
                }
            }
            cx.notify();
            return;
        }
        if escape && self.image_viewer.is_some() {
            self.consume_shortcut(cx);
            self.close_image_viewer(window, cx);
            return;
        }
        if escape && (self.clear_data_confirm || self.local_storage.confirm.is_some()) {
            self.clear_data_confirm = false;
            self.local_storage.confirm = None;
            self.consume_shortcut(cx);
            cx.notify();
            return;
        }
        if escape && event.context_stack.iter().any(|context| context.contains("ChatMinimapPreview")) {
            return;
        }
        if event.input_preference == gpui::InputPreference::CharacterInput
            || self.bot_form.is_some()
            || self.open_agent_auth_pane().is_some()
            || self.renaming_project.is_some()
            || self.sidebar_thread_rename.is_some()
            || self.sidebar_project_picker.is_some()
            || self.history_search.is_some()
            || self.image_viewer.is_some()
            || self.terminal_context_menu.is_some()
            || self.clear_data_confirm
            || self.local_storage.confirm.is_some()
            || event.context_stack.iter().any(|context| {
                context.contains("ShobConfirmation")
                    || context.contains("Dialog")
                    || context.contains("Sheet")
            })
        {
            self.shortcut_map.cancel();
            return;
        }

        if escape && self.voice_dictation.call.is_some() && !window.has_active_dialog(cx) {
            self.consume_shortcut(cx);
            self.dismiss_voice_call(window, cx);
            return;
        }
        let voice_call = event.context_stack.iter().any(|context| context.contains("ShobVoiceCall"));

        let pane_id = self.focused_pane_id;
        let pane = pane_id.and_then(|id| self.pane_ref(id));
        let prompt = pane
            .and_then(|pane| pane.input_state.as_ref())
            .map(|input| input.read(cx))
            .filter(|input| input.focus_handle().is_focused(window));
        let terminal =
            pane.is_some_and(|pane| pane.terminal.read(cx).focus_handle().is_focused(window));
        let in_files = event
            .context_stack
            .iter()
            .any(|context| context.contains("ShobFiles"));
        let agent = !terminal && !in_files && pane.is_some_and(|pane| pane.chat.active);
        let completion = pane.is_some_and(|pane| pane.completion_menu.is_some());
        let has_pane = pane.is_some();
        let regular_layout = pane_id.is_some_and(|id| !self.pane_uses_agent_layout(id));
        let tool_panel = pane_id.and_then(|id| self.tool_panel_owner(id)).is_some();
        let running = pane.is_some_and(|pane| pane.chat.running);
        let prompt_focused = prompt.is_some();
        let worker = if event.context_stack.iter().any(|context| context.contains("WorkerComposer")) {
            self.active_session().and_then(|session| session.panes.iter().find_map(|pane| {
                let key = pane.chat.selected_worker_key()?;
                let tab = pane.chat.worker_tabs.iter().find(|tab| tab.key == key)?;
                let (input, _) = tab.composer.editor.get()?;
                input.read(cx).focus_handle().is_focused(window).then(|| (pane.id, key, input.clone()))
            }))
        } else {
            None
        };
        let inline = prompt.is_some_and(|input| input.has_inline_completion());
        let empty = prompt.is_some_and(|input| input.text().len() == 0);
        let history_boundary = prompt.is_some_and(|input| {
            if event.keystroke.modifiers != gpui::Modifiers::default() {
                return true;
            }
            match event.keystroke.key.as_str() {
                "up" => input.cursor_position().line == 0,
                "down" => {
                    input.cursor_position().line as usize
                        >= input.text().lines_len().saturating_sub(1)
                }
                _ => true,
            }
        });
        let workspace = self.active_view == ActiveView::Workspace;
        let overlay = event
            .context_stack
            .iter()
            .any(|context| context.contains("Popover") || context.contains("PopupMenu"));
        let sidebar = self.sidebar_focus.contains_focused(window, cx);
        let editable = event
            .context_stack
            .iter()
            .any(|context| context.contains("Input"));
        let plain_text = event
            .keystroke
            .key_char
            .as_deref()
            .is_some_and(|text| text.chars().any(|ch| !ch.is_control()))
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.platform
            && !event.keystroke.modifiers.alt;
        let browser = {
            #[cfg(all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))]
            {
                self.focused_browser_pane(window, cx).is_some()
            }
            #[cfg(not(all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )))]
            {
                false
            }
        };
        let can_dequeue = prompt_focused && !overlay && pane.is_some_and(|pane| self.can_edit_follow_ups(pane));
        let overrides = &self.settings.keybinds;
        let match_result = self.shortcut_map.dispatch(
            &event.keystroke,
            std::time::Instant::now(),
            |command, continuation| {
                use Shortcut::*;
                if voice_call && command != ThemeSwitcher {
                    return false;
                }
                if !continuation && plain_text && (editable || browser) {
                    return false;
                }
                let in_scope = match command.scope() {
                    ShortcutScope::Global => true,
                    ShortcutScope::Workspace => workspace,
                    ShortcutScope::Agent => workspace && agent && (!editable || prompt_focused),
                    ShortcutScope::Prompt => workspace && (prompt_focused
                        || worker.is_some() && matches!(command, Submit | Newline)),
                    ShortcutScope::ShellPrompt => workspace && prompt_focused && !agent,
                    ShortcutScope::Terminal => workspace && terminal,
                    ShortcutScope::Files => workspace && in_files && has_pane,
                };
                if !in_scope {
                    return false;
                }
                match command {
                    // Preserve terminal multiplexer and shell keys for the stock bindings.
                    Sidebar | Back | Forward | PreviousThread | NextThread | Settle
                        if terminal && !overrides.contains_key(command.id()) =>
                    {
                        false
                    }
                    Search if browser => false,
                    ZoomIn | ZoomOut | ZoomReset => has_pane && !browser,
                    SplitRight | SplitDown | Maximize | PreviousPane | NextPane => {
                        has_pane && regular_layout
                    }
                    ToolPanel | NewToolTerminal => tool_panel,
                    Files | Git | ClosePane | FocusPrompt | ToggleAgent => has_pane,
                    Complete => !agent || completion,
                    AcceptInline => completion || !agent && inline,
                    ClearPrompt => !agent || completion,
                    HistoryPrevious | HistoryNext => completion || !agent && history_boundary,
                    Eof => empty,
                    StopAgent => running || prompt_focused,
                    Dequeue => can_dequeue,
                    RenameThread => sidebar || has_pane && overrides.contains_key(command.id()),
                    _ => true,
                }
            },
        );
        match match_result {
            ShortcutMatch::None if escape && !workspace && !overlay => {
                let searching = self.settings_navigation_search.as_ref().is_some_and(|(input, _)| {
                    input.read(cx).focus_handle().is_focused(window)
                });
                if !searching || !self.clear_settings_navigation_search(window, cx) {
                    self.close_settings(window, cx);
                }
                self.consume_shortcut(cx);
            }
            ShortcutMatch::None => {}
            ShortcutMatch::Pending => self.consume_shortcut(cx),
            ShortcutMatch::Run(command) => {
                if let Some((pane, key, input)) = worker {
                    match command {
                        Shortcut::Submit => {
                            self.consume_shortcut(cx);
                            ComposerTarget::Worker { pane, key }.submit(self, window, cx);
                            return;
                        }
                        Shortcut::Newline => {
                            self.consume_shortcut(cx);
                            input.update(cx, |state, cx| state.insert("\n", window, cx));
                            return;
                        }
                        _ => {}
                    }
                }
                let handled = self.run_shortcut(command, window, cx);
                if handled {
                    self.consume_shortcut(cx);
                }
            }
        }
    }

    fn consume_shortcut(&mut self, cx: &mut Context<Self>) {
        // GPUI may still invoke the first raw capture listener after interception.
        self.shortcuts_ui.consumed = true;
        cx.stop_propagation();
    }

    fn run_shortcut(
        &mut self,
        command: Shortcut,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use Shortcut::*;
        match command {
            Palette => self.open_command_palette(window, cx),
            ThemeSwitcher => self.open_theme_switcher(window, cx),
            Settings => {
                if self.active_view == ActiveView::Settings {
                    self.close_settings(window, cx);
                } else {
                    self.open_settings(window, cx);
                }
            }
            Shortcuts => {
                self.settings_section = SettingsSection::Shortcuts;
                self.open_settings(window, cx);
            }
            Sidebar => self.toggle_sidebar(window, cx),
            Search => self.open_sidebar_search(window, cx),
            ScopePicker => {
                self.open_sidebar_project_picker(SidebarProjectPickerMode::Scope, window, cx)
            }
            FocusSidebar => {
                if self.sidebar_focus.contains_focused(window, cx) {
                    if let Some(pane) = self.focused_pane_id {
                        self.focus_workspace_pane(pane, window, cx);
                    }
                } else {
                    self.open_sidebar_search(window, cx);
                }
            }
            NewThread | NewLocal => {
                let preferred = (command == NewLocal).then_some(self.active_project_idx);
                self.open_new_session_picker(preferred, window, cx)
            }
            NewScratch => self.choose_new_session_target(NewSessionTarget::NoProject, window, cx),
            NewTerminal => self.new_terminal_in_active_project(window, cx),
            NewScratchTerminal => self.choose_new_session_project_with_kind(None, SessionKind::Terminal, window, cx),
            Settle | Back | Forward | PreviousThread | NextThread => {
                self.navigate_thread_shortcut(command, window, cx)
            }
            RenameThread => {
                let target = self
                    .sidebar_navigation
                    .borrow()
                    .rows
                    .iter()
                    .find_map(|(key, row)| match key {
                        SidebarNavKey::Thread(id) if row.focus.is_focused(window) => {
                            Some((*id, false))
                        }
                        _ => None,
                    })
                    .or_else(|| {
                        self.active_session().map(|session| {
                            (
                                session.id,
                                self.pane_uses_agent_layout(
                                    self.focused_pane_id.unwrap_or_default(),
                                ),
                            )
                        })
                    });
                if let Some((id, header)) = target {
                    self.start_thread_rename(id, header, window, cx);
                }
            }
            _ => {
                let Some(id) = self.focused_pane_id else {
                    return false;
                };
                match command {
                    Files => self.open_files_surface(id, window, cx),
                    Git => self.open_git_surface(id, window, cx),
                    SaveFile => {
                        let Some((files, _)) = self
                            .pane_ref(id)
                            .and_then(|pane| pane.files_surface.as_ref())
                        else {
                            return false;
                        };
                        files.update(cx, |files, cx| files.save_selected(cx));
                    }
                    SplitRight | SplitDown => self.split_pane(
                        id,
                        if command == SplitRight {
                            gpui::Axis::Horizontal
                        } else {
                            gpui::Axis::Vertical
                        },
                        window,
                        cx,
                    ),
                    ClosePane => self.close_pane(id, window, cx),
                    Maximize => self.toggle_maximize_pane(id, cx),
                    PreviousPane | NextPane => {
                        let target = self.active_session().and_then(|session| {
                            let index = session.panes.iter().position(|pane| pane.id == id)?;
                            let len = session.panes.len();
                            let target = (1..len).find_map(|offset| {
                                let step = if command == NextPane {
                                    offset
                                } else {
                                    len - offset
                                };
                                let pane = &session.panes[(index + step) % len];
                                (!pane.one_mode && !pane.tool_panel).then_some(pane.id)
                            })?;
                            Some((target, session.maximized_pane_id.is_some()))
                        });
                        if let Some((target, maximized)) = target {
                            if maximized {
                                self.toggle_maximize_pane(target, cx);
                            }
                            self.focus_pane(target, window, cx);
                            self.schedule_workspace_save(cx);
                        }
                    }
                    FocusPrompt => self.focus_pane_input(id, window, cx),
                    ToolPanel => {
                        if let Some(owner) = self.tool_panel_owner(id) {
                            if self
                                .pane_ref(owner)
                                .is_some_and(|pane| self.tool_panel_is_open(pane))
                            {
                                self.hide_tool_panel(owner, window, cx);
                            } else {
                                self.open_tool_panel(owner, window, cx);
                            }
                        }
                    }
                    NewToolTerminal => {
                        if let Some(owner) = self.tool_panel_owner(id) {
                            self.new_tool_panel_terminal(owner, window, cx);
                        }
                    }
                    ToggleAgent => {
                        let active = self.pane_ref(id).is_some_and(|pane| pane.chat.active);
                        if self.set_chat_mode(id, !active, window, cx) {
                            self.schedule_workspace_save(cx);
                        }
                    }
                    Model => self.open_agent_auth(id, AgentDialogPage::Models, window, cx),
                    Reasoning => self.cycle_shortcut_reasoning(id, cx),
                    Plan => self.toggle_plan_mode(id, cx),
                    UndoPrompt | RedoPrompt => {
                        let redo = command == RedoPrompt;
                        if !self.pane_ref(id).is_some_and(|pane| pane.chat.can_travel(redo)) {
                            return false;
                        }
                        let action = if redo { time_travel::Action::Redo } else { time_travel::Action::Undo };
                        self.time_travel(id, action, window, cx);
                    }
                    Fast => self.toggle_fast_mode(id, cx),
                    Dequeue => return self.restore_last_follow_up(id, window, cx),
                    StopAgent | InterruptPrompt => {
                        if let Some(input) =
                            self.pane_ref(id).and_then(|pane| pane.input_state.as_ref())
                            && input.read(cx).focus_handle().is_focused(window)
                        {
                            input.update(cx, |state, cx| state.copy_selection(cx));
                        }
                        self.handle_pane_ctrl_c(id, window, cx);
                    }
                    AttachImage => {
                        return self
                            .pane_ref(id)
                            .is_some_and(|pane| !pane.terminal.read(cx).is_alt_screen())
                            && self.attach_image_from_clipboard(id, window, cx);
                    }
                    Copy | Paste | CopyOrInterrupt | SelectAll | ClearSearch | ViMode | PageUp
                    | PageDown | ScrollTop | ScrollBottom | ZoomIn | ZoomOut | ZoomReset => {
                        self.terminal_shortcut(command, id, window, cx)
                    }
                    _ => return self.prompt_shortcut(command, id, window, cx),
                }
            }
        }
        true
    }

    fn cycle_shortcut_reasoning(&mut self, pane_id: usize, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        let Some(model) = &pane.chat.selected_model else {
            return;
        };
        let next = if model.is_acp() {
            self.acp_effort_for_pane(pane).and_then(|effort| {
                let selected = effort.selected(pane.chat.preferred_acp_effort());
                selected
                    .and_then(|selected| effort.choices.iter().position(|choice| choice.id == selected.id))
                    .and_then(|index| effort.choices.get(index + 1))
                    .or_else(|| effort.choices.first())
                    .map(|choice| choice.id.clone())
            })
        } else {
            let current = pane.chat.effective_thinking_level();
            let levels = pane.chat.native_thinking_levels(model);
            levels
                .iter()
                .position(|level| level == &current)
                .and_then(|index| levels.get(index + 1))
                .or_else(|| levels.first())
                .cloned()
        };
        if let Some(level) = next {
            self.set_reasoning_effort(pane_id, &level, cx);
        }
    }

    fn terminal_shortcut(
        &mut self,
        command: Shortcut,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use Shortcut::*;
        let Some(pane) = self.pane_ref(id) else {
            return;
        };
        let terminal = pane.terminal.clone();
        if command == Paste
            && !terminal.read(cx).is_alt_screen()
            && self.attach_image_from_clipboard(id, window, cx)
        {
            return;
        }
        terminal.update(cx, |term, cx| match command {
            Copy => {
                term.copy_selection(cx);
            }
            Paste => term.paste_from_clipboard(cx),
            CopyOrInterrupt => {
                if term.has_selection() {
                    term.copy_selection(cx);
                    term.clear_selection(cx);
                } else {
                    term.send_bytes(b"\x03", cx);
                }
            }
            SelectAll => term.select_all(cx),
            ClearSearch => term.clear_search(cx),
            ViMode => term.toggle_vi_mode(cx),
            PageUp => term.page_up(cx),
            PageDown => term.page_down(cx),
            ScrollTop => term.scroll_to_top(cx),
            ScrollBottom => term.scroll_to_bottom(cx),
            ZoomIn | ZoomOut | ZoomReset => {
                let mut config = term.config().clone();
                config.font_size = match command {
                    ZoomIn => config.font_size + px(1.0),
                    ZoomOut => (config.font_size - px(1.0)).max(px(6.0)),
                    _ => DEFAULT_TERMINAL_FONT_SIZE,
                };
                term.update_config(config, cx);
            }
            _ => unreachable!(),
        });
    }

    fn prompt_shortcut(
        &mut self,
        command: Shortcut,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use Shortcut::*;
        let Some(pane) = self.pane_ref(id) else {
            return false;
        };
        let Some(input) = pane.input_state.clone() else {
            return false;
        };
        let active = pane.chat.active;
        if let Some(menu) = &pane.completion_menu {
            let selected = menu.selected;
            match command {
                Submit if !active => {
                    self.close_completion_menu(id, cx);
                    self.execute_pane_input(id, window, cx);
                }
                Complete | AcceptInline | Submit => {
                    self.accept_completion_at(id, selected, window, cx)
                }
                ClearPrompt => self.close_completion_menu(id, cx),
                HistoryPrevious | HistoryNext => self.move_completion_selection(
                    id,
                    if command == HistoryPrevious { -1 } else { 1 },
                    cx,
                ),
                _ => return self.edit_prompt_shortcut(command, id, &input, window, cx),
            }
            return true;
        }
        match command {
            Submit => self.execute_pane_input(id, window, cx),
            Newline => {
                input.update(cx, |state, cx| state.insert("\n", window, cx));
                cx.notify();
            }
            Complete => self.start_completion(id, window, cx),
            AcceptInline => {
                let state = input.read(cx);
                if state.cursor() < completion::utf16_len(&state.value()) {
                    return false;
                }
                input.update(cx, |state, cx| state.accept_inline_completion(window, cx));
                cx.notify();
            }
            ClearPrompt => {
                if !active && pane.plus_menu_open {
                    if let Some(pane) = self.pane_mut(id) {
                        pane.plus_menu_open = false;
                    }
                } else if active
                    || input.read(cx).text().len() == 0
                    || pane.chat.info_open == Some(true)
                    || pane.chat.info_open_compact
                    || pane.workspace_menu_open
                    || pane.context_search.is_some()
                    || pane.branch_picker.is_some()
                {
                    return false;
                } else {
                    input.update(cx, |state, cx| state.set_value("", window, cx));
                    if let Some(pane) = self.pane_mut(id) {
                        pane.history_index = None;
                        pane.pending_draft.clear();
                    }
                }
                cx.notify();
            }
            HistorySearch => self.open_history_search(id, window, cx),
            HistoryPrevious | HistoryNext => {
                self.step_pane_history(id, command == HistoryPrevious, window, cx)
            }
            _ => return self.edit_prompt_shortcut(command, id, &input, window, cx),
        }
        true
    }

    fn edit_prompt_shortcut(
        &mut self,
        command: Shortcut,
        id: usize,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use Shortcut::*;
        if let Some(bytes) = match command {
            ClearScreen => Some(b"\x0c"),
            Eof => Some(b"\x04"),
            QuitJob => Some(b"\x1c"),
            _ => None,
        } && let Some(pane) = self.pane_ref(id)
        {
            pane.terminal
                .update(cx, |term, cx| term.send_bytes(bytes, cx));
            return true;
        }
        let state = input.read(cx);
        let value = state.value();
        let cursor = state.cursor();
        let byte = completion::utf16_to_byte(&value, cursor);
        let start = || value[..byte].rfind('\n').map_or(0, |idx| idx + 1);
        let end = || {
            value[byte..]
                .find('\n')
                .map_or(value.len(), |idx| byte + idx)
        };
        let target = match command {
            LineStart => start(),
            LineEnd => end(),
            PreviousWord => previous_word_start(&value, byte),
            NextWord => next_word_end(&value, byte),
            DeleteToStart | DeleteToEnd | DeleteWord => {
                let (start, end) = match command {
                    DeleteToStart => (start(), byte),
                    DeleteToEnd => (byte, end()),
                    _ => (previous_word_start(&value, byte), byte),
                };
                let mut text = value.to_string();
                text.replace_range(start..end, "");
                set_input_text_with_cursor(
                    input,
                    text,
                    completion::byte_to_utf16(&value, start),
                    window,
                    cx,
                );
                if let Some(pane) = self.pane_mut(id) {
                    pane.history_index = None;
                    pane.pending_draft.clear();
                }
                cx.notify();
                return true;
            }
            _ => return false,
        };
        move_input_cursor(input, completion::byte_to_utf16(&value, target), window, cx);
        cx.notify();
        true
    }
}
