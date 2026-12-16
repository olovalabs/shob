impl AppState {
    fn enter_shortcut_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shortcuts_ui.search.is_some() {
            return;
        }
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search shortcuts…")
                .max_bytes(256)
        });
        let focus = search.read(cx).focus_handle().clone();
        self.shortcuts_ui.search_subscriptions = vec![
            cx.subscribe(&search, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.on_focus(&focus, window, |this, _, cx| {
                this.stop_shortcut_recording();
                cx.notify();
            }),
        ];
        self.shortcuts_ui.search = Some(search);
    }

    fn stop_shortcut_recording(&mut self) {
        self.shortcuts_ui.recording = None;
        self.shortcuts_ui.message = None;
    }

    fn edit_shortcut(
        &mut self,
        command: Shortcut,
        binding: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(binding) = binding {
            self.settings
                .keybinds
                .insert(command.id().to_owned(), binding);
        } else {
            self.settings.keybinds.remove(command.id());
        }
        self.apply_shortcut_edits(cx);
    }

    fn apply_shortcut_edits(&mut self, cx: &mut Context<Self>) {
        self.shortcut_map = shortcuts::Keymap::new(&self.settings.keybinds);
        self.stop_shortcut_recording();
        self.shortcuts_ui.recent = None;
        self.save_shortcut_edits(cx);
        cx.notify();
    }

    fn save_shortcut_edits(&mut self, cx: &mut Context<Self>) {
        if !self.persistence_enabled {
            return;
        }
        self.shortcuts_ui.needs_save = true;
        let generation = self.shortcuts_ui.save_generation.clone();
        let expected = generation.fetch_add(1, Ordering::SeqCst) + 1;
        let keybinds = self.settings.keybinds.clone();
        let path = paths::settings_path();
        self.shortcuts_ui.io_task = Some(cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                settings::save_keybinds_if_current(&path, &keybinds, &generation, expected)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if this.shortcuts_ui.save_generation.load(Ordering::SeqCst) != expected {
                    return;
                }
                this.shortcuts_ui.io_task = None;
                match result {
                    Ok(()) => this.shortcuts_ui.needs_save = false,
                    Err(error) => {
                        this.shortcuts_ui.message =
                            Some(format!("Could not save shortcuts: {error}"))
                    }
                }
                cx.notify();
            });
        }));
    }

    fn flush_shortcut_edits(&mut self) {
        if !self.shortcuts_ui.needs_save {
            return;
        }
        let generation = &self.shortcuts_ui.save_generation;
        let expected = generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.shortcuts_ui.io_task = None;
        match settings::save_keybinds_if_current(
            &paths::settings_path(),
            &self.settings.keybinds,
            generation,
            expected,
        ) {
            Ok(()) => self.shortcuts_ui.needs_save = false,
            Err(error) => eprintln!("failed to save shortcuts: {error}"),
        }
    }

    fn reload_shortcut_settings(&mut self, cx: &mut Context<Self>) {
        if self.shortcuts_ui.io_task.is_some() {
            return;
        }
        let generation = self.shortcuts_ui.save_generation.load(Ordering::SeqCst);
        self.shortcuts_ui.io_task = Some(cx.spawn(async move |this, cx| {
            let result = smol::unblock(settings::reload).await;
            let _ = this.update(cx, |this, cx| {
                if generation != this.shortcuts_ui.save_generation.load(Ordering::SeqCst) {
                    return;
                }
                this.shortcuts_ui.io_task = None;
                this.stop_shortcut_recording();
                this.shortcuts_ui.recent = None;
                match result {
                    Ok(settings) => {
                        this.shortcut_map = shortcuts::Keymap::new(&settings.keybinds);
                        this.settings.keybinds = settings.keybinds;
                        this.shortcuts_ui.needs_save = false;
                    }
                    Err(error) => this.shortcuts_ui.message = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    #[cfg(test)]
    fn render_shortcuts_section(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        let tokens = self.tokens(cx);
        let search = self.shortcuts_ui.search.as_ref();
        let query = search
            .map(|input| input.read(cx).value().to_lowercase())
            .unwrap_or_default();
        let mut shown = 0;
        let groups = [
            "General",
            "Session",
            "Navigation",
            "Model and agent",
            "Terminal",
            "Prompt",
        ];
        let sections = groups
            .into_iter()
            .filter_map(|group| {
                let rows = shortcuts::COMMANDS
                    .iter()
                    .copied()
                    .filter(|command| command.group() == group)
                    .filter_map(|command| {
                        let binding = self.shortcut_map.display(command);
                        if !query.split_whitespace().all(|term| {
                            command.title().to_lowercase().contains(term)
                                || command.id().to_lowercase().contains(term)
                                || group.to_lowercase().contains(term)
                                || binding.contains(term)
                        }) {
                            return None;
                        }
                        shown += 1;
                        Some(self.render_shortcut_row(command, binding, narrow, tokens, cx))
                    })
                    .collect::<Vec<_>>();
                (!rows.is_empty()).then(|| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_color(tokens.text_secondary)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(group),
                        )
                        .children(rows)
                })
            })
            .collect::<Vec<_>>();

        div().flex().flex_col().gap(px(14.0))
            .child(div().text_size(px(13.0)).text_color(tokens.text_secondary)
                .child("Select a shortcut and press a key to set it. Use + to add another key to the chord. Escape cancels; Backspace removes the binding."))
            .child(div().flex().items_center().gap(px(8.0)).flex_wrap()
                .children(search.map(|search| div().flex_1().min_w(px(150.0)).child(Input::new(search).small())))
                .child(Button::new("reload-shortcuts").label("Reload from file").disabled(self.shortcuts_ui.io_task.is_some()).outline().small()
                    .on_click(cx.listener(|this, _, _, cx| this.reload_shortcut_settings(cx))))
                .child(Button::new("reset-shortcuts").label("Reset all").outline().small()
                    .disabled(self.settings.keybinds.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings.keybinds.clear();
                        this.apply_shortcut_edits(cx);
                    }))))
            .children(self.shortcuts_ui.message.iter().filter(|_| self.shortcuts_ui.recording.is_none()).chain(&self.shortcut_map.errors).map(|message| {
                div().text_size(px(12.0)).text_color(tokens.text_secondary).child(message.clone())
            }))
            .when(shown == 0, |section| section.child(div().text_color(tokens.text_muted).child("No matching shortcuts")))
            .children(sections)
    }

    #[cfg(test)]
    fn render_shortcut_row(
        &self,
        command: Shortcut,
        binding: String,
        narrow: bool,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let capture = self
            .shortcuts_ui
            .recording
            .as_ref()
            .filter(|(target, _)| *target == command);
        let chord = capture.map(|(_, prefix)| prefix.as_str());
        let extend = self.shortcuts_ui.recent == Some(command)
            && !binding.contains(',')
            && (1..shortcuts::MAX_STROKES).contains(&binding.split_whitespace().count());
        let extend_binding = binding.clone();
        let unbound = binding.is_empty();
        let label = match chord {
            Some("") => "Press a key…".to_owned(),
            Some(prefix) => format!("{prefix} …"),
            None if unbound => "Unbound".to_owned(),
            None => binding,
        };
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .when(narrow, |row| row.flex_col().items_start())
            .rounded(px(6.0))
            .border_1()
            .border_color(tokens.card_border)
            .bg(tokens.card_bg)
            .px(px(10.0))
            .py(px(5.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .text_size(px(13.0))
                    .child(command.title())
                    .when_some(
                        capture.and(self.shortcuts_ui.message.clone()),
                        |title, message| {
                            title.child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(tokens.text_secondary)
                                    .child(message),
                            )
                        },
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .flex_wrap()
                    .child(
                        Button::new(("record-shortcut", command as usize))
                            .label(label)
                            .outline()
                            .small()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let already_recording = this
                                    .shortcuts_ui
                                    .recording
                                    .as_ref()
                                    .is_some_and(|(target, _)| *target == command);
                                this.stop_shortcut_recording();
                                if !already_recording {
                                    this.settings_focus.focus(window, cx);
                                    this.shortcut_map.cancel();
                                    this.shortcuts_ui.recording = Some((command, String::new()));
                                }
                                cx.notify();
                            })),
                    )
                    .when(extend && capture.is_none(), |actions| {
                        actions.child(
                            Button::new(("extend-shortcut", command as usize))
                                .label("+")
                                .outline()
                                .small()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.settings_focus.focus(window, cx);
                                    this.shortcut_map.cancel();
                                    this.shortcuts_ui.recording =
                                        Some((command, extend_binding.clone()));
                                    this.shortcuts_ui.message = None;
                                    cx.notify();
                                })),
                        )
                    })
                    .when(!unbound, |actions| {
                        actions.child(
                            Button::new(("unbind-shortcut", command as usize))
                                .label("Unbind")
                                .ghost()
                                .small()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.edit_shortcut(command, Some("none".into()), cx)
                                })),
                        )
                    })
                    .when(
                        self.settings.keybinds.contains_key(command.id()),
                        |actions| {
                            actions.child(
                                Button::new(("reset-shortcut", command as usize))
                                    .label("Reset")
                                    .ghost()
                                    .small()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.edit_shortcut(command, None, cx)
                                    })),
                            )
                        },
                    ),
            )
    }
}
