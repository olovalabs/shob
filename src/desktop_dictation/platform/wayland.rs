use super::{Event, HotKey, Modifiers, Paste};
use anyhow::{Context, Result, ensure};
use ashpd::desktop::{
    PersistMode, Session,
    global_shortcuts::{BindShortcutsOptions, GlobalShortcuts, NewShortcut},
    remote_desktop::{DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions},
};
use async_process::{Command, Stdio};
use smol::{channel, future, io::AsyncWriteExt, lock::Mutex, stream::StreamExt};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

mod keymap;
mod modifiers;
use keymap::PasteKeys;

// Some compositors publish a new selection to the focused app after wl-copy exits.
const CLIPBOARD_SETTLE: Duration = Duration::from_millis(150);

fn shortcut_id(trigger: &str) -> String {
    // Portals restore bindings by ID, not by preferred trigger. Keep the
    // old ID for Ctrl+Alt+D so an existing approval need not be migrated.
    if trigger == "CTRL+ALT+d" {
        "voice-dictation".into()
    } else {
        format!(
            "voice-dictation-{}",
            trigger.to_ascii_lowercase().replace('+', "-")
        )
    }
}

fn is_our_release(id: &str, path: &str, expected_id: &str, expected_path: &str) -> bool {
    id == expected_id && path == expected_path
}

pub(super) fn start(key: HotKey, events: channel::Sender<Event>) -> Result<channel::Sender<()>> {
    let trigger = trigger(key)?;
    let (stop, stopped) = channel::bounded(1);
    smol::spawn(async move {
        if let Err(error) = run(&trigger, &events, &stopped).await {
            let _ = events.try_send(Event::Failed(format!("{error:#}")));
        }
    })
    .detach();
    Ok(stop)
}

pub(super) fn trigger(key: HotKey) -> Result<String> {
    let code = format!("{:?}", key.key);
    let code = if let Some(letter) = code.strip_prefix("Key") {
        letter.to_ascii_lowercase()
    } else if let Some(digit) = code.strip_prefix("Digit") {
        digit.to_string()
    } else if code == "Space" {
        "space".into()
    } else if code
        .strip_prefix('F')
        .is_some_and(|n| n.parse::<u8>().is_ok())
    {
        code
    } else {
        anyhow::bail!("Use a letter, digit, Space or function key on Wayland")
    };
    let mut trigger = String::new();
    for (flag, name) in [
        (Modifiers::CONTROL, "CTRL+"),
        (Modifiers::ALT, "ALT+"),
        (Modifiers::SHIFT, "SHIFT+"),
        (Modifiers::META, "LOGO+"),
    ] {
        if key.mods.contains(flag) {
            trigger.push_str(name);
        }
    }
    trigger.push_str(&code);
    Ok(trigger)
}

async fn run(
    trigger: &str,
    events: &channel::Sender<Event>,
    stop: &channel::Receiver<()>,
) -> Result<()> {
    let shortcuts = GlobalShortcuts::new()
        .await
        .context("Open the Wayland shortcut portal")?;
    let session = shortcuts.create_session(Default::default()).await?;
    let session_path: String = serde_json::from_value(serde_json::to_value(&session)?)?;
    let result = run_shortcut(&shortcuts, &session, &session_path, trigger, events, stop).await;
    let _ = session.close().await;
    result
}

async fn run_shortcut(
    shortcuts: &GlobalShortcuts,
    session: &Session<GlobalShortcuts>,
    session_path: &str,
    trigger: &str,
    events: &channel::Sender<Event>,
    stop: &channel::Receiver<()>,
) -> Result<()> {
    let description = future::race(
        async {
            let id = shortcut_id(trigger);
            let request = shortcuts
                .bind_shortcuts(
                    session,
                    &[NewShortcut::new(id.as_str(), "Toggle Shob dictation")
                        .preferred_trigger(trigger)],
                    None,
                    BindShortcutsOptions::default(),
                )
                .await?;
            let binding = request.response()?;
            let description = binding
                .shortcuts()
                .iter()
                .find(|shortcut| shortcut.id() == id)
                .context("No shortcut was assigned in desktop settings")?
                .trigger_description()
                .to_owned();
            ensure!(
                !description.is_empty(),
                "No shortcut was assigned in desktop settings"
            );
            Ok(Some((id, description)))
        },
        async {
            let _ = stop.recv().await;
            Ok::<_, anyhow::Error>(None)
        },
    )
    .await?;
    let Some((id, description)) = description else {
        return Ok(());
    };

    future::race(
        async {
            let mut released = Box::pin(shortcuts.receive_deactivated().await?);
            let mut closed = Box::pin(session.receive_closed().await?);
            events
                .send(Event::Ready(
                    Paste::Portal(ClipboardPaster {
                        keyboard: Arc::new(Mutex::new(KeyboardState::default())),
                        stop: stop.clone(),
                    }),
                    description,
                ))
                .await?;
            future::race(
                async {
                    while let Some(event) = released.next().await {
                        if is_our_release(
                            event.shortcut_id(),
                            event.session_handle().as_str(),
                            &id,
                            session_path,
                        ) {
                            let _ = events.try_send(Event::Toggle);
                        }
                    }
                    anyhow::bail!("The desktop shortcut session ended")
                },
                async {
                    let _ = closed.next().await;
                    anyhow::bail!(
                        "The Wayland shortcut session ended. Save your shortcut to reconnect."
                    )
                },
            )
            .await
        },
        async {
            let _ = stop.recv().await;
            Ok(())
        },
    )
    .await
}

#[derive(Clone)]
pub(crate) struct ClipboardPaster {
    keyboard: Arc<Mutex<KeyboardState>>,
    stop: channel::Receiver<()>,
}

#[derive(Default)]
struct KeyboardState {
    session: Option<Keyboard>,
    restore: Option<String>,
}

struct Keyboard {
    portal: RemoteDesktop,
    session: Arc<Session<RemoteDesktop>>,
    closed: Arc<AtomicBool>,
    _watch: smol::Task<()>,
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        if !self.closed.load(Ordering::Relaxed) {
            let session = self.session.clone();
            smol::spawn(async move {
                let _ = within(
                    Duration::from_secs(1),
                    "Closing keyboard access timed out",
                    async { Ok(session.close().await?) },
                )
                .await;
            })
            .detach();
        }
    }
}

async fn within<T>(
    timeout: Duration,
    message: &'static str,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    future::race(work, async {
        smol::Timer::after(timeout).await;
        anyhow::bail!("{message}")
    })
    .await
}

impl ClipboardPaster {
    pub(super) async fn insert(
        &self,
        text: String,
        shift: bool,
        abort: &channel::Receiver<()>,
    ) -> Result<()> {
        let mut state = self.keyboard.lock().await;
        let keys = future::or(
            async {
                let _ = future::race(self.stop.recv(), abort.recv()).await;
                anyhow::bail!("Desktop dictation was cancelled")
            },
            async {
                if state
                    .session
                    .as_ref()
                    .is_some_and(|keyboard| keyboard.closed.load(Ordering::Relaxed))
                {
                    state.session = None;
                }
                if state.session.is_none() {
                    let (keyboard, token) = within(
                        Duration::from_secs(25),
                        "Wayland keyboard approval timed out",
                        Keyboard::open(state.restore.take()),
                    )
                    .await?;
                    state.session = Some(keyboard);
                    state.restore = token;
                }
                let (copied, keys) = future::zip(
                    wait_for_clipboard(copy_wayland(text), async {
                        smol::Timer::after(CLIPBOARD_SETTLE).await;
                    }),
                    smol::unblock(move || keymap::read(shift)),
                )
                .await;
                copied?;
                // The portal releases the shortcut key, not necessarily its modifiers.
                within(
                    Duration::from_secs(2),
                    "Release the shortcut modifiers, then paste the transcript manually",
                    modifiers::wait_until_released(),
                )
                .await?;
                Ok(keys)
            },
        )
        .await?;
        ensure!(
            !self.stop.is_closed() && !abort.is_closed(),
            "Desktop dictation was cancelled"
        );
        let result = state.session.as_ref().unwrap().send(keys, shift).await;
        if result.is_err() {
            // A timed-out key call may already have pasted. Recover for the
            // next recording without sending this transcript twice.
            state.session = None;
        }
        result
    }
}

async fn wait_for_clipboard(
    copy: impl Future<Output = Result<()>>,
    settle: impl Future<Output = ()>,
) -> Result<()> {
    copy.await?;
    settle.await;
    Ok(())
}

async fn copy_wayland(text: String) -> Result<()> {
    within(
        Duration::from_secs(2),
        "The Wayland clipboard did not respond",
        async {
            let mut child = Command::new("wl-copy")
                .args(["--type", "text/plain;charset=utf-8"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .context("Install wl-clipboard to paste on Wayland")?;
            let mut input = child.stdin.take().context("Open clipboard input")?;
            input.write_all(text.as_bytes()).await?;
            drop(input);
            ensure!(
                child.status().await?.success(),
                "Copy dictation to Wayland clipboard"
            );
            Ok(())
        },
    )
    .await
}

impl Keyboard {
    async fn open(restore: Option<String>) -> Result<(Self, Option<String>)> {
        let portal = RemoteDesktop::new()
            .await
            .context("Open the Wayland keyboard portal")?;
        let session = Arc::new(portal.create_session(Default::default()).await?);
        let monitor = session.clone();
        let closed = Arc::new(AtomicBool::new(false));
        let mark = closed.clone();
        let (watching, watched) = channel::bounded::<()>(1);
        let watch = smol::spawn(async move {
            if let Ok(closed) = monitor.receive_closed().await {
                watching.close();
                let _ = Box::pin(closed).next().await;
                mark.store(true, Ordering::Relaxed);
            }
        });
        let keyboard = Self {
            portal,
            session,
            closed,
            _watch: watch,
        };
        let _ = watched.recv().await;
        let mut options =
            SelectDevicesOptions::default().set_devices(Some(DeviceType::Keyboard.into()));
        if keyboard.portal.version() >= 2 {
            options = options
                .set_persist_mode(PersistMode::Application)
                .set_restore_token(restore.as_deref());
        }
        keyboard
            .portal
            .select_devices(&keyboard.session, options)
            .await?
            .response()?;
        let device = keyboard
            .portal
            .start(&keyboard.session, None, Default::default())
            .await?
            .response()?;
        ensure!(
            device.devices().contains(DeviceType::Keyboard),
            "Keyboard control was not approved"
        );
        Ok((keyboard, device.restore_token().map(str::to_owned)))
    }

    async fn send(&self, keycodes: Option<PasteKeys>, shift: bool) -> Result<()> {
        ensure!(
            !self.closed.load(Ordering::Relaxed),
            "Wayland keyboard access ended"
        );
        send_paste_chord(
            keycodes.unwrap_or_else(|| symbolic_keys(shift)),
            async |key, state| {
                within(
                    Duration::from_secs(1),
                    "The Wayland keyboard did not respond",
                    async {
                        if keycodes.is_some() {
                            self.portal
                                .notify_keyboard_keycode(
                                    &self.session,
                                    key,
                                    state,
                                    Default::default(),
                                )
                                .await?;
                        } else {
                            self.portal
                                .notify_keyboard_keysym(
                                    &self.session,
                                    key,
                                    state,
                                    Default::default(),
                                )
                                .await?;
                        }
                        Ok(())
                    },
                )
                .await
            },
        )
        .await
    }
}

fn symbolic_keys(shift: bool) -> PasteKeys {
    PasteKeys {
        control: keymap::CONTROL as i32,
        shift: shift.then_some(keymap::SHIFT as i32),
        v: keymap::V as i32,
    }
}

async fn send_paste_chord(
    keys: PasteKeys,
    mut send: impl AsyncFnMut(i32, KeyState) -> Result<()>,
) -> Result<()> {
    let mut pressed = [0; 3];
    let mut count = 0;
    let mut result = Ok(());
    for key in [Some(keys.control), keys.shift, Some(keys.v)]
        .into_iter()
        .flatten()
    {
        // A press may have reached the compositor even if its reply timed out.
        pressed[count] = key;
        count += 1;
        if let Err(error) = send(key, KeyState::Pressed).await {
            result = Err(error);
            break;
        }
    }
    for key in pressed[..count].iter().rev().copied() {
        result = result.and(send(key, KeyState::Released).await);
    }
    result.context("Send Wayland paste shortcut")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_paste_sends_one_physical_chord_and_releases_in_reverse_order() {
        smol::block_on(async {
            let mut events = Vec::new();
            let keys = PasteKeys {
                control: 29,
                shift: Some(42),
                v: 47,
            };
            send_paste_chord(keys, async |key, state| {
                events.push((key, matches!(state, KeyState::Pressed)));
                Ok(())
            })
            .await
            .unwrap();
            assert_eq!(
                events,
                [
                    (29, true),
                    (42, true),
                    (47, true),
                    (47, false),
                    (42, false),
                    (29, false),
                ]
            );
        });
    }

    #[test]
    fn back_to_back_pastes_wait_for_the_new_selection_and_release_control() {
        smol::block_on(async {
            let clipboard = std::cell::Cell::new("old");
            let offered = std::cell::Cell::new("old");
            let control = std::cell::Cell::new(false);
            let mut pasted = Vec::new();
            for text in ["first", "second", "third"] {
                wait_for_clipboard(
                    async {
                        clipboard.set(text);
                        Ok(())
                    },
                    async {
                        assert_ne!(clipboard.get(), offered.get());
                        offered.set(clipboard.get());
                    },
                )
                .await
                .unwrap();
                let result = send_paste_chord(symbolic_keys(false), async |key, state| {
                    let down = matches!(state, KeyState::Pressed);
                    if key == 0xffe3 {
                        control.set(down);
                    } else if down {
                        assert!(control.get());
                        if text == "second" {
                            anyhow::bail!("simulate a failed keyboard event");
                        }
                        pasted.push(offered.get());
                    }
                    Ok(())
                })
                .await;
                assert_eq!(result.is_err(), text == "second");
                assert!(!control.get());
            }
            assert_eq!(pasted, ["first", "third"]);
        });
    }

    #[test]
    fn portal_shortcut_uses_xdg_modifier_names() {
        for (shortcut, expected) in [
            ("Ctrl+Alt+D", "CTRL+ALT+d"),
            ("Super+Shift+Space", "SHIFT+LOGO+space"),
        ] {
            assert_eq!(super::trigger(shortcut.parse().unwrap()).unwrap(), expected);
        }
    }

    #[test]
    fn a_rebound_shortcut_ignores_the_cached_default_and_old_session() {
        use super::{is_our_release, shortcut_id, trigger};
        let id = |key: &str| shortcut_id(&trigger(key.parse().unwrap()).unwrap());
        let previous = id("Ctrl+Alt+D");
        let replacement = id("Ctrl+Alt+K");
        assert_eq!(previous, "voice-dictation");
        assert_eq!(replacement, id("alt+control+k"));
        assert_ne!(previous, replacement);
        assert!(!is_our_release(
            &previous,
            "/current",
            &replacement,
            "/current"
        ));
        assert!(!is_our_release(
            &replacement,
            "/previous",
            &replacement,
            "/current"
        ));
        assert!(is_our_release(
            &replacement,
            "/current",
            &replacement,
            "/current"
        ));
    }
}
