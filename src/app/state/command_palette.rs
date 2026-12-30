struct ShortcutPalette {
    owner: gpui::WeakEntity<AppState>,
    input: Entity<InputState>,
    commands: Vec<(Shortcut, String)>,
    selected: usize,
    _input_events: gpui::Subscription,
}

impl ShortcutPalette {
    fn matching(&self, cx: &App) -> impl Iterator<Item = &(Shortcut, String)> {
        let query = self.input.read(cx).value().to_lowercase();
        self.commands.iter().filter(move |(command, binding)| {
            query.split_whitespace().all(|term| {
                command.title().to_lowercase().contains(term)
                    || command.id().to_lowercase().contains(term)
                    || binding.contains(term)
            })
        })
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = self.matching(cx).take(12).count();
        if count != 0 {
            self.selected = (self.selected as isize + delta).rem_euclid(count as isize) as usize;
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn run(&self, command: Shortcut, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        let _ = self
            .owner
            .update(cx, |this, cx| this.run_shortcut(command, window, cx));
    }
}

impl Render for ShortcutPalette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.matching(cx).take(12).cloned().collect::<Vec<_>>();
        let selected = self.selected;
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .id("shob-command-palette")
            .capture_action(
                cx.listener(|this, _: &gpui_component::input::MoveUp, _, cx| {
                    this.move_selection(-1, cx)
                }),
            )
            .capture_action(
                cx.listener(|this, _: &gpui_component::input::MoveDown, _, cx| {
                    this.move_selection(1, cx)
                }),
            )
            .child(Input::new(&self.input))
            .when(rows.is_empty(), |menu| {
                menu.child(div().text_sm().child("No matching commands"))
            })
            .children(
                rows.into_iter()
                    .enumerate()
                    .map(|(index, (command, binding))| {
                        Button::new(("palette-command", command as usize))
                            .ghost()
                            .when(index == selected, |button| button.outline())
                            .small()
                            .w_full()
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .justify_between()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(command.title())
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(binding),
                                    ),
                            )
                            .on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.run(command, window, cx)
                                }),
                            )
                    }),
            )
    }
}

impl AppState {
    fn open_command_palette(&self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.focused_pane_id;
        let pane = id.and_then(|id| self.pane_ref(id));
        let agent = pane.is_some_and(|pane| pane.chat.active);
        let terminal =
            pane.is_some_and(|pane| pane.terminal.read(cx).focus_handle().is_focused(window));
        let tool_panel = id.and_then(|id| self.tool_panel_owner(id)).is_some();
        let regular_layout = id.is_some_and(|id| !self.pane_uses_agent_layout(id));
        let workspace = self.active_view == ActiveView::Workspace;
        let commands = shortcuts::COMMANDS
            .iter()
            .copied()
            .filter(|command| {
                use Shortcut::*;
                match command {
                    Palette | StopAgent | CopyOrInterrupt | AttachImage => false,
                    UndoPrompt | RedoPrompt => workspace && agent && pane.is_some_and(|pane| {
                        pane.chat.can_travel(*command == RedoPrompt)
                    }),
                    Dequeue => workspace && pane.is_some_and(|pane| self.can_edit_follow_ups(pane)),
                    SplitRight | SplitDown | Maximize | PreviousPane | NextPane => {
                        workspace && pane.is_some() && regular_layout
                    }
                    Files | Git | ClosePane | FocusPrompt | ToggleAgent | ZoomIn | ZoomOut
                    | ZoomReset | RenameThread => workspace && pane.is_some(),
                    ToolPanel | NewToolTerminal => workspace && tool_panel,
                    _ => match command.scope() {
                        ShortcutScope::Global => true,
                        ShortcutScope::Workspace => workspace,
                        ShortcutScope::Agent => workspace && agent,
                        ShortcutScope::Terminal => workspace && terminal,
                        ShortcutScope::Files => {
                            workspace && pane.is_some_and(|pane| pane.files_surface.is_some())
                        }
                        ShortcutScope::Prompt | ShortcutScope::ShellPrompt => false,
                    },
                }
            })
            .map(|command| (command, self.shortcut_map.display(command)))
            .collect();

        let owner = cx.entity().downgrade();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search commands…")
                .max_bytes(256)
        });
        let palette = cx.new(|cx: &mut Context<ShortcutPalette>| {
            let events =
                cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                    InputEvent::Change => {
                        this.selected = 0;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        let command = this
                            .matching(cx)
                            .nth(this.selected)
                            .map(|(command, _)| *command);
                        if let Some(command) = command {
                            this.run(command, window, cx);
                        }
                    }
                    _ => {}
                });
            ShortcutPalette {
                owner,
                input: input.clone(),
                commands,
                selected: 0,
                _input_events: events,
            }
        });
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title("Command palette").child(palette.clone())
        });
        input.update(cx, |input, cx| input.focus(window, cx));
    }
}
