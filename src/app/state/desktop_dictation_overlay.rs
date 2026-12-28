include!("desktop_dot_scope.rs");

#[derive(Default)]
struct DesktopDictationUi {
    registration: Option<crate::desktop_dictation::Registration>,
    listener: Option<gpui::Task<()>>,
    paster: Option<crate::desktop_dictation::Paste>,
    status: Option<String>,
    last_issue: Option<String>,
    session: Option<DesktopDictation>,
    notice: Option<gpui::WindowHandle<DesktopDictationPill>>,
    notice_generation: u64,
    shortcut_capture: Option<DesktopShortcutCapture>,
}

enum DesktopShortcutCapture {
    Waiting(Option<String>),
    Ready(String),
}

fn desktop_shortcut_from_keystroke(keystroke: &gpui::Keystroke) -> Option<String> {
    let recorded = shortcuts::Stroke::record(keystroke)?;
    Some(
        recorded
            .split('+')
            .map(|part| match part {
                "mod" if cfg!(target_os = "macos") => "Cmd".into(),
                "mod" | "ctrl" => "Ctrl".into(),
                "meta" => "Super".into(),
                "alt" => "Alt".into(),
                "shift" => "Shift".into(),
                other => other.to_ascii_uppercase(),
            })
            .collect::<Vec<_>>()
            .join("+"),
    )
}

struct DesktopDictation {
    stop: smol::channel::Sender<()>,
    abort: smol::channel::Sender<()>,
    window: Option<gpui::WindowHandle<DesktopDictationPill>>,
    waveform: Entity<DesktopDotScope>,
}

impl Drop for DesktopDictation {
    fn drop(&mut self) {
        self.stop.close();
        self.abort.close();
    }
}

struct DesktopDictationPill {
    waveform: Option<Entity<DesktopDotScope>>,
    notice: Option<DesktopNotice>,
    copy: Option<String>,
    abort: Option<smol::channel::Sender<()>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DesktopNotice {
    NoSpeech,
    NoModel,
    Failed,
    PasteFailed,
}

impl DesktopNotice {
    fn label(self) -> &'static str {
        match self {
            Self::NoSpeech => "No speech",
            Self::NoModel => "Choose a speech model",
            Self::Failed => "Dictation failed",
            Self::PasteFailed => "Couldn’t paste",
        }
    }
}

impl Render for DesktopDictationPill {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = crate::theme::active_tokens(cx);
        if let Some(waveform) = &self.waveform {
            return div()
                .id("desktop-dictation-pill")
                .debug_selector(|| "desktop-dictation-pill".into())
                .size_full()
                .aria_label(match waveform.read(cx).stage {
                    desktop_scope::Stage::Recording => "Recording. Click to cancel.",
                    desktop_scope::Stage::Processing => "Transcribing. Click to cancel.",
                    _ => "Dictation finished",
                })
                .when(self.abort.is_some(), |pill| {
                    pill.cursor_pointer()
                        .on_click(cx.listener(|this, _, window, _| {
                            if let Some(abort) = &this.abort {
                                abort.close();
                            }
                            window.remove_window();
                        }))
                })
                .child(waveform.clone());
        }
        let brief = self.notice == Some(DesktopNotice::NoSpeech);
        div()
            .id("desktop-dictation-pill")
            .debug_selector(|| "desktop-dictation-pill".into())
            .size_full()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(8.0))
            .rounded_full()
            .border_1()
            .border_color(tokens.card_border)
            .bg(tokens.window_bg)
            .text_color(tokens.text_primary)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.0))
                    .when(brief, |label| label.text_center())
                    .child(self.notice.map(DesktopNotice::label).unwrap_or_default()),
            )
            .when(self.copy.is_some(), |pill| {
                pill.child(
                    Button::new("copy-desktop-dictation")
                        .small()
                        .label("Copy")
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(text) = this.copy.take() {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                            }
                            window.remove_window();
                        })),
                )
            })
            .when(!brief, |pill| {
                pill.child(
                    Button::new("close-desktop-dictation")
                        .small()
                        .label("×")
                        .on_click(|_, window, _| window.remove_window()),
                )
            })
    }
}

fn desktop_dictation_window_options(cx: &gpui::App, notice: bool) -> gpui::WindowOptions {
    let dimensions = size(px(if notice { 248.0 } else { 132.0 }), px(46.0));
    let bounds = cx.primary_display().map_or_else(
        || Bounds::centered(None, dimensions, cx),
        |display| {
            let visible = display.visible_bounds();
            Bounds::new(
                gpui::point(
                    visible.center().x - dimensions.width / 2.,
                    visible.bottom() - px(52.),
                ),
                dimensions,
            )
        },
    );
    #[cfg(target_os = "linux")]
    let kind = if crate::desktop_dictation::is_wayland() {
        use gpui::layer_shell::{Anchor, KeyboardInteractivity, LayerShellOptions};
        gpui::WindowKind::LayerShell(LayerShellOptions {
            namespace: "shob-dictation".into(),
            anchor: Anchor::BOTTOM,
            margin: Some((px(0.), px(0.), px(16.), px(0.))),
            keyboard_interactivity: KeyboardInteractivity::None,
            ..Default::default()
        })
    } else {
        gpui::WindowKind::PopUp
    };
    #[cfg(not(target_os = "linux"))]
    let kind = gpui::WindowKind::PopUp;
    gpui::WindowOptions {
        kind,
        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: false,
        is_resizable: false,
        is_minimizable: false,
        is_movable: false,
        window_background: gpui::WindowBackgroundAppearance::Transparent,
        window_decorations: Some(gpui::WindowDecorations::Client),
        ..Default::default()
    }
}

impl AppState {
    fn register_desktop_dictation(&mut self, cx: &mut Context<Self>) {
        use crate::desktop_dictation::{Event, Registration};
        self.cancel_desktop_dictation(cx);
        let desktop = &mut self.voice_dictation.desktop;
        desktop.listener = None;
        desktop.registration = None;
        desktop.paster = None;
        desktop.status = None;
        desktop.last_issue = None;
        let Some(shortcut) = self.settings.desktop_dictation_shortcut.as_deref() else {
            return;
        };
        if !crate::voice_dictation::supported_platform() {
            return;
        }
        let (send, events) = smol::channel::bounded(4);
        match Registration::start(shortcut, send) {
            Ok(registration) => {
                desktop.registration = Some(registration);
                desktop.status = Some("Waiting for desktop shortcut approval…".into());
            }
            Err(error) => {
                desktop.status = Some(format!("{error:#}"));
                return;
            }
        }
        desktop.listener = Some(cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this
                    .update(cx, |this, cx| {
                        match event {
                            Event::Ready(paster, name) => {
                                this.voice_dictation.desktop.paster = Some(paster);
                                this.voice_dictation.desktop.status =
                                    Some(format!("Active: {name}"));
                            }
                            Event::Toggle => {
                                if this.voice_dictation.desktop.shortcut_capture.is_none() {
                                    this.toggle_desktop_dictation(cx);
                                }
                            }
                            Event::Failed(error) => {
                                this.cancel_desktop_dictation(cx);
                                this.voice_dictation.desktop.paster = None;
                                this.voice_dictation.desktop.status = Some(error);
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn cancel_desktop_dictation(&mut self, cx: &mut Context<Self>) {
        let desktop = &mut self.voice_dictation.desktop;
        desktop.notice_generation += 1;
        for overlay in [
            desktop.session.take().and_then(|session| session.window),
            desktop.notice.take(),
        ]
        .into_iter()
        .flatten()
        {
            let _ = overlay.update(cx, |_, window, _| window.remove_window());
        }
    }

    fn desktop_dictation_notice(
        &mut self,
        notice: DesktopNotice,
        copy: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.voice_dictation.desktop.notice_generation += 1;
        if let Some(old) = self.voice_dictation.desktop.notice.take() {
            let _ = old.update(cx, |_, window, _| window.remove_window());
        }
        let brief = notice == DesktopNotice::NoSpeech;
        let options = desktop_dictation_window_options(cx, !brief);
        let generation = self.voice_dictation.desktop.notice_generation;
        let opening = cx.open_window(options, move |_, cx| {
            cx.new(|_| DesktopDictationPill {
                waveform: None,
                notice: Some(notice),
                copy,
                abort: None,
            })
        });
        cx.spawn(async move |this, cx| {
            let Ok(window) = opening.await else { return };
            let installed = this.update(cx, |this, cx| {
                if this.voice_dictation.desktop.notice_generation != generation {
                    return false;
                }
                this.voice_dictation.desktop.notice = Some(window);
                if brief {
                    Self::expire_desktop_notice(window, DotDuration::from_secs(2), cx);
                }
                true
            });
            if !installed.unwrap_or(false) {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
        })
        .detach();
    }

    fn expire_desktop_notice(
        window: gpui::WindowHandle<DesktopDictationPill>,
        after: DotDuration,
        cx: &mut Context<Self>,
    ) {
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            executor.timer(after).await;
            let _ = this.update(cx, |this, cx| {
                if this.voice_dictation.desktop.notice == Some(window) {
                    this.voice_dictation.desktop.notice = None;
                    let _ = window.update(cx, |_, window, _| window.remove_window());
                }
            });
        })
        .detach();
    }

    fn toggle_desktop_dictation(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.voice_dictation.desktop.session.as_ref() {
            if !session.abort.is_closed() {
                session.stop.close();
                session
                    .waveform
                    .update(cx, DesktopDotScope::begin_processing);
            }
            return;
        }
        self.voice_dictation.desktop.notice_generation += 1;
        if let Some(old) = self.voice_dictation.desktop.notice.take() {
            let _ = old.update(cx, |_, window, _| window.remove_window());
        }
        if self.voice_dictation.call.is_some()
            || self.voice_dictation.session.is_some()
            || crate::agent_manage::voice_recording(cx)
        {
            return;
        }
        let Some(paster) = self.voice_dictation.desktop.paster.clone() else {
            return;
        };
        let Some(model) = self.composer_voice_model() else {
            self.voice_dictation.desktop.last_issue =
                Some("Recording: choose an installed speech model.".into());
            self.desktop_dictation_notice(DesktopNotice::NoModel, None, cx);
            return;
        };
        let device = self.settings.voice_input_device.clone();
        let agent = self
            .settings
            .dictation_cleanup_model
            .clone()
            .filter(|model| match model.backend {
                agent_auth::ModelBackend::Embedded => true,
                agent_auth::ModelBackend::Acp => self.settings.acp_agents_enabled,
                _ => false,
            });
        let clean = self.settings.uses_local_dictation_cleanup(model);
        let terminal_paste = self.settings.desktop_dictation_terminal_paste;
        let cwd = self.scratch_dir.clone();
        let (stop, stopped) = smol::channel::bounded(1);
        let (abort, aborted) = smol::channel::bounded(1);
        let waveform = cx.new(|_| DesktopDotScope::default());
        let options = desktop_dictation_window_options(cx, false);
        self.voice_dictation.desktop.session = Some(DesktopDictation {
            stop,
            abort: abort.clone(),
            window: None,
            waveform: waveform.clone(),
        });
        let scope = waveform.clone();
        let overlay = cx.open_window(options, move |window, cx| {
            let removed = abort.clone();
            window.on_window_should_close(cx, move |_, _| {
                removed.close();
                true
            });
            cx.new(|_| DesktopDictationPill {
                waveform: Some(scope),
                notice: None,
                copy: None,
                abort: Some(abort.clone()),
            })
        });
        let executor = cx.background_executor().clone();
        let (sender, updates) = smol::channel::bounded(4);
        let clean_root = clean.then(|| {
            let root = crate::speech_models::directory();
            let warm_root = root.clone();
            executor
                .spawn(smol::unblock(move || {
                    if crate::local_cleanup::installed(&warm_root) {
                        crate::local_cleanup::warm(&warm_root);
                    }
                }))
                .detach();
            root
        });
        let cancelled = aborted.clone();
        cx.spawn(async move |this, cx| {
            use crate::voice_dictation::Event;
            let window = overlay.await.ok();
            let installed = this.update(cx, |this, _| {
                let desktop = &mut this.voice_dictation.desktop;
                let Some(session) = desktop.session.as_mut().filter(|s| s.waveform == waveform)
                else {
                    return false;
                };
                session.window = window;
                if window.is_none() {
                    desktop.last_issue = Some("Could not open the dictation overlay.".into());
                    desktop.session.take();
                }
                true
            });
            let Some(window) = window else { return };
            if !installed.unwrap_or(false) {
                let _ = window.update(cx, |_, window, _| window.remove_window());
                return;
            }
            let worker = executor.spawn(smol::future::race(
                async move {
                    let _ = cancelled.recv().await;
                    Ok(())
                },
                crate::voice_dictation::run_desktop(model, device, stopped, sender),
            ));
            let mut buffer = BufferedDictation::default();
            while let Ok(event) = updates.recv().await {
                match event {
                    Event::InputLevel { levels, speech } => {
                        waveform.update(cx, |waveform, cx| waveform.meter(levels, speech, cx));
                    }
                    Event::Finalizing => {
                        waveform.update(cx, DesktopDotScope::begin_processing);
                    }
                    Event::Transcript {
                        text,
                        final_segment,
                    } => buffer.push(&text, final_segment),
                }
            }
            let transcribed = worker.await;
            let mut text = buffer.text;
            let mut attempted_paste = false;
            let outcome = if aborted.is_closed() {
                Ok(())
            } else if let Err(error) = transcribed {
                Err(error)
            } else if text.is_empty() {
                Err(crate::voice_dictation::NoSpeechRecognized.into())
            } else {
                if !buffer.capped {
                    let polished = smol::future::race(
                        async {
                            let _ = aborted.recv().await;
                            None
                        },
                        async {
                            if let Some(root) = clean_root {
                                return crate::local_cleanup::clean(root, model, text.clone())
                                    .await;
                            } else if let Some(agent) = agent {
                                return if agent.is_acp() {
                                    crate::acp_session::clean_up_dictation(
                                        &agent.provider,
                                        &agent.id,
                                        &text,
                                    )
                                    .await
                                } else {
                                    crate::agent_tasks::clean_up_dictation(
                                        cwd,
                                        agent.provider,
                                        agent.id,
                                        &text,
                                    )
                                    .await
                                };
                            }
                            None
                        },
                    )
                    .await;
                    if let Some(polished) = polished.filter(|polished| !polished.trim().is_empty())
                    {
                        text = polished;
                    }
                }
                if aborted.is_closed() {
                    Ok(())
                } else {
                    attempted_paste = true;
                    paster.insert(text.clone(), terminal_paste, &aborted).await
                }
            };
            let _ = this.update(cx, |this, cx| {
                if this
                    .voice_dictation
                    .desktop
                    .session
                    .as_ref()
                    .is_none_or(|s| s.window != Some(window))
                {
                    return;
                }
                let cancelled = aborted.is_closed();
                let desktop = &mut this.voice_dictation.desktop;
                desktop.session.take();
                match outcome {
                    Ok(()) if !cancelled => {
                        desktop.last_issue = None;
                        waveform.update(cx, DesktopDotScope::finish);
                        let _ = window.update(cx, |pill, _, cx| {
                            pill.abort = None;
                            cx.notify();
                        });
                        desktop.notice = Some(window);
                        Self::expire_desktop_notice(window, DotDuration::from_millis(450), cx);
                    }
                    Err(error) if !cancelled => {
                        let _ = window.update(cx, |_, window, _| window.remove_window());
                        let notice = if attempted_paste {
                            DesktopNotice::PasteFailed
                        } else if error.is::<crate::voice_dictation::NoSpeechRecognized>() {
                            DesktopNotice::NoSpeech
                        } else {
                            DesktopNotice::Failed
                        };
                        this.voice_dictation.desktop.last_issue = Some(format!(
                            "{}: {error:#}",
                            if attempted_paste {
                                "Paste"
                            } else {
                                "Recording"
                            }
                        ));
                        this.desktop_dictation_notice(
                            notice,
                            (!text.is_empty()).then_some(text),
                            cx,
                        );
                    }
                    _ => {
                        let _ = window.update(cx, |_, window, _| window.remove_window());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
