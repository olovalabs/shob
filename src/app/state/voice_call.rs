#[derive(Clone, Copy, PartialEq, Eq)]
enum VoiceCallPhase {
    Starting,
    Listening,
    Transcribing,
    Muted,
    Waiting,
    Speaking,
    Interrupting,
    Approval,
    Failed,
}

struct VoiceCallPanel {
    owner: gpui::WeakEntity<AppState>,
    focus: gpui::FocusHandle,
    phase: VoiceCallPhase,
    issue: Option<String>,
    muted: bool,
    playback: crate::voice_call_tts::PlaybackOptions,
    collapsed: bool,
    started_at: Option<std::time::Instant>,
    _clock: Option<gpui::Task<()>>,
}

impl VoiceCallPanel {
    fn elapsed(&self, cx: &App) -> Option<std::time::Duration> {
        Some(
            cx.background_executor()
                .now()
                .saturating_duration_since(self.started_at?),
        )
    }

    fn start_clock(&mut self, cx: &mut Context<Self>) {
        use std::time::Duration;
        if self.started_at.is_some() {
            return;
        }
        let executor = cx.background_executor().clone();
        let start = executor.now();
        self.started_at = Some(start);
        self._clock = Some(cx.spawn(async move |panel, cx| {
            loop {
                let elapsed = executor.now().saturating_duration_since(start);
                executor
                    .timer(Duration::from_secs(elapsed.as_secs() + 1) - elapsed)
                    .await;
                if panel.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }
}

fn call_pill_colors(
    cx: &App,
    background: Hsla,
    foreground: Hsla,
) -> gpui_component::button::ButtonCustomVariant {
    gpui_component::button::ButtonCustomVariant::new(cx)
        .color(background)
        .foreground(foreground)
        .hover(background.blend(foreground.opacity(0.08)))
        .active(background.blend(foreground.opacity(0.16)))
}

impl VoiceCallPhase {
    fn status(self, muted: bool) -> &'static str {
        use VoiceCallPhase::*;
        match self {
            Starting => "Connecting…",
            Listening => "Listening. Ask anything.",
            Transcribing => "Transcribing…",
            Muted if muted => "Microphone muted",
            Muted => "Resuming microphone…",
            Waiting => "Waiting for the agent…",
            Speaking => "Agent speaking · microphone paused",
            Interrupting => "Stopping the reply…",
            Approval => "End the call to respond in chat.",
            Failed => "Call stopped",
        }
    }
}

impl Render for VoiceCallPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_component::{
            button::ButtonVariants as _,
            menu::{DropdownMenu as _, PopupMenuItem},
        };
        let theme = cx.theme();
        let foreground = theme.popover_foreground;
        let muted = theme.muted_foreground;
        let surface = theme.popover.blend(foreground.opacity(0.035));
        let ring = theme.ring;
        let border = theme.border;
        let chrome = call_pill_colors(cx, surface.blend(foreground.opacity(0.08)), muted);
        let (end_bg, end_fg) = if theme.mode.is_dark() {
            (Hsla { l: theme.danger.l.min(0.48), ..theme.danger }, foreground)
        } else {
            (theme.danger, theme.danger_foreground)
        };
        let end_style = call_pill_colors(cx, end_bg, end_fg);
        let phase = self.phase;
        let failed = phase == VoiceCallPhase::Failed;
        let status: SharedString = self.issue.as_deref()
            .map_or_else(|| phase.status(self.muted).into(), |issue| issue.to_owned().into());
        let icon = |path| svg().path(path).size(px(14.0)).text_color(muted);
        let control = |id, label| {
            Button::new(id).small().size(px(28.0)).px_0().rounded(px(14.0))
                .custom(chrome).aria_label(label).tooltip(label)
        };
        let elapsed = self.elapsed(cx).unwrap_or_default().as_secs();
        let owner = self.owner.clone();
        let mic_owner = owner.clone();
        let speaker_owner = owner.clone();
        let speed_owner = owner.clone();
        let action_owner = owner.clone();
        let speed = self.playback.speed;
        let collapsed = self.collapsed;
        let (mic_icon, mic_label) = if self.muted {
            ("icons/mic-off.svg", "Unmute microphone")
        } else {
            ("icons/mic.svg", "Mute microphone")
        };
        let (speaker_icon, speaker_label) = if self.playback.muted {
            ("icons/call-speaker-off.svg", "Unmute speaker")
        } else {
            ("icons/call-speaker.svg", "Mute speaker")
        };
        let context_action = match phase {
            VoiceCallPhase::Listening => Some("Send now"),
            VoiceCallPhase::Waiting | VoiceCallPhase::Speaking => Some("Interrupt"),
            VoiceCallPhase::Failed => Some("Try again"),
            _ => None,
        };
        div()
            .id("agent-call-active")
            .debug_selector(|| "agent-call-active".into())
            .role(gpui::Role::Group)
            .aria_label("Voice call")
            .key_context("ShobVoiceCall")
            .track_focus(&self.focus)
            .tab_group()
            .w_full()
            .max_w(px(716.0))
            .min_w_0()
            .flex()
            .flex_col()
            .rounded(px(16.0))
            .border_1()
            .border_color(border)
            .bg(surface)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .h(px(44.0))
                    .px(px(8.0))
                    .child(
                        div().flex_1().min_w_0().flex().items_center().gap(px(6.0))
                            .child(svg().path("icons/audio-lines.svg").size(px(14.0)).flex_none().text_color(ring))
                            .child(div().truncate().text_size(px(12.0)).text_color(foreground).child("Shob"))
                            .child(div().flex_none().text_size(px(11.0)).text_color(muted)
                                .child(format!("{}:{:02}", elapsed / 60, elapsed % 60))),
                    )
                    .child(
                        control("agent-call-mute", mic_label)
                            .disabled(failed)
                            .debug_selector(|| "agent-call-mute".into())
                            .child(icon(mic_icon))
                            .on_click(move |_, _, cx| {
                                let _ = mic_owner.update(cx, |app, cx| app.toggle_voice_call_mute(cx));
                            }),
                    )
                    .child(
                        control("agent-call-speaker", speaker_label)
                            .disabled(failed)
                            .debug_selector(|| "agent-call-speaker".into())
                            .child(icon(speaker_icon))
                            .on_click(move |_, _, cx| {
                                let _ = speaker_owner.update(cx, |app, cx| {
                                    app.update_call_playback(cx, |options| options.muted = !options.muted);
                                });
                            }),
                    )
                    .child(
                        Button::new("agent-call-speed").small().compact().h(px(28.0)).rounded(px(14.0))
                            .disabled(failed)
                            .debug_selector(|| "agent-call-speed".into())
                            .custom(chrome).aria_label("Playback speed").tooltip("Playback speed")
                            .child(icon("icons/call-speed.svg"))
                            .child(svg().path("icons/chevron-down.svg").size(px(10.0)).text_color(muted))
                            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
                                [(75, "0.75×"), (100, "1×"), (125, "1.25×"), (150, "1.5×")]
                                    .into_iter().fold(menu, |menu, (value, label)| {
                                        let owner = speed_owner.clone();
                                        menu.item(PopupMenuItem::element(move |_, _| {
                                            div().id(("agent-call-speed-option", usize::from(value)))
                                                .debug_selector(move || format!("agent-call-speed-{value}"))
                                                .flex_1().child(label)
                                        }).checked(speed == value).on_click(
                                            move |_, _, cx| {
                                                let _ = owner.update(cx, |app, cx| {
                                                    app.update_call_playback(cx, |options| options.speed = value);
                                                });
                                            },
                                        ))
                                    })
                            }),
                    )
                    .child(
                        Button::new("agent-call-collapse").small().ghost().size(px(28.0)).px_0()
                            .debug_selector(|| "agent-call-collapse".into())
                            .aria_label(if collapsed { "Expand call" } else { "Collapse call" })
                            .child(icon(if collapsed { "icons/chevron-up.svg" } else { "icons/chevron-down.svg" }))
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel.collapsed = !panel.collapsed;
                                cx.notify();
                            })),
                    )
                    .child(div().w(px(1.0)).h(px(16.0)).flex_none().bg(border))
                    .child(
                        Button::new("agent-call-end").small().compact().h(px(28.0)).rounded(px(14.0))
                            .debug_selector(|| "agent-call-end".into())
                            .custom(end_style).aria_label("End call").tooltip("End call")
                            .child(div().flex().items_center().gap(px(4.0))
                                .child(svg().path("icons/x.svg").size(px(12.0)).text_color(end_fg))
                                .child("End"))
                            .on_click(move |_, window, cx| {
                                let _ = owner.update(cx, |app, cx| app.dismiss_voice_call(window, cx));
                            }),
                    ),
            )
            .when(!collapsed, |panel| panel.child(
                div()
                    .id("agent-call-body")
                    .debug_selector(|| "agent-call-body".into())
                    .min_h(px(52.0))
                    .border_t_1()
                    .border_color(border)
                    .px(px(19.0))
                    .py(px(10.0))
                    .bg(gpui::linear_gradient(
                        180.0,
                        gpui::linear_color_stop(ring.opacity(0.0), 0.26),
                        gpui::linear_color_stop(ring.opacity(0.15), 1.0),
                    ))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().id("agent-call-status").role(gpui::Role::Status)
                        .flex_1().min_w_0().text_size(px(14.0)).text_color(muted).child(status))
                    .children(context_action.map(|label| {
                        Button::new("agent-call-turn-action").small().ghost().compact().label(label)
                            .on_click(move |_, _, cx| {
                                let _ = action_owner.update(cx, |app, cx| {
                                    match phase {
                                        VoiceCallPhase::Failed => app.start_voice_call(cx),
                                        VoiceCallPhase::Listening => app.finish_voice_call_recording(cx),
                                        _ => app.interrupt_voice_call(cx),
                                    }
                                });
                            })
                    })),
            ))
    }
}

struct VoiceCall {
    pane: usize,
    generation: String,
    conversation: String,
    panel: Entity<VoiceCallPanel>,
    runtime: Option<VoiceCallRuntime>,
}

struct VoiceCallRuntime {
    capture: smol::channel::Sender<CallCaptureCommand>,
    _capture_task: gpui::Task<()>,
    capture_ready: bool,
    recording: Option<CallRecording>,
    muted: bool,
    tts: CallTts,
    awaiting_reply: bool,
    interrupted: bool,
    queued: usize,
    reply: VoiceReplyBuffer,
}

struct CallRecording {
    stop: smol::channel::Sender<()>,
    discard: smol::channel::Sender<()>,
    discarded: bool,
}

struct CallCaptureCommand {
    stop: smol::channel::Receiver<()>,
    discard: smol::channel::Receiver<()>,
}

struct CallTts {
    queue: smol::channel::Sender<String>,
    _task: gpui::Task<()>,
    ready: bool,
    playback: tokio::sync::watch::Sender<crate::voice_call_tts::PlaybackOptions>,
}

impl CallTts {
    fn spawn(options: crate::voice_call_tts::PlaybackOptions, cx: &mut Context<AppState>) -> Self {
        let (queue, input) = smol::channel::bounded(32);
        let (output, events) = smol::channel::bounded(4);
        let (playback, options) = tokio::sync::watch::channel(options);
        let task = cx
            .background_executor()
            .spawn(crate::voice_call_tts::run(input, output, options));
        let task = cx.spawn(async move |owner, cx| {
            while let Ok(event) = events.recv().await {
                if owner
                    .update(cx, |app, cx| app.voice_call_tts_event(event, cx))
                    .is_err()
                {
                    return;
                }
            }
            let result = task.await;
            let _ = owner.update(cx, |app, cx| {
                app.fail_voice_call(
                    result.err().map_or_else(
                        || "Heart v4 stopped unexpectedly.".into(),
                        |error| format!("{error:#}"),
                    ),
                    cx,
                );
            });
        });
        Self {
            queue,
            _task: task,
            ready: false,
            playback,
        }
    }
}

enum CallCaptureEvent {
    Ready,
    Finalizing,
    Transcript(String),
}

impl VoiceCall {
    fn matches(&self, pane: &TerminalPane) -> bool {
        self.pane == pane.id
            && self.generation == pane.generation
            && self.conversation == pane.chat.conversation_key
            && pane.chat.active
            && !pane.chat.has_inline_worker()
            && pane.chat.auth.is_none()
    }

    fn phase(&self, phase: VoiceCallPhase, issue: Option<String>, cx: &mut Context<AppState>) {
        let muted = self.runtime.as_ref().is_some_and(|rt| rt.muted);
        self.panel.update(cx, |panel, cx| {
            if matches!(phase, VoiceCallPhase::Listening | VoiceCallPhase::Muted) {
                panel.start_clock(cx);
            } else if phase == VoiceCallPhase::Failed {
                panel.started_at = None;
                panel._clock = None;
                panel.collapsed = false;
                panel.playback = Default::default();
            }
            if panel.phase != phase || panel.issue != issue || panel.muted != muted {
                panel.phase = phase;
                panel.issue = issue;
                panel.muted = muted;
                cx.notify();
            }
        });
    }

    fn queue_reply(&mut self, text: &str, finish: bool, cx: &mut Context<AppState>) {
        let Some(runtime) = self
            .runtime
            .as_mut()
            .filter(|rt| rt.awaiting_reply && !rt.interrupted)
        else {
            return;
        };
        let was_speaking = runtime.queued > 0;
        let status = runtime.reply.push(text, finish, |text| {
            runtime.tts.queue.try_send(text).map_err(|_| ())?;
            runtime.queued += 1;
            Ok(())
        });
        if status.is_err() {
            self.runtime = None;
            self.phase(
                VoiceCallPhase::Failed,
                Some(
                    "The reply was too long to queue for speech. Read the full reply in chat."
                        .into(),
                ),
                cx,
            );
        } else if !was_speaking && runtime.queued > 0 {
            self.phase(VoiceCallPhase::Speaking, None, cx);
        }
    }
}

impl AppState {
    fn render_voice_call_button(
        &self,
        pane: usize,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        div()
            .id(("agent-call", pane))
            .debug_selector(|| "agent-call".into())
            .size(px(28.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(tokens.primary_btn_bg)
            .cursor_pointer()
            .tab_index(0)
            .role(gpui::Role::Button)
            .aria_label("Call agent")
            .hover(|style| style.bg(tokens.primary_btn_hover))
            .focus_visible(|style| style.bg(tokens.primary_btn_hover))
            .tooltip(|window, cx| {
                gpui_component::tooltip::Tooltip::new("Call agent").build(window, cx)
            })
            .child(
                svg()
                    .path("icons/audio-lines.svg")
                    .size(px(15.0))
                    .text_color(tokens.primary_btn_fg),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_voice_call(pane, window, cx);
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    this.open_voice_call(pane, window, cx);
                }
            }))
    }

    fn voice_call_panel(&self, pane: &TerminalPane) -> Option<Entity<VoiceCallPanel>> {
        self.voice_dictation.call.as_ref()
            .filter(|call| call.matches(pane))
            .map(|call| call.panel.clone())
    }

    fn open_voice_call(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice_dictation.call.is_some() {
            return;
        }
        let Some(pane) = self.pane_ref(id).filter(|pane| {
            pane.chat.active && !pane.chat.has_inline_worker() && pane.chat.auth.is_none()
        }) else {
            return;
        };
        let generation = pane.generation.clone();
        let conversation = pane.chat.conversation_key.clone();
        self.focus_pane_input(id, window, cx);
        let owner = cx.weak_entity();
        let focus = cx.focus_handle();
        let panel = cx.new(|_| VoiceCallPanel {
            owner,
            focus: focus.clone(),
            phase: VoiceCallPhase::Starting,
            issue: None,
            muted: false,
            playback: Default::default(),
            collapsed: false,
            started_at: None,
            _clock: None,
        });
        self.voice_dictation.call = Some(VoiceCall {
            pane: id,
            generation,
            conversation,
            panel,
            runtime: None,
        });
        focus.focus(window, cx);
        self.start_voice_call(cx);
        cx.notify();
    }

    fn voice_call_target(&self) -> Option<&TerminalPane> {
        let call = self.voice_dictation.call.as_ref()?;
        if self.active_view != ActiveView::Workspace
            || self.focused_pane_id != Some(call.pane)
            || self.clear_data_running
        {
            return None;
        }
        let session = self.active_session()?;
        let pane = session.panes.iter().find(|pane| pane.id == call.pane)?;
        let visible = if session.kind == SessionKind::Agent {
            self.one_mode_pane(session).is_some_and(|owner| owner.id == pane.id)
                && !self.tool_panel_chat_is_collapsed(pane)
        } else {
            !pane.tool_panel
                && !pane.one_mode
                && session.maximized_pane_id.is_none_or(|id| id == pane.id)
                && !pane.files_active
        };
        (visible && pane.diff_preview.is_none() && pane.markdown_preview.is_none() && call.matches(pane))
            .then_some(pane)
    }

    fn start_voice_call(&mut self, cx: &mut Context<Self>) {
        if self
            .voice_dictation
            .call
            .as_ref()
            .is_none_or(|call| call.runtime.is_some())
        {
            return;
        }
        let Some(pane) = self.voice_call_target() else {
            return self.fail_voice_call("This conversation is no longer open.".into(), cx);
        };
        if !voice_call_can_send(pane) {
            return self.fail_voice_call(
                "Finish the current turn or select an agent model before starting a call.".into(),
                cx,
            );
        }
        if self.voice_dictation.session.is_some()
            || self.voice_dictation.desktop.session.is_some()
            || crate::agent_manage::voice_recording(cx)
        {
            return self.fail_voice_call(
                "Stop the other microphone recording before starting a call.".into(),
                cx,
            );
        }
        let Some(model) = self.composer_voice_model() else {
            return self.fail_voice_call(
                "Download and select a speech-to-text model in Settings → Voice → Models."
                    .into(),
                cx,
            );
        };
        let device = self.settings.voice_input_device.clone();
        let (capture, commands) = smol::channel::bounded(1);
        let (output, updates) = smol::channel::bounded(1);
        let worker = cx.background_executor().spawn(async move {
            use crate::voice_dictation::CallDecoder;
            let mut decoder = CallDecoder::prepare(model).await?;
            output.send(CallCaptureEvent::Ready).await?;
            while let Ok(CallCaptureCommand { stop, discard }) = commands.recv().await {
                let text = decoder
                    .listen(device.clone(), stop, discard, || {
                        let _ = output.try_send(CallCaptureEvent::Finalizing);
                    })
                    .await?;
                output.send(CallCaptureEvent::Transcript(text)).await?;
            }
            Ok::<(), anyhow::Error>(())
        });
        let task = cx.spawn(async move |owner, cx| {
            while let Ok(event) = updates.recv().await {
                if owner
                    .update(cx, |app, cx| app.voice_call_capture_event(event, cx))
                    .is_err()
                {
                    return;
                }
            }
            let result = worker.await;
            let _ = owner.update(cx, |app, cx| {
                app.fail_voice_call(
                    result.err().map_or_else(
                        || "Microphone recording stopped unexpectedly.".into(),
                        |error| format!("{error:#}"),
                    ),
                    cx,
                );
            });
        });
        let tts = CallTts::spawn(Default::default(), cx);
        let call = self.voice_dictation.call.as_mut().unwrap();
        call.runtime = Some(VoiceCallRuntime {
            capture,
            _capture_task: task,
            capture_ready: false,
            recording: None,
            muted: false,
            tts,
            awaiting_reply: false,
            interrupted: false,
            queued: 0,
            reply: VoiceReplyBuffer::default(),
        });
        call.phase(VoiceCallPhase::Starting, None, cx);
    }

    fn dismiss_voice_call(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(call) = self.voice_dictation.call.take() {
            self.focus_pane_input(call.pane, window, cx);
        }
    }

    fn fail_voice_call(&mut self, issue: String, cx: &mut Context<Self>) {
        if let Some(call) = self.voice_dictation.call.as_mut() {
            call.runtime = None;
            call.phase(VoiceCallPhase::Failed, Some(issue), cx);
        }
    }

    fn toggle_voice_call_mute(&mut self, cx: &mut Context<Self>) {
        let Some(call) = self.voice_dictation.call.as_mut() else {
            return;
        };
        let Some(rt) = call.runtime.as_mut() else {
            return;
        };
        rt.muted = !rt.muted;
        if rt.muted
            && let Some(recording) = rt.recording.as_mut()
        {
            recording.discarded = true;
            recording.discard.close();
        }
        self.sync_voice_call(cx);
    }

    fn update_call_playback(
        &mut self,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut crate::voice_call_tts::PlaybackOptions),
    ) {
        let Some(call) = self.voice_dictation.call.as_ref() else {
            return;
        };
        let Some(rt) = call.runtime.as_ref() else {
            return;
        };
        rt.tts.playback.send_modify(update);
        let options = *rt.tts.playback.borrow();
        call.panel.update(cx, |panel, cx| {
            panel.playback = options;
            cx.notify();
        });
    }

    fn finish_voice_call_recording(&mut self, cx: &mut Context<Self>) {
        if let Some(call) = self.voice_dictation.call.as_ref()
            && let Some(recording) = call.runtime.as_ref().and_then(|rt| rt.recording.as_ref())
            && !recording.discarded
        {
            recording.stop.close();
            call.phase(VoiceCallPhase::Transcribing, None, cx);
        }
    }

    fn voice_call_capture_event(&mut self, event: CallCaptureEvent, cx: &mut Context<Self>) {
        let Some(call) = self.voice_dictation.call.as_mut() else {
            return;
        };
        let Some(rt) = call.runtime.as_mut() else {
            return;
        };
        match event {
            CallCaptureEvent::Ready => rt.capture_ready = true,
            CallCaptureEvent::Finalizing => {
                if rt
                    .recording
                    .as_ref()
                    .is_some_and(|recording| !recording.discarded)
                {
                    call.phase(VoiceCallPhase::Transcribing, None, cx);
                }
                return;
            }
            CallCaptureEvent::Transcript(text) => {
                let submit = rt
                    .recording
                    .take()
                    .is_some_and(|recording| !recording.discarded);
                if submit && !text.is_empty() {
                    let Some(pane) = self
                        .voice_call_target()
                        .filter(|pane| voice_call_can_send(pane))
                    else {
                        return self.fail_voice_call(
                            "The conversation is no longer ready to receive speech.".into(),
                            cx,
                        );
                    };
                    let id = pane.id;
                    let cwd = self.agent_working_directory(pane);
                    if !self.start_agent_turn(id, text, cwd, cx) {
                        let reason = self.pane_ref(id).and_then(|pane| pane.chat.startup_error.clone())
                            .unwrap_or_else(|| "The agent couldn't start the voice turn. Check the chat and try again.".into());
                        return self.fail_voice_call(reason, cx);
                    }
                    let call = self.voice_dictation.call.as_mut().unwrap();
                    let rt = call.runtime.as_mut().unwrap();
                    rt.awaiting_reply = true;
                    call.phase(VoiceCallPhase::Waiting, None, cx);
                    return;
                }
            }
        }
        self.sync_voice_call(cx);
    }

    fn voice_call_tts_event(
        &mut self,
        event: crate::voice_call_tts::Event,
        cx: &mut Context<Self>,
    ) {
        if let Some(rt) = self
            .voice_dictation
            .call
            .as_mut()
            .and_then(|call| call.runtime.as_mut())
        {
            match event {
                crate::voice_call_tts::Event::Ready => rt.tts.ready = true,
                crate::voice_call_tts::Event::Played => rt.queued -= 1,
            }
            self.sync_voice_call(cx);
        }
    }

    fn interrupt_voice_call(&mut self, cx: &mut Context<Self>) {
        let Some(pane) = self.voice_call_target() else {
            return;
        };
        let running = pane.chat.running;
        let (id, permission) = (pane.id, pane.chat.permission_mode);
        let Some(call) = self.voice_dictation.call.as_mut() else {
            return;
        };
        let Some(rt) = call
            .runtime
            .as_mut()
            .filter(|rt| rt.awaiting_reply || rt.queued > 0)
        else {
            return;
        };
        let playback = *rt.tts.playback.borrow();
        rt.tts = CallTts::spawn(playback, cx);
        rt.reply = VoiceReplyBuffer::default();
        rt.interrupted = true;
        rt.queued = 0;
        call.phase(VoiceCallPhase::Interrupting, None, cx);
        if running && let Err(error) = self.stop_thread_with_children(id, permission, cx) {
            return self.fail_voice_call(error, cx);
        }
        self.sync_voice_call(cx);
    }

    fn sync_voice_call(&mut self, cx: &mut Context<Self>) {
        if self
            .voice_dictation
            .call
            .as_ref()
            .is_none_or(|call| call.runtime.is_none())
        {
            return;
        }
        let Some(pane) = self.voice_call_target() else {
            return self.fail_voice_call(
                "The conversation changed. Start a call from the current composer.".into(),
                cx,
            );
        };
        let running = pane.chat.running;
        let blocked = !pane.chat.requests.is_empty();
        let error = (pane.chat.status == SessionStatus::Error && !running).then(|| {
            pane.chat
                .recovery
                .clone()
                .unwrap_or_else(|| "The agent turn failed. Check the chat for details.".into())
        });
        let call = self.voice_dictation.call.as_mut().unwrap();
        let rt = call.runtime.as_mut().unwrap();
        if rt
            .recording
            .as_ref()
            .is_some_and(|recording| !recording.discarded)
            && (running || blocked)
        {
            return self.fail_voice_call(
                "Another turn started while the microphone was open.".into(),
                cx,
            );
        }
        if rt.awaiting_reply && !running {
            if !rt.interrupted
                && let Some(error) = error
            {
                return self.fail_voice_call(error, cx);
            }
            call.queue_reply("", true, cx);
            let Some(rt) = call.runtime.as_mut() else {
                return;
            };
            rt.awaiting_reply = false;
            rt.reply = VoiceReplyBuffer::default();
        }
        let rt = call.runtime.as_mut().unwrap();
        if blocked {
            call.phase(VoiceCallPhase::Approval, None, cx);
        } else if rt.interrupted && (rt.awaiting_reply || !rt.tts.ready) {
            call.phase(VoiceCallPhase::Interrupting, None, cx);
        } else if rt.queued > 0 {
            call.phase(VoiceCallPhase::Speaking, None, cx);
        } else if rt.awaiting_reply || running {
            call.phase(VoiceCallPhase::Waiting, None, cx);
        } else if !rt.capture_ready || !rt.tts.ready {
            call.phase(VoiceCallPhase::Starting, None, cx);
        } else if rt.muted
            || rt
                .recording
                .as_ref()
                .is_some_and(|recording| recording.discarded)
        {
            call.phase(VoiceCallPhase::Muted, None, cx);
        } else if rt.recording.is_none() {
            rt.interrupted = false;
            let (stop, stopped) = smol::channel::bounded(1);
            let (discard, discarded) = smol::channel::bounded(1);
            if rt
                .capture
                .try_send(CallCaptureCommand {
                    stop: stopped,
                    discard: discarded,
                })
                .is_err()
            {
                return self
                    .fail_voice_call("The microphone worker stopped unexpectedly.".into(), cx);
            }
            rt.recording = Some(CallRecording {
                stop,
                discard,
                discarded: false,
            });
            call.phase(VoiceCallPhase::Listening, None, cx);
        }
    }
}

fn voice_call_can_send(pane: &TerminalPane) -> bool {
    pane.chat.selected_model.is_some()
        && !pane.chat.visible_running()
        && !pane.chat.running
        && !pane.chat.plan_transition
        && pane.chat.native_follow_up.is_none()
        && pane.chat.follow_ups.is_empty()
        && pane.chat.requests.is_empty()
        && pane.input_cancel.is_none()
}

#[derive(Default)]
struct VoiceReplyBuffer {
    text: String,
    line_started: bool,
    prefix: Option<(char, usize)>,
    fence: Option<(char, usize)>,
    closing_fence: bool,
}

impl VoiceReplyBuffer {
    fn push(
        &mut self,
        text: &str,
        finish: bool,
        mut speak: impl FnMut(String) -> Result<(), ()>,
    ) -> Result<(), ()> {
        for ch in text.chars().chain(finish.then_some('\n')) {
            if !self.line_started {
                if self.prefix.is_none() && matches!(ch, ' ' | '\t' | '\r') {
                    continue;
                }
                if matches!(ch, '`' | '~') && self.prefix.is_none_or(|(marker, _)| marker == ch) {
                    self.prefix = Some((
                        ch,
                        self.prefix.map_or(1, |(_, count)| count.saturating_add(1)),
                    ));
                    continue;
                }
                if let Some((marker, count)) = self.prefix.take() {
                    match self.fence {
                        Some((open, width)) => {
                            self.closing_fence = marker == open && count >= width
                        }
                        None if count >= 3 => self.fence = Some((marker, count)),
                        None => self.text.extend(std::iter::repeat_n(marker, count)),
                    }
                }
                self.line_started = true;
            }
            if ch == '\n' {
                self.line_started = false;
                if std::mem::take(&mut self.closing_fence) {
                    self.fence = None;
                }
                self.flush(&mut speak)?;
            } else if self.fence.is_some() {
                self.closing_fence &= ch.is_whitespace();
            } else {
                if (ch.is_whitespace()
                    && (self
                        .text
                        .trim_end_matches(['*', '_', '"', '”', ')'])
                        .ends_with(['.', '!', '?', '…'])
                        || self.text.len() >= 280))
                    || self.text.len() >= 560
                {
                    self.flush(&mut speak)?;
                }
                self.text.push(ch);
            }
        }
        Ok(())
    }

    fn flush(&mut self, speak: &mut impl FnMut(String) -> Result<(), ()>) -> Result<(), ()> {
        use pulldown_cmark::{Event, Parser};
        let text = self.text.trim();
        if !text.is_empty() {
            let mut plain = String::with_capacity(text.len());
            for event in Parser::new(text) {
                match event {
                    Event::Text(text) => plain.push_str(&text),
                    Event::Code(_) | Event::SoftBreak | Event::HardBreak => plain.push(' '),
                    _ => {}
                }
            }
            if plain.chars().any(char::is_alphanumeric) {
                speak(plain)?;
            }
        }
        self.text.clear();
        Ok(())
    }
}

#[test]
fn voice_call_speaks_complete_sentences_before_turn_ends_and_skips_code() {
    let mut reply = VoiceReplyBuffer::default();
    let mut audio = Vec::new();
    reply
        .push("Done. **Next", false, |text| {
            audio.push(text);
            Ok(())
        })
        .unwrap();
    assert_eq!(audio, ["Done."]);
    reply
        .push(" step**? \n``", false, |text| {
            audio.push(text);
            Ok(())
        })
        .unwrap();
    reply
        .push(
            "``rust\n```\nsecret()\n````\nUse the [guide](https://example.com).",
            false,
            |text| {
                audio.push(text);
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(audio, ["Done.", "Next step?"]);
    reply
        .push("", true, |text| {
            audio.push(text);
            Ok(())
        })
        .unwrap();
    assert_eq!(audio, ["Done.", "Next step?", "Use the guide."]);
}
