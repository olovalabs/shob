#[derive(Default)]
struct VoiceDictationUi {
    session: Option<ComposerDictation>,
    call: Option<VoiceCall>,
    desktop: DesktopDictationUi,
    toast: Option<String>,
    toast_timer: Option<gpui::Task<()>>,
}

include!("desktop_dictation_overlay.rs");

struct ComposerDictation {
    pane: usize,
    generation: String,
    stop: smol::channel::Sender<()>,
    abort: smol::channel::Sender<()>,
    accepting: bool,
    waveform: Entity<DictationWaveform>,
    committed: String,
    rendered: String,
}

const DICTATION_BARS: usize = 13;
const DICTATION_PILL_WIDTH: f32 = 56.0;
const DICTATION_PROCESSING_WIDTH: f32 = 76.0;

#[derive(Default)]
struct DictationWaveform {
    from: f32,
    target: f32,
    reference_db: Option<f32>,
    sampled_at: Option<std::time::Instant>,
    started_at: Option<std::time::Instant>,
    signal: Option<DictationSignal>,
    contour: [f32; DICTATION_BARS],
    processing: bool,
    spinner_step: usize,
    _spinner: Option<gpui::Task<()>>,
}

impl DictationWaveform {
    fn push(
        &mut self,
        levels: [u16; crate::voice_dictation::METER_BINS],
        speech: bool,
        now: std::time::Instant,
    ) -> bool {
        let peak = levels.into_iter().max().unwrap_or(0);
        let signal = match peak {
            0..24 => DictationSignal::Silent,
            24..100 => DictationSignal::Quiet,
            _ => DictationSignal::Audible,
        };
        let rms = levels
            .into_iter()
            .map(|level| f32::from(level).powi(2))
            .sum::<f32>();
        let rms = (rms / levels.len() as f32).sqrt() * 0.8 + f32::from(peak) * 0.2;
        let db = 20.0 * (rms.max(1.0) / 32768.0).log10();
        let age = self.age(now);
        let reference = (self.reference_db.unwrap_or(-27.0) - age.min(0.05) * 5.0).max(-27.0);
        let reference = if speech { reference.max(db) } else { reference };
        self.reference_db = Some(reference);
        let floor = (reference - 39.0).max(-61.0);
        let normalize = |db: f32| ((db - floor) / (reference - floor)).clamp(0.0, 1.0);
        let target = if speech { normalize(db) } else { 0.0 };
        if speech {
            self.contour.rotate_left(levels.len());
            for (bar, level) in self.contour[DICTATION_BARS - levels.len()..]
                .iter_mut()
                .zip(levels)
            {
                *bar = normalize(20.0 * (f32::from(level.max(1)) / 32768.0).log10());
            }
        }
        let changed = if target == 0.0 {
            self.target > 0.0
        } else {
            (target - self.target).abs() > 0.005
        };
        self.signal = Some(signal);
        if changed || target > 0.0 {
            self.from = self.envelope(now, false);
            self.target = target;
            self.sampled_at = Some(now);
            if self.from < 0.005 && target > 0.0 {
                self.started_at = Some(now);
            }
        }
        changed || target > 0.0
    }

    fn begin_processing(&mut self, cx: &mut Context<Self>) -> bool {
        if self.processing {
            return false;
        }
        self.processing = true;
        if !cx.reduce_motion() {
            self._spinner = Some(cx.spawn(async move |this, cx| {
                let executor = cx.background_executor().clone();
                loop {
                    executor.timer(std::time::Duration::from_millis(80)).await;
                    if this
                        .update(cx, |this, cx| {
                            if !cx.reduce_motion() {
                                this.spinner_step = (this.spinner_step + 1) % 8;
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        cx.notify();
        true
    }

    fn age(&self, now: std::time::Instant) -> f32 {
        self.sampled_at
            .map_or(0.0, |at| now.saturating_duration_since(at).as_secs_f32())
    }

    fn envelope(&self, now: std::time::Instant, reduced_motion: bool) -> f32 {
        const HOLD: f32 = 0.10;
        const RELEASE: f32 = 0.19;
        let age = self.age(now);
        if reduced_motion {
            return self.target;
        }
        let duration = if self.target >= self.from {
            0.034
        } else {
            RELEASE
        };
        let progress = if self.target > 0.0 {
            age.min(HOLD)
        } else {
            age
        };
        let level =
            self.target + (self.from - self.target) * (1.0 - progress / duration).max(0.0).powi(2);
        level * (1.0 - (age - progress) / RELEASE).max(0.0).powi(2)
    }

    fn sample(
        &self,
        now: std::time::Instant,
        reduced_motion: bool,
    ) -> ([f32; DICTATION_BARS], bool) {
        let energy = self.envelope(now, reduced_motion);
        let rising = self.target > energy && self.age(now) < 0.034;
        if energy < 0.005 {
            return ([0.0; DICTATION_BARS], rising && !reduced_motion);
        }
        let time = self
            .started_at
            .map_or(0.0, |at| now.saturating_duration_since(at).as_secs_f32());
        let phase = if reduced_motion { 0.0 } else { time * 14.0 };
        let levels = std::array::from_fn(|index| {
            let x = index as f32 - (DICTATION_BARS / 2) as f32;
            let contour = 1.0 - 0.46 * (x.abs() / (DICTATION_BARS / 2) as f32).powi(2);
            let ripple = (x * 0.76 - phase).cos() * 0.22 + (x * 1.46 + phase * 0.57).cos() * 0.13;
            let shape = 0.47 + ripple + self.contour[index] * 0.18;
            14.0 * energy * contour * shape
        });
        (levels, !reduced_motion)
    }

    fn tooltip(&self) -> &'static str {
        match self.signal {
            None => "Preparing voice model… · Click to stop",
            Some(_) if self.target == 0.0 => "Waiting for speech · Click to stop",
            Some(DictationSignal::Silent | DictationSignal::Quiet) => {
                "Low mic level · Click to stop"
            }
            Some(DictationSignal::Audible) => "Stop dictation",
        }
    }
}

impl Render for DictationWaveform {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let processing = self.processing;
        let step = self.spinner_step;
        let now = std::time::Instant::now();
        let reduced_motion = cx.reduce_motion();
        let (levels, moving) = if processing {
            ([0.0; DICTATION_BARS], false)
        } else {
            self.sample(now, reduced_motion)
        };
        if moving {
            window.request_animation_frame();
        }
        let tokens = crate::theme::active_tokens(cx);
        let (plate, ink) = if tokens.is_dark {
            (tokens.window_bg, tokens.text_primary)
        } else {
            (tokens.text_primary, tokens.window_bg)
        };
        let presence = if processing {
            0.0
        } else {
            (self.envelope(now, reduced_motion) / 0.48).clamp(0.0, 1.0)
        };
        let strength = presence * presence * (3.0 - 2.0 * presence);
        div()
            .id("dictation-waveform")
            .debug_selector(|| "dictation-waveform".into())
            .relative()
            .size_full()
            .rounded_full()
            .border_2()
            .border_color(ink.opacity(0.12 + strength * 0.87))
            .bg(plate.opacity(1.0 - strength * 0.22))
            .when(!processing && strength < 0.1, |pill| {
                pill.hover(|pill| pill.border_color(ink.opacity(0.26)))
            })
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let start = crate::stream_timing::enabled().then(std::time::Instant::now);
                        let center = bounds.center();
                        let wave_x = center.x - px(if processing { 9.0 } else { 0.0 });
                        for (index, level) in levels.into_iter().enumerate() {
                            let offset = index as f32 - (DICTATION_BARS / 2) as f32;
                            let x = wave_x + px(offset * (2.8 + strength * 0.5));
                            let quiet_taper =
                                1.0 - (offset.abs() / (DICTATION_BARS / 2) as f32).powi(2);
                            let dot_ink = if quiet_taper == 0.0 {
                                0.0
                            } else {
                                0.27 + quiet_taper * 0.35
                            };
                            let dot_size = 1.15 + quiet_taper * 0.85;
                            let width = dot_size + (2.4 - dot_size) * strength;
                            paint_dictation_mark(
                                window,
                                x,
                                center.y,
                                width,
                                width + level,
                                ink.opacity(dot_ink + (1.0 - dot_ink) * strength),
                            );
                        }
                        if processing {
                            const D: f32 = std::f32::consts::FRAC_1_SQRT_2;
                            const RAYS: [(f32, f32); 8] = [
                                (0.0, -1.0),
                                (D, -D),
                                (1.0, 0.0),
                                (D, D),
                                (0.0, 1.0),
                                (-D, D),
                                (-1.0, 0.0),
                                (-D, -D),
                            ];
                            for (index, (x, y)) in RAYS.into_iter().enumerate() {
                                let opacity = 0.16
                                    + 0.68 * (1.0 - ((step + 8 - index) % 8) as f32 / 8.0).powi(2);
                                for radius in [4.0, 5.0, 6.0] {
                                    paint_dictation_mark(
                                        window,
                                        center.x + px(20.0 + x * radius),
                                        center.y + px(y * radius),
                                        1.6,
                                        1.6,
                                        ink.opacity(opacity),
                                    );
                                }
                            }
                        }
                        if let Some(start) = start {
                            crate::stream_timing::record_since("voice.waveform.paint", start);
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
    }
}

fn paint_dictation_mark(
    window: &mut Window,
    x: Pixels,
    y: Pixels,
    width: f32,
    height: f32,
    color: Hsla,
) {
    let mark = Bounds::new(
        gpui::point(x - px(width / 2.0), y - px(height / 2.0)),
        size(px(width), px(height)),
    );
    window.paint_quad(gpui::fill(mark, color).corner_radii(px(width / 2.0)));
}

#[cfg(test)]
#[test]
fn dictation_waveform_tracks_level_and_stops_updating_at_rest() {
    use std::time::{Duration, Instant};
    let now = Instant::now();
    let at = |ms| now + Duration::from_millis(ms);
    let silent = [0; crate::voice_dictation::METER_BINS];
    let mut waveform = DictationWaveform::default();
    assert!(!waveform.push(silent, false, now));
    let loud = [4000; crate::voice_dictation::METER_BINS];
    assert!(!waveform.push(loud, false, now));
    assert_eq!(waveform.sample(now, false), ([0.0; DICTATION_BARS], false));
    assert!(waveform.push(loud, true, now));
    let (start, rising) = waveform.sample(now, false);
    assert!(rising);
    let (first, moving) = waveform.sample(at(45), false);
    let (second, still_moving) = waveform.sample(at(85), false);
    assert!(moving && still_moving);
    assert!(first.iter().zip(start).all(|(voice, rest)| *voice > rest));
    assert_ne!(first, second);
    assert_eq!(waveform.sample(at(45), true), waveform.sample(at(85), true));
    assert!(!waveform.sample(at(45), true).1);
    assert_eq!(
        waveform.sample(at(300), false),
        ([0.0; DICTATION_BARS], false)
    );
    assert!(waveform.push(silent, false, at(305)));
    assert!(!waveform.push([30; crate::voice_dictation::METER_BINS], false, at(355)));
    assert_eq!(
        waveform.sample(at(400), false),
        ([0.0; DICTATION_BARS], false)
    );
    assert_eq!(waveform.tooltip(), "Waiting for speech · Click to stop");
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DictationSignal {
    Silent,
    Quiet,
    Audible,
}

#[derive(Default)]
struct BufferedDictation {
    text: String,
    capped: bool,
}

impl BufferedDictation {
    fn push(&mut self, text: &str, final_segment: bool) {
        const MAX_BYTES: usize = 64 * 1024;
        let text = text.trim();
        if !final_segment || text.is_empty() || self.capped {
            return;
        }
        let separator = !self.text.is_empty();
        if self.text.len() + usize::from(separator) + text.len() > MAX_BYTES {
            self.capped = true;
            return;
        }
        if separator {
            self.text.push(' ');
        }
        self.text.push_str(text);
    }
}

#[test]
fn buffered_dictation_keeps_final_segments_only_and_stops_at_its_cap() {
    let mut buffer = BufferedDictation::default();
    buffer.push("preview", false);
    assert!(buffer.text.is_empty());
    buffer.push(" hello ", true);
    buffer.push("changing preview", false);
    buffer.push("world", true);
    assert_eq!(buffer.text, "hello world");
    buffer.push(&"x".repeat(64 * 1024), true);
    buffer.push("out of sequence", true);
    assert!(buffer.capped);
    assert_eq!(buffer.text, "hello world");
}

fn append_dictated_text(base: &str, text: &str) -> String {
    let mut value = base.to_owned();
    if !text.is_empty() {
        if !value.is_empty() && !value.ends_with(char::is_whitespace) {
            value.push(' ');
        }
        value.push_str(text);
    }
    value
}

impl Drop for ComposerDictation {
    fn drop(&mut self) {
        self.abort.close();
    }
}

impl AppState {
    fn composer_voice_model(&self) -> Option<&'static crate::speech_models::Model> {
        if !crate::voice_dictation::supported_platform() {
            return None;
        }
        let id = self.settings.default_voice_model.as_deref()?;
        crate::speech_models::CATALOG
            .iter()
            .enumerate()
            .find_map(|(index, model)| {
                (model.id == id && model.supports_dictation()
                    && self
                        .voice_models
                        .installed
                        .as_ref()
                        .is_none_or(|installed| installed[index]))
                .then_some(model)
            })
    }

    fn dictation_target_is_active(&self, session: &ComposerDictation) -> bool {
        self.active_view == ActiveView::Workspace
            && self.focused_pane_id == Some(session.pane)
            && self.pane_ref(session.pane).is_some_and(|pane| {
                pane.generation == session.generation
                    && pane.chat.active
                    && !pane.chat.has_inline_worker()
            })
    }

    fn abort_dictation(&mut self, pane: usize) {
        if let Some(session) = self
            .voice_dictation
            .session
            .as_mut()
            .filter(|s| s.pane == pane)
        {
            session.accepting = false;
            session.abort.close();
            session.stop.close();
        }
    }

    fn stop_hidden_dictation(&mut self, window: &Window) {
        if let Some(session) = &self.voice_dictation.session
            && session.accepting
            && ((self.window_active && !window.is_window_active())
                || !self.dictation_target_is_active(session))
        {
            self.abort_dictation(session.pane);
        }
    }

    fn toggle_composer_dictation(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = &self.voice_dictation.session {
            if session.pane == pane_id {
                session.stop.close();
                self.begin_dictation_processing(pane_id, cx);
            }
            return;
        }
        if self.voice_dictation.call.is_some()
            || self.voice_dictation.desktop.session.is_some()
            || crate::agent_manage::voice_recording(cx)
        {
            return;
        }
        let Some(model) = self.composer_voice_model() else {
            return;
        };
        let Some(pane) = self.pane_ref(pane_id).filter(|pane| {
            pane.chat.active && !pane.chat.has_inline_worker() && pane.chat.auth.is_none()
        }) else {
            return;
        };
        let Some(input) = &pane.input_state else {
            return;
        };
        let original = input.read(cx).value().to_string();
        let clean_enabled = self.settings.uses_local_dictation_cleanup(model);
        let cleanup = self
            .settings
            .dictation_cleanup_model
            .clone()
            .filter(|model| match model.backend {
                agent_auth::ModelBackend::Embedded => true,
                agent_auth::ModelBackend::Acp => self.settings.acp_agents_enabled,
                _ => false,
            })
            .map(|model| (model, self.agent_working_directory(pane)));
        let generation = pane.generation.clone();
        self.focus_pane_input(pane_id, window, cx);
        let (stop, stopped) = smol::channel::bounded(1);
        let (abort, aborted) = smol::channel::bounded(1);
        let (sender, updates) = smol::channel::bounded(4);
        let waveform = cx.new(|_| DictationWaveform::default());
        let waveform_view = waveform.downgrade();
        let recording = stop.clone();
        self.clear_dictation_toast();
        self.voice_dictation.session = Some(ComposerDictation {
            pane: pane_id,
            generation,
            stop,
            abort,
            accepting: true,
            waveform,
            rendered: original.clone(),
            committed: original.clone(),
        });
        cx.notify();
        let handle = window.window_handle();
        let cleanup_aborted = aborted.clone();
        let device = self.settings.voice_input_device.clone();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let clean_root = if clean_enabled {
                smol::unblock(|| {
                    let root = crate::speech_models::directory();
                    crate::local_cleanup::installed(&root).then_some(root)
                })
                .await
            } else {
                None
            };
            if !aborted.is_closed() && let Some(root) = clean_root.clone() {
                executor.spawn(smol::unblock(move || crate::local_cleanup::warm(&root))).detach();
            }
            let live_preview = cleanup.is_none() && clean_root.is_none();
            let worker = executor.spawn(smol::future::race(
                async move {
                    let _ = aborted.recv().await;
                    Ok(())
                },
                crate::voice_dictation::run(model, live_preview, device, stopped, sender),
            ));
            let mut buffer = BufferedDictation::default();
            while let Ok(update) = updates.recv().await {
                use crate::voice_dictation::Event;
                let (text, final_segment) = match update {
                    Event::InputLevel { levels, speech } => {
                        if !recording.is_closed() {
                            let _ = waveform_view.update(cx, |waveform, cx| {
                                if waveform.push(levels, speech, std::time::Instant::now()) {
                                    cx.notify();
                                }
                            });
                        }
                        continue;
                    }
                    Event::Finalizing => {
                        let _ = this.update(cx, |state, cx| {
                            state.begin_dictation_processing(pane_id, cx)
                        });
                        continue;
                    }
                    Event::Transcript {
                        text,
                        final_segment,
                    } => (text, final_segment),
                };
                if !live_preview {
                    buffer.push(&text, final_segment);
                    continue;
                }
                if handle
                    .update(cx, |_, window, cx| {
                        this.update(cx, |state, cx| {
                            state.apply_dictation(text, final_segment, window, cx)
                        })
                    })
                    .is_err()
                {
                    break;
                }
            }
            drop(updates);
            let result = worker.await;
            let BufferedDictation {
                text: transcript,
                capped: transcript_capped,
            } = buffer;
            let mut cleanup_failed = false;
            if !live_preview
                && !transcript.is_empty()
                && !cleanup_aborted.is_closed()
                && this
                    .update(cx, |state, cx| {
                        state
                            .voice_dictation
                            .session
                            .as_ref()
                            .is_some_and(|session| {
                                session.accepting
                                    && state.dictation_target_is_active(session)
                                    && state
                                        .pane_ref(session.pane)
                                        .and_then(|pane| pane.input_state.as_ref())
                                        .is_some_and(|input| {
                                            input.read(cx).value().as_ref() == original
                                        })
                            })
                    })
                    .unwrap_or(false)
            {
                let polished = if result.is_ok() && recording.is_closed() && !transcript_capped {
                    let output = smol::future::race(
                        async {
                            let _ = cleanup_aborted.recv().await;
                            None
                        },
                        async {
                            if let Some(root) = clean_root {
                                crate::local_cleanup::clean(root, model, transcript.clone()).await
                            } else if let Some((model, cwd)) = cleanup {
                                if model.is_acp() {
                                    crate::acp_session::clean_up_dictation(
                                        &model.provider,
                                        &model.id,
                                        &transcript,
                                    )
                                    .await
                                } else {
                                    crate::agent_tasks::clean_up_dictation(
                                        cwd,
                                        model.provider,
                                        model.id,
                                        &transcript,
                                    )
                                    .await
                                }
                            } else {
                                None
                            }
                        },
                    )
                    .await;
                    cleanup_failed = output.is_none();
                    output
                } else {
                    None
                };
                if !cleanup_aborted.is_closed() {
                    let text = polished.as_deref().unwrap_or(&transcript);
                    let _ = handle.update(cx, |_, window, cx| {
                        this.update(cx, |state, cx| {
                            state.replace_dictated_text(&original, text, window, cx);
                        })
                    });
                }
            }
            let _ = this.update(cx, |state, cx| {
                if let Some(session) = state.voice_dictation.session.take()
                    && session.accepting
                {
                    if let Err(error) = result {
                        state.show_dictation_toast(error.to_string(), cx);
                    } else if transcript_capped {
                        state.show_dictation_toast(
                            "Dictation was too long. Inserted the text that fit without cleanup."
                                .into(),
                            cx,
                        );
                    } else if cleanup_failed {
                        state.show_dictation_toast(
                            "Couldn’t clean up dictation. Kept the original text.".into(),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_dictation_processing(&mut self, pane: usize, cx: &mut Context<Self>) {
        if let Some(session) = self
            .voice_dictation
            .session
            .as_ref()
            .filter(|s| s.pane == pane && s.accepting)
            && session
                .waveform
                .update(cx, DictationWaveform::begin_processing)
        {
            cx.notify();
        }
    }

    fn apply_dictation(
        &mut self,
        text: String,
        final_segment: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_dictation_draft(
            final_segment,
            |session| append_dictated_text(&session.committed, &text),
            window,
            cx,
        );
    }

    fn replace_dictated_text(
        &mut self,
        original: &str,
        polished: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_dictation_draft(
            true,
            |_| append_dictated_text(original, polished),
            window,
            cx,
        );
    }

    fn update_dictation_draft(
        &mut self,
        final_segment: bool,
        value: impl FnOnce(&ComposerDictation) -> String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self
            .voice_dictation
            .session
            .as_ref()
            .filter(|s| s.accepting)
        else {
            return;
        };
        let pane_id = session.pane;
        if !self.dictation_target_is_active(session) {
            self.abort_dictation(pane_id);
            return;
        }
        let Some(input) = self
            .pane_ref(pane_id)
            .and_then(|pane| pane.input_state.clone())
        else {
            self.abort_dictation(pane_id);
            return;
        };
        if input.read(cx).value().as_ref() != session.rendered {
            self.abort_dictation(pane_id);
            return;
        }
        let Some(session) = self.voice_dictation.session.as_mut() else {
            return;
        };
        let value = value(session);
        if final_segment {
            session.committed.clone_from(&value);
        }
        if session.rendered != value {
            session.rendered.clone_from(&value);
            input.update(cx, |state, cx| state.set_value(value.clone(), window, cx));
            if let Some(pane) = self.pane_mut(pane_id) {
                pane.pending_draft = value;
            }
            self.schedule_workspace_save(cx);
        }
    }

    fn show_dictation_toast(&mut self, message: String, cx: &mut Context<Self>) {
        self.voice_dictation.toast = Some(message);
        self.voice_dictation.toast_timer = Some(cx.spawn(async |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(5))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.voice_dictation.toast = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn clear_dictation_toast(&mut self) {
        self.voice_dictation.toast = None;
        self.voice_dictation.toast_timer = None;
    }

    fn render_dictation_toast(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let message = self.voice_dictation.toast.as_ref()?;
        let tokens = self.tokens(cx);
        let margin = px(14.0);
        let width = (window.viewport_size().width - 2.0 * margin).clamp(px(0.0), px(284.0));
        Some(
            div()
                .id("dictation-toast")
                .debug_selector(|| "dictation-toast".into())
                .role(gpui::Role::Status)
                .absolute()
                .bottom(margin)
                .right(margin)
                .max_w(width)
                .rounded(px(10.0))
                .border_1()
                .border_color(tokens.card_border)
                .bg(tokens.card_bg)
                .p(px(9.0))
                .pl(px(12.0))
                .flex()
                .items_start()
                .gap(px(8.0))
                .occlude()
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(12.0))
                        .text_color(tokens.text_primary)
                        .child(message.clone()),
                )
                .child(
                    div()
                        .id("dismiss-dictation-toast")
                        .debug_selector(|| "dismiss-dictation-toast".into())
                        .role(gpui::Role::Button)
                        .aria_label("Dismiss dictation message")
                        .tab_index(0)
                        .size(px(18.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(tokens.card_hover))
                        .focus_visible(|style| style.bg(tokens.card_hover))
                        .child(
                            svg()
                                .path("icons/x.svg")
                                .size(px(12.0))
                                .text_color(tokens.text_secondary),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.clear_dictation_toast();
                            cx.notify();
                        }))
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                this.clear_dictation_toast();
                                cx.notify();
                            }
                        })),
                ),
        )
    }

    fn render_dictation_button(
        &self,
        pane: usize,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let session = self.voice_dictation.session.as_ref();
        if self.composer_voice_model().is_none() && session.is_none_or(|s| s.pane != pane) {
            return None;
        }
        let recording = session.is_some_and(|s| s.pane == pane && !s.stop.is_closed());
        let waveform = session
            .filter(|s| s.pane == pane && s.accepting)
            .map(|s| s.waveform.clone());
        let show_waveform = waveform.is_some();
        let tooltip_waveform = waveform.as_ref().map(Entity::downgrade);
        let width = if show_waveform {
            if recording {
                DICTATION_PILL_WIDTH
            } else {
                DICTATION_PROCESSING_WIDTH
            }
        } else {
            30.0
        };
        let disabled = session.is_some() && !recording;
        let label = if recording {
            "Stop dictation"
        } else if disabled {
            "Finishing dictation…"
        } else {
            "Start voice dictation"
        };
        Some(
            div()
                .id(("agent-dictation", pane))
                .debug_selector(move || {
                    if show_waveform {
                        "agent-dictation-wave"
                    } else {
                        "agent-dictation"
                    }
                    .into()
                })
                .h(px(30.0))
                .w(px(width))
                .flex_shrink_0()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .role(gpui::Role::Button)
                .aria_label(label)
                .tooltip(move |window, cx| {
                    let label = if recording {
                        tooltip_waveform
                            .as_ref()
                            .and_then(|waveform| waveform.upgrade())
                            .map_or(label, |waveform| waveform.read(cx).tooltip())
                    } else {
                        label
                    };
                    gpui_component::tooltip::Tooltip::new(label).build(window, cx)
                })
                .when_else(
                    show_waveform,
                    |button| {
                        button.children(waveform.map(|view| {
                            view.cached(gpui::StyleRefinement::default().w(px(width)).h(px(30.0)))
                        }))
                    },
                    |button| {
                        button.child(
                            svg()
                                .path("icons/mic.svg")
                                .size(px(16.0))
                                .text_color(tokens.text_secondary),
                        )
                    },
                )
                .when(!disabled, |button| {
                    button
                        .cursor_pointer()
                        .tab_index(0)
                        .when(!show_waveform, |button| {
                            button.hover(|style| style.bg(tokens.pane_header_btn_hover))
                        })
                        .focus_visible(|style| style.bg(tokens.pane_header_btn_hover).opacity(0.8))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.toggle_composer_dictation(pane, window, cx);
                            }),
                        )
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                this.toggle_composer_dictation(pane, window, cx);
                            }
                        }))
                }),
        )
    }
}
