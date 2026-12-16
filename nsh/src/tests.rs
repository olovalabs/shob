//! Tests in windows of GPUI's test platform (`TestAppContext`; feature
//! `shot`, which turns on GPUI's test support): a surface drawn by GPUI
//! and given GPUI's input, with the engine running on its own thread.

use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App as GpuiApp, Entity, Focusable, IntoElement, Styled, TestAppContext,
    VisualTestContext, Window, div,
};

use crate::{App, AppOptions, AppView, Bundle, NativeComponent, Root};

/// A native component that only draws a box.
struct Square;

impl NativeComponent for Square {
    fn render(&mut self, _: &mut Window, _: &mut GpuiApp) -> Option<AnyElement> {
        Some(div().size_full().into_any_element())
    }

    fn set_prop(
        &mut self,
        _: &str,
        _: Option<&serde_json::Value>,
        _: &mut Window,
        _: &mut GpuiApp,
    ) {
    }
}

/// A native component that only shows a picture under the app's own
/// controls: it leaves the pointer to nsh.
struct Screen;

impl NativeComponent for Screen {
    fn render(&mut self, _: &mut Window, _: &mut GpuiApp) -> Option<AnyElement> {
        Some(div().size_full().into_any_element())
    }

    fn takes_pointer(&self) -> bool {
        false
    }

    fn set_prop(
        &mut self,
        _: &str,
        _: Option<&serde_json::Value>,
        _: &mut Window,
        _: &mut GpuiApp,
    ) {
    }
}

/// A view laid over each component that records its presses: over a
/// `Square` (which takes the pointer), then over a `Screen` (which does not).
const OVERLAYS_ON_COMPONENTS: &str = r#"
import { mount, nativeComponent, signal, View } from "nsh";
import { Input } from "nsh/base";

const Square = nativeComponent<{}, {}>("test.square", { props: [], events: [] });
const Screen = nativeComponent<{}, {}>("test.screen", { props: [], events: [] });
const cover = { position: "absolute", left: 0, top: 0, right: 0, bottom: 0 } as const;

function App() {
  const text = signal("none");
  const pressed = (name: string) => text.set(`${text()} ${name}`);
  return (
    <View style={{ flex: 1 }}>
      <View style={{ height: 40 }}>
        <Square style={{ flex: 1 }} />
        <View focusable={false} onPress={() => pressed("square")} style={cover} />
      </View>
      <View style={{ height: 40 }}>
        <Screen style={{ flex: 1 }} />
        <View focusable={false} onPress={() => pressed("screen")} style={cover} />
      </View>
      <Input autoFocus value={text()} onChange={({ value }) => text.set(value)} style={{ height: 30 }} />
    </View>
  );
}
mount(App);
"#;

/// A component and, after it, a focused field.
const FIELD_AFTER_COMPONENT: &str = r#"
import { mount, signal, View } from "nsh";
import { Input } from "nsh/base";
import { nativeComponent } from "nsh";

const Square = nativeComponent<{}, {}>("test.square", { props: [], events: [] });

function App() {
  const text = signal("abcd");
  return (
    <View style={{ flex: 1, padding: 8, gap: 8 }}>
      <Square style={{ width: 40, height: 20 }} />
      <Input autoFocus value={text()} onChange={({ value }) => text.set(value)} style={{ height: 30 }} />
    </View>
  );
}
mount(App);
"#;

/// A focused field that shows the app's state.
const LIFECYCLE_FIELD: &str = r#"
import { lifecycle, mount } from "nsh";
import { Input } from "nsh/base";

function App() {
  return <Input autoFocus value={lifecycle()} style={{ height: 30 }} />;
}
mount(App);
"#;

/// A focused field that logs its input method's compositions and sets
/// values while they are in progress: "held" on "ni" (applied once the
/// composition is cancelled), "stale" on "hao" (dropped, as "好" is
/// committed after it); the log becomes the text when "hao" ends.
const COMPOSING_FIELD: &str = r#"
import { mount, signal, View } from "nsh";
import { Input } from "nsh/base";

function App() {
  const text = signal("abcd");
  const log: string[] = [];
  return (
    <View style={{ flex: 1, padding: 8 }}>
      <Input
        autoFocus
        value={text()}
        onChange={({ value: t }) => {
          log.push("change " + t);
          text.set(t);
        }}
        onCompositionChange={(e) => {
          log.push(e.composing ? "compose " + e.text : "end");
          if (e.text === "ni") text.set("held");
          if (e.text === "hao") text.set("stale");
          if (!e.composing && log.length > 2) text.set(log.join("|"));
        }}
        style={{ height: 30 }}
      />
    </View>
  );
}
mount(App);
"#;

/// A host view around a surface that holds the window's focus itself,
/// as an embedding app's own widgets do.
struct Host {
    view: Entity<AppView>,
    focus: gpui::FocusHandle,
}

impl gpui::Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        use gpui::{InteractiveElement as _, ParentElement as _};
        div()
            .size_full()
            .track_focus(&self.focus)
            .child(self.view.clone())
    }
}

/// The focused field's text.
fn field_text(view: &Entity<AppView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, _| {
        crate::text_input::focused(view.surface())
            .and_then(|field| crate::text_input::accessible_value(&field))
            .map(|value| value.text)
    })
}

/// The value the focused field holds until its composition ends.
fn field_pending(view: &Entity<AppView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, _| {
        crate::text_input::focused(view.surface())
            .and_then(|field| crate::text_input::pending_value(&field))
    })
}

/// Runs the window until the focused field holds `text` for after its
/// composition.
fn wait_for_pending(view: &Entity<AppView>, cx: &mut VisualTestContext, text: &str) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        let now = field_pending(view, cx);
        if now.as_deref() == Some(text) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the field holds {now:?}, not {text:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// An input method's step on the focused field.
fn ime(
    view: &Entity<AppView>,
    cx: &mut VisualTestContext,
    f: impl FnOnce(&Rc<crate::surface::Surface>),
) {
    view.update(cx, |view, _| f(view.surface()));
}

/// Runs the window (and waits for the engine's thread) until the focused
/// field reads `text`.
#[track_caller]
fn wait_for(view: &Entity<AppView>, cx: &mut VisualTestContext, text: &str) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        let now = field_text(view, cx);
        if now.as_deref() == Some(text) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the field reads {now:?}, not {text:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn test_options() -> AppOptions {
    AppOptions {
        cache: nsh_engine::CacheOptions::off(),
        data_dir: Some(std::env::temp_dir().join(format!("nsh-gpui-test-{}", std::process::id()))),
        ..Default::default()
    }
}

fn inline_options() -> AppOptions {
    AppOptions {
        inline_root: true,
        ..test_options()
    }
}

fn plain_js_root_respects_inline_opt_in(cx: &mut TestAppContext) {
    use gpui::AppContext as _;

    let code = nsh_bundler::compile_module(
        "App.tsx",
        r#"
import { mount, platform, View } from "nsh";
mount(() => <View style={{ height: platform.idiom === "desktop" ? 96 : 0, flexShrink: 0 }} />);
"#,
        &[],
    )
    .unwrap();
    let bundle = Bundle::source(code).with_policy(nsh_engine::Policy {
        declared: Some(nsh_engine::Capabilities::default()),
        ..Default::default()
    });
    // The engine acknowledges after queuing the first mount batch.
    let acknowledge_mount = |view: &AppView, done: std::sync::mpsc::Sender<()>| {
        view.surface().control(|control| {
            control.flush(move |_| {
                let _ = done.send(());
            });
        });
    };
    for inline in [true, false] {
        for own_first in [true, false] {
            let options = if inline {
                inline_options()
            } else {
                test_options()
            };
            let bundle = bundle.clone();
            let (done, settled) = std::sync::mpsc::channel();
            let (host, cx) = cx.add_window_view(|window, cx| {
                Framed(cx.new(|cx| {
                    let view = AppView::new(options, window, cx);
                    if own_first {
                        view.own_window(window, cx);
                    }
                    view.load(App::Js(bundle));
                    if !own_first {
                        view.own_window(window, cx);
                    }
                    acknowledge_mount(&view, done);
                    view
                }))
            });
            let ready = settled.recv();
            cx.run_until_parked();
            let view = host.read_with(cx, |host, _| host.0.clone());
            let height = view.read_with(cx, |view, _| view.content_height());
            let count = cx.windows().len();
            view.update(cx, |view, _| view.stop());
            cx.update(|window, _| window.remove_window());
            cx.run_until_parked();

            ready.expect("the embedded engine did not start");
            let expected = if inline { (96.0, 1) } else { (0.0, 2) };
            assert_eq!(
                (height.map_or(0.0, |height| height.0), count),
                expected,
                "inline={inline}, own_first={own_first}"
            );
        }
    }

    let (done, settled) = std::sync::mpsc::channel();
    let opening = cx.update(|cx| {
        crate::open_app_window(crate::AppSource::Bundle(bundle), inline_options(), cx)
    });
    let window = cx.foreground_executor().block_test(opening).unwrap();
    window
        .update(cx, |view, _, _| acknowledge_mount(view, done))
        .unwrap();
    let ready = settled.recv();
    cx.run_until_parked();
    let count = cx.windows().len();
    window
        .update(cx, |view, window, _| {
            view.stop();
            window.remove_window();
        })
        .unwrap();
    cx.run_until_parked();

    ready.expect("the standalone engine did not start");
    assert_eq!(count, 2, "standalone launches keep the implicit window");
}

/// One app runs all the engine cases: the main thread's queue (`crate::rt`)
/// is made once per process, for the first app.
#[gpui::test]
#[cfg_attr(not(feature = "js"), ignore = "the window suite needs the JS engine")]
fn windows(cx: &mut TestAppContext) {
    // The engine (and the settings portal) run on threads of their own.
    cx.executor().allow_parking();
    // The tests' JS imports all of `nsh/base` (Popover etc.), not only the
    // core part a host serves by default.
    crate::set_ui_sets(vec![nsh_base::registry()]);
    plain_js_root_respects_inline_opt_in(cx);
    crate::surface::tests::committed_content_height_reaches_host_observers(cx);
    keys_reach_the_fields_of_a_surface_showing_a_native_component(cx);
    views_over_a_component_that_leaves_the_pointer_take_presses(cx);
    a_captured_key_release_is_kept_from_the_window(cx);
    compositions_are_reported_and_hold_values_until_they_end(cx);
    menu_shortcuts_leave_a_focused_field_the_keys_it_uses(cx);
    presses_carry_where_the_pointer_was(cx);
    a_click_that_focuses_a_field_selecting_on_focus_selects_its_text(cx);
    files_dropped_from_outside_reach_the_view_under_them(cx);
    files_dropped_after_a_key_press_still_reach_the_view_under_them(cx);
    presses_carry_the_modifier_keys_and_click_count(cx);
    mouse_events_carry_the_position_button_and_modifiers(cx);
    the_cursor_follows_the_view_under_the_mouse(cx);
    a_view_removed_under_the_mouse_hears_no_leave(cx);
    an_embedded_surface_takes_the_keyboard_when_its_app_focuses_a_field(cx);
    text_typed_ahead_of_enter_or_a_binding_lands_in_the_next_field(cx);
    a_popovers_field_follows_its_trigger_in_the_tab_order(cx);
    tab_wraps_around_inside_an_open_dialog(cx);
    the_app_s_shortcuts_reach_it_while_a_native_component_has_the_keyboard(cx);
    js_and_rust_view_shortcuts_fire_together_in_either_order(cx);
    each_view_s_functions_read_the_context_its_options_gave_its_engine(cx);
    quit_and_close_requests_go_to_the_handler_instead_of_acting(cx);
    the_quit_shortcut_asks_the_app_without_quitting(cx);
    an_auto_hidden_menu_bar_shows_on_alt_alone_and_while_a_menu_is_open(cx);
    asset_uris_resolve_in_the_first_directory_that_has_the_file(cx);
    the_host_s_theme_overrides_win_over_the_app_s_tokens_they_name(cx);
    releasing_shift_before_alt_keeps_the_auto_hidden_menu_bar_hidden(cx);
    the_app_s_state_follows_its_window_s_activation_and_visibility(cx);
    a_secondary_click_on_a_drag_area_reaches_its_on_context_menu(cx);
    props_and_commands_reach_a_native_component_whose_view_is_not_drawn(cx);
    a_command_without_a_search_field_takes_the_keyboard_on_focus(cx);
}

/// These cases exercise window state or attributes through `currentWindow()`.
/// The plain root renders in its own implicit window without the opt-in,
/// and with it the desktop runtime does not treat the host as an app window.
/// Run this group separately from `windows` when migrating the standalone host.
#[gpui::test]
#[ignore = "the GPUI host is not migrated to window model v2 yet (docs/dev/gpui.md)"]
fn standalone_windows(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    crate::set_ui_sets(vec![nsh_base::registry()]);
    an_embedded_view_that_owns_its_window_sets_its_title_and_menu(cx);
    set_bounds_sizes_the_window_and_keeps_the_size_it_leaves_out(cx);
    // GPUI's test platform cannot minimize, which hides on Linux.
    #[cfg(not(target_os = "linux"))]
    a_background_app_s_hidden_main_window_is_not_focused(cx);
}

fn keys_reach_the_fields_of_a_surface_showing_a_native_component(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module("App.tsx", FIELD_AFTER_COMPONENT, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| {
        view.register_component("test.square", Rc::new(|_| Box::new(Square)));
        view.load(App::Js(Bundle::source(code)));
    });
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    wait_for(&view, cx, "abcd");
    // Painting the component's element must not take the surface's key
    // listeners with it: deletions and moves come as key events.
    cx.simulate_keystrokes("end backspace");
    wait_for(&view, cx, "abc");
    cx.simulate_keystrokes("home delete");
    wait_for(&view, cx, "bc");
    cx.simulate_keystrokes("right shift-right backspace");
    wait_for(&view, cx, "b");
}

fn views_over_a_component_that_leaves_the_pointer_take_presses(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module("App.tsx", OVERLAYS_ON_COMPONENTS, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| {
        view.register_component("test.square", Rc::new(|_| Box::new(Square)));
        view.register_component("test.screen", Rc::new(|_| Box::new(Screen)));
        view.load(App::Js(Bundle::source(code)));
    });
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    wait_for(&view, cx, "none");
    let (x, y) = view.read_with(cx, |view, _| view.surface().origin.get());
    // The square keeps its box: the view over it hears nothing. The
    // screen leaves its box to nsh: the view over it is pressed.
    for top in [20.0, 60.0] {
        cx.simulate_click(
            gpui::point(gpui::px(x + 20.0), gpui::px(y + top)),
            gpui::Modifiers::default(),
        );
    }
    wait_for(&view, cx, "none screen");
}

mod captured_keys {
    use nsh_core::prelude::*;

    /// A focusable view that captures every key.
    #[component]
    pub(super) fn CapturedKeys() -> impl IntoElement {
        view()
            .w_full()
            .h_full()
            .focusable(true)
            .capture_keys(nsh_core::KeyCapture::All)
    }
}

/// The focusable stop a test app mounted, once it is drawn.
fn wait_for_focus_stop(
    surface: &Rc<crate::surface::Surface>,
    cx: &mut VisualTestContext,
) -> crate::view::NshView {
    fn find(view: &crate::view::NshView) -> Option<crate::view::NshView> {
        if view.state().props.focusable == Some(true) {
            return Some(view.clone());
        }
        view.child_views()
            .into_iter()
            .find_map(|child| find(&child))
    }
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if let Some(stop) = find(&surface.root) {
            return stop;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the focusable view is not drawn"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn a_captured_key_release_is_kept_from_the_window(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(test_options(), window, cx));
    view.update(cx, |view, _| {
        view.load(App::Rust(Root::of::<captured_keys::CapturedKeys>()))
    });
    // The window's focus on the surface, as its own keys reach it.
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    let surface = view.read_with(cx, |view, _| view.surface().clone());
    let stop = wait_for_focus_stop(&surface, cx);
    view.update(cx, |_, cx| {
        crate::key_focus::focus(&surface, &stop);
        crate::rt::flush(cx);
    });
    cx.run_until_parked();
    let release = || gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("a").unwrap(),
    };
    // The focus captures every key: the release is kept from the window's
    // other handlers, as a captured press is.
    let captured =
        cx.update(|window, cx| window.dispatch_event(gpui::PlatformInput::KeyUp(release()), cx));
    assert!(
        !captured.propagate,
        "a captured release reached the window's handlers"
    );
    assert!(
        captured.default_prevented,
        "a captured release ran the window's default"
    );
    // A captured press is kept the same way, through the path both share.
    let pressed = cx.update(|window, cx| {
        window.dispatch_event(
            gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse("a").unwrap(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        )
    });
    assert!(
        !pressed.propagate,
        "a captured press reached the window's handlers"
    );
    assert!(pressed.default_prevented);
    // Without the focus the same release is the window's.
    crate::key_focus::clear(&surface);
    cx.run_until_parked();
    let plain =
        cx.update(|window, cx| window.dispatch_event(gpui::PlatformInput::KeyUp(release()), cx));
    assert!(plain.propagate);
    assert!(!plain.default_prevented);
}

fn compositions_are_reported_and_hold_values_until_they_end(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module("App.tsx", COMPOSING_FIELD, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| view.load(App::Js(Bundle::source(code))));
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    wait_for(&view, cx, "abcd");
    cx.simulate_keystrokes("end");
    // The same composition twice is reported once; the value JS sets
    // meanwhile waits, the text keeps what the input method composes in.
    ime(&view, cx, |s| crate::text_input::mark(s, "ni"));
    ime(&view, cx, |s| crate::text_input::mark(s, "ni"));
    wait_for_pending(&view, cx, "held");
    assert_eq!(field_text(&view, cx).as_deref(), Some("abcd"));
    // Cancelled: the value held is applied as the composition ends.
    ime(&view, cx, |s| crate::text_input::mark(s, ""));
    assert_eq!(field_text(&view, cx).as_deref(), Some("held"));
    assert_eq!(field_pending(&view, cx), None);
    // Committed: the commit's `onChange` comes before the end, and the
    // value set before the commit is stale.
    ime(&view, cx, |s| crate::text_input::mark(s, "hao"));
    wait_for_pending(&view, cx, "stale");
    ime(&view, cx, |s| crate::text_input::char_input(s, "好"));
    assert_eq!(field_text(&view, cx).as_deref(), Some("held好"));
    wait_for(&view, cx, "compose ni|end|compose hao|change held好|end");
}

fn an_embedded_surface_takes_the_keyboard_when_its_app_focuses_a_field(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module("App.tsx", FIELD_AFTER_COMPONENT, &[]).unwrap();
    use gpui::AppContext as _;
    let (host, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| AppView::new(inline_options(), window, cx));
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Host { view, focus }
    });
    let view = host.read_with(cx, |host, _| host.view.clone());
    view.update(cx, |view, _| {
        view.register_component("test.square", Rc::new(|_| Box::new(Square)));
        view.load(App::Js(Bundle::source(code)));
    });
    // The app's autoFocus field. The window's focus stays on the host's
    // own element until the surface takes it.
    wait_for(&view, cx, "abcd");
    cx.simulate_keystrokes("end backspace");
    wait_for(&view, cx, "abc");
    // The host can take the keyboard while the surface keeps its focused field.
    let host_focus = host.read_with(cx, |host, _| host.focus.clone());
    cx.update(|window, cx| window.focus(&host_focus, cx));
    cx.run_until_parked();
    view.update(cx, |view, _| {
        let field = crate::text_input::focused(view.surface()).unwrap();
        crate::text_input::focus(&field);
    });
    cx.run_until_parked();
    cx.update(|window, _| {
        assert!(
            !host_focus.is_focused(window),
            "focus() left the keyboard on the embedding host"
        );
    });
    cx.simulate_keystrokes("end backspace");
    wait_for(&view, cx, "ab");
}

/// Two fields. Enter in the first, and Ctrl+N (Command+N on macOS), both
/// focus the second. Text typed before the engine has handled that key
/// belongs to the second field.
const TWO_FIELDS: &str = r#"
import { keymap, mount, signal, View, type InputRef } from "nsh";
import { Input } from "nsh/base";

function App() {
  const first = signal("A");
  const second = signal("");
  let next!: InputRef;
  const go = () => next.focus();
  keymap.bind("mod+n", go, { when: "always" });
  return (
    <View style={{ flex: 1, padding: 8, gap: 8 }}>
      <Input
        autoFocus
        value={first()}
        onChange={({ value }) => first.set(value)}
        onSubmit={go}
        submitBehavior="submit"
        style={{ height: 30 }}
      />
      <Input ref={next} value={second()} onChange={({ value }) => second.set(value)} style={{ height: 30 }} />
    </View>
  );
}
mount(App);
"#;

fn down(vk: u16, modifiers: crate::input::Modifiers) -> crate::input::KeyEvent {
    crate::input::KeyEvent {
        vk,
        down: true,
        repeat: false,
        modifiers,
    }
}

/// `x`, then Backspace, then `y`, before the engine applies `key`. The
/// focused field must still read "A", and then "y" once the next field
/// has the keyboard.
fn typed_ahead(cx: &mut TestAppContext, key: crate::input::KeyEvent) {
    let code = nsh_bundler::compile_module("App.tsx", TWO_FIELDS, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| view.load(App::Js(Bundle::source(code))));
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    wait_for(&view, cx, "A");
    view.update(cx, |view, _| {
        let surface = view.surface().clone();
        assert!(crate::input::key(&surface, key), "the key was not handled");
        crate::text_input::char_input(&surface, "x");
        assert!(crate::input::key(
            &surface,
            down(crate::keys::VK_BACK, crate::input::Modifiers::default())
        ));
        crate::text_input::char_input(&surface, "y");
        let now = crate::text_input::focused(view.surface())
            .and_then(|field| crate::text_input::accessible_value(&field))
            .map(|value| value.text);
        assert!(
            matches!(now.as_deref(), None | Some("A")),
            "typed ahead into the field that still has the keyboard: {now:?}"
        );
    });
    wait_for(&view, cx, "y");
}

fn text_typed_ahead_of_enter_or_a_binding_lands_in_the_next_field(cx: &mut TestAppContext) {
    typed_ahead(
        cx,
        down(crate::keys::VK_RETURN, crate::input::Modifiers::default()),
    );
    let modifiers = if cfg!(target_os = "macos") {
        crate::input::Modifiers {
            meta: true,
            ..crate::input::Modifiers::default()
        }
    } else {
        crate::input::Modifiers {
            ctrl: true,
            ..crate::input::Modifiers::default()
        }
    };
    typed_ahead(cx, down(0x4E, modifiers));
}

/// A focused field, an open popover with a field in it, and a field
/// after the popover.
const POPOVER_FIELDS: &str = r#"
import { mount, Text, View } from "nsh";
import { Input, Popover } from "nsh/base";

function App() {
  return (
    <View style={{ flex: 1, padding: 8, gap: 8 }}>
      <Input autoFocus value="before" style={{ height: 30 }} />
      <Popover defaultOpen trigger={<Text>Open</Text>}>
        <Input value="inside" style={{ width: 100, height: 30 }} />
      </Popover>
      <Input value="after" style={{ height: 30 }} />
    </View>
  );
}
mount(App);
"#;

fn a_popovers_field_follows_its_trigger_in_the_tab_order(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module("App.tsx", POPOVER_FIELDS, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| view.load(App::Js(Bundle::source(code))));
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    wait_for(&view, cx, "before");
    let tab = |view: &Entity<AppView>, cx: &mut VisualTestContext, shift: bool| {
        view.update(cx, |view, _| {
            let modifiers = crate::input::Modifiers {
                shift,
                ..crate::input::Modifiers::default()
            };
            let surface = view.surface().clone();
            assert!(crate::input::key(
                &surface,
                down(crate::keys::VK_TAB, modifiers)
            ));
        });
    };
    // The trigger takes presses, so it is a stop of its own: no field
    // has the keyboard while it does.
    let on_trigger = |view: &Entity<AppView>, cx: &mut VisualTestContext| {
        let start = Instant::now();
        loop {
            cx.run_until_parked();
            let custom = view.read_with(cx, |view, _| {
                crate::key_focus::focused(view.surface())
                    .is_some_and(|v| v.kind() != nsh_core::ViewKind::Input)
            });
            if custom && field_text(view, cx).is_none() {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "the trigger never takes the keyboard"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    // To the trigger, into the popover, which is shown at the end of the
    // root view, then on to the field after it, and back.
    tab(&view, cx, false);
    on_trigger(&view, cx);
    tab(&view, cx, false);
    wait_for(&view, cx, "inside");
    tab(&view, cx, false);
    wait_for(&view, cx, "after");
    tab(&view, cx, true);
    wait_for(&view, cx, "inside");
    tab(&view, cx, true);
    on_trigger(&view, cx);
    tab(&view, cx, true);
    wait_for(&view, cx, "before");
}

/// A field behind an open dialog with two fields in it (#4020).
const DIALOG_FIELDS: &str = r#"
import { mount, View } from "nsh";
import { Dialog, Input } from "nsh/base";

function App() {
  return (
    <View style={{ flex: 1, padding: 8, gap: 8 }}>
      <Input value="behind" style={{ height: 30 }} />
      <Dialog open accessibilityLabel="Probe" style={{ padding: 8, gap: 8 }}>
        <Input value="first" style={{ width: 100, height: 30 }} />
        <Input value="second" style={{ width: 100, height: 30 }} />
      </Dialog>
    </View>
  );
}
mount(App);
"#;

fn tab_wraps_around_inside_an_open_dialog(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module("App.tsx", DIALOG_FIELDS, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| view.load(App::Js(Bundle::source(code))));
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    let tab = |view: &Entity<AppView>, cx: &mut VisualTestContext, shift: bool| {
        view.update(cx, |view, _| {
            let modifiers = crate::input::Modifiers {
                shift,
                ..crate::input::Modifiers::default()
            };
            let surface = view.surface().clone();
            assert!(
                crate::input::key(&surface, down(crate::keys::VK_TAB, modifiers)),
                "Tab left the dialog"
            );
        });
    };
    // The dialog focuses its first field; past either end Tab wraps
    // around to the other, never to the field behind it.
    wait_for(&view, cx, "first");
    tab(&view, cx, false);
    wait_for(&view, cx, "second");
    tab(&view, cx, false);
    wait_for(&view, cx, "first");
    tab(&view, cx, true);
    wait_for(&view, cx, "second");
}

struct KeyLog {
    keys: Rc<std::cell::RefCell<Vec<String>>>,
    focus: Rc<std::cell::RefCell<Option<gpui::FocusHandle>>>,
}

impl NativeComponent for KeyLog {
    fn render(&mut self, _: &mut Window, cx: &mut GpuiApp) -> Option<AnyElement> {
        use gpui::InteractiveElement as _;
        let focus = self
            .focus
            .borrow_mut()
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let keys = self.keys.clone();
        Some(
            div()
                .size_full()
                .track_focus(&focus)
                .on_key_down(move |e, _, cx| {
                    keys.borrow_mut()
                        .push(e.keystroke.unparse(cx.platform_info().os))
                })
                .into_any_element(),
        )
    }

    fn focus_handle(&self) -> Option<gpui::FocusHandle> {
        self.focus.borrow().clone()
    }

    fn set_prop(
        &mut self,
        _: &str,
        _: Option<&serde_json::Value>,
        _: &mut Window,
        _: &mut GpuiApp,
    ) {
    }
}

/// A field showing which of the app's shortcuts fired, above a component
/// that takes the keyboard. `mod+k` fires while text is edited. `j` does
/// not. The menu's `mod+z` and `mod+shift+n` still choose their items.
const SHORTCUTS_OVER_COMPONENT: &str = r#"
import { mount, signal, View } from "nsh";
import { Input } from "nsh/base";
import { Menu } from "nsh/desktop";
import { keymap } from "nsh";
import { nativeComponent } from "nsh";

const KeyLog = nativeComponent<{}, {}>("test.keylog", { props: [], events: [] });

function App() {
  const fired = signal("fired");
  const fire = (name: string) => () => fired.set(`${fired()} ${name}`);
  keymap.bind("mod+k", fire("bound"), { when: "always" });
  keymap.bind("j", fire("j"));
  Menu.setApplicationMenu([
    {
      label: "Edit",
      submenu: [
        { label: "Revert", shortcut: "mod+z", onSelect: fire("revert") },
        { label: "New", shortcut: "mod+shift+n", onSelect: fire("new") },
      ],
    },
  ]);
  return (
    <View style={{ flex: 1 }}>
      <Input value={fired()} style={{ height: 30 }} />
      <KeyLog style={{ height: 40 }} />
    </View>
  );
}
mount(App);
"#;

fn the_app_s_shortcuts_reach_it_while_a_native_component_has_the_keyboard(cx: &mut TestAppContext) {
    use std::cell::RefCell;
    let code = nsh_bundler::compile_module("App.tsx", SHORTCUTS_OVER_COMPONENT, &[]).unwrap();
    let keys = Rc::new(RefCell::new(Vec::new()));
    let focus = Rc::new(RefCell::new(None));
    let (component_keys, component_focus) = (keys.clone(), focus.clone());
    let (view, cx) = cx.add_window_view(|window, cx| {
        let view = AppView::new(inline_options(), window, cx);
        let title = window.window_title();
        crate::chrome::set_standalone(view.surface(), &title, window.window_handle());
        view
    });
    view.update(cx, |view, _| {
        view.register_component(
            "test.keylog",
            Rc::new(move |_| {
                Box::new(KeyLog {
                    keys: component_keys.clone(),
                    focus: component_focus.clone(),
                })
            }),
        );
        view.load(App::Js(Bundle::source(code)));
    });
    let start = Instant::now();
    let handle = loop {
        cx.run_until_parked();
        if let Some(handle) = focus.borrow().clone() {
            break handle;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the component is not drawn"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    cx.update(|window, cx| window.focus(&handle, cx));
    cx.run_until_parked();
    let primary = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    cx.simulate_keystrokes(&format!("a j {primary}-z {primary}-k"));
    // GPUI's test window sends no releases. K's release reaches the keymap
    // while the component has the focus, so the next Ctrl+K is not a repeat.
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse(if cfg!(target_os = "macos") {
            "cmd-k"
        } else {
            "ctrl-k"
        })
        .unwrap(),
    });
    cx.simulate_keystrokes(&format!("{primary}-k shift-{primary}-n"));
    assert_eq!(
        keys.borrow()[..4],
        ["a", "j", &format!("{primary}-z"), &format!("{primary}-k")],
    );
    cx.update(|window, _| assert!(handle.is_focused(window), "the component lost the focus"));
    // The surface starts below the platform's title and menu bars.
    let (x, y) = view.read_with(cx, |view, _| view.surface().origin.get());
    cx.simulate_click(
        gpui::point(gpui::px(x + 20.0), gpui::px(y + 15.0)),
        gpui::Modifiers::default(),
    );
    wait_for(&view, cx, "fired revert bound bound new");
}
/// A native component that records what it is handed.
struct Recorder {
    log: Rc<std::cell::RefCell<Vec<String>>>,
    rendered: Rc<std::cell::Cell<bool>>,
}

impl NativeComponent for Recorder {
    fn render(&mut self, _: &mut Window, _: &mut GpuiApp) -> Option<AnyElement> {
        self.rendered.set(true);
        None
    }

    fn set_prop(
        &mut self,
        name: &str,
        value: Option<&serde_json::Value>,
        _: &mut Window,
        _: &mut GpuiApp,
    ) {
        let value = value.map_or("none".to_owned(), |v| v.to_string());
        self.log.borrow_mut().push(format!("{name}={value}"));
    }

    fn command(&mut self, name: &str, args: &serde_json::Value, _: &mut Window, _: &mut GpuiApp) {
        self.log.borrow_mut().push(format!("{name} {args}"));
    }
}

/// A component whose prop changes right before two commands.
const COMMANDS_TO_COMPONENT: &str = r#"
import { mount, nativeComponent, type NativeComponentRef, signal, View } from "nsh";

const Recorder = nativeComponent<{ label: string }, {}>("test.recorder", {
  props: ["label"],
  events: [],
});

function App() {
  const label = signal("first");
  let recorder: NativeComponentRef | undefined;
  setTimeout(() => {
    label.set("second");
    recorder?.command("go", { n: 1 });
    recorder?.command("go", { n: 2 });
  }, 0);
  return (
    <View style={{ flex: 1 }}>
      <Recorder ref={(node) => (recorder = node)} label={label()} style={{ height: 20 }} />
    </View>
  );
}
mount(App);
"#;

/// A view the embedding app holds but does not show (a hidden panel).
struct Unshown(Entity<AppView>);

impl gpui::Render for Unshown {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}

fn props_and_commands_reach_a_native_component_whose_view_is_not_drawn(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    let code = nsh_bundler::compile_module("App.tsx", COMMANDS_TO_COMPONENT, &[]).unwrap();
    let log = Rc::new(std::cell::RefCell::new(Vec::new()));
    let rendered = Rc::new(std::cell::Cell::new(false));
    let (component_log, component_rendered) = (log.clone(), rendered.clone());
    let (unshown, cx) = cx.add_window_view(|window, cx| {
        Unshown(cx.new(|cx| AppView::new(inline_options(), window, cx)))
    });
    let view = unshown.read_with(cx, |unshown, _| unshown.0.clone());
    view.update(cx, |view, _| {
        view.register_component(
            "test.recorder",
            Rc::new(move |_| {
                Box::new(Recorder {
                    log: component_log.clone(),
                    rendered: component_rendered.clone(),
                })
            }),
        );
        view.load(App::Js(Bundle::source(code)));
    });
    let expected = [
        r#"label="first""#,
        r#"label="second""#,
        r#"go {"n":1}"#,
        r#"go {"n":2}"#,
    ];
    let start = Instant::now();
    while log.borrow().len() < expected.len() {
        cx.run_until_parked();
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the component got {:?}",
            log.borrow()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // Nothing more comes later (each is delivered once), in the order sent.
    std::thread::sleep(Duration::from_millis(50));
    cx.run_until_parked();
    assert_eq!(*log.borrow(), expected);
    assert!(!rendered.get(), "the view was drawn");
}

/// The part of the embedding app a view reaches: its engine's context.
struct Desk(&'static str);

/// Which desk the engine running the call was given.
#[nsh_core::element::module]
struct Whose;

#[nsh_core::element::module]
impl Whose {
    /// In the JS call.
    pub(crate) fn now() -> String {
        desk()
    }

    /// As a task, after it waited.
    pub(crate) async fn later() -> String {
        nsh_core::prelude::timer(Duration::from_millis(5)).await;
        desk()
    }
}

fn desk() -> String {
    nsh_core::element::engine_context::<Desk>()
        .map_or_else(|| "none".to_owned(), |desk| desk.0.to_owned())
}

/// A field showing which desk `Whose` names, in the call and in a task.
const WHOSE: &str = r#"
import { mount, signal, View } from "nsh";
import { Input } from "nsh/base";
import { nativeModule } from "nsh";

interface WhoseApi {
  now(): string;
  later(): Promise<string>;
}
const { Whose } = nativeModule<{ Whose: WhoseApi }>("test/context");

function App() {
  const text = signal("waiting");
  setTimeout(async () => text.set(`${Whose.now()} ${await Whose.later()}`), 0);
  return (
    <View style={{ flex: 1 }}>
      <Input autoFocus value={text()} onChange={({ value }) => text.set(value)} style={{ height: 30 }} />
    </View>
  );
}
mount(App);
"#;

/// Two surfaces side by side in one window.
struct Pair {
    a: Entity<AppView>,
    b: Entity<AppView>,
}

impl gpui::Render for Pair {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        use gpui::ParentElement as _;
        div()
            .size_full()
            .flex()
            .child(div().flex_1().child(self.a.clone()))
            .child(div().flex_1().child(self.b.clone()))
    }
}

fn each_view_s_functions_read_the_context_its_options_gave_its_engine(cx: &mut TestAppContext) {
    let mut context = nsh_core::element::Registry::ui_set("test/context");
    context.module::<Whose>();
    crate::set_ui_sets(vec![nsh_base::registry(), context]);
    let code = nsh_bundler::compile_module("App.tsx", WHOSE, &[]).unwrap();
    use gpui::AppContext as _;
    let (pair, cx) = cx.add_window_view(|window, cx| {
        let view = |desk: &'static str, window: &mut Window, cx: &mut gpui::Context<Pair>| {
            let options = AppOptions {
                context: nsh_engine::EngineContext::default().with(Desk(desk)),
                ..inline_options()
            };
            cx.new(|cx| AppView::new(options, window, cx))
        };
        Pair {
            a: view("A", window, cx),
            b: view("B", window, cx),
        }
    });
    let (a, b) = pair.read_with(cx, |pair, _| (pair.a.clone(), pair.b.clone()));
    for view in [&a, &b] {
        view.update(cx, |view, _| {
            view.load(App::Js(Bundle::source(code.clone())))
        });
    }
    wait_for(&a, cx, "A A");
    wait_for(&b, cx, "B B");
}

/// A Rust view (`test/keys`) that binds a keystroke of its own.
mod rust_keys {
    use nsh_core::{element::Registry, prelude::*};

    /// The set the app imports `Shortcut` from.
    pub(super) fn registry() -> Registry {
        let mut registry = Registry::ui_set("test/keys");
        registry.register::<Shortcut>();
        registry
    }

    #[derive(Debug, Clone, PartialEq, Props)]
    pub(super) struct ShortcutProps {
        /// The keystroke, as `on_key` takes it.
        pub(super) keys: Prop<SharedString>,
    }

    #[derive(Debug, Clone, PartialEq, Event)]
    pub(super) enum ShortcutEvent {
        /// The keystroke was pressed.
        Fired,
    }

    /// Binds `keys` (in text fields too) and reports each press.
    #[component]
    pub(super) fn Shortcut(props: ShortcutProps, cx: Scope<ShortcutEvent>) -> impl IntoElement {
        let options = KeyOptions {
            when: nsh_core::keymap::When::Always,
            ..KeyOptions::default()
        };
        on_key_with(&props.keys.get(), options, move |_| {
            cx.emit(ShortcutEvent::Fired)
        });
        view()
    }
}

/// A field logging Escape (JS's binding), Shift+Enter (a Rust view's) and
/// Mod+T (JS's, which shows and hides the view). `view_first` shows the
/// view from the start and binds Escape once it mounted. Otherwise Escape
/// is bound before any Rust view exists.
fn js_and_rust_view(view_first: bool) -> String {
    format!(
        r#"
import {{ mount, signal, View }} from "nsh";
import {{ Input }} from "nsh/base";
import {{ keymap }} from "nsh";
import {{ Shortcut }} from "test/keys";

const VIEW_FIRST = {view_first};

function App() {{
  const fired = signal("fired");
  const shown = signal(VIEW_FIRST);
  const fire = (name: string) => fired.set(`${{fired()}} ${{name}}`);
  const escape = () => keymap.bind("escape", () => fire("escape"), {{ when: "always" }});
  keymap.bind("mod+t", () => {{ shown.set(!shown()); fire(shown() ? "shown" : "hidden"); }}, {{ when: "always" }});
  if (VIEW_FIRST) setTimeout(() => {{ escape(); fire("bound"); }}, 0); else escape();
  return (
    <View style={{{{ flex: 1 }}}}>
      <Input autoFocus value={{fired()}} style={{{{ height: 30 }}}} />
      <If when={{shown()}}>
        <Shortcut keys="shift+enter" onFired={{() => fire("shift")}} style={{{{ height: 10 }}}} />
      </If>
    </View>
  );
}}
mount(App);
"#
    )
}

fn js_and_rust_view_shortcuts_fire_together_in_either_order(cx: &mut TestAppContext) {
    crate::set_ui_sets(vec![nsh_base::registry(), rust_keys::registry()]);
    let primary = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    let sets = [rust_keys::registry().into()];

    let code = nsh_bundler::compile_module("App.tsx", &js_and_rust_view(false), &sets).unwrap();
    let (view, window) =
        cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(window, |view, _| view.load(App::Js(Bundle::source(code))));
    window.update(|w, cx| w.focus(&view.focus_handle(cx), cx));
    wait_for(&view, window, "fired");
    window.simulate_keystrokes(&format!("{primary}-t"));
    wait_for(&view, window, "fired shown");
    window.simulate_keystrokes("escape shift-enter");
    wait_for(&view, window, "fired shown escape shift");
    // The view goes, and only its binding with it.
    window.simulate_keystrokes(&format!("{primary}-t"));
    wait_for(&view, window, "fired shown escape shift hidden");
    window.simulate_keystrokes("escape");
    wait_for(&view, window, "fired shown escape shift hidden escape");

    let code = nsh_bundler::compile_module("App.tsx", &js_and_rust_view(true), &sets).unwrap();
    let (view, window) =
        cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(window, |view, _| view.load(App::Js(Bundle::source(code))));
    window.update(|w, cx| w.focus(&view.focus_handle(cx), cx));
    wait_for(&view, window, "fired bound");
    window.simulate_keystrokes("escape shift-enter");
    wait_for(&view, window, "fired bound escape shift");
    window.simulate_keystrokes(&format!("{primary}-t"));
    wait_for(&view, window, "fired bound escape shift hidden");
    window.simulate_keystrokes("escape");
    wait_for(&view, window, "fired bound escape shift hidden escape");
}

/// A pad inside 8 points of padding. A press writes where it was in the
/// pad and in the window.
mod press_point {
    use nsh_base::input;
    use nsh_core::prelude::*;

    #[component]
    pub(super) fn PressPoint() -> impl IntoElement {
        let report = signal(String::from("none"));
        view()
            .p(px(8.0))
            .child(
                view()
                    .w(px(80.0))
                    .h(px(40.0))
                    .on(EventKind::Press, move |p: &EventPayload| {
                        let EventPayload::Press(e) = p else {
                            report.set("no position".into());
                            return;
                        };
                        report.set(format!(
                            "at {:.0} {:.0} in {:.0} {:.0}",
                            e.position.x.0,
                            e.position.y.0,
                            e.page_position.x.0,
                            e.page_position.y.0
                        ));
                    }),
            )
            .child(
                input()
                    .auto_focus(true)
                    .value(move || report.get())
                    .h(px(30.0)),
            )
    }
}

/// A focused field over one that selects its text when it takes the
/// focus, 30 points high each.
mod select_on_focus {
    use nsh_base::input;
    use nsh_core::prelude::*;

    #[component]
    pub(super) fn SelectOnFocus() -> impl IntoElement {
        view()
            .child(
                input()
                    .auto_focus(true)
                    .default_value(String::from("first"))
                    .h(px(30.0)),
            )
            .child(
                input()
                    .select_text_on_focus(true)
                    .default_value(String::from("second"))
                    .h(px(30.0)),
            )
    }
}

fn a_click_that_focuses_a_field_selecting_on_focus_selects_its_text(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(test_options(), window, cx));
    view.update(cx, |view, _| {
        view.load(App::Rust(Root::of::<select_on_focus::SelectOnFocus>()))
    });
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    wait_for(&view, cx, "first");
    let (x, y) = view.read_with(cx, |view, _| view.surface().origin.get());
    let (first, second) = (
        gpui::point(gpui::px(x + 200.0), gpui::px(y + 15.0)),
        gpui::point(gpui::px(x + 200.0), gpui::px(y + 45.0)),
    );
    let none = gpui::Modifiers::default();
    // The click that focuses it selects the whole text: typing replaces it.
    cx.simulate_click(second, none);
    cx.simulate_input("x");
    wait_for(&view, cx, "x");
    // A click in the focused field places the caret (after the text).
    cx.simulate_click(second, none);
    cx.simulate_input("y");
    wait_for(&view, cx, "xy");
    // A Shift-click that focuses it extends the selection it kept (the
    // caret, at its end) instead.
    cx.simulate_click(first, none);
    wait_for(&view, cx, "first");
    cx.simulate_click(second, gpui::Modifiers::shift());
    cx.simulate_input("z");
    wait_for(&view, cx, "xyz");
}

/// A key press turns GPUI's input modality to keyboard, under which no hitbox
/// counts as hovered, and a file drag's events do not turn it back: the drop
/// must still reach the view under the pointer (#3459).
fn files_dropped_after_a_key_press_still_reach_the_view_under_them(cx: &mut TestAppContext) {
    let source = r#"
import { mount, signal, View } from "nsh";
import { Input } from "nsh/base";
const log = signal<string[]>([]);
const add = (entry: string) => log.set([...log(), entry]);
mount(() => <View style={{ flex: 1 }}>
  <View
    onFileDragEnter={() => add("enter")}
    onFileDragLeave={() => add("leave")}
    onFileDrop={(e) => add("drop " + e.uris.join(";"))}
    style={{ height: 100 }}
  />
  <Input autoFocus readonly value={log().join(", ") || "none"} style={{ height: 30 }} />
</View>);
"#;
    let code = nsh_bundler::compile_module("App.tsx", source, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| view.load(App::Js(Bundle::source(code))));
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    wait_for(&view, cx, "none");
    let origin = view.read_with(cx, |view, _| view.surface().origin.get());
    let at = gpui::point(gpui::px(origin.0 + 10.0), gpui::px(origin.1 + 50.0));
    // The pointer rests over the destination, then a key is pressed.
    cx.simulate_mouse_move(at, None, gpui::Modifiers::default());
    cx.simulate_keystrokes("right");
    let send = |cx: &mut VisualTestContext, event: gpui::FileDropEvent| {
        cx.update(|window, cx| {
            window.dispatch_event(gpui::PlatformInput::FileDrop(event), cx);
        });
        cx.run_until_parked();
    };
    let paths = gpui::ExternalPaths(
        vec![std::path::PathBuf::from(crate::file_drop::test_path(
            "k.txt",
        ))]
        .into(),
    );
    send(
        cx,
        gpui::FileDropEvent::Entered {
            position: at,
            paths,
        },
    );
    send(cx, gpui::FileDropEvent::Pending { position: at });
    wait_for(&view, cx, "enter");
    send(cx, gpui::FileDropEvent::Submit { position: at });
    let dropped = crate::file_drop::test_url("k.txt");
    wait_for(&view, cx, &format!("enter, drop {dropped}, leave"));
}

fn files_dropped_from_outside_reach_the_view_under_them(cx: &mut TestAppContext) {
    let source = r#"
import { mount, signal, View } from "nsh";
import { Input } from "nsh/base";
const log = signal<string[]>([]);
const add = (entry: string) => log.set([...log(), entry]);
mount(() => <View style={{ flex: 1 }}>
  <View
    onFileDragEnter={(e) => add("enter outer " + e.uris.join(";"))}
    onFileDragLeave={() => add("leave outer")}
    onFileDrop={(e) => add("drop outer " + e.uris.join(";"))}
    style={{ height: 100 }}
  >
    <View
      onFileDragEnter={(e) => add("enter inner " + e.uris.join(";"))}
      onFileDragLeave={() => add("leave inner")}
      onFileDrop={(e) => add("drop inner " + e.uris.join(";"))}
      style={{ height: 40 }}
    />
  </View>
  <View style={{ height: 100 }} />
  <Input autoFocus readonly value={log().join(", ") || "none"} style={{ height: 30 }} />
</View>);
"#;
    let code = nsh_bundler::compile_module("App.tsx", source, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| view.load(App::Js(Bundle::source(code))));
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    wait_for(&view, cx, "none");
    let origin = view.read_with(cx, |view, _| view.surface().origin.get());
    let at = |y: f32| gpui::point(gpui::px(origin.0 + 10.0), gpui::px(origin.1 + y));
    let send = |cx: &mut VisualTestContext, event: gpui::FileDropEvent| {
        cx.update(|window, cx| {
            window.dispatch_event(gpui::PlatformInput::FileDrop(event), cx);
        });
        cx.run_until_parked();
    };
    let enter = |cx: &mut VisualTestContext, y: f32, paths: &[String]| {
        let paths = gpui::ExternalPaths(paths.iter().map(std::path::PathBuf::from).collect());
        send(
            cx,
            gpui::FileDropEvent::Entered {
                position: at(y),
                paths,
            },
        );
        // The platform's next report, once the drag's frame has laid the
        // drop layer over the surface.
        send(cx, gpui::FileDropEvent::Pending { position: at(y) });
    };
    // The innermost listener under the drag is the destination; moving
    // leaves it for the next one, and the drop goes there, without the
    // relative path.
    let dropped = crate::file_drop::test_url("a%20b.txt");
    let second = crate::file_drop::test_url("c.txt");
    let final_file = crate::file_drop::test_url("e.txt");
    enter(
        cx,
        20.0,
        &[crate::file_drop::test_path("a b.txt"), "b.txt".into()],
    );
    wait_for(&view, cx, &format!("enter inner {dropped}"));
    send(cx, gpui::FileDropEvent::Pending { position: at(70.0) });
    wait_for(
        &view,
        cx,
        &format!("enter inner {dropped}, leave inner, enter outer {dropped}"),
    );
    send(cx, gpui::FileDropEvent::Submit { position: at(70.0) });
    wait_for(
        &view,
        cx,
        &format!(
            "enter inner {dropped}, leave inner, enter outer {dropped}, drop outer {dropped}, leave outer"
        ),
    );
    // Leaving the window leaves the destination.
    enter(cx, 20.0, &[crate::file_drop::test_path("c.txt")]);
    send(cx, gpui::FileDropEvent::Exited);
    wait_for(
        &view,
        cx,
        &format!(
            "enter inner {dropped}, leave inner, enter outer {dropped}, drop outer {dropped}, leave outer, \
             enter inner {second}, leave inner"
        ),
    );
    // Where no view listens, the drop goes nowhere.
    enter(cx, 150.0, &[crate::file_drop::test_path("d.txt")]);
    send(
        cx,
        gpui::FileDropEvent::Submit {
            position: at(150.0),
        },
    );
    wait_for(
        &view,
        cx,
        &format!(
            "enter inner {dropped}, leave inner, enter outer {dropped}, drop outer {dropped}, leave outer, \
             enter inner {second}, leave inner"
        ),
    );
    // A drag that ended schedules one clear of its destination, however
    // often the window redraws before the clear runs.
    enter(cx, 20.0, &[crate::file_drop::test_path("e.txt")]);
    wait_for(
        &view,
        cx,
        &format!(
            "enter inner {dropped}, leave inner, enter outer {dropped}, drop outer {dropped}, leave outer, \
             enter inner {second}, leave inner, enter inner {final_file}"
        ),
    );
    view.update(cx, |view, cx| {
        let surface = view.surface();
        assert!(crate::file_drop::take_needs_clear(surface));
        assert!(!crate::file_drop::take_needs_clear(surface));
        crate::file_drop::clear(surface);
        assert!(!crate::file_drop::take_needs_clear(surface));
        crate::rt::flush(cx);
    });
    send(cx, gpui::FileDropEvent::Exited);
    wait_for(
        &view,
        cx,
        &format!(
            "enter inner {dropped}, leave inner, enter outer {dropped}, drop outer {dropped}, leave outer, \
             enter inner {second}, leave inner, enter inner {final_file}, leave inner"
        ),
    );
}

fn presses_carry_where_the_pointer_was(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(test_options(), window, cx));
    view.update(cx, |view, _| {
        view.load(App::Rust(Root::of::<press_point::PressPoint>()))
    });
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    wait_for(&view, cx, "none");
    cx.simulate_click(
        gpui::point(gpui::px(18.0), gpui::px(20.0)),
        gpui::Modifiers::default(),
    );
    wait_for(&view, cx, "at 10 12 in 18 20");
}

/// Runs the window until the engine has run everything sent to it so far
/// and the window has applied the batches that made.
#[track_caller]
fn flush_engine(view: &Entity<AppView>, cx: &mut VisualTestContext) {
    let (done, flushed) = std::sync::mpsc::channel();
    view.read_with(cx, |view, _| {
        view.surface().control(|control| {
            control.flush(move |_| {
                let _ = done.send(());
            });
        });
    });
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if flushed.try_recv().is_ok() {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the engine never flushed"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    cx.run_until_parked();
}

/// Runs the window until the focused field's text satisfies `done`, and
/// returns it.
#[track_caller]
fn wait_until(
    view: &Entity<AppView>,
    cx: &mut VisualTestContext,
    done: impl Fn(&str) -> bool,
) -> String {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        let now = field_text(view, cx).unwrap_or_default();
        if done(&now) {
            return now;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the field reads {now:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A view the window's root holds, as an embedding app's frame does.
struct Framed(Entity<AppView>);

impl gpui::Render for Framed {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        use gpui::ParentElement as _;
        div().size_full().child(self.0.clone())
    }
}

fn the_quit_shortcut_asks_the_app_without_quitting(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module(
        "App.tsx",
        r#"
import { mount, signal } from "nsh";
import { Input } from "nsh/base";
import { Application } from "nsh/desktop";

function App() {
    const status = signal("waiting");
    Application.on("quitRequest", () => status.set("quit requested"));
    return <Input autoFocus value={status()} style={{ height: 30 }} />;
}
mount(App);
"#,
        &[],
    )
    .unwrap();
    let (view, cx) = owned_view(cx, inline_options(), code, |_| {});
    wait_for(&view, cx, "waiting");
    flush_engine(&view, cx);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-q"
    } else {
        "ctrl-q"
    });
    wait_for(&view, cx, "quit requested");
}

/// Opens a window whose root holds an [`AppView`] that owns the window,
/// running `code`, with the keyboard in the view.
fn owned_view(
    cx: &mut TestAppContext,
    options: AppOptions,
    code: String,
    setup: impl FnOnce(&AppView),
) -> (Entity<AppView>, &mut VisualTestContext) {
    use gpui::AppContext as _;
    let (framed, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| {
            let view = AppView::new(options, window, cx);
            view.own_window(window, cx);
            view
        });
        Framed(view)
    });
    let view = framed.read_with(cx, |framed, _| framed.0.clone());
    view.update(cx, |view, _| {
        setup(view);
        view.load(App::Js(Bundle::source(code)));
    });
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    (view, cx)
}

/// Runs the window until `done` holds.
fn wait_until_window(
    cx: &mut VisualTestContext,
    what: &str,
    done: impl Fn(&mut VisualTestContext) -> bool,
) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The height available below the title bar, before the menu bar.
fn height_below_title_bar(cx: &mut VisualTestContext) -> f32 {
    let full = cx.update(|window, _| f32::from(window.viewport_size().height));
    // Windows draws a 32-point caption inside the viewport; Linux's
    // window manager draws its decorations outside it.
    full - if cfg!(windows) { 32.0 } else { 0.0 }
}

/// A field that reads the app's height (`h <points>`, the window less the
/// chrome around the app) and ` new` once New was chosen, under a title
/// and an application menu: File with New, Quit (the `quit` role, with a
/// shortcut of its own) and Close (the `close` role).
const OWNED_WINDOW: &str = r#"
import { mount, signal, View } from "nsh";
import { Input } from "nsh/base";
import { Menu, currentWindow } from "nsh/desktop";

function App() {
  const height = signal(-1);
  const chosen = signal("");
  currentWindow().set({ title: "Owned" });
  Menu.setApplicationMenu([
    {
      label: "File",
      submenu: [
        { label: "New", shortcut: "mod+shift+n", onSelect: () => chosen.set(" new") },
        { label: "Quit", role: "quit", shortcut: "mod+shift+q" },
        { label: "Close", role: "close", shortcut: "mod+shift+w" },
      ],
    },
  ]);
  return (
    <View style={{ flex: 1 }} onLayout={({ bounds }) => height.set(Math.round(bounds.size.height))}>
      <Input autoFocus value={`h ${height()}${chosen()}`} style={{ height: 30 }} />
    </View>
  );
}
mount(App);
"#;

/// The app's height the field reads, once the app is laid out at the
/// height its surface is drawn at. The engine lays the app out first at
/// the surface's height before the app's first batch, which brings the
/// menu bar that makes the surface shorter: the field reads that first
/// height until the engine lays the app out again.
fn app_height(view: &Entity<AppView>, cx: &mut VisualTestContext) -> f32 {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        let read = field_text(view, cx)
            .as_deref()
            .and_then(|t| t.strip_prefix("h "))
            .and_then(|t| t.split(' ').next()?.parse::<f32>().ok());
        let drawn = view.read_with(cx, |view, _| {
            view.surface().root.state().frame.size.height.0.round()
        });
        if read == Some(drawn) {
            return drawn;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the field reads the height {read:?}, the surface is {drawn} tall"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn an_embedded_view_that_owns_its_window_sets_its_title_and_menu(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module("App.tsx", OWNED_WINDOW, &[]).unwrap();
    let (view, cx) = owned_view(cx, test_options(), code, |_| {});
    wait_until_window(cx, "the app's title on the window", |cx| {
        cx.window_title().as_deref() == Some("Owned")
    });
    if cfg!(target_os = "linux") {
        // The menu bar is drawn above the app, 28 points tall.
        let window = height_below_title_bar(cx);
        wait_until(&view, cx, |t| t == format!("h {}", window - 28.0));
    }
}

fn quit_and_close_requests_go_to_the_handler_instead_of_acting(cx: &mut TestAppContext) {
    use crate::CloseRequest::{Close, Quit};
    let code = nsh_bundler::compile_module("App.tsx", OWNED_WINDOW, &[]).unwrap();
    let asked = Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = asked.clone();
    let (view, cx) = owned_view(cx, inline_options(), code, move |view| {
        view.on_close_request(move |request, _, _| log.borrow_mut().push(request))
    });
    app_height(&view, cx);
    let primary = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    let mut expected = Vec::new();
    for (keys, request) in [
        // The reserved quit key, Ctrl+W, and the menu's roles by their
        // shortcuts.
        (format!("{primary}-q"), Quit),
        (format!("{primary}-w"), Close),
        (format!("shift-{primary}-q"), Quit),
        (format!("shift-{primary}-w"), Close),
    ] {
        cx.simulate_keystrokes(&keys);
        expected.push(request);
        wait_until_window(cx, &format!("{keys} asks {request:?}"), |_| {
            *asked.borrow() == expected
        });
    }
    // The window's close button: the window stays.
    assert!(!cx.simulate_close(), "the close button closed the window");
    expected.push(Close);
    wait_until_window(cx, "the close button asks Close", |_| {
        *asked.borrow() == expected
    });
    // Still open, still running: the menu's other items work.
    let height = app_height(&view, cx);
    cx.simulate_keystrokes(&format!("shift-{primary}-n"));
    wait_for(&view, cx, &format!("h {height} new"));
}

/// The app's height under an auto-hidden menu bar (and ` new` once File
/// > New was chosen).
const AUTO_HIDDEN_BAR: &str = r#"
import { mount, signal, View } from "nsh";
import { Input } from "nsh/base";
import { Menu } from "nsh/desktop";

function App() {
  const height = signal(-1);
  const chosen = signal("");
  Menu.setMenuBar("autoHide");
  Menu.setApplicationMenu([
    { label: "File", submenu: [{ label: "New", onSelect: () => chosen.set(" new") }] },
  ]);
  return (
    <View style={{ flex: 1 }} onLayout={({ bounds }) => height.set(Math.round(bounds.size.height))}>
      <Input autoFocus value={`h ${height()}${chosen()}`} style={{ height: 30 }} />
    </View>
  );
}
mount(App);
"#;

fn an_auto_hidden_menu_bar_shows_on_alt_alone_and_while_a_menu_is_open(cx: &mut TestAppContext) {
    // macOS's menu bar is the system's.
    if !cfg!(target_os = "linux") && !cfg!(windows) {
        return;
    }
    let code = nsh_bundler::compile_module("App.tsx", AUTO_HIDDEN_BAR, &[]).unwrap();
    let (view, cx) = owned_view(cx, inline_options(), code, |_| {});
    let full = height_below_title_bar(cx);
    let (hidden, shown) = (format!("h {full}"), format!("h {}", full - 28.0));
    wait_for(&view, cx, &hidden);
    let alt_alone = |cx: &mut VisualTestContext| {
        cx.simulate_modifiers_change(gpui::Modifiers::alt());
        cx.simulate_modifiers_change(gpui::Modifiers::none());
    };
    alt_alone(cx);
    wait_for(&view, cx, &shown);
    alt_alone(cx);
    wait_for(&view, cx, &hidden);
    // Alt with a key or another modifier is a shortcut: Alt + F opens File
    // (the bar shows while it is open), and the bar hides again as it
    // closes.
    cx.simulate_modifiers_change(gpui::Modifiers::alt());
    cx.simulate_keystrokes("alt-f");
    cx.simulate_modifiers_change(gpui::Modifiers::none());
    wait_for(&view, cx, &shown);
    cx.simulate_keystrokes("escape");
    wait_for(&view, cx, &hidden);
    cx.simulate_modifiers_change(gpui::Modifiers::alt());
    cx.simulate_modifiers_change(gpui::Modifiers {
        alt: true,
        shift: true,
        ..Default::default()
    });
    cx.simulate_modifiers_change(gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        field_text(&view, cx),
        Some(hidden.clone()),
        "Alt + Shift showed the bar"
    );
    // F10 opens the first menu; Return chooses its first item, and the bar
    // hides again.
    cx.simulate_keystrokes("f10");
    wait_for(&view, cx, &shown);
    cx.simulate_keystrokes("enter");
    wait_for(&view, cx, &format!("{hidden} new"));
}

/// Two images from two asset directories: each reports its size, or why
/// it did not load.
const TWO_ASSET_ROOTS: &str = r#"
import { mount, signal, View } from "nsh";
import { Input } from "nsh/base";
import { Image } from "nsh";

function App() {
  const text = signal("waiting");
  const seen: string[] = [];
  const report = (name: string, what: string) => {
    seen.push(`${name} ${what}`);
    if (seen.length === 2) text.set(seen.sort().join("|"));
  };
  return (
    <View style={{ flex: 1 }}>
      <Image
        src="asset:/app.png"
        onLoad={({ size }) => report("app", `${size.width}x${size.height}`)}
        onError={(e) => report("app", e.message)}
        style={{ width: 10, height: 10 }}
      />
      <Image
        src="asset:/bytes/cover.png"
        onLoad={({ size }) => report("cover", `${size.width}x${size.height}`)}
        onError={(e) => report("cover", e.message)}
        style={{ width: 10, height: 10 }}
      />
      <Input autoFocus value={text()} onChange={({ value }) => text.set(value)} style={{ height: 30 }} />
    </View>
  );
}
mount(App);
"#;

fn asset_uris_resolve_in_the_first_directory_that_has_the_file(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("nsh-asset-roots-{}", std::process::id()));
    let (app, archive) = (root.join("app"), root.join("archive"));
    std::fs::create_dir_all(archive.join("bytes")).unwrap();
    std::fs::create_dir_all(&app).unwrap();
    let png = |path: std::path::PathBuf, w: u32, h: u32| {
        image::RgbaImage::new(w, h).save(path).unwrap();
    };
    png(app.join("app.png"), 2, 3);
    png(archive.join("bytes/cover.png"), 4, 5);
    // The archive's own `app.png` is not the one shown: the app's comes
    // first.
    png(archive.join("app.png"), 7, 7);
    let code = nsh_bundler::compile_module("App.tsx", TWO_ASSET_ROOTS, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| {
        view.set_asset_base(Some(crate::AssetBase::Directories(vec![app, archive])));
        view.load(App::Js(Bundle::source(code)));
    });
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    let report = wait_until(&view, cx, |t| t.contains('|'));
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(report, "app 2x3|cover 4x5");
}

/// A box drawn in the token `primary` and a focused field showing `LABEL`
/// and the tokens `primary` and `secondary` of the app's own theme
/// (`setTheme`) as the app reads them.
const THEMED_FIELD: &str = r##"
import { mount, setTheme, token, View } from "nsh";
import { Input } from "nsh/base";

setTheme({ cssVars: { light: { primary: "#111111", secondary: "#222222" } } });
mount(() => (
  <View style={{ flex: 1 }}>
    <View class="h-10 w-10 bg-primary" />
    <Input autoFocus value={`LABEL ${token("primary")} ${token("secondary")}`} style={{ height: 30 }} />
  </View>
));
"##;

/// Runs the window, with no input, until its last drawn frame has a quad
/// filled with `rgb` (`0xRRGGBB`).
fn wait_until_painted(cx: &mut VisualTestContext, rgb: u32) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        let painted = cx.update(|window, _| {
            window.painted_quads().iter().any(|quad| {
                quad.background.as_solid().is_some_and(|color| {
                    let c = gpui::Rgba::from(color);
                    let channel = |v: f32, shift: u32| ((v * 255.0).round() as u32) << shift;
                    channel(c.r, 16) | channel(c.g, 8) | channel(c.b, 0) == rgb && c.a == 1.0
                })
            })
        });
        if painted {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no quad of #{rgb:06x} drawn"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn the_host_s_theme_overrides_win_over_the_app_s_tokens_they_name(cx: &mut TestAppContext) {
    let code = |label| {
        nsh_bundler::compile_module("App.tsx", &THEMED_FIELD.replace("LABEL", label), &[]).unwrap()
    };
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| {
        view.load(App::Js(Bundle::source(code("first"))))
    });
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    wait_for(&view, cx, "first #111111ff #222222ff");
    wait_until_painted(cx, 0x111111);
    // Given to the running app, they are drawn with no input.
    view.update(cx, |view, cx| {
        view.set_theme_overrides(
            Some(r##"{ "cssVars": { "light": { "primary": "#ff0000" } } }"##),
            cx,
        )
        .unwrap();
    });
    wait_until_painted(cx, 0xff0000);
    wait_for(&view, cx, "first #ff0000ff #222222ff");
    // A file that does not parse changes nothing.
    view.update(cx, |view, cx| {
        assert!(view.set_theme_overrides(Some("{"), cx).is_err());
    });
    // An app loaded again starts with them.
    view.update(cx, |view, _| {
        view.load(App::Js(Bundle::source(code("again"))))
    });
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    wait_for(&view, cx, "again #ff0000ff #222222ff");
    wait_until_painted(cx, 0xff0000);
    view.update(cx, |view, cx| view.set_theme_overrides(None, cx).unwrap());
    wait_until_painted(cx, 0x111111);
    wait_for(&view, cx, "again #111111ff #222222ff");
}

fn releasing_shift_before_alt_keeps_the_auto_hidden_menu_bar_hidden(cx: &mut TestAppContext) {
    if !cfg!(target_os = "linux") && !cfg!(windows) {
        return;
    }
    let code = nsh_bundler::compile_module("App.tsx", AUTO_HIDDEN_BAR, &[]).unwrap();
    let (view, cx) = owned_view(cx, inline_options(), code, |_| {});
    let full = height_below_title_bar(cx);
    wait_for(&view, cx, &format!("h {full}"));
    for shift_first in [false, true] {
        cx.simulate_modifiers_change(if shift_first {
            gpui::Modifiers {
                shift: true,
                ..Default::default()
            }
        } else {
            gpui::Modifiers::alt()
        });
        cx.simulate_modifiers_change(gpui::Modifiers {
            alt: true,
            shift: true,
            ..Default::default()
        });
        cx.simulate_modifiers_change(gpui::Modifiers::alt());
        cx.simulate_modifiers_change(gpui::Modifiers::none());
        cx.run_until_parked();
        let height = view.read_with(cx, |view, _| view.surface().size().1);
        assert_eq!(
            height, full,
            "Alt+Shift showed the bar after Shift was released first (shift_first={shift_first})"
        );
    }
}

const MENU_OVER_FIELD: &str = r#"
import { mount, signal, View } from "nsh";
import { Input } from "nsh/base";
import { Menu } from "nsh/desktop";

function App() {
  const text = signal("abcd");
  const chose = (name: string) => () => text.set(`${text()} ${name}`);
  Menu.setApplicationMenu([
    {
      label: "Edit",
      submenu: [
        { label: "Revert", shortcut: "mod+z", when: "auto", onSelect: chose("revert") },
        { label: "Redo app", shortcut: "mod+y", when: "auto", onSelect: chose("app-redo") },
        { label: "Remove", shortcut: "delete", when: "auto", onSelect: chose("remove") },
        { label: "Send", shortcut: "mod+enter", when: "auto", onSelect: chose("send") },
        { label: "Purge", shortcut: "shift+delete", onSelect: chose("purge") },
      ],
    },
  ]);
  return (
    <View style={{ flex: 1 }}>
      <Input
        autoFocus
        submitBehavior="submit"
        value={text()}
        onChange={({ value }) => text.set(value)}
        style={{ height: 30 }}
      />
    </View>
  );
}
mount(App);
"#;

fn menu_shortcuts_leave_a_focused_field_the_keys_it_uses(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module("App.tsx", MENU_OVER_FIELD, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let view = AppView::new(inline_options(), window, cx);
        let title = window.window_title();
        crate::chrome::set_standalone(view.surface(), &title, window.window_handle());
        crate::system::own_window(view.surface());
        view
    });
    view.update(cx, |view, _| view.load(App::Js(Bundle::source(code))));
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    let primary = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    wait_for(&view, cx, "abcd");
    cx.simulate_keystrokes("end");
    cx.simulate_input("e");
    wait_for(&view, cx, "abcde");
    cx.simulate_keystrokes(&format!("{primary}-z"));
    wait_for(&view, cx, "abcd");
    cx.simulate_keystrokes(&format!("{primary}-y"));
    wait_for(&view, cx, "abcde");
    cx.simulate_keystrokes(&format!("{primary}-z"));
    wait_for(&view, cx, "abcd");
    cx.simulate_keystrokes("home delete");
    wait_for(&view, cx, "bcd");
    cx.simulate_keystrokes(&format!("{primary}-enter"));
    cx.run_until_parked();
    cx.simulate_keystrokes("shift-delete");
    wait_for(&view, cx, "bcd purge");
    cx.simulate_keystrokes("escape");
    wait_until_blurred(&view, cx);
    cx.simulate_keystrokes(&format!("{primary}-z {primary}-y delete {primary}-enter"));
    cx.run_until_parked();
    let (x, y) = view.read_with(cx, |view, _| view.surface().origin.get());
    cx.simulate_click(
        gpui::point(gpui::px(x + 20.0), gpui::px(y + 15.0)),
        gpui::Modifiers::default(),
    );
    wait_for(&view, cx, "bcd purge revert app-redo remove send");
}

fn wait_until_blurred(view: &Entity<AppView>, cx: &mut VisualTestContext) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if field_text(view, cx).is_none() {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the field still has focus"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A pressable strip over a focused field that shows what each press
/// carried: the field reads the modifier keys and click count of the last
/// press.
const PRESS_MODIFIERS: &str = r#"
import { mount, signal, View } from "nsh";
import { Input } from "nsh/base";

function App() {
  const text = signal("none");
  return (
    <View style={{ flex: 1 }}>
      <View
        focusable={false}
        onPress={(e) =>
          text.set(
            e
              ? `ctrl ${e.modifiers.control} shift ${e.modifiers.shift} alt ${e.modifiers.alt} meta ${e.modifiers.platform} clicks ${e.clickCount}`
              : "no event",
          )
        }
        style={{ height: 40 }}
      />
      <Input autoFocus value={text()} onChange={({ value }) => text.set(value)} style={{ height: 30 }} />
    </View>
  );
}
mount(App);
"#;

fn presses_carry_the_modifier_keys_and_click_count(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module("App.tsx", PRESS_MODIFIERS, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| view.load(App::Js(Bundle::source(code))));
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    wait_for(&view, cx, "none");
    let strip = gpui::point(gpui::px(20.0), gpui::px(20.0));
    cx.simulate_click(strip, gpui::Modifiers::control());
    wait_for(
        &view,
        cx,
        "ctrl true shift false alt false meta false clicks 1",
    );
    // A double click is two presses, the second counted as such.
    click(cx, strip, 1);
    click(cx, strip, 2);
    wait_for(
        &view,
        cx,
        "ctrl false shift false alt false meta false clicks 2",
    );
}

/// A pad 100 × 40 at (10, 10) over a focused field that shows the pad's
/// last `onMouseEnter`, `onMouseMove` and `onMouseLeave`: where the mouse
/// was in the pad and the window, the button held and Shift.
const MOUSE_EVENTS: &str = r#"
import { mount, signal, View } from "nsh";
import { Input } from "nsh/base";

const show = (name, e) =>
  `${name} ${Math.round(e.position.x)} ${Math.round(e.position.y)} in ${Math.round(e.pagePosition.x)} ${Math.round(e.pagePosition.y)} ${e.pressedButton} ${e.modifiers.shift}`;

function App() {
  const enter = signal("-");
  const move = signal("-");
  const leave = signal("-");
  return (
    <View style={{ flex: 1 }}>
      <View
        onMouseEnter={(e) => enter.set(show("enter", e))}
        onMouseMove={(e) => move.set(show("move", e))}
        onMouseLeave={(e) => leave.set(show("leave", e))}
        style={{ marginLeft: 10, marginTop: 10, width: 100, height: 40 }}
      />
      <Input autoFocus value={`${enter()} | ${move()} | ${leave()}`} style={{ height: 30 }} />
    </View>
  );
}
mount(App);
"#;

fn mouse_events_carry_the_position_button_and_modifiers(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module("App.tsx", MOUSE_EVENTS, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| view.load(App::Js(Bundle::source(code))));
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    wait_for(&view, cx, "- | - | -");
    let none = gpui::Modifiers::default();
    // The move that brings the mouse in enters the pad and moves over it.
    cx.simulate_mouse_move(gpui::point(gpui::px(30.0), gpui::px(25.0)), None, none);
    wait_for(
        &view,
        cx,
        "enter 20 15 in 30 25 null false | move 20 15 in 30 25 null false | -",
    );
    // Moves with a button down are moves too, with the button.
    cx.simulate_mouse_move(
        gpui::point(gpui::px(40.0), gpui::px(30.0)),
        gpui::MouseButton::Left,
        none,
    );
    wait_for(
        &view,
        cx,
        "enter 20 15 in 30 25 null false | move 30 20 in 40 30 left false | -",
    );
    cx.simulate_mouse_move(gpui::point(gpui::px(50.0), gpui::px(30.0)), None, none);
    wait_for(
        &view,
        cx,
        "enter 20 15 in 30 25 null false | move 40 20 in 50 30 null false | -",
    );
    // A modifier key changing while the mouse rests is a move where it is.
    cx.simulate_modifiers_change(gpui::Modifiers::shift());
    wait_for(
        &view,
        cx,
        "enter 20 15 in 30 25 null false | move 40 20 in 50 30 null true | -",
    );
    cx.simulate_modifiers_change(none);
    cx.simulate_mouse_move(gpui::point(gpui::px(120.0), gpui::px(30.0)), None, none);
    wait_for(
        &view,
        cx,
        "enter 20 15 in 30 25 null false | move 40 20 in 50 30 null false | leave 110 20 in 120 30 null false",
    );
}

/// A row of 40 × 20 boxes from the window's corner, one per CSS cursor
/// keyword (#4535), over a focused field that shows `ready`.
const CURSORS: &str = r#"
import { mount, View } from "nsh";
import { Input } from "nsh/base";

const cursors = [
  "default", "pointer", "text", "crosshair", "not-allowed", "col-resize", "row-resize",
  "n-resize", "e-resize", "s-resize", "w-resize", "ns-resize", "ew-resize",
  "ne-resize", "nw-resize", "se-resize", "sw-resize", "nesw-resize", "nwse-resize",
];

function App() {
  return (
    <View style={{ flex: 1 }}>
      <View style={{ flexDirection: "row", height: 20 }}>
        {cursors.map((c) => <View style={{ width: 40, height: 20, cursor: c as any }} />)}
      </View>
      <Input autoFocus value="ready" style={{ height: 30 }} />
    </View>
  );
}
mount(App);
"#;

/// The cursor GPUI shows where the mouse is: each box's own, as GPUI's
/// cursor styles (the shapes the platforms draw for them), and the arrow
/// past the boxes.
fn the_cursor_follows_the_view_under_the_mouse(cx: &mut TestAppContext) {
    use gpui::CursorStyle as S;
    let code = nsh_bundler::compile_module("App.tsx", CURSORS, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| view.load(App::Js(Bundle::source(code))));
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    wait_for(&view, cx, "ready");
    let id = cx.update(|window, _| window.window_handle().window_id().as_u64());
    let mut cursor_at = |x: f32, y: f32| -> Option<S> {
        cx.simulate_mouse_move(
            gpui::point(gpui::px(x), gpui::px(y)),
            None,
            Default::default(),
        );
        cx.run_until_parked();
        let state = std::ops::DerefMut::deref_mut(cx).update(|cx: &mut GpuiApp| cx.debug_state());
        let window = state["windows"]
            .as_array()
            .and_then(|w| w.iter().find(|w| w["id"].as_u64() == Some(id)))
            .expect("the window's state");
        serde_json::from_value(window["cursor_style"].clone()).unwrap()
    };
    let expected = [
        S::Arrow,
        S::PointingHand,
        S::IBeam,
        S::Crosshair,
        S::OperationNotAllowed,
        S::ResizeColumn,
        S::ResizeRow,
        S::ResizeUp,
        S::ResizeRight,
        S::ResizeDown,
        S::ResizeLeft,
        S::ResizeUpDown,
        S::ResizeLeftRight,
        // GPUI has no single-arrow diagonal cursors.
        S::ResizeUpRightDownLeft,
        S::ResizeUpLeftDownRight,
        S::ResizeUpLeftDownRight,
        S::ResizeUpRightDownLeft,
        S::ResizeUpRightDownLeft,
        S::ResizeUpLeftDownRight,
    ];
    let shown: Vec<_> = (0..expected.len())
        .map(|i| cursor_at(i as f32 * 40.0 + 20.0, 10.0))
        .collect();
    assert_eq!(shown, expected.map(Some));
    assert_eq!(cursor_at(900.0, 10.0), Some(S::Arrow));
}

/// Pad A at (10, 10), 100 × 40, replaced by pad B in the same place when
/// the mouse enters it, over a focused field that logs the pads' enters
/// and leaves. Each pad's handlers hold its view through its ref: a cycle,
/// so a removed pad outlives its removal until a collection.
const HOVER_REMOVED: &str = r#"
import { mount, signal, View } from "nsh";
import { Input } from "nsh/base";

function Pad(props: { name: string; note: (s: string) => void; onEnter?: () => void }) {
  let view: unknown;
  return (
    <View
      ref={(node) => (view = node)}
      onMouseEnter={() => {
        props.note(`enter ${props.name}`);
        props.onEnter?.();
      }}
      onMouseLeave={() => view && props.note(`leave ${props.name}`)}
      style={{ marginLeft: 10, marginTop: 10, width: 100, height: 40 }}
    />
  );
}

function App() {
  const open = signal("a");
  const log = signal("");
  const note = (s: string) => log.set(`${log()}|${s}`);
  return (
    <View style={{ flex: 1 }}>
      <If when={open() === "a"}>
        <Pad name="a" note={note} onEnter={() => open.set("b")} />
      </If>
      <If when={open() === "b"}>
        <Pad name="b" note={note} />
      </If>
      <Input autoFocus value={`${open()}:${log()}`} style={{ height: 30 }} />
    </View>
  );
}
mount(App);
"#;

fn a_view_removed_under_the_mouse_hears_no_leave(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module("App.tsx", HOVER_REMOVED, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| view.load(App::Js(Bundle::source(code))));
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    wait_for(&view, cx, "a:");
    let none = gpui::Modifiers::default();
    // Entering A removes it: B, now under the still mouse, is entered, and
    // A, gone, hears no leave then or on the next move.
    cx.simulate_mouse_move(gpui::point(gpui::px(30.0), gpui::px(25.0)), None, none);
    wait_for(&view, cx, "b:|enter a|enter b");
    cx.simulate_mouse_move(gpui::point(gpui::px(120.0), gpui::px(30.0)), None, none);
    wait_for(&view, cx, "b:|enter a|enter b|leave b");
}

/// A left click at `position` that is click `count` of a series.
fn click(cx: &mut VisualTestContext, position: gpui::Point<gpui::Pixels>, count: usize) {
    let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_event(gpui::MouseDownEvent {
        position,
        button,
        modifiers,
        click_count: count,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position,
        button,
        modifiers,
        click_count: count,
    });
}

fn the_app_s_state_follows_its_window_s_activation_and_visibility(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module("App.tsx", LIFECYCLE_FIELD, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| view.load(App::Js(Bundle::source(code))));
    cx.update(|window, cx| {
        window.activate_window();
        window.focus(&view.focus_handle(cx), cx);
    });
    wait_for(&view, cx, "active");
    cx.deactivate_window();
    wait_for(&view, cx, "inactive");
    cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    wait_for(&view, cx, "background");
    cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    wait_for(&view, cx, "inactive");
    cx.update(|window, _| window.activate_window());
    wait_for(&view, cx, "active");
}

/// A window the app sizes at start, and resizes from the menu.
const SIZED_WINDOW: &str = r#"
import { mount, View } from "nsh";
import { Input } from "nsh/base";
import { Menu, currentWindow } from "nsh/desktop";

function App() {
  const win = currentWindow();
  win.setBounds({ size: { width: 640, height: 480 } });
  Menu.setApplicationMenu([
    {
      label: "View",
      submenu: [
        { label: "Narrow", shortcut: "mod+shift+n", onSelect: () => win.setBounds({ size: { width: 500 } }) },
        {
          label: "Both",
          shortcut: "mod+shift+b",
          onSelect: () => {
            win.setBounds({ size: { width: 600 } });
            win.setBounds({ size: { height: 400 } });
          },
        },
      ],
    },
  ]);
  return (
    <View style={{ flex: 1 }}>
      <Input autoFocus value="sized" style={{ height: 30 }} />
    </View>
  );
}
mount(App);
"#;

fn set_bounds_sizes_the_window_and_keeps_the_size_it_leaves_out(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module("App.tsx", SIZED_WINDOW, &[]).unwrap();
    let (view, cx) = owned_view(cx, test_options(), code, |_| {});
    wait_for(&view, cx, "sized");
    let size = |cx: &mut VisualTestContext| {
        cx.update(|window, _| {
            let size = window.bounds().size;
            (f32::from(size.width), f32::from(size.height))
        })
    };
    wait_until_window(cx, "the window at 640x480", |cx| size(cx) == (640.0, 480.0));
    let primary = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    cx.simulate_keystrokes(&format!("shift-{primary}-n"));
    wait_until_window(cx, "the window at 500x480", |cx| size(cx) == (500.0, 480.0));
    // Two calls in one callback: the second keeps the first's width, which
    // GPUI's test platform applies at once (`chrome::frame_size` takes the
    // platforms that do not).
    cx.simulate_keystrokes(&format!("shift-{primary}-b"));
    wait_until_window(cx, "the window at 600x400", |cx| size(cx) == (600.0, 400.0));
}

/// A bar 100 × 40 at (10, 10) that drags the window and has a context
/// menu, over a focused field that shows where the menu was asked for.
const DRAG_AREA_MENU: &str = r#"
import { mount, signal, View } from "nsh";
import { Input } from "nsh/base";

function App() {
  const asked = signal("-");
  return (
    <View style={{ flex: 1 }}>
      <View
        desktop={{ windowDrag: true }}
        onContextMenu={(e) => asked.set(`menu ${Math.round(e.position.x)} ${Math.round(e.position.y)}`)}
        style={{ marginLeft: 10, marginTop: 10, width: 100, height: 40 }}
      />
      <Input autoFocus value={asked()} style={{ height: 30 }} />
    </View>
  );
}
mount(App);
"#;

fn a_secondary_click_on_a_drag_area_reaches_its_on_context_menu(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module("App.tsx", DRAG_AREA_MENU, &[]).unwrap();
    let (view, cx) = owned_view(cx, inline_options(), code, |_| {});
    wait_for(&view, cx, "-");
    // Not the window menu (Linux): the view's own menu. The surface starts
    // below the platform's title bar (macOS, Windows).
    let (x, y) = view.read_with(cx, |view, _| view.surface().origin.get());
    let (position, button, modifiers) = (
        gpui::point(gpui::px(x + 30.0), gpui::px(y + 25.0)),
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    cx.simulate_event(gpui::MouseDownEvent {
        position,
        button,
        modifiers,
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position,
        button,
        modifiers,
        click_count: 1,
    });
    wait_for(&view, cx, "menu 20 15");
}

/// A command without a search field that the app focuses once mounted;
/// the item chosen with the keyboard goes to a field.
const UNSEARCHABLE_COMMAND: &str = r#"
import { mount, signal, View } from "nsh";
import { Command, Input } from "nsh/base";

function App() {
  const log = signal("start");
  let command: any;
  let field: any;
  setTimeout(() => command?.focus(), 0);
  return (
    <View style={{ flex: 1, padding: 8, gap: 8 }}>
      <Input ref={(node) => (field = node)} autoFocus value={log()} style={{ height: 30 }} />
      <Command
        ref={(node) => (command = node)}
        searchable={false}
        items={[{ id: "alpha", label: "Alpha" }, { id: "beta", label: "Beta" }]}
        onSelect={({ id }) => { log.set(`selected ${id}`); field?.focus(); }}
      />
    </View>
  );
}
mount(App);
"#;

fn a_command_without_a_search_field_takes_the_keyboard_on_focus(cx: &mut TestAppContext) {
    let code = nsh_bundler::compile_module("App.tsx", UNSEARCHABLE_COMMAND, &[]).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| AppView::new(inline_options(), window, cx));
    view.update(cx, |view, _| view.load(App::Js(Bundle::source(code))));
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    // `focus()` moves the keyboard from the field to the command.
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        let moved = view.read_with(cx, |view, _| {
            crate::key_focus::focused(view.surface()).is_some()
                && crate::text_input::focused(view.surface()).is_none()
        });
        if moved {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the command never took the focus"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // The command binds its keys once the engine hears of the focus: they
    // reach the window's keymap in a later batch.
    flush_engine(&view, cx);
    // Its keys reach it: Down moves to the next item, Return chooses it.
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(50));
    cx.simulate_keystrokes("enter");
    let text = wait_until(&view, cx, |t| t.starts_with("selected"));
    assert!(
        text == "selected alpha" || text == "selected beta",
        "{text}"
    );
    assert!(view.read_with(cx, |view, _| {
        crate::key_focus::focused(view.surface()).is_none()
    }));
}

/// A field that reads whether the window has the keyboard.
#[cfg(not(target_os = "linux"))]
const FOCUSED_WINDOW: &str = r#"
import { mount } from "nsh";
import { Input } from "nsh/base";
import { currentWindow } from "nsh/desktop";

function App() {
  const win = currentWindow();
  return <Input autoFocus value={`focused=${win.state()?.focused}`} style={{ height: 30 }} />;
}
mount(App);
"#;

#[cfg(not(target_os = "linux"))]
fn a_background_app_s_hidden_main_window_is_not_focused(cx: &mut TestAppContext) {
    use nsh_core::desktop::WindowRequest;
    let code = nsh_bundler::compile_module("App.tsx", FOCUSED_WINDOW, &[]).unwrap();
    cx.update(|cx| crate::window::set_in_background(true, cx));
    let (view, cx) = owned_view(cx, test_options(), code, |_| {});
    // Only the window that would have the keyboard in a background app
    // has it: the system's active window is another app's.
    cx.deactivate_window();
    let request = |r: WindowRequest, cx: &mut VisualTestContext| {
        view.update(cx, |view, _| {
            crate::window::main_request(view.surface(), &r)
        });
    };
    wait_for(&view, cx, "focused=false");
    request(WindowRequest::Focus, cx);
    wait_for(&view, cx, "focused=true");
    // Hidden, it has the keyboard no longer, as the system gives a hidden
    // window's to another.
    request(WindowRequest::Hide, cx);
    wait_for(&view, cx, "focused=false");
    // Shown again, it takes it back.
    request(WindowRequest::Show, cx);
    wait_for(&view, cx, "focused=true");
    cx.update(|_, cx| crate::window::set_in_background(false, cx));
}
