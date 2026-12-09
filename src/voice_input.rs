#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InputDevice {
    pub(crate) id: String,
    pub(crate) name: String,
}

pub(crate) async fn devices() -> anyhow::Result<Vec<InputDevice>> {
    #[cfg(target_os = "linux")]
    let mut devices = pipewire::devices().await?;
    #[cfg(any(target_os = "macos", windows))]
    let mut devices = smol::unblock(native::devices).await?;
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    let mut devices: Vec<InputDevice> = Vec::new();

    devices.sort_unstable_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    Ok(devices)
}

#[cfg(any(
    windows,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
))]
pub(crate) const FRAME_SAMPLES: usize = 256;
#[cfg(any(
    windows,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
))]
pub(crate) type Frame = [u8; FRAME_SAMPLES * 2];

#[cfg(any(target_os = "macos", windows))]
mod native;
#[cfg(any(target_os = "macos", windows))]
use native as platform;
#[cfg(target_os = "linux")]
mod pipewire;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use pipewire as platform;

#[cfg(any(
    windows,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
))]
pub(crate) struct Capture(platform::Capture);

#[cfg(any(
    windows,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
))]
impl Capture {
    pub(crate) async fn open(preferred: Option<&str>) -> anyhow::Result<Self> {
        platform::open(preferred).await.map(Self)
    }

    pub(crate) async fn read(&mut self) -> anyhow::Result<Frame> {
        self.0.read().await
    }
}
