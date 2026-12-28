use crate::speech_models::Model;

pub const fn supported_platform() -> bool {
    cfg!(all(
        any(target_os = "linux", target_os = "macos", windows),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))
}

pub(crate) const METER_BINS: usize = 3;

#[derive(Debug)]
pub(crate) struct NoSpeechRecognized;

impl std::fmt::Display for NoSpeechRecognized {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("No speech recognized. Check your microphone and input volume.")
    }
}

impl std::error::Error for NoSpeechRecognized {}

pub enum Event {
    InputLevel {
        levels: [u16; METER_BINS],
        speech: bool,
    },
    Finalizing,
    Transcript {
        text: String,
        final_segment: bool,
    },
}

#[cfg(not(all(
    any(target_os = "linux", target_os = "macos", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
pub async fn run(
    _: &'static Model,
    _: bool,
    _: Option<String>,
    _: smol::channel::Receiver<()>,
    _: smol::channel::Sender<Event>,
) -> anyhow::Result<()> {
    anyhow::bail!("Voice dictation is not supported on this platform")
}

#[cfg(not(all(
    any(target_os = "linux", target_os = "macos", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
pub async fn run_desktop(
    model: &'static Model,
    device: Option<String>,
    stop: smol::channel::Receiver<()>,
    updates: smol::channel::Sender<Event>,
) -> anyhow::Result<()> {
    run(model, false, device, stop, updates).await
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub use desktop::{run, run_desktop};

#[cfg(all(
    any(target_os = "linux", target_os = "macos", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(crate) use desktop::CallDecoder;

#[cfg(not(all(
    any(target_os = "linux", target_os = "macos", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
pub(crate) enum CallDecoder {}

#[cfg(not(all(
    any(target_os = "linux", target_os = "macos", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
impl CallDecoder {
    pub(crate) async fn prepare(_: &'static Model) -> anyhow::Result<Self> {
        anyhow::bail!("Voice calls are not supported on this platform")
    }

    pub(crate) async fn listen(
        &mut self,
        _: Option<String>,
        _: smol::channel::Receiver<()>,
        _: smol::channel::Receiver<()>,
        _: impl FnOnce() + Send,
    ) -> anyhow::Result<String> {
        match *self {}
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod desktop {
    use super::{Event, METER_BINS, Model, NoSpeechRecognized};
    use crate::voice_input::{Capture, FRAME_SAMPLES, Frame};
    use crate::{
        speech_models::{Engine, TINY_ASR_VAD_FILENAME},
        voice_cpp,
    };
    use anyhow::{Context as _, Result, bail, ensure};
    #[cfg(not(windows))]
    use async_process::{Child, ChildStdin, ChildStdout, Command, Stdio};
    #[cfg(not(windows))]
    use smol::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
    use smol::{Timer, channel, future};
    #[cfg(not(windows))]
    use std::path::PathBuf;
    use std::{
        collections::VecDeque,
        fs::File,
        io::Read as _,
        path::Path,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    const FRAME_MS: usize = 16;
    const FRAME_BYTES: usize = size_of::<Frame>();
    const PREVIEW_FRAMES: usize = 300usize.div_ceil(FRAME_MS);
    const MIN_VOICED_FRAMES: usize = 80usize.div_ceil(FRAME_MS);
    const PRE_ROLL_FRAMES: usize = 192 / FRAME_MS;
    const TAIL_FRAMES: usize = 80 / FRAME_MS;
    const SILENCE_FRAMES: usize = 560 / FRAME_MS;
    const MAX_SEGMENT_FRAMES: usize = 10_000 / FRAME_MS;
    const PREFER_PAUSE_AFTER: usize = 8_000 / FRAME_MS;
    const SPLIT_PAUSE_FRAMES: usize = 192 / FRAME_MS;
    const MAX_RECORDING_FRAMES: usize = 300_000 / FRAME_MS;
    const MAX_CALL_TURN_FRAMES: usize = 60_000 / FRAME_MS;
    const DECODE_BACKLOG_FRAMES: usize = 4_000 / FRAME_MS;
    // 90 seconds of 16 kHz mono PCM is 2.88 MB. Keep the ordinary 4-second
    // backlog limit once the cold model load is done.
    const STARTUP_BACKLOG_FRAMES: usize = 90_000 / FRAME_MS;

    pub async fn run(
        model: &'static Model,
        live_preview: bool,
        device: Option<String>,
        stop: channel::Receiver<()>,
        updates: channel::Sender<Event>,
    ) -> Result<()> {
        let prepared = future::race(async { prepare(model).await.map(Some) }, async {
            let _ = stop.recv().await;
            Ok(None)
        })
        .await?;
        let Some(mut engine) = prepared else {
            return Ok(());
        };
        let preview =
            live_preview && (model.engine == Engine::Tstt || model.size <= 256 * 1024 * 1024);
        let (frames, input) = channel::bounded(DECODE_BACKLOG_FRAMES);
        future::try_zip(
            capture(device, stop, frames, &updates, None),
            decode(&mut engine, preview, false, input, &updates),
        )
        .await?;
        Ok(())
    }

    pub async fn run_desktop(
        model: &'static Model,
        device: Option<String>,
        stop: channel::Receiver<()>,
        updates: channel::Sender<Event>,
    ) -> Result<()> {
        let (frames, input) = channel::bounded(STARTUP_BACKLOG_FRAMES);
        let ready = AtomicBool::new(false);
        let updates = &updates;
        future::try_zip(
            capture(device, stop.clone(), frames, updates, Some(&ready)),
            decode_desktop_when_ready(
                prepare(model),
                stop,
                input,
                &ready,
                async |mut engine, input| decode(&mut engine, false, true, input, updates).await,
            ),
        )
        .await?;
        Ok(())
    }

    async fn decode_desktop_when_ready<D>(
        prepare: impl Future<Output = Result<D>>,
        stop: channel::Receiver<()>,
        input: channel::Receiver<(Frame, bool)>,
        ready: &AtomicBool,
        decode: impl AsyncFnOnce(D, channel::Receiver<(Frame, bool)>) -> Result<()>,
    ) -> Result<()> {
        let prepared = future::or(
            async {
                let _ = stop.recv().await;
                if input.is_empty() {
                    Ok(None)
                } else {
                    future::pending().await
                }
            },
            async { prepare.await.map(Some) },
        )
        .await?;
        if let Some(engine) = prepared {
            ready.store(true, Ordering::Relaxed);
            decode(engine, input).await?;
        }
        Ok(())
    }

    pub(crate) struct CallDecoder(Decoder);

    impl CallDecoder {
        pub(crate) async fn prepare(model: &'static Model) -> Result<Self> {
            let engine = match prepare(model).await? {
                #[cfg(not(windows))]
                Decoder::Tstt {
                    engine,
                    model,
                    scratch,
                } => Decoder::WarmTstt(WarmTstt::start(&engine, &model, scratch).await?),
                engine => engine,
            };
            Ok(Self(engine))
        }

        pub(crate) async fn listen(
            &mut self,
            device: Option<String>,
            stop: channel::Receiver<()>,
            discard: channel::Receiver<()>,
            on_finalizing: impl FnOnce() + Send,
        ) -> Result<String> {
            let (segments, pending) = channel::bounded(1);
            let recording = future::race(
                async {
                    let _ = discard.recv().await;
                    Ok(())
                },
                record_call(device, stop, segments, on_finalizing),
            );
            let ((), transcript) = future::try_zip(recording, async {
                let mut transcript = String::new();
                while let Ok(pcm) = pending.recv().await {
                    if discard.is_closed() {
                        break;
                    }
                    let text = normalize_transcript(self.0.transcribe(&pcm).await?);
                    if transcript.is_empty() {
                        transcript = text;
                    } else if !text.is_empty() {
                        transcript.push(' ');
                        transcript.push_str(&text);
                    }
                }
                Ok(transcript)
            })
            .await?;
            Ok(transcript)
        }
    }

    async fn record_call(
        device: Option<String>,
        stop: channel::Receiver<()>,
        segments: channel::Sender<Vec<u8>>,
        on_finalizing: impl FnOnce() + Send,
    ) -> Result<()> {
        let Some(mut audio) = open_capture(device.as_deref(), &stop).await? else {
            return Ok(());
        };
        let mut detector = SpeechDetector::default();
        let mut clip = CallClip::default();
        while let Some(frame) = read_capture(&mut audio, &stop).await? {
            let voiced = detector.predict(&pcm_samples(&frame));
            match clip.push(frame, voiced)? {
                CallBoundary::Continue => {}
                CallBoundary::Split(pcm) => segments.send(pcm).await?,
                CallBoundary::End => break,
            }
        }
        drop(audio);
        on_finalizing();
        if let Some(pcm) = clip.take_samples() {
            segments.send(pcm).await?;
        }
        Ok(())
    }

    fn normalize_transcript(text: String) -> String {
        if text.trim().len() == text.len()
            && !text.contains("  ")
            && !text.chars().any(|c| c != ' ' && c.is_whitespace())
        {
            return text;
        }
        let mut normalized = String::new();
        for word in text.split_whitespace() {
            if !normalized.is_empty() {
                normalized.push(' ');
            }
            normalized.push_str(word);
        }
        normalized
    }

    enum Decoder {
        #[cfg(not(windows))]
        Tstt {
            engine: PathBuf,
            model: PathBuf,
            scratch: tempfile::TempDir,
        },
        #[cfg(not(windows))]
        WarmTstt(WarmTstt),
        Gguf(voice_cpp::Worker),
        TinyAsr(Arc<tinyasr::Models>),
    }

    async fn prepare(model: &'static Model) -> Result<Decoder> {
        let path = smol::unblock(move || {
            let root = crate::speech_models::directory();
            ensure!(
                model.installed(&root),
                "The selected speech model is not installed"
            );
            Ok(model.path(&root))
        })
        .await?;
        match model.engine {
            #[cfg(not(windows))]
            Engine::Tstt => {
                smol::unblock(move || {
                    Ok(Decoder::Tstt {
                        engine: crate::speech_models::tstt_executable()?,
                        model: path,
                        scratch: tempfile::tempdir()?,
                    })
                })
                .await
            }
            #[cfg(windows)]
            Engine::Tstt => bail!("The selected speech model is unavailable on this platform"),
            Engine::TinyAsr => {
                smol::unblock(move || {
                    let asr = read_gzip_model(&path, 64 * 1024 * 1024)?;
                    let vad = read_gzip_model(
                        &path.with_file_name(TINY_ASR_VAD_FILENAME),
                        4 * 1024 * 1024,
                    )?;
                    let models = tinyasr::Models::load(tinyasr::Files {
                        asr: &asr,
                        vad: &vad,
                    })
                    .map_err(|error| anyhow::anyhow!("Load TinyASR: {error}"))?;
                    Ok(Decoder::TinyAsr(Arc::new(models)))
                })
                .await
            }
            Engine::TranscribeCpp => {
                let (library, budget) = smol::unblock(move || {
                    let budget = voice_cpp::memory_budget(model.size)?;
                    Ok::<_, anyhow::Error>((voice_cpp::install_runtime()?, budget))
                })
                .await?;
                Ok(Decoder::Gguf(
                    voice_cpp::Worker::start(&library, &path, budget).await?,
                ))
            }
        }
    }

    trait Transcribe: Send {
        fn transcribe(&mut self, samples: &[u8]) -> impl Future<Output = Result<String>> + Send;
    }

    impl Transcribe for Decoder {
        async fn transcribe(&mut self, samples: &[u8]) -> Result<String> {
            match self {
                #[cfg(not(windows))]
                Self::Tstt {
                    engine,
                    model,
                    scratch,
                } => {
                    transcribe_tstt(
                        engine,
                        model,
                        &scratch.path().join("utterance.wav"),
                        samples,
                    )
                    .await
                }
                #[cfg(not(windows))]
                Self::WarmTstt(worker) => worker.transcribe(samples).await,
                Self::Gguf(worker) => worker.transcribe(samples).await,
                Self::TinyAsr(models) => {
                    let models = Arc::clone(models);
                    let pcm = samples
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|&sample| f32::from(i16::from_le_bytes(sample)) / 32768.0)
                        .collect::<Vec<_>>();
                    Ok(smol::unblock(move || transcribe_tinyasr(&models, &pcm)).await)
                }
            }
        }
    }

    fn read_gzip_model(path: &Path, limit: u64) -> Result<Vec<u8>> {
        let read = || -> Result<Vec<u8>> {
            let mut data = Vec::new();
            flate2::read::GzDecoder::new(File::open(path)?)
                .take(limit + 1)
                .read_to_end(&mut data)?;
            ensure!(
                data.len() as u64 <= limit,
                "Decompressed model exceeds its size limit"
            );
            Ok(data)
        };
        read().with_context(|| format!("Read TinyASR asset {}", path.display()))
    }

    fn transcribe_tinyasr(models: &tinyasr::Models, pcm: &[f32]) -> String {
        let mut text = String::new();
        for word in tinyasr::Transcription::new(models, pcm, &[], tinyasr::DEFAULT_BEAM).flatten() {
            if !text.is_empty() && !word.join {
                text.push(' ');
            }
            text.push_str(&word.text);
        }
        text
    }

    async fn open_capture(
        device: Option<&str>,
        stop: &channel::Receiver<()>,
    ) -> Result<Option<Capture>> {
        future::or(
            async {
                let _ = stop.recv().await;
                Ok(None)
            },
            async { Capture::open(device).await.map(Some) },
        )
        .await
    }

    async fn read_capture(
        audio: &mut Capture,
        stop: &channel::Receiver<()>,
    ) -> Result<Option<Frame>> {
        future::or(
            async {
                let _ = stop.recv().await;
                Ok(None)
            },
            future::race(async { audio.read().await.map(Some) }, async {
                Timer::after(Duration::from_secs(5)).await;
                bail!("No audio from the microphone. Check the input device in Settings → Voice.")
            }),
        )
        .await
    }

    fn pcm_samples(frame: &Frame) -> [i16; FRAME_SAMPLES] {
        let bytes = frame.as_chunks::<2>().0;
        std::array::from_fn(|index| i16::from_le_bytes(bytes[index]))
    }

    async fn capture(
        device: Option<String>,
        stop: channel::Receiver<()>,
        frames: channel::Sender<(Frame, bool)>,
        updates: &channel::Sender<Event>,
        desktop_ready: Option<&AtomicBool>,
    ) -> Result<()> {
        let Some(mut audio) = open_capture(device.as_deref(), &stop).await? else {
            return Ok(());
        };
        let mut detector = SpeechDetector::default();
        let mut meter = InputMeter::default();
        let mut live_meter = LiveInputMeter::default();
        let mut draining_startup = desktop_ready.is_some();
        for _ in 0..MAX_RECORDING_FRAMES {
            let Some(frame) = read_capture(&mut audio, &stop).await? else {
                break;
            };
            let samples = pcm_samples(&frame);
            let voiced = detector.predict(&samples);
            let event = if desktop_ready.is_some() {
                live_meter.push(&samples, voiced)
            } else {
                meter.push(rms(&samples), voiced)
            };
            if let Some(event) = event {
                let _ = updates.try_send(event);
            }
            if let Some(ready) = desktop_ready {
                let buffered = frames.len();
                if draining_startup
                    && ready.load(Ordering::Relaxed)
                    && buffered < DECODE_BACKLOG_FRAMES
                {
                    draining_startup = false;
                }
                if !draining_startup && buffered >= DECODE_BACKLOG_FRAMES {
                    bail!("Dictation could not keep up; try a smaller voice model");
                }
            }
            frames.try_send((frame, voiced)).with_context(|| {
                if desktop_ready.is_some_and(|ready| !ready.load(Ordering::Relaxed)) {
                    "The speech model is still loading. Try a smaller voice model"
                } else {
                    "Dictation could not keep up; try a smaller voice model"
                }
            })?;
        }
        Ok(())
    }

    #[derive(Default)]
    struct LiveInputMeter {
        voiced: bool,
    }

    impl LiveInputMeter {
        fn push(&mut self, samples: &[i16; FRAME_SAMPLES], voiced: bool) -> Option<Event> {
            let was_voiced = std::mem::replace(&mut self.voiced, voiced);
            (voiced || was_voiced).then(|| Event::InputLevel {
                levels: [if voiced { rms(samples) } else { 0 }; METER_BINS],
                speech: voiced,
            })
        }
    }

    #[derive(Default)]
    struct InputMeter {
        levels: [u16; METER_BINS],
        count: usize,
        voiced: bool,
        speech: bool,
    }

    impl InputMeter {
        fn push(&mut self, level: u16, voiced: bool) -> Option<Event> {
            let onset = voiced && !self.voiced;
            self.voiced = voiced;
            self.levels[self.count] = level;
            self.count += 1;
            self.speech |= voiced;
            if self.count == METER_BINS {
                self.count = 0;
                Some(Event::InputLevel {
                    levels: self.levels,
                    speech: std::mem::take(&mut self.speech),
                })
            } else if onset {
                Some(Event::InputLevel {
                    levels: [level; METER_BINS],
                    speech: true,
                })
            } else {
                None
            }
        }
    }

    const DETECTOR_TARGET_PEAK: f32 = 1024.0;
    const MAX_DETECTOR_GAIN: f32 = 32.0;

    struct SpeechDetector {
        detector: Box<earshot::Detector>,
        peak: f32,
        voiced: bool,
    }

    impl Default for SpeechDetector {
        fn default() -> Self {
            Self {
                detector: earshot::Detector::default_boxed(),
                peak: DETECTOR_TARGET_PEAK,
                voiced: false,
            }
        }
    }

    impl SpeechDetector {
        fn predict(&mut self, samples: &[i16; FRAME_SAMPLES]) -> bool {
            // Only lift quiet input for Earshot. Keep the meter and decoder on original PCM.
            let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
            // Start at unity even after digital silence; a sudden boost can trigger on noise.
            self.peak = if peak == 0 {
                DETECTOR_TARGET_PEAK
            } else {
                (self.peak * 0.95).max(f32::from(peak))
            };
            let score = if self.peak < DETECTOR_TARGET_PEAK {
                let gain = (DETECTOR_TARGET_PEAK / self.peak).min(MAX_DETECTOR_GAIN);
                let lifted = samples.map(|s| (f32::from(s) * gain) as i16);
                self.detector.predict_i16(&lifted)
            } else {
                self.detector.predict_i16(samples)
            };
            self.voiced = score >= if self.voiced { 0.35 } else { 0.5 };
            self.voiced
        }
    }

    fn rms(frame: &[i16; FRAME_SAMPLES]) -> u16 {
        let mut squares = 0u64;
        let mut offset = 0i32;
        for &sample in frame {
            let sample = i32::from(sample);
            offset += sample;
            squares += (sample * sample) as u64;
        }
        let mean = f64::from(offset) / FRAME_SAMPLES as f64;
        (squares as f64 / FRAME_SAMPLES as f64 - mean * mean)
            .max(0.0)
            .sqrt() as u16
    }

    #[derive(Default)]
    struct Segment {
        pcm: Vec<u8>,
        lead_in: VecDeque<Frame>,
        silence: usize,
        since_preview: usize,
        voiced_frames: usize,
    }

    impl Segment {
        fn record(&mut self, frame: Frame, voiced: bool) -> bool {
            if self.pcm.is_empty() {
                if !voiced {
                    if self.lead_in.len() == PRE_ROLL_FRAMES {
                        self.lead_in.pop_front();
                    }
                    self.lead_in.push_back(frame);
                    return false;
                }
                for lead in self.lead_in.drain(..) {
                    self.pcm.extend_from_slice(&lead);
                }
            }
            self.pcm.extend_from_slice(&frame);
            self.silence = if voiced { 0 } else { self.silence + 1 };
            self.voiced_frames += usize::from(voiced);
            true
        }

        fn push(&mut self, frame: Frame, voiced: bool) -> Option<bool> {
            if !self.record(frame, voiced) {
                return None;
            }
            self.since_preview += 1;
            let frames = self.pcm.len() / FRAME_BYTES;
            if self.silence >= SILENCE_FRAMES
                || (frames >= PREFER_PAUSE_AFTER && self.silence >= SPLIT_PAUSE_FRAMES)
                || frames >= MAX_SEGMENT_FRAMES
            {
                Some(true)
            } else if voiced && self.has_speech() && self.since_preview >= PREVIEW_FRAMES {
                self.since_preview = 0;
                Some(false)
            } else {
                None
            }
        }

        fn has_speech(&self) -> bool {
            self.voiced_frames >= MIN_VOICED_FRAMES
        }

        fn samples(&self) -> &[u8] {
            let trim = self.silence.saturating_sub(TAIL_FRAMES) * FRAME_BYTES;
            &self.pcm[..self.pcm.len() - trim]
        }

        fn reset(&mut self) {
            self.pcm.clear();
            self.silence = 0;
            self.since_preview = 0;
            self.voiced_frames = 0;
        }
    }

    enum CallBoundary {
        Continue,
        Split(Vec<u8>),
        End,
    }

    #[derive(Default)]
    struct CallClip {
        segment: Segment,
        turn_frames: usize,
        speech: bool,
        silence: usize,
    }

    impl CallClip {
        fn push(&mut self, frame: Frame, voiced: bool) -> Result<CallBoundary> {
            let recorded = self.segment.record(frame, voiced);
            if !recorded && self.turn_frames == 0 {
                return Ok(CallBoundary::Continue);
            }
            self.turn_frames += 1;
            self.speech |= self.segment.has_speech();
            self.silence = if voiced { 0 } else { self.silence + 1 };
            if self.silence >= SILENCE_FRAMES {
                if self.speech {
                    return Ok(CallBoundary::End);
                }
                self.segment.reset();
                self.turn_frames = 0;
                self.silence = 0;
                return Ok(CallBoundary::Continue);
            }
            ensure!(
                self.turn_frames < MAX_CALL_TURN_FRAMES,
                "This voice turn reached the one-minute limit and was not sent."
            );
            let frames = self.segment.pcm.len() / FRAME_BYTES;
            if (frames >= voice_cpp::MAX_PCM_BYTES / FRAME_BYTES
                || (frames >= PREFER_PAUSE_AFTER && self.silence >= SPLIT_PAUSE_FRAMES))
                && let Some(pcm) = self.take_samples()
            {
                return Ok(CallBoundary::Split(pcm));
            }
            Ok(CallBoundary::Continue)
        }

        fn take_samples(&mut self) -> Option<Vec<u8>> {
            if !self.speech || self.segment.voiced_frames == 0 {
                return None;
            }
            let len = self.segment.samples().len();
            self.segment.pcm.truncate(len);
            let pcm = std::mem::take(&mut self.segment.pcm);
            self.segment.reset();
            Some(pcm)
        }
    }

    #[derive(Default)]
    struct WholeClip {
        pcm: Vec<u8>,
        voiced: usize,
        overflow: bool,
    }

    impl WholeClip {
        fn push(&mut self, frame: &Frame, voiced: bool) {
            if self.overflow {
                return;
            }
            if self.pcm.len() + FRAME_BYTES > voice_cpp::MAX_PCM_BYTES {
                self.pcm = Vec::new();
                self.overflow = true;
                return;
            }
            self.pcm.extend_from_slice(frame);
            self.voiced += usize::from(voiced);
        }

        fn retry(&self) -> Option<&[u8]> {
            (!self.overflow && self.voiced >= 2).then_some(self.pcm.as_slice())
        }
    }

    async fn decode(
        engine: &mut impl Transcribe,
        preview: bool,
        desktop: bool,
        input: channel::Receiver<(Frame, bool)>,
        updates: &channel::Sender<Event>,
    ) -> Result<()> {
        let mut segment = Segment::default();
        let mut heard_audio = false;
        let mut recognized = false;
        let mut fallback = desktop.then(WholeClip::default);
        while let Ok((frame, voiced)) = input.recv().await {
            heard_audio = true;
            if let Some(clip) = &mut fallback {
                clip.push(&frame, voiced);
            }
            if let Some(final_segment) = segment.push(frame, voiced) {
                if !segment.has_speech() {
                    segment.reset();
                    continue;
                }
                if !final_segment && (!preview || input.len() >= PREVIEW_FRAMES) {
                    continue;
                }
                let text = engine.transcribe(segment.samples()).await?;
                recognized |= !text.is_empty();
                if recognized {
                    fallback = None;
                }
                if updates
                    .send(Event::Transcript {
                        text,
                        final_segment,
                    })
                    .await
                    .is_err()
                {
                    return Ok(());
                }
                if final_segment {
                    segment.reset();
                }
            }
        }
        if segment.has_speech() {
            if updates.send(Event::Finalizing).await.is_err() {
                return Ok(());
            }
            let text = engine.transcribe(segment.samples()).await?;
            recognized |= !text.is_empty();
            let _ = updates
                .send(Event::Transcript {
                    text,
                    final_segment: true,
                })
                .await;
        }
        if !recognized && let Some(pcm) = fallback.as_ref().and_then(WholeClip::retry) {
            if updates.send(Event::Finalizing).await.is_err() {
                return Ok(());
            }
            let text = engine.transcribe(pcm).await?;
            recognized = !text.is_empty();
            if recognized {
                let _ = updates
                    .send(Event::Transcript {
                        text,
                        final_segment: true,
                    })
                    .await;
            }
        }
        ensure!(!heard_audio || recognized, NoSpeechRecognized);
        Ok(())
    }

    #[cfg(not(windows))]
    struct WarmTstt {
        input: ChildStdin,
        output: BufReader<ChildStdout>,
        _process: Child,
        scratch: tempfile::TempDir,
    }

    #[cfg(not(windows))]
    impl WarmTstt {
        async fn start(engine: &Path, model: &Path, scratch: tempfile::TempDir) -> Result<Self> {
            // The pinned CLI loads the model once, then flushes one reply per list entry.
            let mut process = Command::new(std::path::absolute(engine)?)
                .arg("-m")
                .arg(std::path::absolute(model)?)
                .args(["-t", "1", "-l", "/dev/stdin"])
                .current_dir(scratch.path())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .context("Start local tstt speech engine")?;
            let mut worker = Self {
                input: process.stdin.take().context("Missing tstt input")?,
                output: BufReader::new(process.stdout.take().context("Missing tstt output")?),
                _process: process,
                scratch,
            };
            worker
                .transcribe(&[0; 20 * FRAME_BYTES])
                .await
                .context("Warm up the local tstt speech engine")?;
            Ok(worker)
        }

        async fn transcribe(&mut self, pcm: &[u8]) -> Result<String> {
            const REPLY_PREFIX: &[u8; 7] = b"speech\t";
            // v0.2.0 caps the transcript at 65535 bytes before the newline.
            const MAX_REPLY_BYTES: u64 = 1 << 16;
            stage_wav(&self.scratch.path().join("utterance.wav"), pcm).await?;
            future::race(
                async {
                    self.input.write_all(b"speech\tutterance.wav\n").await?;
                    self.input.flush().await?;
                    let mut prefix = [0; REPLY_PREFIX.len()];
                    self.output
                        .read_exact(&mut prefix)
                        .await
                        .context("Read the local tstt speech engine response")?;
                    ensure!(
                        &prefix == REPLY_PREFIX,
                        "Invalid tstt speech engine response"
                    );
                    let mut reply = String::new();
                    (&mut self.output)
                        .take(MAX_REPLY_BYTES)
                        .read_line(&mut reply)
                        .await
                        .context("Read the local tstt transcript")?;
                    ensure!(
                        reply.ends_with('\n'),
                        "The local tstt speech engine returned an incomplete response"
                    );
                    reply.truncate(reply.len() - 1);
                    Ok(reply)
                },
                async {
                    Timer::after(Duration::from_secs(10)).await;
                    bail!("Speech recognition timed out; try the Tiny model")
                },
            )
            .await
        }
    }

    #[cfg(not(windows))]
    async fn stage_wav(wav: &Path, pcm: &[u8]) -> Result<()> {
        let size = pcm.len() as u32;
        let mut file = Vec::with_capacity(44 + pcm.len());
        file.extend_from_slice(b"RIFF");
        file.extend_from_slice(&(36 + size).to_le_bytes());
        file.extend_from_slice(b"WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x80\x3e\x00\x00\x00\x7d\x00\x00\x02\x00\x10\x00data");
        file.extend_from_slice(&size.to_le_bytes());
        file.extend_from_slice(pcm);
        smol::fs::write(wav, file)
            .await
            .context("Stage audio for local transcription")
    }

    #[cfg(not(windows))]
    async fn transcribe_tstt(
        engine: &Path,
        model: &Path,
        wav: &Path,
        pcm: &[u8],
    ) -> Result<String> {
        stage_wav(wav, pcm).await?;
        let output = future::race(
            async {
                Command::new(engine)
                    .arg("-m")
                    .arg(model)
                    .args(["-t", "1"])
                    .arg(wav)
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .output()
                    .await
                    .context("Run local speech recognition")
            },
            async {
                Timer::after(Duration::from_secs(10)).await;
                bail!("Speech recognition timed out; try the Tiny model")
            },
        )
        .await?;
        ensure!(
            output.status.success(),
            "Local speech recognition exited with {}",
            output.status
        );
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        struct TestTranscriber {
            text: &'static str,
            calls: usize,
        }

        impl Transcribe for TestTranscriber {
            async fn transcribe(&mut self, pcm: &[u8]) -> Result<String> {
                self.calls += 1;
                assert!(pcm.len() >= 2 * FRAME_BYTES);
                Ok(self.text.to_owned())
            }
        }

        #[test]
        fn repeated_desktop_clips_retry_short_speech_but_never_transcribe_silence() {
            smol::block_on(async {
                for (name, voiced_frames) in
                    [("first", 2), ("quiet", 0), ("last", MIN_VOICED_FRAMES)]
                {
                    let (frames, input) = channel::bounded(16);
                    for i in 0..12 {
                        frames
                            .try_send((
                                [i; FRAME_BYTES],
                                i >= 2 && usize::from(i) < voiced_frames + 2,
                            ))
                            .unwrap();
                    }
                    frames.close();
                    let (updates, events) = channel::bounded(4);
                    let mut transcriber = TestTranscriber {
                        text: name,
                        calls: 0,
                    };
                    let result = decode(&mut transcriber, false, true, input, &updates).await;
                    if voiced_frames == 0 {
                        assert!(result.unwrap_err().is::<NoSpeechRecognized>());
                        assert_eq!(transcriber.calls, 0);
                        assert!(events.is_empty());
                    } else {
                        result.unwrap();
                        assert_eq!(transcriber.calls, 1);
                        assert!(matches!(events.try_recv(), Ok(Event::Finalizing)));
                        assert!(matches!(events.try_recv(), Ok(Event::Transcript {
                            text, final_segment: true
                        }) if text == name));
                    }
                }
            });
        }

        #[test]
        fn desktop_meter_reports_each_voiced_frame_and_sleeps_during_silence() {
            let mut meter = LiveInputMeter::default();
            assert!(meter.push(&[100; FRAME_SAMPLES], false).is_none());
            for volume in [1000, 3000, 1500] {
                let samples = std::array::from_fn(|i| if i % 2 == 0 { volume } else { -volume });
                assert!(matches!(
                    meter.push(&samples, true),
                    Some(Event::InputLevel { levels, speech: true }) if levels == [volume as u16; METER_BINS]
                ));
            }
            assert!(matches!(
                meter.push(&[0; FRAME_SAMPLES], false),
                Some(Event::InputLevel {
                    levels: [0, 0, 0],
                    speech: false
                })
            ));
            assert!(meter.push(&[0; FRAME_SAMPLES], false).is_none());
        }

        #[test]
        fn desktop_cold_start_keeps_audio_collected_before_model_load_and_stop() {
            smol::block_on(async {
                let ready = AtomicBool::new(false);
                let (model_loaded, loading) = channel::bounded::<()>(1);
                let (stop, stopped) = channel::bounded(1);
                let (frames, input) = channel::bounded(STARTUP_BACKLOG_FRAMES);
                future::try_zip(
                    async {
                        let frame = [7; FRAME_BYTES];
                        for _ in 0..=DECODE_BACKLOG_FRAMES {
                            frames.try_send((frame, true))?;
                        }
                        assert!(!ready.load(Ordering::Relaxed));
                        frames.close();
                        stop.close();
                        model_loaded.close();
                        Ok(())
                    },
                    decode_desktop_when_ready(
                        async {
                            let _ = loading.recv().await;
                            Ok(())
                        },
                        stopped,
                        input,
                        &ready,
                        async |(), input: channel::Receiver<(Frame, bool)>| {
                            let mut count = 0;
                            while let Ok(frame) = input.recv().await {
                                assert_eq!(frame, ([7; FRAME_BYTES], true));
                                count += 1;
                            }
                            assert_eq!(count, DECODE_BACKLOG_FRAMES + 1);
                            Ok(())
                        },
                    ),
                )
                .await
                .unwrap();
                assert!(ready.load(Ordering::Relaxed));

                let (stop, stopped) = channel::bounded(1);
                stop.close();
                let (_frames, input) = channel::bounded(1);
                ready.store(false, Ordering::Relaxed);
                decode_desktop_when_ready(
                    async { anyhow::bail!("model must not load after cancel with no audio") },
                    stopped,
                    input,
                    &ready,
                    async |(), _| anyhow::bail!("nothing was recorded"),
                )
                .await
                .unwrap();
                assert!(!ready.load(Ordering::Relaxed));
            });
        }

        #[test]
        fn voice_onset_bypasses_meter_batching() {
            let mut meter = InputMeter::default();
            assert!(meter.push(2000, false).is_none());
            assert!(matches!(
                meter.push(500, true),
                Some(Event::InputLevel {
                    levels: [500, 500, 500],
                    speech: true,
                })
            ));
            assert!(matches!(
                meter.push(600, true),
                Some(Event::InputLevel {
                    levels: [2000, 500, 600],
                    speech: true,
                })
            ));
            assert!(meter.push(100, false).is_none());
            assert!(meter.push(100, false).is_none());
            assert!(matches!(
                meter.push(100, false),
                Some(Event::InputLevel {
                    levels: [100, 100, 100],
                    speech: false,
                })
            ));
            assert!(matches!(
                meter.push(900, true),
                Some(Event::InputLevel { speech: true, .. })
            ));
        }

        #[test]
        fn voiced_segments_preview_finalize_and_bound_audio() {
            let mut segment = Segment::default();
            let quiet = [0; FRAME_BYTES];
            let voice = [1; FRAME_BYTES];
            for _ in 0..MAX_SEGMENT_FRAMES {
                assert_eq!(segment.push(quiet, false), None);
            }
            assert!(segment.pcm.is_empty());
            assert_eq!(segment.lead_in.len(), PRE_ROLL_FRAMES);
            segment.push(voice, true);
            assert!(!segment.has_speech());
            segment.reset();
            for _ in 0..PRE_ROLL_FRAMES {
                assert_eq!(segment.push(quiet, false), None);
            }
            for _ in 1..PREVIEW_FRAMES {
                assert_eq!(segment.push(voice, true), None);
            }
            assert_eq!(segment.push(voice, true), Some(false));
            for _ in 1..SILENCE_FRAMES {
                assert_eq!(segment.push(quiet, false), None);
            }
            assert_eq!(segment.push(quiet, false), Some(true));
            assert_eq!(
                segment.samples().len(),
                (PRE_ROLL_FRAMES + PREVIEW_FRAMES + TAIL_FRAMES) * FRAME_BYTES
            );
            assert_eq!(
                &segment.samples()[..PRE_ROLL_FRAMES * FRAME_BYTES],
                vec![0; PRE_ROLL_FRAMES * FRAME_BYTES]
            );
            segment.reset();
            for _ in 1..MAX_SEGMENT_FRAMES {
                assert_ne!(segment.push(voice, true), Some(true));
            }
            assert_eq!(segment.push(voice, true), Some(true));
            assert_eq!(segment.samples().len(), voice_cpp::MAX_PCM_BYTES);
        }

        #[track_caller]
        fn assert_call_continues(clip: &mut CallClip, frame: Frame, voiced: bool) {
            assert!(matches!(
                clip.push(frame, voiced).unwrap(),
                CallBoundary::Continue
            ));
        }

        #[test]
        fn call_waits_for_speech_and_endpoints_only_after_the_full_pause() {
            let mut clip = CallClip::default();
            let quiet = [0; FRAME_BYTES];
            let voice = [1; FRAME_BYTES];
            for _ in 0..MAX_CALL_TURN_FRAMES {
                assert_call_continues(&mut clip, quiet, false);
            }
            assert!(clip.take_samples().is_none());

            assert_call_continues(&mut clip, voice, true);
            for _ in 0..SILENCE_FRAMES {
                assert_call_continues(&mut clip, quiet, false);
            }
            assert!(clip.take_samples().is_none(), "discard a short false onset");

            for _ in 0..PRE_ROLL_FRAMES {
                assert_call_continues(&mut clip, quiet, false);
            }
            for _ in 0..MIN_VOICED_FRAMES {
                assert_call_continues(&mut clip, voice, true);
            }
            for _ in 1..SILENCE_FRAMES {
                assert_call_continues(&mut clip, quiet, false);
            }
            assert_call_continues(&mut clip, voice, true);
            for _ in 1..SILENCE_FRAMES {
                assert_call_continues(&mut clip, quiet, false);
            }
            assert!(matches!(
                clip.push(quiet, false).unwrap(),
                CallBoundary::End
            ));
            assert_eq!(
                clip.take_samples().unwrap().len(),
                (PRE_ROLL_FRAMES + MIN_VOICED_FRAMES + SILENCE_FRAMES + TAIL_FRAMES) * FRAME_BYTES
            );
        }

        #[test]
        fn call_segment_cap_does_not_end_a_turn_mid_speech() {
            let mut clip = CallClip::default();
            let max_frames = voice_cpp::MAX_PCM_BYTES / FRAME_BYTES;
            let voice = [1; FRAME_BYTES];
            let quiet = [0; FRAME_BYTES];
            for _ in 1..max_frames {
                assert_call_continues(&mut clip, voice, true);
            }
            let CallBoundary::Split(pcm) = clip.push(voice, true).unwrap() else {
                panic!("long speech should be split without ending the turn");
            };
            assert_eq!(pcm.len(), voice_cpp::MAX_PCM_BYTES);
            assert_call_continues(&mut clip, voice, true);
            for _ in 1..SILENCE_FRAMES {
                assert_call_continues(&mut clip, quiet, false);
            }
            assert!(matches!(
                clip.push(quiet, false).unwrap(),
                CallBoundary::End
            ));
            assert_eq!(
                clip.take_samples().unwrap().len(),
                (1 + TAIL_FRAMES) * FRAME_BYTES
            );
        }

        #[test]
        fn call_pause_still_counts_across_a_segment_split() {
            let mut clip = CallClip::default();
            let voice = [1; FRAME_BYTES];
            let quiet = [0; FRAME_BYTES];
            for _ in 0..PREFER_PAUSE_AFTER {
                assert_call_continues(&mut clip, voice, true);
            }
            for _ in 1..SPLIT_PAUSE_FRAMES {
                assert_call_continues(&mut clip, quiet, false);
            }
            assert!(matches!(
                clip.push(quiet, false).unwrap(),
                CallBoundary::Split(_)
            ));
            for _ in SPLIT_PAUSE_FRAMES + 1..SILENCE_FRAMES {
                assert_call_continues(&mut clip, quiet, false);
            }
            assert!(matches!(
                clip.push(quiet, false).unwrap(),
                CallBoundary::End
            ));
            assert!(clip.take_samples().is_none());
        }

        #[test]
        fn call_overall_limit_errors_instead_of_ending_the_turn() {
            let mut clip = CallClip::default();
            let voice = [1; FRAME_BYTES];
            for _ in 1..MAX_CALL_TURN_FRAMES {
                assert!(!matches!(
                    clip.push(voice, true).unwrap(),
                    CallBoundary::End
                ));
            }
            assert!(clip.push(voice, true).is_err());
        }

        #[test]
        fn call_transcript_normalizes_whitespace_without_changing_words() {
            assert_eq!(
                normalize_transcript("  Ready,\tset!\n\u{2003}Go. ".to_owned()),
                "Ready, set! Go."
            );
            assert!(normalize_transcript("\t \n".to_owned()).is_empty());
        }

        #[test]
        fn long_dictation_splits_on_a_pause_before_the_hard_limit() {
            let mut segment = Segment::default();
            for _ in 0..PREFER_PAUSE_AFTER {
                assert_ne!(segment.push([1; FRAME_BYTES], true), Some(true));
            }
            for _ in 1..SPLIT_PAUSE_FRAMES {
                assert_eq!(segment.push([0; FRAME_BYTES], false), None);
            }
            assert_eq!(segment.push([0; FRAME_BYTES], false), Some(true));
            assert_eq!(
                segment.samples().len(),
                (PREFER_PAUSE_AFTER + TAIL_FRAMES) * FRAME_BYTES
            );
        }

        #[test]
        fn quiet_background_noise_does_not_start_dictation() {
            let mut detector = SpeechDetector::default();
            let mut seed = 42u32;
            for _ in 0..MAX_SEGMENT_FRAMES {
                let samples = std::array::from_fn(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    (seed >> 24) as i16 - 128
                });
                assert!(!detector.predict(&samples));
            }
        }

        #[test]
        fn silence_and_input_bias_do_not_open_speech_gate() {
            let mut detector = SpeechDetector::default();
            for frame in [[0; FRAME_SAMPLES], [80; FRAME_SAMPLES]] {
                assert_eq!(rms(&frame), 0);
                for _ in 0..PRE_ROLL_FRAMES {
                    assert!(!detector.predict(&frame));
                }
            }
        }
    }
}
