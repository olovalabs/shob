use anyhow::{Context as _, Result, bail};
use smol::{
    Timer,
    channel::{Receiver, Sender},
    future,
};
use std::{future::Future, time::Duration};

#[path = "voice_call_heart/native.rs"]
mod native;
#[cfg(any(target_os = "macos", windows))]
#[path = "voice_call_heart/native_playback.rs"]
mod playback;

const SAMPLE_RATE: u32 = 24_000;

pub(crate) enum Event {
    Ready,
    Played,
}

#[derive(Clone, Copy)]
pub(crate) struct PlaybackOptions {
    pub muted: bool,
    pub speed: u8,
}

impl Default for PlaybackOptions {
    fn default() -> Self {
        Self {
            muted: false,
            speed: 100,
        }
    }
}

pub(crate) async fn run(
    input: Receiver<String>,
    events: Sender<Event>,
    mut options: tokio::sync::watch::Receiver<PlaybackOptions>,
) -> Result<()> {
    let mut heart = smol::unblock(native::Heart::new)
        .await
        .context("Could not initialize Heart v4")?;
    let mut player = Some(playback::Playback::open().await?);
    if events.send(Event::Ready).await.is_err() {
        return Ok(());
    }
    while let Ok(text) = input.recv().await {
        if text.is_empty() {
            continue;
        }
        let muted = options.borrow().muted;
        if !muted {
            let (next, pcm) = smol::unblock(move || {
                let pcm = heart.synthesize(&text)?;
                Ok::<_, anyhow::Error>((heart, pcm))
            })
            .await
            .context("Could not synthesize the agent's reply with Heart v4")?;
            heart = next;
            let current = *options.borrow();
            if !current.muted && !pcm.is_empty() {
                let rate = SAMPLE_RATE * u32::from(current.speed) / 100;
                if player.is_none() {
                    player = Some(playback::Playback::open().await?);
                }
                let output = player.as_mut().unwrap();
                let completed = future::race(
                    async {
                        timed(
                            pcm_duration(&pcm, rate) + Duration::from_secs(4),
                            "Local audio playback did not drain. Check the system output device.",
                            output.play(pcm, rate),
                        )
                        .await
                        .map(|()| true)
                    },
                    async {
                        let _ = options.wait_for(|settings| settings.muted).await;
                        Ok(false)
                    },
                )
                .await?;
                if !completed {
                    player = None;
                }
            }
        }
        if events.send(Event::Played).await.is_err() {
            break;
        }
    }
    Ok(())
}

fn pcm_duration(pcm: &[u8], rate: u32) -> Duration {
    Duration::from_secs_f64(pcm.len() as f64 / f64::from(rate) / size_of::<f32>() as f64)
}

async fn timed<T>(
    duration: Duration,
    message: &'static str,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    future::race(work, async move {
        Timer::after(duration).await;
        bail!("{message}")
    })
    .await
}

#[cfg(target_os = "linux")]
mod playback {
    use super::*;
    use anyhow::ensure;
    use async_process::{Command, Stdio};
    use smol::io::AsyncWriteExt as _;

    pub(super) struct Playback;

    const START_TIMEOUT: Duration = Duration::from_secs(8);

    impl Playback {
        pub(super) async fn open() -> Result<Self> {
            timed(START_TIMEOUT, "PipeWire's pw-play did not respond", async {
                let mut child = Command::new("pw-play")
                    .arg("--version")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .context("Install PipeWire's pw-play utility for voice call playback.")?;
                ensure!(
                    child.status().await?.success(),
                    "Could not start PipeWire's pw-play utility"
                );
                Ok(Self)
            })
            .await
        }

        pub(super) async fn play(&mut self, pcm: Vec<u8>, rate: u32) -> Result<()> {
            let mut child = Command::new("pw-play")
                .args([
                    "--raw",
                    "--rate",
                    &rate.to_string(),
                    "--channels",
                    "1",
                    "--format",
                    "f32",
                    "--latency",
                    "32ms",
                    "--media-role",
                    "Communication",
                    "--properties",
                    r#"{ application.name = Shob node.description = "Shob Voice Call" }"#,
                    "-",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .context("Could not start PipeWire playback (pw-play)")?;
            let mut stdin = child.stdin.take().context("Missing PipeWire input pipe")?;
            stdin.write_all(&pcm).await.context(
                "Could not send Heart audio to PipeWire. Check the system output device.",
            )?;
            drop(stdin);
            // pw-play drains its stream on EOF before exiting.
            ensure!(
                child.status().await?.success(),
                "PipeWire playback failed. Check the system output device."
            );
            Ok(())
        }
    }
}
