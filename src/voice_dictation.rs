use crate::speech_models::Model;

pub const fn supported_platform() -> bool {
    cfg!(all(
        any(target_os = "linux", target_os = "macos", windows),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))
}

pub(crate) const METER_BINS: usize = 3;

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

#[cfg(all(
    any(target_os = "linux", target_os = "macos", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub use desktop::run;

#[cfg(all(
    any(target_os = "linux", target_os = "macos", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod desktop {
    use super::{Event, METER_BINS, Model};
    use crate::voice_input::{Capture, FRAME_SAMPLES, Frame};
    use crate::{speech_models::Engine, voice_cpp};
    use anyhow::{Context as _, Result, bail, ensure};
    use async_process::{Command, Stdio};
    use smol::{Timer, channel, future};
    use std::path::{Path, PathBuf};
    use std::{collections::VecDeque, time::Duration};

    const FRAME_MS: usize = 16;
    const FRAME_BYTES: usize = size_of::<Frame>();
    const PREVIEW_FRAMES: usize = 300usize.div_ceil(FRAME_MS);
    const MIN_VOICED_FRAMES: usize = 80usize.div_ceil(FRAME_MS);
    const PRE_ROLL_FRAMES: usize = 192 / FRAME_MS;
    const TAIL_FRAMES: usize = 80 / FRAME_MS;
    const SILENCE_FRAMES: usize = 560 / FRAME_MS;
    const MAX_SEGMENT_FRAMES: usize = 10_000 / FRAME_MS;
    const MAX_RECORDING_FRAMES: usize = 300_000 / FRAME_MS;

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
            live_preview && model.engine != Engine::VoxNexus && (model.engine == Engine::Tstt || model.size <= 256 * 1024 * 1024);
        let (frames, input) = channel::bounded(4_000 / FRAME_MS);
        future::try_zip(
            capture(device, stop, frames, &updates),
            decode(&mut engine, preview, input, &updates),
        )
        .await?;
        Ok(())
    }

    enum Decoder {
        #[cfg(not(windows))]
        Tstt {
            engine: PathBuf,
            model: PathBuf,
            scratch: tempfile::TempDir,
        },
        VoxNexus { model: PathBuf, scratch: tempfile::TempDir },
        Gguf(voice_cpp::Worker),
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
            Engine::VoxNexus => Ok(Decoder::VoxNexus { model: path, scratch: smol::unblock(tempfile::tempdir).await? }),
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

    impl Decoder {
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
                Self::VoxNexus { model, scratch } => transcribe_voxnexus(model, &scratch.path().join("utterance.wav"), samples).await,
                Self::Gguf(worker) => worker.transcribe(samples).await,
            }
        }
    }

    async fn capture(
        device: Option<String>,
        stop: channel::Receiver<()>,
        frames: channel::Sender<(Frame, bool)>,
        updates: &channel::Sender<Event>,
    ) -> Result<()> {
        let audio = future::race(
            async { Capture::open(device.as_deref()).await.map(Some) },
            async {
                let _ = stop.recv().await;
                Ok(None)
            },
        )
        .await?;
        let Some(mut audio) = audio else {
            return Ok(());
        };
        let mut detector = SpeechDetector::default();
        let mut meter = [0; METER_BINS];
        let mut speech = false;
        for index in 0..MAX_RECORDING_FRAMES {
            let frame = future::race(
                async {
                    let _ = stop.recv().await;
                    Ok(None)
                },
                future::race(async { audio.read().await.map(Some) }, async {
                    Timer::after(Duration::from_secs(5)).await;
                    bail!(
                        "No audio from the microphone. Check the input device in Settings → Voice."
                    )
                }),
            )
            .await?;
            let Some(frame) = frame else {
                break;
            };
            let bytes = frame.as_chunks::<2>().0;
            let samples = std::array::from_fn(|index| i16::from_le_bytes(bytes[index]));
            let voiced = detector.predict(&samples);
            meter[index % METER_BINS] = rms(&samples);
            speech |= voiced;
            if index % METER_BINS == METER_BINS - 1 {
                let _ = updates.try_send(Event::InputLevel {
                    levels: meter,
                    speech,
                });
                speech = false;
            }
            frames
                .try_send((frame, voiced))
                .context("Dictation could not keep up; try a smaller voice model")?;
        }
        Ok(())
    }

    struct SpeechDetector {
        detector: Box<earshot::Detector>,
        voiced: bool,
    }

    impl Default for SpeechDetector {
        fn default() -> Self {
            Self {
                detector: earshot::Detector::default_boxed(),
                voiced: false,
            }
        }
    }

    impl SpeechDetector {
        fn predict(&mut self, samples: &[i16; FRAME_SAMPLES]) -> bool {
            let score = self.detector.predict_i16(samples);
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
        fn push(&mut self, frame: Frame, voiced: bool) -> Option<bool> {
            if self.pcm.is_empty() {
                if !voiced {
                    if self.lead_in.len() == PRE_ROLL_FRAMES {
                        self.lead_in.pop_front();
                    }
                    self.lead_in.push_back(frame);
                    return None;
                }
                for lead in self.lead_in.drain(..) {
                    self.pcm.extend_from_slice(&lead);
                }
            }
            self.pcm.extend_from_slice(&frame);
            self.silence = if voiced { 0 } else { self.silence + 1 };
            self.voiced_frames += usize::from(voiced);
            self.since_preview += 1;
            if self.silence >= SILENCE_FRAMES || self.pcm.len() >= MAX_SEGMENT_FRAMES * FRAME_BYTES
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

    async fn decode(
        engine: &mut Decoder,
        preview: bool,
        input: channel::Receiver<(Frame, bool)>,
        updates: &channel::Sender<Event>,
    ) -> Result<()> {
        let mut segment = Segment::default();
        let mut heard_audio = false;
        let mut recognized = false;
        while let Ok((frame, voiced)) = input.recv().await {
            heard_audio = true;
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
        ensure!(
            !heard_audio || recognized,
            "No speech recognized. Check your microphone and input volume."
        );
        Ok(())
    }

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

    async fn transcribe_voxnexus(model: &Path, wav: &Path, pcm: &[u8]) -> Result<String> {
        stage_wav(wav, pcm).await?;
        let python = if cfg!(windows) { "python" } else { "python3" };
        let output = future::race(async {
            Command::new(python)
                .args(["-c", include_str!("voice_voxnexus.py")])
                .arg(model).arg(wav)
                .stdin(Stdio::null()).stderr(Stdio::null())
                .kill_on_drop(true).output().await
                .context("Start VoxNexus; install Python and sherpa-onnx as described in the README")
        }, async {
            Timer::after(Duration::from_secs(30)).await;
            bail!("VoxNexus speech recognition timed out")
        }).await?;
        ensure!(output.status.success(), "VoxNexus recognition failed. Check the Python sherpa-onnx installation and model files.");
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }

    #[cfg(not(windows))]
    async fn transcribe_tstt(engine: &Path, model: &Path, wav: &Path, pcm: &[u8]) -> Result<String> {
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
