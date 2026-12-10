// Layout verification adapted from Hex v3.7.0, see ../../../dot_scope/LICENSE.hex.
use std::{
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::fs::FileExt,
    },
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    protocol::{wl_keyboard, wl_registry, wl_seat},
};
use xkbcommon::xkb;

pub(super) const CONTROL: u32 = 0xffe3;
pub(super) const SHIFT: u32 = 0xffe1;
pub(super) const V: u32 = b'v' as u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PasteKeys {
    pub control: i32,
    pub shift: Option<i32>,
    pub v: i32,
}

pub(super) fn read(shift: bool) -> Option<PasteKeys> {
    let connection = Connection::connect_to_env().ok()?;
    let mut queue = connection.new_event_queue();
    let _registry = connection.display().get_registry(&queue.handle(), ());
    let mut state = Seat::default();
    let backend = connection.backend();
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        queue.dispatch_pending(&mut state).ok()?;
        if let Some((fd, size)) = state.keymap.take() {
            if let Some(keyboard) = state.keyboard.take().filter(|k| k.version() >= 3) {
                keyboard.release();
            }
            let size = usize::try_from(size).ok()?;
            if !(1..=4 * 1024 * 1024).contains(&size) {
                return None;
            }
            let mut bytes = vec![0; size];
            // The fd offset may be shared with the compositor and other clients.
            std::fs::File::from(fd).read_exact_at(&mut bytes, 0).ok()?;
            let text = String::from_utf8(bytes).ok()?;
            let keymap = xkb::Keymap::new_from_string(
                &xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
                text.trim_end_matches('\0').to_owned(),
                xkb::KEYMAP_FORMAT_TEXT_V1,
                xkb::KEYMAP_COMPILE_NO_FLAGS,
            )?;
            return resolve(&keymap, shift);
        }
        connection.flush().ok()?;
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let guard = connection.prepare_read()?;
        let mut fd = libc::pollfd {
            fd: backend.poll_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll reads and writes exactly one initialized descriptor.
        if unsafe { libc::poll(&mut fd, 1, remaining.as_millis().max(1) as libc::c_int) } <= 0 {
            return None;
        }
        guard.read().ok()?;
    }
}

fn resolve(keymap: &xkb::Keymap, shift: bool) -> Option<PasteKeys> {
    let agreed = |symbol: u32, preferred: u32| -> Option<i32> {
        let matches = |code, layout| {
            keymap
                .key_get_syms_by_level(xkb::Keycode::new(code), layout, 0)
                .first()
                .is_some_and(|sym| sym.raw() == symbol)
        };
        let groups = 0..keymap.num_layouts();
        if groups.is_empty() {
            return None;
        }
        if groups.clone().all(|layout| matches(preferred, layout)) {
            return i32::try_from(preferred.checked_sub(8)?).ok();
        }
        let mut codes = (keymap.min_keycode().raw()..=keymap.max_keycode().raw())
            .filter(|&code| groups.clone().all(|layout| matches(code, layout)));
        let code = codes.next()?.checked_sub(8)?;
        codes
            .next()
            .is_none()
            .then(|| i32::try_from(code).ok())
            .flatten()
    };
    Some(PasteKeys {
        control: agreed(CONTROL, 37)?,
        shift: if shift {
            Some(agreed(SHIFT, 50)?)
        } else {
            None
        },
        v: agreed(V, 55)?,
    })
}

#[derive(Default)]
struct Seat {
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    keymap: Option<(OwnedFd, u32)>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Seat {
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
            && interface == "wl_seat"
            && state.seat.is_none()
        {
            state.seat = Some(registry.bind(name, version.min(5), queue, ()));
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Seat {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: wayland_client::WEnum::Value(caps),
        } = event
            && caps.contains(wl_seat::Capability::Keyboard)
            && state.keyboard.is_none()
        {
            state.keyboard = Some(seat.get_keyboard(queue, ()));
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Seat {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Keymap {
            format: wayland_client::WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
            fd,
            size,
        } = event
        {
            state.keymap = Some((fd, size));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_paste_keys_follow_the_layout_and_moved_modifiers() {
        let keymap = |layouts, variants, options| {
            xkb::Keymap::new_from_names(
                &xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
                "evdev",
                "pc105",
                layouts,
                variants,
                options,
                xkb::KEYMAP_COMPILE_NO_FLAGS,
            )
            .unwrap()
        };
        assert_eq!(
            resolve(&keymap("us", "", None), true),
            Some(PasteKeys {
                control: 29,
                shift: Some(42),
                v: 47
            })
        );
        assert_eq!(
            resolve(&keymap("us", "dvorak", Some("ctrl:swapcaps".into())), false),
            Some(PasteKeys {
                control: 58,
                shift: None,
                v: 52
            })
        );
        assert_eq!(resolve(&keymap("us,us", ",dvorak", None), false), None);
    }

    #[test]
    #[ignore = "needs a running Wayland compositor with a keyboard seat"]
    fn reads_physical_paste_keys_from_a_live_wayland_seat() {
        let keys = read(true).expect("live compositor keymap");
        eprintln!("{keys:?}");
    }
}
