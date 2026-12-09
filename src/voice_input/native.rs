use super::{Frame, InputDevice};
use anyhow::{Context as _, Result, bail};
use cpal::{
    Device, ErrorKind, FromSample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use smol::channel::{self, Receiver, Sender, TrySendError};
use std::time::Duration;

const SAMPLE_RATE: u32 = 16_000;
const CAPTURE_QUEUE_FRAMES: usize = 16;
const MICROPHONE_ACCESS: &str = "Allow microphone access in your system’s privacy settings";

pub(super) fn devices() -> Result<Vec<InputDevice>> {
    let host = cpal::default_host();
    let devices = host
        .input_devices()
        .context("Could not list microphone input devices")?;
    Ok(devices
        .filter_map(|device| {
            let id = device.id().ok()?.to_string();
            let name = device.description().ok()?.name().to_owned();
            Some(InputDevice { id, name })
        })
        .collect())
}

pub(super) struct Capture {
    frames: Receiver<Frame>,
    failure: Receiver<CaptureFailure>,
    _stream: Stream,
}

impl Capture {
    pub(super) async fn read(&mut self) -> Result<Frame> {
        let frame = self.frames.recv().await;
        match self.failure.try_recv() {
            Ok(CaptureFailure::Backend(error)) => {
                Err(microphone_error(error, "Microphone capture stopped"))
            }
            Ok(CaptureFailure::Backlog) => bail!("Dictation could not keep up; try the Tiny model"),
            Err(_) => frame.context("Microphone stream ended"),
        }
    }
}

pub(super) async fn open(preferred: Option<&str>) -> Result<Capture> {
    let preferred = preferred.map(str::to_owned);
    #[cfg(target_os = "macos")]
    let device = {
        let (device, permission) = smol::unblock(move || {
            let device = select_input(preferred.as_deref())?;
            Ok::<_, anyhow::Error>((device, request_permission()?))
        })
        .await?;
        if let Some(permission) = permission
            && !permission
                .recv()
                .await
                .context("Could not check microphone access")?
        {
            bail!(MICROPHONE_ACCESS);
        }
        device
    };
    smol::unblock(move || {
        #[cfg(windows)]
        let device = select_input(preferred.as_deref())?;
        start_capture(&device)
    })
    .await
}

fn select_input(preferred: Option<&str>) -> Result<Device> {
    let host = cpal::default_host();
    let missing = if preferred.is_some() {
        "The saved input device is unavailable. Reconnect it or select another device in Settings → Voice"
    } else {
        "No system default microphone is available"
    };
    let id = match preferred {
        Some(id) => id.parse().context(missing)?,
        None => host
            .default_input_device()
            .context(missing)?
            .id()
            .context(missing)?,
    };
    // Resolve the default to an endpoint too: WASAPI otherwise follows default changes mid-stream.
    host.device_by_id(&id)
        .filter(DeviceTrait::supports_input)
        .context(missing)
}

#[cfg(target_os = "macos")]
fn request_permission() -> Result<Option<Receiver<bool>>> {
    use objc2::runtime::Bool;
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};

    // SAFETY: AVMediaTypeAudio is a valid media type; the block owns its thread-safe sender.
    objc2::rc::autoreleasepool(|_| unsafe {
        let audio = AVMediaTypeAudio.context("Microphone permissions are unavailable")?;
        match AVCaptureDevice::authorizationStatusForMediaType(audio) {
            AVAuthorizationStatus::Authorized => Ok(None),
            AVAuthorizationStatus::NotDetermined => {
                let (reply, permission) = channel::bounded(1);
                let callback = block2::RcBlock::new(move |granted: Bool| {
                    let _ = reply.try_send(granted.as_bool());
                });
                AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &callback);
                Ok(Some(permission))
            }
            _ => bail!(MICROPHONE_ACCESS),
        }
    })
}

fn start_capture(device: &Device) -> Result<Capture> {
    let supported = device
        .default_input_config()
        .map_err(|error| microphone_error(error, "Could not configure the microphone"))?;
    let config = supported.config();
    let (send_frames, frames) = channel::bounded(CAPTURE_QUEUE_FRAMES);
    let (send_failure, failure) = channel::bounded(1);
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build_stream::<f32>(device, config, send_frames, send_failure),
        SampleFormat::F64 => build_stream::<f64>(device, config, send_frames, send_failure),
        SampleFormat::I16 => build_stream::<i16>(device, config, send_frames, send_failure),
        SampleFormat::I24 => build_stream::<cpal::I24>(device, config, send_frames, send_failure),
        SampleFormat::I32 => build_stream::<i32>(device, config, send_frames, send_failure),
        SampleFormat::I64 => build_stream::<i64>(device, config, send_frames, send_failure),
        SampleFormat::U8 => build_stream::<u8>(device, config, send_frames, send_failure),
        format => bail!("Unsupported microphone sample format: {format}"),
    }
    .map_err(|error| microphone_error(error, "Could not open the microphone"))?;
    stream
        .play()
        .map_err(|error| microphone_error(error, "Could not start microphone capture"))?;
    Ok(Capture {
        frames,
        failure,
        _stream: stream,
    })
}

fn build_stream<T: SizedSample>(
    device: &Device,
    config: StreamConfig,
    frames: Sender<Frame>,
    failure: Sender<CaptureFailure>,
) -> Result<Stream, cpal::Error>
where
    f32: FromSample<T>,
{
    let mut pcm = Pcm::new(config.sample_rate, usize::from(config.channels));
    let error_frames = frames.clone();
    let error_failure = failure.clone();
    device.build_input_stream::<T, _, _>(
        config,
        move |samples, _| {
            if !frames.is_closed() {
                pcm.push(samples, |frame| match frames.try_send(frame) {
                    Ok(()) => true,
                    Err(TrySendError::Closed(_)) => false,
                    Err(TrySendError::Full(_)) => {
                        fail_capture(&frames, &failure, CaptureFailure::Backlog);
                        false
                    }
                });
            }
        },
        move |error| {
            if !matches!(error.kind(), ErrorKind::Xrun | ErrorKind::RealtimeDenied) {
                fail_capture(
                    &error_frames,
                    &error_failure,
                    CaptureFailure::Backend(error),
                );
            }
        },
        Some(Duration::from_secs(5)),
    )
}

enum CaptureFailure {
    Backend(cpal::Error),
    Backlog,
}

fn fail_capture(frames: &Sender<Frame>, failure: &Sender<CaptureFailure>, error: CaptureFailure) {
    let _ = failure.try_send(error);
    frames.close();
}

fn microphone_error(error: cpal::Error, operation: &'static str) -> anyhow::Error {
    let context = match error.kind() {
        ErrorKind::DeviceNotAvailable => {
            "The microphone was disconnected or is no longer available"
        }
        ErrorKind::PermissionDenied => MICROPHONE_ACCESS,
        _ => operation,
    };
    anyhow::Error::new(error).context(context)
}

struct Pcm {
    rate: u32,
    channels: usize,
    channel_scale: f32,
    pcm_scale: f32,
    remaining: u32,
    sum: f32,
    frame: Frame,
    offset: usize,
}

impl Pcm {
    fn new(rate: u32, channels: usize) -> Self {
        Self {
            rate,
            channels,
            channel_scale: 1.0 / channels as f32,
            pcm_scale: 32_768.0 / rate as f32,
            remaining: rate,
            sum: 0.0,
            frame: [0; size_of::<Frame>()],
            offset: 0,
        }
    }

    fn push<T: SizedSample>(&mut self, samples: &[T], mut emit: impl FnMut(Frame) -> bool)
    where
        f32: FromSample<T>,
    {
        // Integer ticks preserve the fraction of each output interval across callbacks.
        for channels in samples.chunks_exact(self.channels) {
            let mono = channels
                .iter()
                .copied()
                .map(T::to_sample::<f32>)
                .sum::<f32>()
                * self.channel_scale;
            let mut ticks = SAMPLE_RATE;
            while ticks >= self.remaining {
                self.sum += mono * self.remaining as f32;
                let sample = (self.sum * self.pcm_scale).round() as i16;
                ticks -= self.remaining;
                self.remaining = self.rate;
                self.sum = 0.0;
                self.frame[self.offset..self.offset + 2].copy_from_slice(&sample.to_le_bytes());
                self.offset += 2;
                if self.offset == self.frame.len() {
                    self.offset = 0;
                    if !emit(self.frame) {
                        return;
                    }
                }
            }
            self.sum += mono * ticks as f32;
            self.remaining -= ticks;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_48khz_preserves_frame_boundaries_across_callbacks() {
        let mut pcm = Pcm::new(48_000, 2);
        let mut input = Vec::new();
        for sign in [1.0_f32, -1.0] {
            for _ in 0..256 {
                input.extend([
                    sign * 0.75,
                    0.0,
                    sign * 0.75,
                    sign * 0.25,
                    sign * 0.75,
                    sign * 0.5,
                ]);
            }
        }
        let mut output = Vec::new();
        for callback in input.chunks(370) {
            pcm.push(callback, |frame| {
                output.push(frame);
                true
            });
        }
        assert_eq!(output.len(), 2);
        for (frame, expected) in output.iter().zip([16_384_i16, -16_384]) {
            assert!(
                frame
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .all(|bytes| *bytes == expected.to_le_bytes())
            );
        }
    }

    #[test]
    fn mono_44100hz_splits_impulses_without_fractional_drift() {
        let mut pcm = Pcm::new(44_100, 1);
        let mut input = [0_i16; 441 * 8];
        for period in input.chunks_exact_mut(441) {
            period[2] = 16_384;
        }
        let mut output = Vec::new();
        for callback in input.chunks(137) {
            pcm.push(callback, |frame| {
                output.extend(
                    frame
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .copied()
                        .map(i16::from_le_bytes),
                );
                true
            });
        }
        let mut expected = [0; 160 * 8];
        for period in expected.chunks_exact_mut(160) {
            period[..2].copy_from_slice(&[4_495, 1_449]);
        }
        assert_eq!(output, expected);
    }
}
