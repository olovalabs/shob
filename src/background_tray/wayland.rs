use gpui::{AnyWindowHandle, AsyncApp, Platform, Window};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use std::{
    rc::Rc,
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    protocol::{wl_callback, wl_registry, wl_surface},
};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use wayland_protocols_plasma::plasma_shell::client::{
    org_kde_plasma_shell::OrgKdePlasmaShell, org_kde_plasma_surface::OrgKdePlasmaSurface,
};

pub(super) struct TrayWindow {
    plasma_surface: Option<OrgKdePlasmaSurface>,
    activation: Option<XdgActivationV1>,
    connection: Connection,
    _platform: Rc<dyn Platform>,
}

impl TrayWindow {
    pub(super) fn skip_taskbar(&self, skip: bool) {
        let Some(surface) = &self.plasma_surface else {
            return;
        };
        surface.set_skip_taskbar(u32::from(skip));
        if surface.version() >= 5 {
            surface.set_skip_switcher(u32::from(skip));
        }
        let _ = self.connection.flush();
    }

    pub(super) fn activate(&self, window: &Window, token: String) -> bool {
        let (Some(activation), Some(surface)) =
            (&self.activation, surface(window, &self.connection))
        else {
            return false;
        };
        activation.activate(token, &surface);
        let _ = self.connection.flush();
        true
    }
}

pub(super) async fn bind(
    window: AnyWindowHandle,
    cx: &mut AsyncApp,
    platform: Rc<dyn Platform>,
) -> Option<TrayWindow> {
    let connection = cx
        .update(|cx| window.update(cx, |_, window, _| connection(window)))
        .ok()??;
    let mut queue = connection.new_event_queue();
    let display = connection.display();
    let _registry = display.get_registry(&queue.handle(), ());
    let _sync = display.sync(&queue.handle(), ());
    connection.flush().ok()?;
    let mut state = Globals::default();
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        queue.dispatch_pending(&mut state).ok()?;
        if state.ready {
            break;
        }
        // GPUI reads the shared socket. Drain only our own registry queue.
        let remaining = deadline.checked_duration_since(Instant::now())?;
        cx.background_executor()
            .timer(remaining.min(Duration::from_millis(5)))
            .await;
    }

    let plasma_surface = if let Some(shell) = state.shell {
        cx.update(|cx| {
            window.update(cx, |_, window, _| {
                let surface = surface(window, &connection)?;
                Some(shell.get_surface(&surface, &queue.handle(), ()))
            })
        })
        .ok()?
    } else {
        None
    };
    connection.flush().ok()?;
    Some(TrayWindow {
        plasma_surface,
        activation: state.activation,
        connection,
        _platform: platform,
    })
}

fn surface(window: &Window, connection: &Connection) -> Option<wl_surface::WlSurface> {
    let RawWindowHandle::Wayland(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    // SAFETY: The surface is borrowed from the live window on this connection.
    let id = unsafe {
        ObjectId::from_ptr(
            wl_surface::WlSurface::interface(),
            handle.surface.as_ptr().cast(),
        )
    }
    .ok()?;
    wl_surface::WlSurface::from_id(connection, id).ok()
}

fn connection(window: &Window) -> Option<Connection> {
    let RawDisplayHandle::Wayland(handle) = window.display_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: The application keeps its platform alive during binding, and TrayWindow
    // retains it until after the foreign connection has been dropped.
    let backend = unsafe { Backend::from_foreign_display(handle.display.as_ptr().cast()) };
    Some(Connection::from_backend(backend))
}

#[derive(Default)]
struct Globals {
    ready: bool,
    shell: Option<OrgKdePlasmaShell>,
    activation: Option<XdgActivationV1>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Globals {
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
        {
            if interface == OrgKdePlasmaShell::interface().name && version >= 2 {
                state.shell = Some(registry.bind(name, version.min(5), queue, ()));
            } else if interface == XdgActivationV1::interface().name {
                state.activation = Some(registry.bind(name, 1, queue, ()));
            }
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for Globals {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.ready = true;
    }
}

wayland_client::delegate_noop!(Globals: ignore OrgKdePlasmaShell);
wayland_client::delegate_noop!(Globals: ignore OrgKdePlasmaSurface);
wayland_client::delegate_noop!(Globals: ignore XdgActivationV1);
