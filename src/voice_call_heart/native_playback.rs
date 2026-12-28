use anyhow::{Context as _, Result, bail};
use cpal::{
    FromSample, SampleFormat, SizedSample, StreamInstant,
    traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _},
};
use smol::{channel, future};
use std::time::Duration;

pub(super) struct Playback {
    _stream: cpal::Stream,
    jobs: channel::Sender<Clip>,
    drained: channel::Receiver<Vec<u8>>,
    errors: channel::Receiver<cpal::Error>,
}

impl Playback {
    pub(super) async fn open() -> Result<Self> {
        let device = cpal::default_host()
            .default_output_device()
            .context("No system audio output device for the voice call")?;
        let supported = device
            .default_output_config()
            .context("Reading the output device format")?;
        let config = supported.config();
        let (jobs, audio) = channel::bounded(1);
        let (finished, drained) = channel::bounded(1);
        let (report_error, errors) = channel::bounded(1);
        let channels = usize::from(config.channels);
        let rate = u64::from(config.sample_rate);
        macro_rules! output {
            ($sample:ty) => {{
                let mut current: Option<Clip> = None;
                device.build_output_stream::<$sample, _, _>(
                    config,
                    move |output, info| {
                        let timestamp = info.timestamp();
                        if current
                            .as_ref()
                            .and_then(|clip| clip.drain_at)
                            .is_some_and(|end| timestamp.callback >= end)
                        {
                            let _ = finished.try_send(current.take().unwrap().pcm);
                        }
                        if current.is_none() {
                            current = audio.try_recv().ok();
                        }
                        if let Some(clip) = current.as_mut().filter(|clip| clip.drain_at.is_none())
                        {
                            let frames = clip.render(output, channels, rate);
                            if clip.position / rate >= clip.samples() {
                                // The final sample has only been queued here; wait until the
                                // backend's device clock says it has reached the speakers.
                                let nanos = (frames as u64 * 1_000_000_000).div_ceil(rate);
                                clip.drain_at =
                                    Some(timestamp.playback + Duration::from_nanos(nanos));
                            }
                        } else {
                            output.fill(<$sample as cpal::Sample>::EQUILIBRIUM);
                        }
                    },
                    move |error| {
                        let _ = report_error.try_send(error);
                    },
                    None,
                )
            }};
        }
        let stream = match supported.sample_format() {
            SampleFormat::U8 => output!(u8),
            SampleFormat::I8 => output!(i8),
            SampleFormat::I16 => output!(i16),
            SampleFormat::I24 => output!(cpal::I24),
            SampleFormat::I32 => output!(i32),
            SampleFormat::I64 => output!(i64),
            SampleFormat::F32 => output!(f32),
            SampleFormat::F64 => output!(f64),
            format => bail!("Unsupported system audio output format: {format}"),
        }
        .context("Opening the system output device")?;
        stream.play().context("Starting the system output device")?;
        Ok(Self {
            _stream: stream,
            jobs,
            drained,
            errors,
        })
    }

    pub(super) async fn play(&mut self, pcm: Vec<u8>, rate: u32) -> Result<()> {
        self.jobs
            .send(Clip::new(pcm, rate))
            .await
            .context("The system output stream stopped")?;
        future::race(
            async {
                self.drained
                    .recv()
                    .await
                    .context("The system output stream stopped")?;
                Ok::<_, anyhow::Error>(())
            },
            async {
                let error = self
                    .errors
                    .recv()
                    .await
                    .context("The system output stream stopped")?;
                Err(error.into())
            },
        )
        .await
        .context("Playing Heart audio on the system output device")
    }
}

struct Clip {
    pcm: Vec<u8>,
    rate: u64,
    // Fractional source sample index in units of 1 / output_sample_rate.
    position: u64,
    drain_at: Option<StreamInstant>,
}

impl Clip {
    fn new(pcm: Vec<u8>, rate: u32) -> Self {
        Self {
            pcm,
            rate: u64::from(rate),
            position: 0,
            drain_at: None,
        }
    }

    fn samples(&self) -> u64 {
        (self.pcm.len() / size_of::<f32>()) as u64
    }

    fn render<T: SizedSample + FromSample<f32>>(
        &mut self,
        output: &mut [T],
        channels: usize,
        rate: u64,
    ) -> usize {
        let total = self.samples();
        let mut written = 0;
        for frame in output.chunks_exact_mut(channels) {
            let index = self.position / rate;
            if index >= total {
                break;
            }
            let start = self.sample(index);
            let end = self.sample((index + 1).min(total - 1));
            let fraction = (self.position % rate) as f32 / rate as f32;
            let sample = start + (end - start) * fraction;
            let sample = sample.clamp(-1.0, f32::from_bits(1.0f32.to_bits() - 1));
            frame.fill(T::from_sample(sample));
            self.position += self.rate;
            written += 1;
        }
        output[written * channels..].fill(T::EQUILIBRIUM);
        written
    }

    fn sample(&self, index: u64) -> f32 {
        let start = index as usize * size_of::<f32>();
        f32::from_le_bytes(self.pcm[start..][..size_of::<f32>()].try_into().unwrap())
    }
}
