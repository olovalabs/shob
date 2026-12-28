#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum VoiceTab {
    #[default]
    Models,
    Cleanup,
    InputDevice,
    Desktop,
}

#[derive(Default)]
struct VoiceModelsUi {
    installed: Option<Vec<bool>>,
    cleanup: crate::local_cleanup::Installation,
    scanning: bool,
    job: Option<VoiceModelJob>,
    message: Option<String>,
    tab: VoiceTab,
    search: Option<(Entity<InputState>, gpui::Subscription)>,
    inputs: Option<Result<Vec<crate::voice_input::InputDevice>, String>>,
    input_scan: Option<gpui::Task<()>>,
}

struct VoiceModelJob {
    index: Option<usize>,
    progress: Option<std::sync::Arc<crate::speech_models::DownloadProgress>>,
    _progress_task: Option<gpui::Task<()>>,
}

impl Drop for VoiceModelsUi {
    fn drop(&mut self) {
        if let Some(progress) = self.job.as_ref().and_then(|job| job.progress.as_ref()) {
            progress.cancel();
        }
    }
}

fn voice_download_bytes(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{:.1} kB", bytes as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.2} GB", bytes as f64 / 1e9),
    }
}

impl AppState {
    fn enter_voice_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice_models.search.is_none() {
            let search = cx.new(|cx| {
                InputState::new(window, cx).placeholder("Search models or languages…")
            });
            let subscription = cx.subscribe(&search, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.voice_models.search = Some((search, subscription));
        }
        self.scan_voice_models(cx);
        self.watch_voice_inputs(cx);
        self.agent_catalog.refresh();
        if self.settings.acp_agents_enabled {
            self.refresh_acp_agents(false, cx);
        }
    }

    fn voice_inputs_visible(&self) -> bool {
        self.active_view == ActiveView::Settings
            && self.settings_section == SettingsSection::Voice
            && self.voice_models.tab == VoiceTab::InputDevice
    }

    fn watch_voice_inputs(&mut self, cx: &mut Context<Self>) {
        if !self.voice_inputs_visible() || self.voice_models.input_scan.is_some() {
            return;
        }
        self.voice_models.input_scan = Some(cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            while this.update(cx, |this, _| this.voice_inputs_visible()).unwrap_or(false) {
                let inputs = executor.spawn(crate::voice_input::devices()).await.map_err(|err| err.to_string());
                if !this.update(cx, |this, cx| {
                    if !this.voice_inputs_visible() {
                        return false;
                    }
                    if this.voice_models.inputs.as_ref() != Some(&inputs) {
                        this.voice_models.inputs = Some(inputs);
                        cx.notify();
                    }
                    true
                }).unwrap_or(false) {
                    break;
                }
                executor.timer(std::time::Duration::from_secs(2)).await;
            }
            let _ = this.update(cx, |this, _| this.voice_models.input_scan = None);
        }));
    }

    fn select_voice_tab(&mut self, tab: VoiceTab, cx: &mut Context<Self>) {
        if tab != VoiceTab::Desktop {
            self.voice_dictation.desktop.shortcut_capture = None;
        }
        self.voice_models.tab = tab;
        self.watch_voice_inputs(cx);
        cx.notify();
    }

    fn render_voice_input_settings(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let tokens = self.tokens(cx);
        let selected = self.settings.voice_input_device.as_deref();
        let inputs = self.voice_models.inputs.as_ref();
        let status = match inputs {
            None => Some("Checking for input devices…"),
            Some(Err(error)) => Some(error.as_str()),
            Some(Ok(devices)) if selected.is_some_and(|id| !devices.iter().any(|device| device.id == id)) => {
                Some("The selected input device is unavailable. Reconnect it or choose another input.")
            }
            Some(Ok(devices)) if devices.is_empty() => Some("No input devices found."),
            Some(Ok(_)) => None,
        };
        let devices = inputs.and_then(|result| result.as_ref().ok());
        div()
            .id("voice-input-devices")
            .debug_selector(|| "voice-input-devices".into())
            .flex().flex_col().gap(px(10.0))
            .px(px(14.0)).py(px(12.0))
            .rounded(px(8.0)).border_1().border_color(tokens.card_border).bg(tokens.card_bg)
            .child(div().text_size(px(13.0)).font_weight(gpui::FontWeight::SEMIBOLD).child("Microphone"))
            .child(div().text_size(px(12.0)).text_color(tokens.text_secondary)
                .child("Choose the input for voice dictation. Changes apply the next time you record."))
            .child(self.render_voice_input_choice(None, "System Default", selected.is_none(), cx))
            .children(devices.into_iter().flatten().map(|device| {
                self.render_voice_input_choice(
                    Some(&device.id),
                    &device.name,
                    selected == Some(device.id.as_str()),
                    cx,
                )
            }))
            .children(status.map(|text| {
                div().id("voice-input-status")
                    .debug_selector(|| "voice-input-status".into())
                    .text_size(px(12.0)).text_color(tokens.text_secondary).child(text.to_owned())
            }))
    }

    fn set_voice_input_device(&mut self, id: Option<&str>, cx: &mut Context<Self>) {
        if self.settings.voice_input_device.as_deref() != id {
            self.settings.voice_input_device = id.map(str::to_owned);
            self.schedule_workspace_save(cx);
            cx.notify();
        }
    }

    fn render_voice_input_choice(
        &self,
        id: Option<&str>,
        name: &str,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> gpui_component::radio::Radio {
        use gpui_component::radio::Radio;
        let key: SharedString = id.map_or_else(
            || "voice-input-default".into(),
            |id| format!("voice-input-device-{id}").into(),
        );
        let id = id.map(SharedString::from);
        let keyboard_id = id.clone();
        Radio::new(key.clone())
            .debug_selector(move || key.to_string())
            .role(gpui::Role::RadioButton)
            .label(name.to_owned())
            .checked(selected)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    this.set_voice_input_device(keyboard_id.as_deref(), cx);
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_voice_input_device(id.as_deref(), cx);
            }))
    }

    fn scan_voice_models(&mut self, cx: &mut Context<Self>) {
        use crate::speech_models::{CATALOG, directory};
        if self.voice_models.scanning || self.voice_models.job.is_some() {
            return;
        }
        self.voice_models.scanning = true;
        cx.spawn(async move |this, cx| {
            let (installed, cleanup) = smol::unblock(|| {
                let root = directory();
                (
                    CATALOG.iter().map(|model| model.installed(&root)).collect::<Vec<_>>(),
                    crate::local_cleanup::installation(&root),
                )
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.voice_models.scanning = false;
                this.voice_models.installed = Some(installed);
                this.voice_models.cleanup = cleanup;
                cx.notify();
            });
        })
        .detach();
    }

    fn change_voice_model(&mut self, index: Option<usize>, remove: bool, cx: &mut Context<Self>) {
        use crate::speech_models::{CATALOG, DownloadProgress, directory};
        use std::{sync::Arc, time::Duration};

        if self.voice_models.scanning || self.voice_models.job.is_some() {
            return;
        }
        let model = index.map(|index| &CATALOG[index]);
        let progress = (!remove).then(|| Arc::new(DownloadProgress::default()));
        let progress_task = progress.clone().map(|progress| {
            cx.spawn(async move |this, cx| {
                let executor = cx.background_executor().clone();
                let mut last_bytes = 0;
                loop {
                    executor.timer(Duration::from_millis(250)).await;
                    let bytes = progress.bytes_written();
                    if bytes != last_bytes {
                        last_bytes = bytes;
                        if this
                            .update(cx, |this, cx| {
                                if this.active_view == ActiveView::Settings
                                    && this.settings_section == SettingsSection::Voice
                                {
                                    cx.notify();
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            })
        });
        self.voice_models.job = Some(VoiceModelJob {
            index,
            progress: progress.clone(),
            _progress_task: progress_task,
        });
        self.voice_models.message = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                let root = directory();
                match (model, progress) {
                    (Some(model), Some(progress)) => model.download(&root, &progress),
                    (Some(model), None) => model.remove(&root),
                    (None, Some(progress)) => crate::local_cleanup::install(&root, &progress),
                    (None, None) => crate::local_cleanup::remove(&root),
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.voice_models.job = None;
                match result {
                    Ok(()) => {
                        if let (Some(index), Some(model)) = (index, model) {
                            if let Some(installed) = &mut this.voice_models.installed {
                                installed[index] = !remove;
                            }
                            if remove && this.settings.default_voice_model.as_deref() == Some(&model.id) {
                                this.settings.default_voice_model = None;
                                this.schedule_workspace_save(cx);
                            }
                        } else {
                            this.voice_models.cleanup = if remove {
                                crate::local_cleanup::Installation::Missing
                            } else {
                                crate::local_cleanup::Installation::Ready
                            };
                        }
                    }
                    Err(error) => {
                        let name = model.map_or("Clean", |model| model.name.as_str());
                        this.voice_models.message = Some(format!("{name}: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_dictation_cleanup_setting(&self, narrow: bool, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        use crate::acp_agents::{AGENTS, DictationCleanup};
        use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};

        let tokens = self.tokens(cx);
        let selected = self.settings.dictation_cleanup_model.as_ref();
        let clean = selected.is_none() && self.settings.dictation_clean;
        use crate::local_cleanup::Installation;
        let installation = self.voice_models.cleanup;
        let installed = installation == Installation::Ready;
        let busy = self.voice_models.scanning || self.voice_models.job.is_some();
        let progress = self.voice_models.job.as_ref()
            .filter(|job| job.index.is_none())
            .and_then(|job| job.progress.as_ref());
        let label = selected.map_or_else(
            || if clean { "Clean" } else { "Off" }.to_owned(),
            |model| {
                format!(
                    "{} / {}",
                    self.agent_catalog.provider_name(&model.provider),
                    model.display_id()
                )
            },
        );
        let state = cx.entity().downgrade();
        div()
            .id("voice-cleanup")
            .debug_selector(|| "voice-cleanup".into())
            .flex()
            .gap(px(12.0))
            .px(px(14.0))
            .py(px(10.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(tokens.card_border)
            .bg(tokens.card_bg)
            .when(narrow, |row| row.flex_col().items_start())
            .when(!narrow, |row| row.items_center().justify_between())
            .child(div().min_w_0().flex().flex_col().gap(px(2.0))
                .child(div().text_size(px(13.0)).font_weight(gpui::FontWeight::SEMIBOLD).child("Transcript cleanup"))
                .child(div().text_size(px(11.0)).text_color(tokens.text_secondary)
                    .child(if selected.is_some() {
                        "The selected model receives your transcript after you stop dictating."
                    } else if !clean {
                        "Cleanup is off. Choose Clean to use local cleanup."
                    } else if installed {
                        "Runs on this device after dictation with an English-only speech model."
                    } else {
                        "Dictation works without cleanup. Install Clean to remove fillers and stutters locally."
                    }))
                .child(if let Some(progress) = progress {
                    let label = format!("Cancel download ({})", voice_download_bytes(progress.bytes_written()));
                    let progress = progress.clone();
                    Button::new("cancel-local-cleanup-download").small().label(label)
                        .on_click(cx.listener(move |_, _, _, cx| { progress.cancel(); cx.notify(); }))
                } else {
                    let label = match installation {
                        Installation::Missing => "Install local cleanup",
                        Installation::ModelOnly => "Install cleanup engine",
                        Installation::Ready => "Remove local cleanup",
                    };
                    Button::new("manage-local-cleanup").debug_selector(|| "manage-local-cleanup".into())
                        .small().label(label).disabled(busy || (!installed && !crate::local_cleanup::AVAILABLE))
                        .on_click(cx.listener(move |this, _, _, cx| this.change_voice_model(None, installed, cx)))
                })
                .when(!crate::local_cleanup::AVAILABLE, |row| row.child(
                    div().text_size(px(11.0)).text_color(tokens.text_secondary)
                        .child("Source build: rebuild with SHOB_CLEANUP_WORKER to enable Clean.")
                ))
                .when(installation == Installation::ModelOnly && progress.is_none(), |row| row.child(
                    Button::new("remove-cleanup-model").small().ghost().label("Remove saved model")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.change_voice_model(None, true, cx)))
                ))
                .children(self.voice_models.message.as_ref().map(|message| {
                    div().text_size(px(11.0)).text_color(tokens.text_secondary).child(message.clone())
                })))
            .child(Button::new("dictation-cleanup-model").small().dropdown_caret(true).label(label)
                .debug_selector(|| "dictation-cleanup-model".into())
                .dropdown_menu_with_anchor(gpui::Anchor::TopLeft, move |menu, _, cx| {
                    let Some(state) = state.upgrade() else { return menu; };
                    let app = state.read(cx);
                    let selected = app.settings.dictation_cleanup_model.as_ref();
                    let clean = selected.is_none() && app.settings.dictation_clean;
                    let model_item = |model: &agent_auth::AgentModel| {
                        let weak = state.downgrade();
                        let checked = selected == Some(model);
                        let label = format!("{} / {}", app.agent_catalog.provider_name(&model.provider), model.display_id());
                        let model = model.clone();
                        PopupMenuItem::new(label).checked(checked).on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |app, cx| app.set_dictation_cleanup_model(Some(model.clone()), false, cx));
                        })
                    };
                    let weak = state.downgrade();
                    let clean_state = state.downgrade();
                    let mut menu = menu.scrollable(true).max_h(px(320.0))
                        .item(PopupMenuItem::new("Clean").checked(clean).on_click(move |_, _, cx| {
                            let _ = clean_state.update(cx, |app, cx| app.set_dictation_cleanup_model(None, true, cx));
                        }))
                        .item(PopupMenuItem::new("Off").checked(selected.is_none() && !clean).on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |app, cx| app.set_dictation_cleanup_model(None, false, cx));
                        }));
                    if app.settings.acp_agents_enabled {
                        let weak = state.downgrade();
                        menu = menu.separator().item(PopupMenuItem::label("ACP models"))
                            .item(PopupMenuItem::new("Rescan ACP agents").on_click(move |_, _, cx| {
                                let _ = weak.update(cx, |app, cx| app.refresh_acp_agents(true, cx));
                            }));
                        if let Some(paths) = app.acp_agents.paths() {
                            for (agent, path) in AGENTS.iter().zip(paths) {
                                let Some(path) = path else { continue; };
                                let mode = agent.cleanup_mode(path);
                                let mut models = app.agent_catalog.acp_data.models.iter().filter(|model| {
                                    model.provider == agent.id && (!model.id.is_empty() || mode == DictationCleanup::WorkerRpc)
                                }).peekable();
                                if mode == DictationCleanup::Unavailable {
                                    menu = menu.item(PopupMenuItem::new(format!("{} · tool-free cleanup unavailable", agent.name)).disabled(true));
                                } else if models.peek().is_none() {
                                    menu = menu.item(PopupMenuItem::new(format!("{} · no models found yet", agent.name)).disabled(true));
                                } else {
                                    for model in models {
                                        menu = menu.item(model_item(model));
                                    }
                                }
                            }
                        } else {
                            menu = menu.item(PopupMenuItem::label("Checking for installed ACP agents…"));
                        }
                    }
                    menu = menu.separator().item(PopupMenuItem::label("Connected providers"));
                    let data = &app.agent_catalog.data;
                    for model in data.models.iter().filter(|model| {
                        data.providers.iter().any(|p| p.id == model.provider && p.ready)
                    }) {
                        menu = menu.item(model_item(model));
                    }
                    menu
                }))
    }

    fn set_dictation_cleanup_model(
        &mut self,
        model: Option<agent_auth::AgentModel>,
        clean: bool,
        cx: &mut Context<Self>,
    ) {
        self.settings.dictation_cleanup_model = model;
        self.settings.dictation_clean = clean;
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn render_voice_models(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        let tokens = self.tokens(cx);
        let cleanup = crate::voice_dictation::supported_platform();
        let tab = if cleanup { self.voice_models.tab } else { VoiceTab::Models };
        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .when(cleanup, |page| page.child(self.render_voice_tabs(tab, cx)))
            .child(match tab {
                VoiceTab::Models => self.render_voice_model_grid(narrow, cx).into_any_element(),
                VoiceTab::Cleanup => self.render_dictation_cleanup_setting(narrow, cx).into_any_element(),
                VoiceTab::InputDevice => self.render_voice_input_settings(cx).into_any_element(),
                VoiceTab::Desktop => self.render_desktop_dictation_settings(cx).into_any_element(),
            })
            .when(cleanup, |page| {
                page.child(
                    div()
                        .pt(px(14.0))
                        .border_t_1()
                        .border_color(tokens.card_border)
                        .text_size(px(12.0))
                        .text_color(tokens.text_secondary)
                        .child("Composer dictation, desktop dictation, and calls transcribe on this device. Set a downloaded model as default to show the composer mic and make calls."),
                )
            })
    }

    fn render_voice_tabs(&self, active: VoiceTab, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let tokens = self.tokens(cx);
        div()
            .id("voice-tabs")
            .role(gpui::Role::TabList)
            .flex()
            .items_center()
            .gap(px(18.0))
            .border_b_1()
            .border_color(tokens.card_border)
            .children(
                [
                    (VoiceTab::Models, "Models"),
                    (VoiceTab::Cleanup, "Cleanup"),
                    (VoiceTab::InputDevice, "Input Device"),
                    (VoiceTab::Desktop, "Desktop"),
                ].map(|(tab, label)| self.render_voice_tab(tab, label, tab == active, cx)),
            )
    }

    fn render_desktop_dictation_settings(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let tokens = self.tokens(cx);
        let desktop = &self.voice_dictation.desktop;
        let shortcut = match desktop.shortcut_capture.as_ref() {
            Some(DesktopShortcutCapture::Waiting(_)) => "Press your shortcut…",
            Some(DesktopShortcutCapture::Ready(shortcut)) => shortcut,
            None => self.settings.desktop_dictation_shortcut.as_deref().unwrap_or("Record shortcut"),
        };
        let cleanup = if self.settings.dictation_cleanup_model.is_some() {
            "Cleanup: Uses your selected provider model."
        } else if !self.settings.dictation_clean {
            "Cleanup: Off"
        } else if self.voice_models.cleanup != crate::local_cleanup::Installation::Ready {
            "Cleanup: Install Clean on the Cleanup tab to enable automatic cleanup."
        } else if !self.composer_voice_model().is_some_and(|model| self.settings.uses_local_dictation_cleanup(model)) {
            "Cleanup: Choose an English-only speech model to use Clean."
        } else {
            "Cleanup: Clean runs automatically before pasting."
        };
        div()
            .id("desktop-dictation-settings")
            .debug_selector(|| "desktop-dictation-settings".into())
            .flex().flex_col().gap(px(8.0)).p(px(12.0)).rounded(px(8.0))
            .border_1().border_color(tokens.card_border).bg(tokens.card_bg)
            .child(div().text_size(px(13.0)).font_weight(gpui::FontWeight::SEMIBOLD).child("Desktop dictation"))
            .child(div().text_size(px(12.0)).text_color(tokens.text_secondary)
                .child("While Shob is open, press the shortcut once to record and again to insert the text into the focused app."))
            .when(crate::desktop_dictation::is_wayland(), |row| row.child(
                div().text_size(px(12.0)).text_color(tokens.text_secondary)
                    .child("Wayland: install wl-clipboard and approve keyboard access on first paste.")
            ))
            .child(div().flex().flex_wrap().items_center().gap(px(6.0))
                .child(Button::new("record-desktop-dictation-shortcut").small().outline()
                    .debug_selector(|| "record-desktop-dictation-shortcut".into())
                    .label(shortcut.to_owned())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.settings_focus.focus(window, cx);
                        this.shortcut_map.cancel();
                        this.voice_dictation.desktop.shortcut_capture = Some(DesktopShortcutCapture::Waiting(None));
                        cx.notify();
                    })))
                .when(desktop.shortcut_capture.is_some(), |row| {
                    row.child(Button::new("apply-desktop-dictation-shortcut").small().label("Save")
                        .disabled(!matches!(desktop.shortcut_capture, Some(DesktopShortcutCapture::Ready(_))))
                        .on_click(cx.listener(|this, _, _, cx| this.apply_desktop_dictation_shortcut(cx))))
                    .child(Button::new("cancel-desktop-dictation-shortcut").small().ghost().label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.voice_dictation.desktop.shortcut_capture = None;
                            cx.notify();
                        })))
                })
                .when(desktop.shortcut_capture.is_none() && self.settings.desktop_dictation_shortcut.is_some(), |row| {
                    row.child(Button::new("disable-desktop-dictation-shortcut").small().ghost().label("Turn off")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.desktop_dictation_shortcut = None;
                            this.register_desktop_dictation(cx);
                            this.schedule_workspace_save(cx);
                            cx.notify();
                        })))
                }))
            .when(desktop.shortcut_capture.is_some(), |card| card.child(
                div().text_size(px(12.0)).text_color(tokens.text_secondary)
                    .child(match &desktop.shortcut_capture {
                        Some(DesktopShortcutCapture::Waiting(Some(error))) => error.as_str(),
                        _ => "Press a key with Ctrl, Alt, Cmd, or Super. Enter saves; Esc cancels.",
                    }.to_owned())
            ))
            .child(div().text_size(px(12.0)).text_color(tokens.text_secondary)
                .child(desktop.status.clone().unwrap_or_else(|| "Off".into())))
            .when(!cfg!(target_os = "macos"), |card| card.child(
                div().flex().flex_wrap().items_center().gap(px(6.0)).text_size(px(12.0))
                    .text_color(tokens.text_secondary).child("Paste shortcut")
                    .children([
                        ("desktop-paste-standard", "Standard (Ctrl+V)", false),
                        ("desktop-paste-terminal", "Terminal (Ctrl+Shift+V)", true),
                    ].map(|(id, label, terminal)| {
                        Button::new(id).small().outline().label(label)
                            .debug_selector(move || id.into())
                            .when(self.settings.desktop_dictation_terminal_paste == terminal, |button| button.primary())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.settings.desktop_dictation_terminal_paste = terminal;
                                this.schedule_workspace_save(cx);
                                cx.notify();
                            }))
                    }))
            ))
            .children(desktop.last_issue.as_ref().map(|issue| {
                div().text_size(px(12.0)).text_color(tokens.text_secondary).child(issue.clone())
            }))
            .child(div().flex().flex_wrap().items_center().gap(px(6.0)).text_size(px(12.0))
                .text_color(tokens.text_secondary).child(cleanup)
                .child(Button::new("desktop-open-cleanup-settings").small().ghost().label("Cleanup settings")
                    .on_click(cx.listener(|this, _, _, cx| this.select_voice_tab(VoiceTab::Cleanup, cx)))))
    }

    fn apply_desktop_dictation_shortcut(&mut self, cx: &mut Context<Self>) {
        let Some(DesktopShortcutCapture::Ready(shortcut)) =
            self.voice_dictation.desktop.shortcut_capture.as_ref()
        else { return };
        self.settings.desktop_dictation_shortcut = Some(shortcut.clone());
        self.voice_dictation.desktop.shortcut_capture = None;
        self.register_desktop_dictation(cx);
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn render_voice_tab(
        &self,
        tab: VoiceTab,
        label: &'static str,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let tokens = self.tokens(cx);
        div()
            .id(("voice-tab", tab as usize))
            .debug_selector(move || format!("voice-tab-{label}"))
            .role(gpui::Role::Tab)
            .aria_label(label)
            .aria_selected(selected)
            .tab_index(0)
            .relative()
            .px(px(2.0))
            .pb(px(9.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .text_size(px(13.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(if selected { tokens.text_primary } else { tokens.text_secondary })
            .hover(move |el| el.text_color(tokens.text_primary))
            .focus_visible(move |el| el.bg(tokens.card_hover))
            .when(selected, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(-1.0))
                        .h(px(2.0))
                        .rounded_full()
                        .bg(tokens.ring),
                )
            })
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| this.select_voice_tab(tab, cx)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    this.select_voice_tab(tab, cx);
                }
            }))
    }

    fn render_voice_model_grid(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        use crate::speech_models::CATALOG;

        let tokens = self.tokens(cx);
        let (query, needle) = self.voice_models.search.as_ref().map_or_else(
            || (String::new(), String::new()),
            |(input, _)| {
                let query = input.read(cx).value().trim().to_owned();
                let needle = query.to_lowercase();
                (query, needle)
            },
        );
        let matches: Vec<_> = CATALOG
            .iter()
            .enumerate()
            .filter(|(_, model)| {
                needle.is_empty()
                    || model.name.to_lowercase().contains(&needle)
                    || model
                        .languages
                        .iter()
                        .any(|code| code.eq_ignore_ascii_case(&needle))
            })
            .collect();
        let page = div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .when_some(self.voice_models.search.as_ref(), |page, (input, _)| {
                page.child(
                    div()
                        .w_full()
                        .max_w(px(320.0))
                        .child(Input::new(input).small().cleanable(true)),
                )
            })
            .when(!crate::voice_dictation::supported_platform(), |page| {
                page.child(
                    div()
                        .text_size(px(13.0))
                        .text_color(tokens.text_secondary)
                        .child("Voice dictation is unavailable on this platform."),
                )
            })
            .children(self.voice_models.message.as_ref().map(|message| {
                div()
                    .text_size(px(12.0))
                    .text_color(tokens.block_failure)
                    .child(message.clone())
            }));
        let Some(installed) = &self.voice_models.installed else {
            return page.child(
                div()
                    .text_size(px(13.0))
                    .text_color(tokens.text_secondary)
                    .child("Checking downloaded models…"),
            );
        };
        page.child(if matches.is_empty() {
            div()
                .id("voice-models-empty")
                .debug_selector(|| "voice-models-empty".into())
                .text_size(px(13.0))
                .text_color(tokens.text_secondary)
                .child(format!("No models match “{query}”."))
                .into_any_element()
        } else {
            div()
                .grid()
                .grid_cols(if narrow { 1 } else { 2 })
                .gap(px(10.0))
                .children(matches.into_iter().map(|(index, model)| {
                    self.render_voice_model_card(index, model, installed[index], cx)
                }))
                .into_any_element()
        })
    }

    fn render_voice_model_card(
        &self,
        index: usize,
        model: &'static crate::speech_models::Model,
        installed: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        use crate::speech_models::Engine;

        let tokens = self.tokens(cx);
        let busy = self.voice_models.scanning || self.voice_models.job.is_some();
        let selected = installed && self.settings.default_voice_model.as_deref() == Some(&model.id);
        let job = self.voice_models.job.as_ref().filter(|job| job.index == Some(index));
        let progress = job.and_then(|job| job.progress.as_ref());
        let download_size = model.download_size();
        let size = if download_size >= 1_000_000_000 {
            format!("{:.1} GB", download_size as f64 / 1e9)
        } else {
            format!("{} MB", download_size.div_ceil(1_000_000))
        };
        let languages = if model.languages == ["en"] {
            "English".into()
        } else if model.languages.len() == 1 {
            model.languages[0].clone()
        } else if model.engine == Engine::TinyAsr {
            format!("{} language options", model.languages.len())
        } else {
            format!("{} languages", model.languages.len())
        };
        let engine = match model.engine {
            Engine::Tstt => "tstt",
            Engine::TinyAsr => "TinyASR",
            Engine::TranscribeCpp => "transcribe.cpp",
        };
        let mode = if model.supports_streaming { "Streaming" } else { "Batch" };
        let detail: SharedString = if model.engine == Engine::TinyAsr {
            format!("{} · {mode} · {}", model.name, model.license).into()
        } else {
            format!("{mode} · {engine} · {}", model.license).into()
        };
        let meta = if model.supports_streaming {
            format!("{size} · {languages} · {mode}")
        } else {
            format!("{size} · {languages}")
        };
        let status = match progress {
            Some(progress) => {
                let bytes = progress.bytes_written();
                let percent = bytes * 100 / download_size;
                let label = if progress.is_cancelled() {
                    "Cancelling…"
                } else if bytes == download_size {
                    "Verifying…"
                } else {
                    "Downloading…"
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .text_size(px(12.0))
                            .child(div().text_color(tokens.text_secondary).child(label))
                            .child(
                                div()
                                    .text_color(tokens.text_muted)
                                    .child(format!(
                                        "{} / {}",
                                        voice_download_bytes(bytes),
                                        voice_download_bytes(download_size)
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id(("voice-model-progress", index))
                            .role(gpui::Role::ProgressIndicator)
                            .aria_label("Download progress")
                            .aria_value(format!("{percent}%"))
                            .h(px(4.0))
                            .w_full()
                            .rounded_full()
                            .bg(tokens.meter_track())
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(percent as f32 / 100.0))
                                    .rounded_full()
                                    .bg(tokens.ring),
                            ),
                    )
                    .into_any_element()
            }
            None if job.is_some() => div()
                .text_size(px(12.0))
                .text_color(tokens.text_secondary)
                .child("Removing…")
                .into_any_element(),
            None => div()
                .id(("voice-model-meta", index))
                .truncate()
                .text_size(px(12.0))
                .text_color(tokens.text_secondary)
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(detail.clone()).build(window, cx)
                })
                .child(meta)
                .into_any_element(),
        };
        let actions = div().flex().items_center().gap(px(6.0));
        let actions = match progress {
            Some(progress) => actions.child(
                Button::new(("voice-cancel", index))
                    .small()
                    .label("Cancel")
                    .disabled(progress.is_cancelled())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(progress) = this
                            .voice_models
                            .job
                            .as_ref()
                            .filter(|job| job.index == Some(index))
                            .and_then(|job| job.progress.as_ref())
                        {
                            progress.cancel();
                            cx.notify();
                        }
                    })),
            ),
            None if job.is_some() => actions,
            None if !installed && !model.supports_dictation() => actions.child(
                div().text_size(px(12.0)).text_color(tokens.text_secondary).child("Unavailable on this platform"),
            ),
            None if !installed => actions.child(
                Button::new(("voice-download", index))
                    .small()
                    .label("Download")
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change_voice_model(Some(index), false, cx)
                    })),
            ),
            None => actions
                .when(!selected && model.supports_dictation(), |actions| {
                    actions.child(
                        Button::new(("voice-default", index))
                            .small()
                            .label("Set default")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.settings.default_voice_model = Some(model.id.clone());
                                this.schedule_workspace_save(cx);
                                cx.notify();
                            })),
                    )
                })
                .when(selected, |actions| {
                    actions.child(
                        div()
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded_full()
                            .bg(tokens.ring.opacity(0.12))
                            .text_color(tokens.ring)
                            .text_size(px(11.0))
                            .child("Default"),
                    )
                })
                .child(
                    Button::new(("voice-remove", index))
                        .small()
                        .label("Remove")
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change_voice_model(Some(index), true, cx)
                        })),
                ),
        };
        div()
            .id(("voice-model", index))
            .debug_selector(move || format!("voice-model-{index}"))
            .min_w_0()
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(12.0))
            .p(px(12.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(tokens.card_border)
            .bg(tokens.card_bg)
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(model.name.clone()),
                    )
                    .child(status),
            )
            .child(actions)
    }
}
