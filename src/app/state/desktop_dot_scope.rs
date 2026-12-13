use crate::desktop_dictation::dot_scope as desktop_scope;
use std::time::{Duration as DotDuration, Instant as DotInstant};

const DESKTOP_SPEECH_HOLD: DotDuration = DotDuration::from_millis(140);
const DESKTOP_SILENT_DB: f32 = -120.0;

struct DesktopSpeechMeter {
    last_voice: Option<DotInstant>,
    loudness: f32,
    mix: f32,
}

impl Default for DesktopSpeechMeter {
    fn default() -> Self {
        Self {
            last_voice: None,
            loudness: DESKTOP_SILENT_DB,
            mix: 0.0,
        }
    }
}

impl DesktopSpeechMeter {
    fn sample(&mut self, level: u16, speech: bool, now: DotInstant) -> bool {
        if !speech {
            self.loudness = DESKTOP_SILENT_DB;
            return false;
        }
        // Once awake, the display frame loop reads fresh samples on its own.
        let wake = !self.is_speaking(now);
        self.last_voice = Some(now);
        self.loudness = desktop_scope::loudness(f32::from(level) / 32768.0);
        wake
    }

    fn is_speaking(&self, now: DotInstant) -> bool {
        self.last_voice
            .is_some_and(|last| now.saturating_duration_since(last) < DESKTOP_SPEECH_HOLD)
    }

    fn advance(&mut self, now: DotInstant, dt: f32, reduce_motion: bool) -> (f32, bool) {
        let speaking = self.is_speaking(now);
        if reduce_motion {
            self.mix = if speaking { 1.0 } else { 0.0 };
        } else if speaking {
            self.mix = (self.mix + dt / 0.042).min(1.0);
        } else {
            self.mix = (self.mix - dt / 0.080).max(0.0);
        }
        (
            if speaking {
                self.loudness
            } else {
                DESKTOP_SILENT_DB
            },
            speaking || self.mix > 0.0,
        )
    }
}

#[cfg(test)]
#[test]
fn desktop_speech_meter_ignores_noise_and_returns_to_quiet_after_a_pause() {
    let now = DotInstant::now();
    let at = |ms| now + DotDuration::from_millis(ms);
    let mut meter = DesktopSpeechMeter::default();
    let loud = 4500;
    assert!(!meter.sample(loud, false, at(0)));
    assert_eq!(
        meter.advance(at(16), 0.016, false),
        (DESKTOP_SILENT_DB, false)
    );
    assert!(meter.sample(loud, true, at(25)));
    let (loudness, animating) = meter.advance(at(41), 0.016, false);
    assert!(loudness > -20.0 && animating && meter.mix > 0.3);
    assert!(!meter.sample(loud, false, at(60)));
    assert_eq!(
        meter.advance(at(100), 0.042, false),
        (DESKTOP_SILENT_DB, true)
    );
    assert_eq!(meter.mix, 1.0);
    assert!(
        !meter.sample(loud, true, at(120)),
        "speech already has a frame scheduled"
    );
    assert!(meter.advance(at(250), 0.016, false).1);
    // No further packets are needed to expire speech.
    assert_eq!(
        meter.advance(at(340), 0.080, false),
        (DESKTOP_SILENT_DB, false)
    );
    assert_eq!(meter.mix, 0.0);
    assert!(meter.sample(loud, true, at(400)));
    meter.advance(at(400), 0.0, true);
    assert_eq!(meter.mix, 1.0);
    assert_eq!(
        meter.advance(at(540), 0.0, true),
        (DESKTOP_SILENT_DB, false)
    );
    assert_eq!(meter.mix, 0.0);
}

struct DesktopDotScope {
    scope: desktop_scope::Scope,
    speech: DesktopSpeechMeter,
    stage: desktop_scope::Stage,
    hide_at: Option<DotInstant>,
    last_frame: Option<DotInstant>,
    animate_until: DotInstant,
}

impl Default for DesktopDotScope {
    fn default() -> Self {
        Self {
            scope: desktop_scope::Scope::new(desktop_scope::Tuning::default()),
            speech: DesktopSpeechMeter::default(),
            stage: desktop_scope::Stage::Recording,
            hide_at: None,
            last_frame: None,
            animate_until: DotInstant::now() + DotDuration::from_millis(420),
        }
    }
}

impl DesktopDotScope {
    fn meter(
        &mut self,
        levels: [u16; crate::voice_dictation::METER_BINS],
        speech: bool,
        cx: &mut Context<Self>,
    ) {
        if self.stage == desktop_scope::Stage::Recording
            && self.speech.sample(levels[0], speech, DotInstant::now())
        {
            cx.notify();
        }
    }

    fn begin_processing(&mut self, cx: &mut Context<Self>) {
        if self.stage == desktop_scope::Stage::Recording {
            self.stage = desktop_scope::Stage::Processing;
            self.animate_until = DotInstant::now() + DotDuration::from_millis(300);
            cx.notify();
        }
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        let now = DotInstant::now();
        self.stage = desktop_scope::Stage::Done;
        self.hide_at = Some(now + DotDuration::from_millis(100));
        self.animate_until = now + DotDuration::from_millis(450);
        cx.notify();
    }
}

impl Render for DesktopDotScope {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = DotInstant::now();
        let reduce = cx.reduce_motion();
        let dt = self.last_frame.replace(now).map_or(1.0 / 60.0, |last| {
            now.saturating_duration_since(last)
                .as_secs_f32()
                .min(1.0 / 24.0)
        });
        let recording = self.stage == desktop_scope::Stage::Recording;
        let (loudness, speech_animating) = if recording {
            self.speech.advance(now, dt, reduce)
        } else {
            (DESKTOP_SILENT_DB, false)
        };
        self.scope.advance(
            dt,
            desktop_scope::Frame {
                stage: self.stage,
                visible: self.hide_at.is_none_or(|hide_at| now < hide_at),
                loudness,
                reduce_motion: reduce,
            },
        );
        if now < self.animate_until
            || speech_animating
            || (self.stage == desktop_scope::Stage::Processing && !reduce)
        {
            window.request_animation_frame();
        }
        let wave_mix = if recording { self.speech.mix } else { 1.0 };
        let entity = cx.entity().downgrade();
        gpui::canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                if let Some(entity) = entity.upgrade() {
                    paint_desktop_scope(
                        bounds,
                        &entity.read(cx).scope,
                        wave_mix,
                        crate::theme::active_tokens(cx),
                        window,
                    );
                }
            },
        )
        .size_full()
    }
}

fn paint_desktop_scope(
    bounds: Bounds<Pixels>,
    scope: &desktop_scope::Scope,
    wave_mix: f32,
    tokens: &ThemeTokens,
    window: &mut Window,
) {
    let pose = scope.pose();
    let tuning = scope.tuning();
    let dark = tokens.is_dark;
    let channels = |ink: Hsla| {
        let gpui::Rgba { r, g, b, a } = ink.into();
        [r, g, b, a]
    };
    let palette = desktop_scope::palette(
        &pose,
        tuning.saturation,
        channels(tokens.text_secondary),
        channels(tokens.primary_btn_bg),
        channels(tokens.block_failure),
        channels(tokens.text_primary),
    );
    let center = bounds.center();
    let scale = pose.scale;
    let half = [pose.width * 0.5, pose.height * 0.5];
    let plate = Bounds::new(
        gpui::point(
            center.x - px(half[0] * scale),
            center.y - px(half[1] * scale),
        ),
        size(px(pose.width * scale), px(pose.height * scale)),
    );
    let color = |[r, g, b, a]: [f32; 4]| -> Hsla {
        gpui::Rgba {
            r,
            g,
            b,
            a: a * pose.opacity,
        }
        .into()
    };
    let base = color(palette.base);
    let radius = px(half[1] * scale);
    window.paint_drop_shadows(
        plate,
        radius.into(),
        &[gpui::BoxShadow {
            color: tokens
                .shadow
                .opacity(pose.opacity * if dark { 0.5 } else { 0.2 }),
            offset: gpui::point(px(0.), px(3.0 * scale)),
            blur_radius: px(6.5 * scale),
            spread_radius: px(0.0),
            inset: false,
        }],
    );
    let background = tokens
        .window_bg
        .opacity(pose.opacity * if dark { 0.94 } else { 0.96 });
    window.paint_quad(gpui::fill(plate, background).corner_radii(radius));
    let glow = wave_mix * pose.glow.min(1.0) * if dark { 0.165 } else { 0.1045 };
    if glow > 0.01 {
        window.paint_quad(gpui::fill(plate, base.opacity(glow)).corner_radii(radius));
    }
    window.paint_quad(gpui::quad(
        plate,
        radius,
        gpui::transparent_black(),
        gpui::Edges::all(px(0.6 * scale)),
        tokens.card_border.opacity(pose.opacity),
        gpui::BorderStyle::Solid,
    ));
    if wave_mix < 1.0 {
        for i in -3i32..=3 {
            let alpha = (0.52 - 0.08 * i.abs() as f32) * (1.0 - wave_mix);
            paint_dictation_mark(
                window,
                center.x + px(i as f32 * 4.0 * scale),
                center.y,
                1.6 * scale,
                1.6 * scale,
                base.opacity(alpha),
            );
        }
        if wave_mix == 0.0 {
            return;
        }
    }

    let smooth = |low: f32, high: f32, value: f32| {
        let t = ((value - low) / (high - low)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let columns = scope.columns();
    let rows = scope.rows();
    let pitch = tuning.spacing;
    let (unlit, full, curve) = if dark {
        (0.07, 0.96, 0.9)
    } else {
        (0.085, 1.0, 0.75)
    };
    let presence = 0.5 + 0.5 * pose.live.max(pose.cool);
    for (n, &[power, fresh]) in scope.dots().iter().enumerate() {
        let x = (n % columns) as f32 * pitch - (columns - 1) as f32 * pitch * 0.5;
        let y = (n / columns) as f32 * pitch - (rows - 1) as f32 * pitch * 0.5;
        let inset = half[1] - (x.abs() - (half[0] - half[1])).max(0.0).hypot(y);
        let mask = smooth(1.4, 4.6, inset);
        if mask == 0.0 {
            continue;
        }
        let power = power.max(1e-5);
        let floor =
            unlit * (1.0 - 0.7 * smooth(0.35, 0.95, y.abs() / half[1])) * presence * pose.grid;
        let alpha = floor + (full - floor) * power.powf(curve * mix(1.4, 1.0, fresh));
        let radius = (0.25 + 0.17 * power.powf(0.6))
            * mix(1.0, mix(0.82, 1.0, fresh), smooth(0.03, 0.2, power))
            * pitch;
        let core = (power * power * 1.1).min(0.9) * mix(0.3, 1.0, fresh);
        let ink = color([0, 1, 2, 3].map(|i| mix(palette.base[i], palette.core[i], core)));
        let at = center + gpui::point(px(x * scale), px(y * scale));
        if power > 0.05 {
            let halo = (radius * 2.0 + pose.softness * 0.25) * scale;
            paint_dictation_mark(
                window,
                at.x,
                at.y,
                halo * 2.0,
                halo * 2.0,
                ink.opacity(0.132 * power * power * mask * wave_mix),
            );
        }
        let diameter = radius * scale * 2.0;
        paint_dictation_mark(
            window,
            at.x,
            at.y,
            diameter,
            diameter,
            ink.opacity(alpha * mask * wave_mix),
        );
    }
}
