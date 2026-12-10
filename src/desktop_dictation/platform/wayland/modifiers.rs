use anyhow::Result;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::WaylandError,
    protocol::{wl_callback, wl_registry},
};
use wayland_protocols_plasma::keystate::client::org_kde_kwin_keystate::{self as keystate, Key};

pub(super) async fn wait_until_released() -> Result<()> {
    wait_for_modifiers().await.map(|_| ())
}

// Returns false on compositors without the modifier-capable version of the protocol.
async fn wait_for_modifiers() -> Result<bool> {
    let connection = Connection::connect_to_env()?;
    let backend = connection.backend();
    let socket = smol::Async::new_nonblocking(backend.poll_fd().try_clone_to_owned()?)?;
    let mut queue = connection.new_event_queue();
    let display = connection.display();
    let _registry = display.get_registry(&queue.handle(), ());
    let _sync = display.sync(&queue.handle(), ());
    let mut state = ModifierState::default();

    loop {
        queue.dispatch_pending(&mut state)?;
        if state.registry_ready {
            if !state.supported {
                return Ok(false);
            }
            if state.released() {
                return Ok(true);
            }
        }

        connection.flush()?;
        if let Some(read) = connection.prepare_read() {
            socket.readable().await?;
            match read.read() {
                Ok(_) => {}
                Err(WaylandError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => return Err(err.into()),
            }
        }
    }
}

#[derive(Default)]
struct ModifierState {
    registry_ready: bool,
    supported: bool,
    // None until the compositor reports the initial state for that modifier.
    held: [Option<bool>; 5],
}

impl ModifierState {
    fn update(&mut self, key: u32, state: u32) {
        if let Ok(key) = Key::try_from(key) {
            let index = match key {
                Key::Alt => 0,
                Key::Control => 1,
                Key::Shift => 2,
                Key::Meta => 3,
                Key::Altgr => 4,
                _ => return,
            };
            self.held[index] = Some(state != keystate::State::Unlocked as u32);
        }
    }

    fn released(&self) -> bool {
        self.held == [Some(false); 5]
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for ModifierState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
            && interface == keystate::OrgKdeKwinKeystate::interface().name
            && version >= 5
            && !state.supported
        {
            let keys: keystate::OrgKdeKwinKeystate = registry.bind(name, 5, queue, ());
            keys.fetchStates();
            state.supported = true;
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for ModifierState {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.registry_ready = true;
    }
}

impl Dispatch<keystate::OrgKdeKwinKeystate, ()> for ModifierState {
    fn event(
        state: &mut Self,
        _: &keystate::OrgKdeKwinKeystate,
        event: keystate::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let keystate::Event::StateChanged { key, state: value } = event {
            state.update(key, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_release_does_not_clear_held_modifiers_on_successive_pastes() {
        let mut state = ModifierState::default();
        for key in [Key::Control, Key::Shift, Key::Meta, Key::Altgr] {
            state.update(key as u32, 0);
        }
        assert!(!state.released(), "Alt has not reported its initial state");
        for (key, held) in [(Key::Alt, 3), (Key::Control, 3), (Key::Shift, 1)] {
            state.update(key as u32, held);
            state.update(Key::Capslock as u32, 2);
            assert!(!state.released());
            state.update(key as u32, 0);
            assert!(state.released());
        }
    }

    #[test]
    #[ignore = "requires a live KDE Wayland compositor with keystate v5"]
    fn reads_modifiers_from_live_kde() {
        smol::block_on(super::super::within(
            std::time::Duration::from_secs(3),
            "KDE did not report released modifiers",
            async {
                for _ in 0..3 {
                    assert!(wait_for_modifiers().await?);
                }
                Ok(())
            },
        ))
        .unwrap();
    }
}
