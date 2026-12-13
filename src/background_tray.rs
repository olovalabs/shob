use gpui::{AnyWindowHandle, App, Global, Window};
use smol::channel::{self, Sender};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[cfg(target_os = "linux")]
mod wayland;

enum Action {
    #[cfg(not(target_os = "linux"))]
    Open,
    #[cfg(target_os = "linux")]
    Open(Option<String>),
    Quit,
    #[cfg(target_os = "linux")]
    TrayOffline,
}

struct TrayState {
    available: Arc<AtomicBool>,
    #[cfg(target_os = "linux")]
    closed_to_tray: std::cell::Cell<bool>,
    #[cfg(target_os = "linux")]
    wayland: std::cell::RefCell<Option<wayland::TrayWindow>>,
}
impl Global for TrayState {}

pub(crate) fn install(
    window: AnyWindowHandle,
    cx: &mut App,
    #[cfg(target_os = "linux")] platform: std::rc::Rc<dyn gpui::Platform>,
    #[cfg(target_os = "linux")] instance: crate::gui_instance::Instance,
) {
    let (events, incoming) = channel::bounded(8);
    let available = Arc::new(AtomicBool::new(false));
    cx.set_global(TrayState {
        available: available.clone(),
        #[cfg(target_os = "linux")]
        closed_to_tray: Default::default(),
        #[cfg(target_os = "linux")]
        wayland: Default::default(),
    });

    #[cfg(target_os = "linux")]
    let tray = cx
        .background_executor()
        .spawn(linux::register(events, available));
    #[cfg(any(target_os = "macos", windows))]
    let tray = native::register(events).inspect(|_| available.store(true, Ordering::Release));

    cx.spawn(async move |cx| {
        #[cfg(not(target_os = "linux"))]
        let Ok(_tray) = tray else {
            return;
        };
        #[cfg(target_os = "linux")]
        if let Some(wayland) = wayland::bind(window, cx, platform).await {
            cx.update(|cx| {
                let tray = cx.global::<TrayState>();
                if tray.closed_to_tray.get() && tray.available.load(Ordering::Acquire) {
                    wayland.skip_taskbar(true);
                }
                tray.wayland.replace(Some(wayland));
            });
        }
        #[cfg(target_os = "linux")]
        cx.spawn(async move |cx| {
            while let Ok(token) = instance.next_activation().await {
                cx.update(|cx| {
                    let _ = window.update(cx, |_, window, cx| reopen(window, cx, token));
                });
            }
        })
        .detach();
        #[cfg(target_os = "linux")]
        let _tray = tray.await;
        while let Ok(action) = incoming.recv().await {
            cx.update(|cx| match action {
                #[cfg(not(target_os = "linux"))]
                Action::Open => {
                    let _ = window.update(cx, |_, window, cx| reopen(window, cx));
                }
                #[cfg(target_os = "linux")]
                Action::Open(token) => {
                    if may_reopen(cx) {
                        let _ = window.update(cx, |_, window, cx| reopen(window, cx, token));
                    }
                }
                Action::Quit => cx.quit(),
                #[cfg(target_os = "linux")]
                Action::TrayOffline => skip_taskbar(cx, false),
            });
        }
    })
    .detach();
}

fn close_to_tray(enabled: bool, cx: &App) -> bool {
    enabled
        && cx
            .try_global::<TrayState>()
            .is_some_and(|tray| tray.available.load(Ordering::Acquire))
}

pub(crate) fn keep_running(enabled: bool, _window: &Window, cx: &App) -> bool {
    if !close_to_tray(enabled, cx) {
        return false;
    }
    #[cfg(target_os = "macos")]
    cx.hide();
    #[cfg(target_os = "linux")]
    {
        cx.global::<TrayState>().closed_to_tray.set(true);
        skip_taskbar(cx, true);
        _window.minimize_window();
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
        let Some(hwnd) = hwnd(_window) else {
            return false;
        };
        // SAFETY: GPUI lends its live window handle on the UI thread.
        unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
    true
}

#[cfg(target_os = "linux")]
pub(crate) fn window_activated(window: &Window, cx: &App) {
    if window.is_window_active()
        && let Some(tray) = cx.try_global::<TrayState>()
        && tray.closed_to_tray.replace(false)
    {
        skip_taskbar(cx, false);
    }
}

#[cfg(target_os = "linux")]
fn may_reopen(cx: &App) -> bool {
    // GPUI visibility includes occlusion and may miss minimization on Wayland.
    cx.global::<TrayState>().closed_to_tray.get()
}

#[cfg(target_os = "linux")]
fn reopen(window: &Window, cx: &App, token: Option<String>) {
    if !window.is_window_active() {
        skip_taskbar(cx, false);
        if !token.is_some_and(|token| {
            cx.global::<TrayState>()
                .wayland
                .borrow()
                .as_ref()
                .is_some_and(|wayland| wayland.activate(window, token))
        }) {
            window.activate_window();
        }
    }
}

#[cfg(target_os = "linux")]
fn skip_taskbar(cx: &App, skip: bool) {
    if let Some(wayland) = cx.global::<TrayState>().wayland.borrow().as_ref() {
        wayland.skip_taskbar(skip);
    }
}

#[cfg(target_os = "macos")]
fn reopen(window: &Window, cx: &App) {
    use objc2_app_kit::NSView;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: GPUI lends its live NSView on the main thread for this window borrow.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let Some(native_window) = view.window() else {
        return;
    };
    let minimized = native_window.isMiniaturized();
    if native_window.isVisible() && !minimized {
        return;
    }
    cx.activate(true);
    if minimized {
        native_window.deminiaturize(None);
    }
    window.activate_window();
}

#[cfg(windows)]
fn hwnd(window: &Window) -> Option<windows_sys::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return None;
    };
    Some(handle.hwnd.get() as _)
}

#[cfg(windows)]
fn reopen(window: &Window, _: &App) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsIconic, IsWindowVisible, SW_SHOW, ShowWindow,
    };

    let Some(hwnd) = hwnd(window) else { return };
    // SAFETY: GPUI lends its live window handle on the UI thread.
    unsafe {
        if IsWindowVisible(hwnd) != 0 {
            if IsIconic(hwnd) == 0 {
                return;
            }
        } else {
            ShowWindow(hwnd, SW_SHOW);
        }
    }
    window.activate_window();
}

fn icon() -> anyhow::Result<image::RgbaImage> {
    Ok(
        image::load_from_memory_with_format(crate::APP_ICON_PNG, image::ImageFormat::Png)?
            .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
            .into_rgba8(),
    )
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use ksni::{Tray, TrayMethods, menu::StandardItem};

    pub(super) struct ShobTray {
        events: Sender<Action>,
        available: Arc<AtomicBool>,
        pixels: Vec<u8>,
    }

    impl ShobTray {
        fn open(&self) {
            let _ = self
                .events
                .try_send(Action::Open(ksni::current_xdg_activation_token()));
        }
    }

    impl Tray for ShobTray {
        fn id(&self) -> String {
            "shob".into()
        }

        fn title(&self) -> String {
            "Shob".into()
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            vec![ksni::Icon {
                width: 32,
                height: 32,
                data: self.pixels.clone(),
            }]
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            self.open();
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            vec![
                StandardItem {
                    label: "Open Shob".into(),
                    activate: Box::new(|tray: &mut Self| tray.open()),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "Quit Shob".into(),
                    activate: Box::new(|tray: &mut Self| {
                        let _ = tray.events.try_send(Action::Quit);
                    }),
                    ..Default::default()
                }
                .into(),
            ]
        }

        fn watcher_online(&self) {
            self.available.store(true, Ordering::Release);
        }

        fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
            self.available.store(false, Ordering::Release);
            let _ = self.events.try_send(Action::TrayOffline);
            true
        }
    }

    pub(super) async fn register(
        events: Sender<Action>,
        available: Arc<AtomicBool>,
    ) -> anyhow::Result<ksni::Handle<ShobTray>> {
        let mut pixels = icon()?.into_raw();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.rotate_right(1); // StatusNotifierItem carries A,R,G,B bytes.
        }
        let tray = ShobTray {
            events,
            available: available.clone(),
            pixels,
        }
        .spawn()
        .await?;
        available.store(true, Ordering::Release);
        Ok(tray)
    }
}

#[cfg(any(target_os = "macos", windows))]
mod native {
    use super::*;
    use tray_icon::{
        Icon, TrayIcon, TrayIconBuilder,
        menu::{Menu, MenuEvent, MenuItem},
    };

    pub(super) fn register(events: Sender<Action>) -> anyhow::Result<TrayIcon> {
        let image = icon()?;
        let (width, height) = image.dimensions();
        let open = MenuItem::new("Open Shob", true, None);
        let quit = MenuItem::new("Quit Shob", true, None);
        let open_id = open.id().clone();
        let quit_id = quit.id().clone();
        let menu = Menu::new();
        menu.append_items(&[&open, &quit])?;
        let tray = TrayIconBuilder::new()
            .with_tooltip("Shob")
            .with_icon(Icon::from_rgba(image.into_raw(), width, height)?)
            .with_menu(Box::new(menu))
            .build()?;
        #[cfg(windows)]
        let commands = events.clone();
        #[cfg(target_os = "macos")]
        let commands = events;
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if event.id == open_id {
                let _ = commands.try_send(Action::Open);
            } else if event.id == quit_id {
                let _ = commands.try_send(Action::Quit);
            }
        }));
        #[cfg(windows)]
        {
            use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
            let id = tray.id().clone();
            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
                if matches!(event, TrayIconEvent::Click { id: clicked, button: MouseButton::Left, button_state: MouseButtonState::Up, .. } if clicked == id)
                {
                    let _ = events.try_send(Action::Open);
                }
            }));
        }
        Ok(tray)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_to_tray_requires_both_the_preference_and_a_live_tray() {
        let app = gpui::TestAppContext::single();
        app.update(|cx| {
            assert!(!close_to_tray(true, cx));
            let available = Arc::new(AtomicBool::new(true));
            cx.set_global(TrayState {
                available: available.clone(),
                #[cfg(target_os = "linux")]
                closed_to_tray: Default::default(),
                #[cfg(target_os = "linux")]
                wayland: Default::default(),
            });
            assert!(close_to_tray(true, cx));
            assert!(!close_to_tray(false, cx));
            available.store(false, Ordering::Release);
            assert!(!close_to_tray(true, cx));
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tray_reopens_only_after_close_not_after_a_taskbar_reopen() {
        let app = gpui::TestAppContext::single();
        app.update(|cx| {
            cx.set_global(TrayState {
                available: Arc::new(AtomicBool::new(true)),
                closed_to_tray: Default::default(),
                wayland: Default::default(),
            });
            assert!(!may_reopen(cx));
            let tray = cx.global::<TrayState>();
            for _ in 0..2 {
                tray.closed_to_tray.set(true);
                assert!(may_reopen(cx));
                tray.closed_to_tray.set(false);
                assert!(!may_reopen(cx));
            }
        });
    }
}
