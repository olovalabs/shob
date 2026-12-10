pub(crate) mod dot_scope;

#[cfg(all(
    any(target_os = "linux", target_os = "macos", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod platform;

#[cfg(all(
    any(target_os = "linux", target_os = "macos", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(crate) use platform::*;

#[cfg(not(all(
    any(target_os = "linux", target_os = "macos", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
mod unsupported {
    use anyhow::Result;
    use smol::channel::Sender;

    pub struct Registration;
    #[derive(Clone)]
    pub struct Paste;

    pub enum Event {
        Ready(Paste, String),
        Toggle,
        Failed(String),
    }

    pub fn validate_shortcut(_: &str) -> Result<()> {
        anyhow::bail!("Desktop dictation is unavailable on this platform")
    }

    impl Registration {
        pub fn start(_: &str, _: Sender<Event>) -> Result<Self> {
            anyhow::bail!("Desktop dictation is unavailable on this platform")
        }
    }

    impl Paste {
        pub async fn insert(
            &self,
            _: String,
            _: bool,
            _: &smol::channel::Receiver<()>,
        ) -> Result<()> {
            anyhow::bail!("Desktop dictation is unavailable on this platform")
        }
    }
}

#[cfg(not(all(
    any(target_os = "linux", target_os = "macos", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
pub(crate) use unsupported::*;

pub(crate) fn is_wayland() -> bool {
    cfg!(target_os = "linux")
        && std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty())
        && std::env::var("XDG_SESSION_TYPE").as_deref() != Ok("x11")
}
