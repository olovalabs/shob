use anyhow::{Context, Result, ensure};
use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{HotKey, Modifiers},
};
use parking_lot::Mutex;
use smol::channel::Sender;
use std::sync::Once;

pub(crate) enum Event {
    Ready(Paste, String),
    Toggle,
    Failed(String),
}

pub(crate) struct Registration {
    _native: Option<Native>,
    #[cfg(target_os = "linux")]
    portal: Option<smol::channel::Sender<()>>,
}

struct Native {
    manager: GlobalHotKeyManager,
    key: HotKey,
}

static HANDLER: Once = Once::new();
static LISTENER: Mutex<Option<(u32, Sender<Event>)>> = Mutex::new(None);

fn parse_shortcut(shortcut: &str) -> Result<HotKey> {
    let key: HotKey = shortcut.parse().context("Use a shortcut like Ctrl+Alt+D")?;
    ensure!(
        key.mods
            .intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META),
        "Include Ctrl, Alt, Cmd, or Super in the shortcut"
    );
    Ok(key)
}

pub(crate) fn validate_shortcut(shortcut: &str) -> Result<()> {
    let key = parse_shortcut(shortcut)?;
    #[cfg(target_os = "linux")]
    if super::is_wayland() {
        wayland::trigger(key)?;
    }
    let _ = key;
    Ok(())
}

impl Registration {
    pub(crate) fn start(shortcut: &str, events: Sender<Event>) -> Result<Self> {
        let key = parse_shortcut(shortcut)?;
        #[cfg(target_os = "linux")]
        if super::is_wayland() {
            return Ok(Self {
                _native: None,
                portal: Some(wayland::start(key, events)?),
            });
        }

        HANDLER.call_once(|| {
            GlobalHotKeyEvent::set_event_handler(Some(|event: GlobalHotKeyEvent| {
                if event.state == HotKeyState::Released
                    && let Some((id, events)) = LISTENER.lock().as_ref()
                    && *id == event.id
                {
                    let _ = events.try_send(Event::Toggle);
                }
            }));
        });
        let manager = GlobalHotKeyManager::new().context("Open desktop shortcuts")?;
        manager.register(key).context("Register desktop shortcut")?;
        let _ = events.try_send(Event::Ready(Paste::Native, shortcut.to_owned()));
        *LISTENER.lock() = Some((key.id(), events));
        Ok(Self {
            _native: Some(Native { manager, key }),
            #[cfg(target_os = "linux")]
            portal: None,
        })
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        *LISTENER.lock() = None;
        let _ = self.manager.unregister(self.key);
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(portal) = self.portal.take() {
            portal.close();
        }
    }
}

#[derive(Clone)]
pub(crate) enum Paste {
    Native,
    #[cfg(target_os = "linux")]
    Portal(wayland::ClipboardPaster),
}

impl Paste {
    pub(crate) async fn insert(
        &self,
        text: String,
        terminal: bool,
        abort: &smol::channel::Receiver<()>,
    ) -> Result<()> {
        match self {
            Self::Native => {
                let abort = abort.clone();
                smol::unblock(move || native_paste(text, terminal, &abort)).await
            }
            #[cfg(target_os = "linux")]
            Self::Portal(portal) => portal.insert(text, terminal, abort).await,
        }
    }
}

fn native_paste(text: String, terminal: bool, abort: &smol::channel::Receiver<()>) -> Result<()> {
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};

    static CLIPBOARD: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);
    ensure!(!abort.is_closed(), "Desktop dictation was cancelled");
    let mut keyboard = Enigo::new(&Settings::default()).context("Open desktop keyboard")?;
    let mut clipboard = CLIPBOARD.lock();
    if clipboard.is_none() {
        *clipboard = Some(arboard::Clipboard::new().context("Open desktop clipboard")?);
    }
    clipboard
        .as_mut()
        .unwrap()
        .set_text(text)
        .context("Copy dictation to clipboard")?;
    let modifier = if cfg!(target_os = "macos") {
        Key::Meta
    } else {
        Key::Control
    };
    #[cfg(windows)]
    let v = Key::V;
    #[cfg(not(windows))]
    let v = Key::Unicode('v');
    ensure!(!abort.is_closed(), "Desktop dictation was cancelled");
    keyboard.key(modifier, Direction::Press)?;
    let mut result = if terminal && !cfg!(target_os = "macos") {
        let shifted = keyboard.key(Key::Shift, Direction::Press);
        let paste = shifted.and_then(|()| keyboard.key(v, Direction::Click));
        paste.and(keyboard.key(Key::Shift, Direction::Release))
    } else {
        keyboard.key(v, Direction::Click)
    };
    result = result.and(keyboard.key(modifier, Direction::Release));
    result.context("Send paste shortcut")
}

#[cfg(target_os = "linux")]
mod wayland;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_shortcuts_require_a_non_shift_modifier() {
        assert!(parse_shortcut("Ctrl+Alt+D").is_ok());
        assert!(parse_shortcut("Super+Shift+Space").is_ok());
        assert!(parse_shortcut("Shift+D").is_err());
        assert!(parse_shortcut("D").is_err());
        assert!(parse_shortcut("Ctrl+").is_err());
    }
}
