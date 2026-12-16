//! `AppView` (one surface as a GPUI view, for embedding in any GPUI or
//! GPUI Kit app) and the development host's window ([`run_app`]: one
//! `AppView` filling a window).

use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, RwLock},
};

use gpui::{
    App as GpuiApp, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, Styled, Window, prelude::FluentBuilder as _,
};
use nsh_base::{Theme, ThemeError};
use nsh_core::platform::{Appearance, Locale};
use nsh_engine::{
    App, AppError, Bundle, ColorScheme, EngineConfig, Environment, Idiom, Limits, Os, Root,
};

use crate::{
    image::{AssetBase, AssetReader},
    render::SurfaceElement,
    surface::Surface,
};

gpui::actions!(
    nsh,
    [
        /// Tab in a surface: its next text field, or the window's next tab
        /// stop.
        FocusNext,
        /// Shift + Tab in a surface: its previous text field, or the
        /// window's previous tab stop.
        FocusPrev
    ]
);

/// The key context of [`AppView`]: its Tab bindings are deeper than an
/// embedding app's (GPUI Kit's `Root` binds Tab to move the window's
/// focus), so the surface's text fields come first.
const KEY_CONTEXT: &str = "NshAppView";

/// Marks the app whose key bindings are set ([`bind_keys`]).
struct KeysBound;

impl gpui::Global for KeysBound {}

/// Binds Tab and Shift + Tab in surfaces, once per app.
fn bind_keys(cx: &mut GpuiApp) {
    if cx.has_global::<KeysBound>() {
        return;
    }
    cx.set_global(KeysBound);
    cx.bind_keys([
        gpui::KeyBinding::new("tab", FocusNext, Some(KEY_CONTEXT)),
        gpui::KeyBinding::new("shift-tab", FocusPrev, Some(KEY_CONTEXT)),
    ]);
}

static UI_SETS: RwLock<Option<Vec<nsh_core::element::Registry>>> = RwLock::new(None);

/// Sets the UI sets every engine serves (default: `nsh/base`'s core part,
/// enough for a Rust app; hosts that run JS pass all of `nsh/base`,
/// `nsh_base::registry()`); an app
/// with Rust components of its own calls this before [`run_app`].
pub fn set_ui_sets(sets: Vec<nsh_core::element::Registry>) {
    *UI_SETS.write().unwrap_or_else(|e| e.into_inner()) = Some(sets);
}

/// The app's Rust root ([`set_root`]).
#[cfg(feature = "dev")]
static ROOT: RwLock<Option<fn() -> Root>> = RwLock::new(None);

/// Sets the root of an app of Rust only (`nsh.json` `"root"`), which this
/// development host runs when its dev server publishes the app as the
/// host's root (`nsh test --target gpui` of such an app) instead of a
/// bundle.
#[cfg(feature = "dev")]
pub fn set_root(root: fn() -> Root) {
    *ROOT.write().unwrap_or_else(|e| e.into_inner()) = Some(root);
}

/// The app's Rust root, if the host has one ([`set_root`]).
#[cfg(feature = "dev")]
pub(crate) fn root() -> Option<Root> {
    let root = *ROOT.read().unwrap_or_else(|e| e.into_inner());
    root.map(|root| root())
}

/// The UI sets engines serve: [`set_ui_sets`]'s, else `nsh/base`'s core
/// part only. A Rust app makes `nsh/base`'s components by type, so
/// registering every part would link every component into its binary;
/// hosts that run JS register the sets their code imports.
pub(crate) fn ui_sets() -> Vec<nsh_core::element::Registry> {
    UI_SETS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(|| {
            vec![nsh_base::registry_of([
                nsh_base::parts::core as nsh_base::parts::Part
            ])]
        })
}

/// What [`run_app`] runs.
// Made once per app and moved into it: the size of a bundle is no cost.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum AppSource {
    /// A Rust app: its root component.
    Rust(Root),
    /// A JS bundle shipped with (or passed to) the app.
    Bundle(Bundle),
    /// A dev server (`ws://host:port/ws`); bundles are pushed on every
    /// rebuild.
    #[cfg(feature = "dev")]
    DevServer(String),
}

/// Options of an [`AppView`] and [`run_app`].
#[derive(Clone)]
pub struct AppOptions {
    /// Log per-commit timings.
    pub trace: bool,
    /// Where bundled assets are (for [`AppSource::Bundle`]); dev servers
    /// serve them themselves.
    pub asset_base: Option<AssetBase>,
    /// The application id (`com.example.app`).
    pub app_id: String,
    /// The window title.
    pub title: String,
    /// The initial window size in points.
    pub size: (i32, i32),
    /// The native components apps can use (`nsh/native`); shared by the
    /// views made with these options. See [`AppView::register_component`].
    pub components: crate::native::Components,
    /// The app's appearance until it sets one (`nsh.json` `"appearance"`).
    pub appearance: Appearance,
    /// Log frame statistics once a second (`nsh::fps fps …`): see
    /// [`AppView::set_fps_monitor`].
    pub fps: bool,
    /// The VM limits of the apps it runs: [`Limits::default`] (an app
    /// embedded in a host app) unless set; the development host runs
    /// apps on their own, with none ([`Limits::standalone`]). See [`AppView::set_limits`].
    pub limits: Limits,
    /// Where the apps it runs keep their caches (the images they
    /// downloaded) and how much each keeps: by default the system's cache
    /// directory, each app's in `<dir>/<app id>`. See [`AppView::set_cache`].
    pub cache: nsh_engine::CacheOptions,
    /// The app's data directory, used as it is
    /// ([`nsh_engine::EngineConfig::data_dir`]); `None`: the one under its
    /// id in the system's directory for apps' data.
    pub data_dir: Option<PathBuf>,
    /// The apps' storage (`nsh/storage`), overriding the `storage.json` in
    /// their data directory.
    pub storage: Option<Arc<dyn nsh_engine::StorageBackend>>,
    /// What the embedding app gives the engines of the views made with
    /// these options ([`nsh_engine::EngineConfig::context`]): its UI sets'
    /// functions read it with `nsh_core::element::engine_context`, so each view
    /// reaches its own part of the embedding app.
    pub context: nsh_engine::EngineContext,
    /// Mounts a plain JS root in the view instead of opening an implicit
    /// desktop window. The host still controls its own window; explicit
    /// windows, the platform environment and Rust roots are unchanged.
    /// False by default; [`open_app_window`] and [`run_app`] ignore this option.
    pub inline_root: bool,
    /// The embedding app's channel with the apps the view runs
    /// (`nsh/host`): their launch parameters, events to them and handlers of
    /// their calls and posts ([`AppView::host`]). One for every app the view
    /// loads; a new one by default.
    pub host: nsh_engine::HostChannel,
    /// A see-through window: the view draws no window background and
    /// [`open_app_window`] asks for a transparent one, so what the app
    /// leaves unpainted shows what is behind the window (desktop widgets,
    /// overlays). False by default.
    pub transparent: bool,
    /// Opens and applies the windows of the apps' own (`<Window>`,
    /// `Window.open`) in place of the view: the embedding app's windows.
    /// `None` (the default): the view opens them as GPUI windows of the
    /// same app itself. The apps' `windows` capability limits what they
    /// may open either way.
    pub windows: Option<Arc<dyn nsh_core::desktop::WindowBackend>>,
    /// Runs [`run_app`]'s app in the background: it never becomes the
    /// active app (on macOS its activation policy is `Prohibited`) and its
    /// windows show without taking the keyboard from the app the user works
    /// in, while the window that would have it reads as focused to the app.
    /// `nsh test --target gpui` sets it (the development host's
    /// `--background`), so tests leave the keyboard where it is; the test
    /// agent's input goes to the window directly. Views embedded in an app
    /// of the embedder's ([`AppView::new`]) ignore it. False by default.
    pub background: bool,
    /// The display [`run_app`]'s windows open on, centered: the main window
    /// and the app's own windows that name no display or position of their
    /// own. `None` (the default), or a display that is not there, centers
    /// them on the primary display. `nsh test --target gpui` sets it (a
    /// secondary display, unless `--display` names one; the development
    /// host's `--display`), so a test run's windows keep off the screen in
    /// use.
    pub display: Option<WindowDisplay>,
    /// Keeps [`run_app`]'s windows at the size they open at when they do
    /// not fit on their display, where they would be made to fit it (and
    /// on macOS AppKit shrinks a window taller than its screen as it shows
    /// it): a test's app lays out in the room it asked for. False by
    /// default; `nsh test --target gpui` sets it (the development host's
    /// `--keep-window-size`).
    pub keep_size: bool,
}

/// The display a window opens on ([`AppOptions::display`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WindowDisplay {
    /// The display at this index of the system's list, the primary display
    /// (on macOS the one with the menu bar) first.
    Index(usize),
    /// The first display of the list besides the primary one that does not
    /// mirror it (shows the same part of the desktop); the primary one when
    /// there is no other.
    Secondary,
}

impl std::fmt::Debug for AppOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppOptions")
            .field("trace", &self.trace)
            .field("asset_base", &self.asset_base)
            .field("app_id", &self.app_id)
            .field("title", &self.title)
            .field("size", &self.size)
            .field("components", &self.components)
            .field("appearance", &self.appearance)
            .field("fps", &self.fps)
            .field("limits", &self.limits)
            .field("data_dir", &self.data_dir)
            .field("cache", &self.cache)
            .field("storage", &self.storage)
            .field("context", &self.context)
            .field("inline_root", &self.inline_root)
            .field("host", &self.host)
            .field("transparent", &self.transparent)
            .field("windows", &self.windows.is_some())
            .field("background", &self.background)
            .field("display", &self.display)
            .field("keep_size", &self.keep_size)
            .finish()
    }
}

impl Default for AppOptions {
    fn default() -> Self {
        AppOptions {
            trace: false,
            asset_base: None,
            app_id: "com.longbridge.nsh.host".to_owned(),
            title: "nsh".to_owned(),
            size: (1200, 800),
            components: Default::default(),
            appearance: Appearance::System,
            fps: false,
            limits: Limits::default(),
            cache: Default::default(),
            data_dir: None,
            storage: None,
            context: Default::default(),
            inline_root: false,
            host: nsh_engine::HostChannel::default(),
            transparent: false,
            windows: None,
            background: false,
            display: None,
            keep_size: false,
        }
    }
}

/// What a person asked of the window an [`AppView`] owns
/// ([`AppView::own_window`]), handed to [`AppView::on_close_request`]'s
/// handler instead of being carried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CloseRequest {
    /// Quit the app: the reserved quit key (Ctrl+Q, Cmd+Q on macOS), a
    /// menu item with the `quit` role, or `Application.quit()`.
    Quit,
    /// Close the window: Ctrl+W (Cmd+W on macOS) the app does not bind, a
    /// menu item with the `close` role, the main window's `WindowRef.close()`, or the window's
    /// close button.
    Close,
}

/// One nsh surface as a GPUI view: an engine running one app, drawn by
/// GPUI wherever the embedding app puts the view (it fills the space its
/// parent element gives it, and follows it when it is resized).
///
/// Embedded in a GPUI or GPUI Kit app:
///
/// - Several views can run at once, in one window or several: each has
///   its own engine thread. Dropping the view (its last `Entity` handle)
///   stops its engine; so does [`AppView::stop`].
/// - The view is [`Focusable`] and a tab stop: Tab moves the window's
///   focus into it (and through its text fields), and on out of it after
///   the last one. A press on it focuses it.
/// - [`AppView::set_theme`] / [`AppView::set_theme_json`] give the app the
///   embedding app's theme (gpui-kit's theme format),
///   [`AppView::set_theme_overrides`] only the tokens it names, and
///   [`AppView::set_appearance`] its light or dark mode.
/// - What the app tells the embedding app goes through the native
///   components the latter registers ([`AppView::register_component`]):
///   their events and commands. [`AppView::on_app_error`] hears the app's
///   errors.
/// - The view draws only inside its bounds: the host's overlays (GPUI
///   Kit's dialogs, popovers, notifications) draw above it.
/// - Open the host window with `inactive_frame_interval: None` in its
///   `WindowOptions`: GPUI draws unfocused windows at 30 fps by default,
///   which halves the surface's animations whenever the window does not
///   have the keyboard (nsh's own windows set it).
///
/// Most methods take `&self` and can be called through `view.read(cx)`:
/// they hand work to the engine thread, whose next frame redraws the view.
/// [`AppView::set_theme`], [`AppView::set_theme_json`] and
/// [`AppView::set_appearance`] also change what the main thread draws (the
/// surface's background, its light or dark environment) without waiting
/// for the engine, so they take `cx` to redraw at once: call them through
/// `view.update(cx, |view, cx| …)`.
///
/// ```no_run
/// use gpui::{AppContext, Application, WindowOptions};
/// use nsh_platform_gpui::{App, AppOptions, AppView, Bundle};
///
/// gpui_platform::application().run(|cx| {
///     cx.open_window(WindowOptions::default(), |window, cx| {
///         cx.new(|cx| {
///             let options = AppOptions {
///                 inline_root: true,
///                 ..AppOptions::default()
///             };
///             let view = AppView::new(options, window, cx);
///             let code = std::fs::read_to_string("app/bundle.js").expect("bundle");
///             view.load(App::Js(Bundle::source(code)));
///             view
///         })
///     })
///     .detach();
/// });
/// ```
pub struct AppView {
    surface: Rc<Surface>,
    focus: FocusHandle,
    options: RefCell<AppOptions>,
    /// Tab into the view from the host's widgets ([`AppView::tab_entered`]).
    _keystrokes: gpui::Subscription,
    /// The view itself handled the Tab being dispatched ([`AppView::tab`]).
    tabbed: std::cell::Cell<bool>,
    /// Answers the apps' picks in place of GPUI's open dialog
    /// ([`AppView::set_picker`]).
    picker: RefCell<Option<Arc<dyn nsh_core::picker::PickerBackend>>>,
    #[cfg(feature = "dev")]
    pub(crate) dev: RefCell<Option<crate::dev::DevSession>>,
}

impl AppView {
    /// A view with no app yet (in `cx.new(|cx| AppView::new(...))`). Set
    /// [`AppOptions::inline_root`] to embed a plain JS root in the view.
    pub fn new(options: AppOptions, window: &mut Window, cx: &mut Context<Self>) -> AppView {
        #[cfg(feature = "js")]
        let options = if options.inline_root {
            AppOptions {
                context: nsh_engine::with_inline_root(options.context),
                ..options
            }
        } else {
            options
        };
        crate::rt::init(cx);
        // The focused field's caret follows the window's activation
        // (`text_input::window_focus`, checked as the view is drawn).
        cx.observe_window_activation(window, |_, _, cx| cx.notify())
            .detach();
        bind_keys(cx);
        let surface = Surface::new(initial_environment());
        crate::chrome::set_app_name(&surface, &options.title);
        surface.appearance.set(options.appearance);
        surface.transparent.set(options.transparent);
        if options.fps || nsh_engine::perf::enabled_by_env() {
            surface.set_stats(true);
        }
        surface.entity.set(Some(cx.entity_id()));
        surface.main_window.set(Some(window.window_handle()));
        *surface.text_system.borrow_mut() = Some(cx.text_system().clone());
        surface.native.set_components(options.components.clone());
        crate::system::watch_environment(&surface, window, cx);
        // The open menu's keys come before anything focused sees them.
        let weak = Rc::downgrade(&surface);
        surface.shortcuts.borrow_mut().push(Box::new(move |event| {
            weak.upgrade()
                .is_some_and(|s| crate::chrome::window_key(&s, event))
        }));
        // The chrome follows the window: full screen, maximized, active.
        cx.observe_window_bounds(window, |_, _, cx| cx.notify())
            .detach();
        cx.observe_window_activation(window, |view: &mut AppView, window, cx| {
            if !window.is_window_active() {
                crate::keymap::forget_held(&view.surface);
                crate::selectable_view::cancel_drag_in(&view.surface, nsh_core::ROOT_ID);
            }
            cx.notify();
        })
        .detach();
        AppView {
            surface,
            focus: cx.focus_handle().tab_stop(true),
            options: RefCell::new(options),
            tabbed: std::cell::Cell::new(false),
            picker: RefCell::new(None),
            _keystrokes: cx.observe_keystrokes(Self::tab_entered),
            #[cfg(feature = "dev")]
            dev: RefCell::new(None),
        }
    }

    /// Runs `app`, replacing what ran.
    pub fn load(&self, app: App) {
        let access = match &app {
            App::Js(bundle) => bundle.policy.access(),
            // Native code reaches what the platform allows.
            App::Rust(_) => nsh_engine::Policy::default().access(),
        };
        self.surface.native.set_access(Arc::new(access));
        let options = self.options.borrow();
        let mut config = engine_config(&options, app);
        config.environment = self.surface.environment.get();
        config.picker = self.picker.borrow().clone();
        // The new engine hears the displays with its first frame.
        crate::window::forget_displays(&self.surface);
        crate::image::set_asset_base(&self.surface, options.asset_base.clone());
        self.surface
            .native
            .set_asset_base(options.asset_base.clone());
        self.surface.start(config);
    }

    /// Runs a verified signed package ([`crate::verify_package`] or
    /// [`crate::load_package`], off the main thread: they hash the package
    /// and write its assets), its assets from where they were unpacked,
    /// replacing what ran. A package from [`crate::verify_package`] is
    /// accepted with [`crate::accept_package`] once the embedding app
    /// decided it is healthy; until then the build it ran before still
    /// verifies, to go back to.
    #[cfg(feature = "js")]
    pub fn run_package(&self, package: &nsh_engine::LoadedPackage) {
        self.set_asset_base(Some(AssetBase::Directory(package.assets.clone())));
        self.load(App::Js(package.bundle.clone()));
    }

    /// Where `asset:/` URIs resolve: at once for the images, videos and
    /// web views the running app loads from now on, and for every app
    /// loaded later. Fonts the running app already registered stay; a
    /// running engine keeps reading the files it asks for itself (fonts)
    /// from the base it was loaded with, until the next [`AppView::load`].
    pub fn set_asset_base(&self, base: Option<AssetBase>) {
        crate::image::set_asset_base(&self.surface, base.clone());
        self.surface.native.set_asset_base(base.clone());
        self.options.borrow_mut().asset_base = base;
    }

    /// The channel with the apps this view runs (`nsh/host`;
    /// [`AppOptions::host`]): set their launch parameters
    /// ([`nsh_engine::HostChannel::set_params`], read when an app starts),
    /// send them events ([`nsh_engine::HostChannel::send`]) and handle their
    /// calls and posts ([`nsh_engine::HostChannel::handle`]; handlers run on
    /// the engine thread). Any thread may use it.
    pub fn host(&self) -> nsh_engine::HostChannel {
        self.options.borrow().host.clone()
    }

    /// The VM limits ([`AppOptions::limits`]) of the apps loaded from now
    /// on: the JS heap, the stack, the time budgets of loading and of every
    /// other call into JS, and the quotas (nodes, ops). The running app
    /// keeps the limits it was loaded with.
    pub fn set_limits(&self, limits: Limits) {
        self.options.borrow_mut().limits = limits;
    }

    /// Where the apps loaded from now on keep their caches (the images they
    /// downloaded) and how much each keeps. The running app keeps the
    /// caches it was loaded with.
    pub fn set_cache(&self, cache: nsh_engine::CacheOptions) {
        self.options.borrow_mut().cache = cache;
    }

    /// Answers the picks of the apps loaded from now on
    /// (`Picker.pickImages`) with `picker`, the embedding app's own picker,
    /// instead of showing GPUI's open dialog; `None`: the dialog again.
    pub fn set_picker(&self, picker: Option<Arc<dyn nsh_core::picker::PickerBackend>>) {
        *self.picker.borrow_mut() = picker;
    }

    /// Development: loads the app from a `nsh dev` server (`ws://host:port/ws`)
    /// and loads it again on every rebuild (in place when it can: hot
    /// updates), with the dev server's assets, its logs forwarded to the
    /// developer's terminal, and build and runtime errors shown over the
    /// app (Ctrl+R, Cmd+R on macOS, or F5 loads the latest build again).
    /// [`AppView::on_error`] still hears the app's errors. Connecting again
    /// replaces the session; dropping the view ends it. Call it through
    /// `view.update(cx, |view, cx| …)`.
    #[cfg(feature = "dev")]
    pub fn connect_dev_server(&self, url: impl Into<String>, cx: &mut Context<Self>) {
        crate::dev::start(self, url.into(), false, cx);
    }

    /// Registers native component `name` (`nativeComponent(name, ...)` in
    /// JS): `factory` makes one for every element. Applies to elements
    /// created from now on.
    pub fn register_component(&self, name: &str, factory: crate::native::ComponentFactory) {
        self.surface.native.components().register(name, factory);
    }

    /// Makes the window this view is drawn in its own, as
    /// [`open_app_window`]'s is: it gets the view's title, title bar,
    /// application menu (macOS's menu bar, the menu bar drawn above the
    /// view elsewhere) and reserved keys. This does not change where a JS root
    /// mounts or let an inline JS root control the host window. Use
    /// [`AppOptions::inline_root`] for inline mounting. The embedding app opens the
    /// window itself (its bounds, its root element: GPUI Kit's `Root`
    /// around the view, say), best with [`crate::titlebar_options`], and
    /// calls this once, from the window's build closure.
    pub fn own_window(&self, window: &Window, cx: &GpuiApp) {
        let title = window.window_title();
        crate::chrome::set_standalone(&self.surface, &title, window.window_handle());
        crate::system::own_window(&self.surface);
        let surface = Rc::downgrade(&self.surface);
        // The close button: the app's `closeOnPress` decides, then the
        // embedding app's handler.
        window.on_window_should_close(cx, move |window, cx| {
            let close = surface
                .upgrade()
                .is_none_or(|surface| crate::window::main_should_close(&surface, window, cx));
            crate::rt::flush(cx);
            close
        });
    }

    /// Hands the quit and close requests of the window the view owns
    /// ([`AppView::own_window`]) to `f`, which decides: the reserved quit
    /// key, Ctrl+W, the `quit` and `close` menu roles, `Application.quit()`
    /// and the window's close button no longer quit or close by themselves.
    /// `f` runs on the main thread after the event that asked; it quits
    /// with `cx.quit()` or closes with `window.remove_window()` when the
    /// embedding app is ready to. Replaces the handler set before.
    pub fn on_close_request(&self, f: impl Fn(CloseRequest, &mut Window, &mut GpuiApp) + 'static) {
        *self.surface.chrome.on_close.borrow_mut() = Some(Rc::new(f));
    }

    /// Stops the app.
    pub fn stop(&self) {
        self.surface.stop();
    }

    /// Gives the app the embedding app's theme: the components of the UI
    /// sets (`nsh/base`, an app's own) render with it instead of the app's own
    /// (`nsh.json` `"theme"`), and the surface is drawn on its
    /// `background`. `None` gives the app its own theme back. It applies
    /// at once to what runs and to every app loaded later, from its first
    /// frame on.
    pub fn set_theme(&self, theme: Option<Theme>, cx: &mut GpuiApp) {
        *self.surface.host_theme.borrow_mut() = theme;
        self.surface.host_tokens_changed();
        self.surface.invalidate();
        crate::rt::flush(cx);
    }

    /// [`AppView::set_theme`] with a theme file of shadcn/ui's
    /// (`{ "cssVars": { "theme": { … }, "light": { … }, "dark": { … } } }`,
    /// values as CSS writes them), over `nsh/base`'s default theme.
    pub fn set_theme_json(&self, json: &str, cx: &mut GpuiApp) -> Result<(), ThemeError> {
        let theme = Theme::from_json(json)?;
        self.set_theme(Some(theme), cx);
        Ok(())
    }

    /// The embedding app's theme overrides: a theme file of shadcn/ui's
    /// (`{ "cssVars": { "theme": { … }, "light": { … }, "dark": { … } } }`,
    /// values as CSS writes them, as `nsh.json`'s `"theme"`), whose tokens
    /// win over the app's of the same names, light and dark, while the
    /// app's others stay (a brand's `primary` and `radius`). Classes naming
    /// them (`bg-primary`) are resolved again at once, and every app loaded
    /// later starts with them. With a theme of the embedding app's
    /// ([`AppView::set_theme`]) they win over that one's tokens instead;
    /// each stays when the other changes. `None` gives the app its own
    /// theme back. Fails, changing nothing, on a file that does not parse.
    pub fn set_theme_overrides(
        &self,
        json: Option<&str>,
        cx: &mut GpuiApp,
    ) -> Result<(), ThemeError> {
        let tokens = json.map(nsh_base::theme_overrides).transpose()?;
        *self.surface.host_overrides.borrow_mut() = tokens;
        self.surface.host_tokens_changed();
        crate::rt::flush(cx);
        Ok(())
    }

    /// The embedding app's appearance, which stands in for the system's:
    /// [`Appearance::Light`] or [`Appearance::Dark`] (the host's own light
    /// or dark mode), or [`Appearance::System`] to follow the window's
    /// again. An appearance the app sets itself (`nsh.json`
    /// `"appearance"`, `setColorScheme`) still wins, as it does over the
    /// system's.
    pub fn set_appearance(&self, appearance: Appearance, cx: &mut GpuiApp) {
        self.surface.host_dark.set(match appearance {
            Appearance::Light => Some(false),
            Appearance::Dark => Some(true),
            _ => None,
        });
        crate::system::host_appearance_changed(&self.surface);
        crate::rt::flush(cx);
    }

    /// The embedding app's locale, which stands in for the user's: what
    /// `Intl` formats for by default and what `locale()` (`nsh/device`) and
    /// Rust components' `locale()` read, at once and for every app loaded
    /// later. `None` follows the system's again.
    pub fn set_locale(&self, locale: Option<Locale>, cx: &mut GpuiApp) {
        let mut host = self.surface.host_environment.get();
        host.locale = locale;
        self.surface.host_environment.set(host);
        crate::system::host_appearance_changed(&self.surface);
        crate::rt::flush(cx);
    }

    /// The embedding app's text size relative to the default (1.0), which
    /// stands in for the user's: every text that allows font scaling (texts,
    /// inputs, the components' labels and alerts) is laid out again
    /// at it, and `fontScale()` reads it, at once and for every app loaded
    /// later. Lengths stay as they are (spacing, sizes, radii, `rem`):
    /// boxes sized by their text grow with it. `None` follows the system's
    /// again.
    pub fn set_font_scale(&self, scale: Option<f32>, cx: &mut GpuiApp) {
        let mut host = self.surface.host_environment.get();
        host.font_scale = scale;
        self.surface.host_environment.set(host);
        crate::system::host_appearance_changed(&self.surface);
        crate::rt::flush(cx);
    }

    /// Logs the surface's frame statistics once a second (`nsh::fps fps
    /// …`: frames drawn, their gaps, the main thread's tick and paint, what
    /// made GPUI draw), or stops.
    pub fn set_fps_monitor(&self, on: bool) {
        self.surface.set_stats(on);
    }

    /// Calls `f` with the text (the message and the stack) of every error
    /// of the app, which is also logged: [`AppView::on_app_error`] with
    /// [`AppError`]'s text, replacing the handler either set. A dev
    /// session ([`AppView::connect_dev_server`]) shows them too.
    pub fn on_error(&self, f: impl Fn(&str) + 'static) {
        self.on_app_error(move |error| f(&error.to_string()));
    }

    /// Calls `f` with every error of the app, which is also logged: what
    /// went wrong ([`AppError::kind`]; [`AppError::is_fatal`] when the app
    /// did not start or its VM stopped, so that no JS of it runs again),
    /// the message, the stack mapped to the app's sources, and the signed
    /// package it came from ([`AppError::package`]: its id and build).
    /// Replaces the handler [`AppView::on_error`] or this set.
    pub fn on_app_error(&self, f: impl Fn(&AppError) + 'static) {
        self.surface.set_error_handler(Box::new(f));
    }

    /// The bottom edge of the logical root's in-flow children in surface points.
    ///
    /// `None` until in-flow content is laid out. Overlays, modals and fixed or
    /// absolutely positioned root children do not contribute. Observe this view's
    /// GPUI notifications to read updated geometry after commits. This is not an
    /// intrinsic-size layout pass: viewport-relative heights and flex growth
    /// still depend on the viewport the embedding host supplies. When the host
    /// owns the app, its root's `.on_layout(..)` can report its frame directly.
    pub fn content_height(&self) -> Option<nsh_core::Points> {
        self.surface.content_height.get()
    }

    pub(crate) fn surface(&self) -> &Rc<Surface> {
        &self.surface
    }

    /// Files dragged in from another application moved over the window
    /// (`render`'s drop layer, [`crate::file_drop`]).
    fn drag_files(
        &mut self,
        event: &gpui::DragMoveEvent<gpui::ExternalPaths>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (x, y) = self.root_point(event.event.position);
        crate::file_drop::update(&self.surface, x, y, event.drag(cx).paths());
        crate::rt::flush(cx);
    }

    /// Files dragged in from another application were dropped at `position`.
    fn drop_files(&mut self, position: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        let paths = crate::file_drop::take_paths(&self.surface);
        let (x, y) = self.root_point(position);
        crate::file_drop::perform(&self.surface, x, y, &paths);
        crate::rt::flush(cx);
    }

    /// A window point in the surface's root points.
    fn root_point(&self, position: gpui::Point<gpui::Pixels>) -> (f32, f32) {
        let (ox, oy) = self.surface.origin.get();
        (f32::from(position.x) - ox, f32::from(position.y) - oy)
    }

    /// Tab: the surface's next text field; past its last one, the window's
    /// next tab stop (the embedding app's widgets), or the first field again
    /// when there is none.
    fn focus_next(&mut self, _: &FocusNext, window: &mut Window, cx: &mut Context<Self>) {
        self.tab(false, window, cx);
    }

    /// Shift + Tab, the other way.
    fn focus_prev(&mut self, _: &FocusPrev, window: &mut Window, cx: &mut Context<Self>) {
        self.tab(true, window, cx);
    }

    /// After every keystroke: when Tab (handled by the host, GPUI Kit's
    /// `Root`) moved the window's focus onto the view, the focus goes on to
    /// its first text field (its last with Shift), not to the view itself.
    fn tab_entered(
        &mut self,
        event: &gpui::KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &event.keystroke;
        let m = &k.modifiers;
        if k.key != "tab" || m.control || m.alt || m.platform || self.tabbed.take() {
            return;
        }
        // The host's Tab lands on the view, or (by GPUI's tab order, which
        // does not follow the surface's tree) on one of its components.
        let on_view =
            self.focus.is_focused(window) && crate::text_input::focused(&self.surface).is_none();
        if !on_view && !crate::native::focused(&self.surface, window) {
            return;
        }
        crate::input::tab_to_edge(&self.surface, m.shift);
        crate::native::apply_focus(&self.surface, &self.focus, window, cx);
        crate::rt::flush(cx);
    }

    fn tab(&self, shift: bool, window: &mut Window, cx: &mut Context<Self>) {
        let event = crate::input::KeyEvent {
            vk: crate::keys::VK_TAB,
            down: true,
            repeat: false,
            modifiers: crate::input::Modifiers {
                shift,
                ..Default::default()
            },
        };
        self.tabbed.set(true);
        if !crate::input::key(&self.surface, event) {
            // Past the last stop (the first with Shift): on to the window's
            // next tab stop outside the view, or around again when there is
            // none (a window of its own).
            if self.leave(shift, window, cx) || !crate::input::tab_to_edge(&self.surface, shift) {
                crate::text_input::blur_all(&self.surface);
            }
        }
        // A component Tab reached takes the window's focus; a field reached
        // from a component gives it back to the view.
        crate::native::apply_focus(&self.surface, &self.focus, window, cx);
        crate::rt::flush(cx);
    }
}

impl AppView {
    /// Moves the window's focus to the next tab stop (the previous with
    /// `shift`) outside the view, counted from the view's own: GPUI's tab
    /// order also holds the components' handles, inserted wherever the
    /// surface prepaints them, and they are skipped. False when there is
    /// none: the focus is left on the view.
    fn leave(&self, shift: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        window.focus(&self.focus, cx);
        // Each component's handle at most once, the view's, then out.
        let tries = crate::native::component_count(&self.surface) + 2;
        for _ in 0..tries {
            if shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            let inside =
                self.focus.is_focused(window) || crate::native::focused(&self.surface, window);
            if !inside {
                return true;
            }
            if self.focus.is_focused(window) {
                // Back at the view: no stop outside it.
                break;
            }
        }
        window.focus(&self.focus, cx);
        false
    }
}

impl Drop for AppView {
    fn drop(&mut self) {
        self.surface.stop();
    }
}

impl Focusable for AppView {
    fn focus_handle(&self, _cx: &GpuiApp) -> FocusHandle {
        self.focus.clone()
    }
}

/// The window's input handler while a field of the surface has the focus
/// (registered by the surface's element): text and input methods go to
/// that field ([`crate::text_input::ime`]).
impl gpui::EntityInputHandler for AppView {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted: &mut Option<std::ops::Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        crate::text_input::ime::text_for_range(&self.surface, range, adjusted)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<gpui::UTF16Selection> {
        crate::text_input::ime::selected_text_range(&self.surface)
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        crate::text_input::ime::marked_text_range(&self.surface)
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        crate::text_input::ime::unmark_text(&self.surface);
        crate::rt::flush(cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::text_input::ime::replace_text_in_range(&self.surface, range, text);
        crate::rt::flush(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        text: &str,
        selected: Option<std::ops::Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::text_input::ime::replace_and_mark_text_in_range(
            &self.surface,
            range,
            text,
            selected,
        );
        crate::rt::flush(cx);
    }

    fn bounds_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        _element_bounds: gpui::Bounds<gpui::Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        crate::text_input::ime::bounds_for_range(&self.surface, range)
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<gpui::Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        crate::text_input::ime::character_index_for_point(&self.surface, point)
    }

    fn set_selected_text_range(
        &mut self,
        range: std::ops::Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::text_input::ime::set_selected_text_range(&self.surface, range);
        crate::rt::flush(cx);
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        crate::text_input::ime::text_length_utf16(&self.surface)
    }

    fn text_input_configuration(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> gpui::TextInputConfiguration {
        crate::text_input::ime::configuration(&self.surface)
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The frame this render draws is presented by the next frame's
        // callback: the process's first is logged there.
        static FIRST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
        if FIRST.swap(false, std::sync::atomic::Ordering::Relaxed) {
            window.on_next_frame(|_, _| nsh_engine::perf::first_frame());
        }
        let surface = SurfaceElement {
            surface: self.surface.clone(),
            focus: self.focus.clone(),
            view: cx.entity().downgrade(),
        };
        // A dev session draws its status line and error overlay above.
        #[cfg(feature = "dev")]
        let surface = crate::dev::wrap(self, surface.into_any_element(), cx);
        // The window's chrome (title bar, menu bar) goes around the surface.
        let content = crate::chrome::render(&self.surface, surface, window, cx);
        let dragging = cx.has_active_drag();
        if !dragging {
            crate::file_drop::forget_paths(&self.surface);
        }
        // A file drag that left the window, or ended without a drop, leaves
        // its destination (GPUI redraws the window as it ends).
        if !dragging && crate::file_drop::take_needs_clear(&self.surface) {
            let surface = self.surface.clone();
            cx.defer(move |cx| {
                crate::file_drop::clear(&surface);
                crate::rt::flush(cx);
            });
        }
        // The div registers the view's tab stop, which only GPUI's own
        // elements can.
        gpui::div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::focus_next))
            .on_action(cx.listener(Self::focus_prev))
            .size_full()
            .child(content)
            // While something is dragged, a layer over the surface follows
            // and takes files from other applications: the surface's hitbox
            // blocks the mouse for the elements behind it, this div included.
            // GPUI does not tell what is dragged, so the layer comes with any
            // drag; it listens only to `ExternalPaths`, and its hitbox does
            // not block the mouse, so the surface under it stays hovered.
            // The drop is the release over the layer's own hitbox, not
            // GPUI's `on_drop`: that one asks whether the hitbox is hovered,
            // which no hitbox is after a key press, and a file drag's events
            // do not turn the window's input back to the mouse (#3459).
            .when(dragging, |div| {
                let view = cx.entity().downgrade();
                div.child(
                    gpui::div()
                        .absolute()
                        .inset_0()
                        .on_drag_move(cx.listener(Self::drag_files))
                        .child(
                            gpui::canvas(
                                |bounds, window, _| {
                                    window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal)
                                },
                                move |_, hitbox, window, _| {
                                    window.on_mouse_event(move |event, phase, window, cx| {
                                        drop_on_release(&view, &hitbox, event, phase, window, cx)
                                    });
                                },
                            )
                            .size_full(),
                        ),
                )
            })
    }
}

/// The drop layer's release (`render`): over the layer's hitbox, during a
/// file drag that moved over the surface, it drops the drag's files.
fn drop_on_release(
    view: &gpui::WeakEntity<AppView>,
    hitbox: &gpui::Hitbox,
    event: &gpui::MouseUpEvent,
    phase: gpui::DispatchPhase,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    if phase != gpui::DispatchPhase::Bubble
        || !cx.has_active_drag()
        || !hitbox.is_hovered_at(event.position, window)
    {
        return;
    }
    let Some(view) = view.upgrade() else {
        return;
    };
    let dropped = view.update(cx, |view, cx| {
        let held = crate::file_drop::holds_paths(&view.surface);
        if held {
            view.drop_files(event.position, cx);
        }
        held
    });
    if dropped {
        cx.stop_active_drag(window);
        cx.stop_propagation();
    }
}

fn initial_environment() -> Environment {
    Environment {
        window: nsh_core::Size::default(),
        color_scheme: ColorScheme::Light,
        os: if cfg!(target_os = "macos") {
            Os::MacOs
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        },
        idiom: Idiom::Desktop,
        file_requests: true,
        // Replayed with tiny-skia, as canvas views are.
        canvas_render: true,
        // wry, in builds with it.
        web_views: cfg!(feature = "webview"),
        // wgpu, until it finds no GPU.
        shaders: nsh_engine::shader::LINKED,
        // GPUI hands the app no links of its schemes.
        scheme_links: Some(false),
        ..Environment::default()
    }
}

/// Opens a window showing `source` in an [`AppView`] (in a running GPUI
/// app). As GPUI's `App::open_window`, the window opens as the returned
/// task runs: await it for the handle, or detach it (dropping it before it
/// ran opens no window).
pub fn open_app_window(
    source: AppSource,
    options: AppOptions,
    cx: &mut GpuiApp,
) -> gpui::Task<anyhow::Result<gpui::WindowHandle<AppView>>> {
    open(source, options, cx).0
}

/// [`open_app_window`], and whether the window shows as it opens.
fn open(
    source: AppSource,
    mut options: AppOptions,
    cx: &mut GpuiApp,
) -> (
    gpui::Task<anyhow::Result<gpui::WindowHandle<AppView>>>,
    bool,
) {
    // A standalone launch keeps the implicit desktop window.
    options.inline_root = false;
    // nsh.json `window` (a JS bundle's or a Rust root's), read before the
    // window is made so that its first frame has them (a dev server's
    // comes with its first bundle, and the engine applies its attributes
    // then).
    let app: Result<App, AppSource> = match source {
        AppSource::Rust(root) => Ok(App::Rust(root)),
        AppSource::Bundle(bundle) => Ok(App::Js(bundle)),
        #[cfg(feature = "dev")]
        source @ AppSource::DevServer(_) => Err(source),
    };
    let main = app
        .as_ref()
        .ok()
        .and_then(|app| app.main_window().cloned())
        .unwrap_or_default();
    // `restoreBounds`: where the window was when the app last ran, fitted on
    // the displays there are now (the engine keeps it as the window moves).
    let (app, placement) = match app {
        Ok(app) if main.restore_bounds => {
            let config = engine_config(&options, app);
            let placement = config.main_window_placement(&crate::window::displays(cx));
            (Ok(config.app), placement)
        }
        app => (app, None),
    };
    let mut window_options = main_window_options(&options, &main, cx);
    if let Some(p) = placement {
        let screens = crate::window::screen::screens(cx);
        let (bounds, display) = crate::window::place_window(p, &screens);
        window_options.window_bounds = Some(bounds);
        window_options.display_id = display;
    }
    // nsh.json `window.defaultVisible: false`: the window opens hidden and
    // the app runs in it, unseen, until it shows it (a tray app). A
    // development host's window waits for its app, which brings the
    // window's options (`crate::dev`). GPUI shows its windows as they open
    // on Linux: there they show.
    let held = app.is_err() && !SHOWN_AS_OPENED;
    let shown = !held && (main.visible_at_launch() || SHOWN_AS_OPENED);
    window_options.show = shown;
    // A background app's window shows without the keyboard ([`run_app`]).
    window_options.focus = shown && !options.background;
    if !held && !shown {
        log::info!("the main window starts hidden (nsh.json window.defaultVisible: false)");
    }
    // GPUI applies a window's mode as it opens it, which shows a hidden one
    // (full screen on macOS, maximizing on Windows): a window opening hidden
    // opens in the normal mode and takes its mode as it first shows.
    let opening_mode = match window_options.window_bounds {
        Some(gpui::WindowBounds::Maximized(bounds)) if !shown => {
            window_options.window_bounds = Some(gpui::WindowBounds::Windowed(bounds));
            Some(nsh_core::desktop::WindowMode::Maximized)
        }
        Some(gpui::WindowBounds::Fullscreen(bounds)) if !shown => {
            window_options.window_bounds = Some(gpui::WindowBounds::Windowed(bounds));
            Some(nsh_core::desktop::WindowMode::FullScreen)
        }
        _ => None,
    };
    let opening = cx.open_window(window_options, move |window, cx| {
        let view: Entity<AppView> = cx.new(|cx| AppView::new(options, window, cx));
        view.read(cx).own_window(window, cx);
        crate::chrome::refresh_native_menu_later(view.read(cx).surface());
        view.read(cx)
            .surface()
            .chrome
            .opening_mode
            .set(opening_mode);
        match app {
            Ok(app) => view.read(cx).load(app),
            #[cfg(feature = "dev")]
            Err(AppSource::DevServer(url)) => {
                view.update(cx, |view, cx| crate::dev::start(view, url, held, cx))
            }
            #[allow(unreachable_patterns)]
            Err(_) => {}
        }
        let focus = view.read(cx).focus.clone();
        window.focus(&focus, cx);
        // A hidden window draws no frame to report it with: the app reads
        // it hidden until it shows it.
        if !shown {
            crate::window::observe_main(view.read(cx).surface(), window, cx);
        }
        view
    });
    (opening, shown)
}

/// GPUI shows a window as it opens on Linux (X11, Wayland), whatever
/// `WindowOptions::show` says.
const SHOWN_AS_OPENED: bool = cfg!(target_os = "linux");

/// The engine's configuration for running `app` with `options` (the
/// environment and the picker the view's).
fn engine_config(options: &AppOptions, app: App) -> EngineConfig {
    EngineConfig {
        app,
        viewport: nsh_core::Size::default(),
        trace: options.trace,
        content_culling: true,
        // Without `net`, `fetch` rejects and remote images fail.
        #[cfg(feature = "net")]
        network: Some(nsh_engine::net::network()),
        #[cfg(not(feature = "net"))]
        network: None,
        websocket: None,
        refuse_connections: None,
        filesystem: None,
        assets: Some(Arc::new(AssetReader(options.asset_base.clone()))),
        environment: Environment::default(),
        // NSH draws no header: a page's `header` sits at its top.
        header_heights: nsh_core::NO_NATIVE_HEADER,
        limits: options.limits,
        ui_sets: ui_sets(),
        runtime: None,
        support_dir: nsh_engine::support_dir(),
        data_dir: options.data_dir.clone(),
        cache: options.cache.clone(),
        storage: options.storage.clone(),
        clock: Default::default(),
        context: options.context.clone(),
        pinned: Default::default(),
        clipboard: None,
        host: options.host.clone(),
        picker: None,
        audio: None,
        windows: options.windows.clone(),
        login_item: None,
    }
}

/// The GPUI options of the standalone app's window: `options`' title and
/// size, with nsh.json `window`'s (`main`) over them.
fn main_window_options(
    options: &AppOptions,
    main: &nsh_core::desktop::MainWindowOptions,
    cx: &GpuiApp,
) -> gpui::WindowOptions {
    use nsh_core::desktop::{Backdrop, WindowMode, WindowPosition};

    let a = &main.attributes;
    let size = main.default_size.map_or(
        gpui::size(
            gpui::px(options.size.0 as f32),
            gpui::px(options.size.1 as f32),
        ),
        |s| gpui::size(gpui::px(s.width.0.max(1.0)), gpui::px(s.height.0.max(1.0))),
    );
    let display = main.display.and_then(|id| {
        cx.displays()
            .into_iter()
            .find(|d| {
                d.uuid()
                    .is_ok_and(|u| nsh_core::desktop::DisplayId::from_name(u.as_bytes()) == id)
            })
            .map(|d| d.id())
    });
    // The app's display, else, for a window centered on its display, the
    // one the windows open on (a test's).
    let mut display = display.or_else(|| {
        (!matches!(main.default_position, Some(WindowPosition::At(_))))
            .then(|| crate::window::default_display(cx))
            .flatten()
    });
    let bounds = match main.default_position {
        // A point of the screen: on the display it is on, in its
        // coordinates.
        Some(WindowPosition::At(p)) => {
            let at = gpui::Bounds::new(gpui::point(gpui::px(p.x.0), gpui::px(p.y.0)), size);
            let (on, bounds) =
                crate::window::screen::place(&crate::window::screen::screens(cx), at);
            display = on.or(display);
            bounds
        }
        _ => crate::window::centered(display, size, cx),
    };
    let window_bounds = match main.default_mode {
        Some(WindowMode::Maximized) => gpui::WindowBounds::Maximized(bounds),
        Some(WindowMode::FullScreen) => gpui::WindowBounds::Fullscreen(bounds),
        _ => gpui::WindowBounds::Windowed(bounds),
    };
    let title = a.title.clone().unwrap_or_else(|| options.title.clone());
    let transparent = a.transparent.unwrap_or(options.transparent);
    gpui::WindowOptions {
        window_bounds: Some(window_bounds),
        titlebar: Some(crate::titlebar_options(&title)),
        app_id: Some(options.app_id.clone()),
        display_id: display,
        // Linux: the window manager's decorations until the app hides the
        // title bar (`crate::chrome`).
        window_decorations: Some(gpui::WindowDecorations::Server),
        // GPUI draws unfocused windows at 30 fps by default: animations
        // run at the display's rate wherever the keyboard is, as in the
        // other backends.
        inactive_frame_interval: None,
        window_background: crate::window::background(
            transparent,
            a.backdrop.unwrap_or(Backdrop::None),
        ),
        window_min_size: a
            .min_size
            .flatten()
            .map(|s| gpui::size(gpui::px(s.width.0), gpui::px(s.height.0))),
        is_resizable: a.resizable.unwrap_or(true),
        is_minimizable: a.minimizable.unwrap_or(true),
        is_movable: a.movable.unwrap_or(true),
        ..Default::default()
    }
}

/// Runs `source` in a window until it is closed. Fails when the window
/// cannot open.
pub fn run_app(source: AppSource, options: AppOptions) -> std::process::ExitCode {
    let ok = Rc::new(std::cell::Cell::new(true));
    let result = ok.clone();
    let application = gpui_platform::application();
    #[cfg(target_os = "macos")]
    let reopen = {
        let target = Rc::new(std::cell::Cell::new(None::<gpui::WindowHandle<AppView>>));
        let window = target.clone();
        application.on_reopen(move |cx| {
            if let Some(handle) = window.get() {
                let _ = handle.update(cx, |view, _, _| {
                    // The app decides which of its windows to open or focus.
                    view.surface().event(
                        nsh_core::ROOT_ID,
                        nsh_core::EventKind::Window,
                        nsh_core::EventPayload::Window(Box::new(
                            nsh_core::desktop::WindowEvent::Reopen,
                        )),
                    );
                });
            }
        });
        target
    };
    application.run(move |cx| {
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let background = options.background;
        if background {
            crate::window::run_in_background(cx);
        }
        crate::window::place_windows(options.display, options.keep_size, cx);
        let (opening, shown) = open(source, options, cx);
        cx.spawn(async move |cx| {
            let opened = opening.await;
            cx.update(|cx| match opened {
                Ok(handle) => {
                    #[cfg(target_os = "macos")]
                    reopen.set(Some(handle));
                    if shown && background {
                        // Give it the keyboard without activating the app.
                        let _ = handle.update(cx, |_, window, cx| {
                            crate::window::show_window(window, true, cx)
                        });
                    } else if shown {
                        cx.activate(true);
                    }
                }
                Err(err) => {
                    log::error!("cannot open a window: {err}");
                    ok.set(false);
                    cx.quit();
                }
            });
        })
        .detach();
    });
    if result.get() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}
