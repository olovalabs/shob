//! Pointer, wheel and keyboard input of a surface: hit testing over the
//! views, touches for the JS responder system, presses, hover / pressed
//! states, cursors, native pan / pinch / rotation values, routing wheel,
//! touchpad and touchscreen scrolling to the scroll views, and keys.
//!
//! The surface element ([`crate::events`]) turns GPUI's events into the
//! events here (root coordinates, points; times in seconds of the
//! surface's clock), and so does the test agent's input (`crate::synth`): real
//! and simulated input share every handler.
//!
//! Hit testing walks the views ([`pick`]), as the Linux backend does:
//! points go into children through their frames, the parent's scroll
//! offset, zoom and sticky shift ([`ViewState::child_matrix`]) and their
//! transforms (inverted with [`crate::geom::Mat4::unproject`], so 3D
//! transforms hit where they are drawn). Hidden and concealed views, `pointerEvents`,
//! `hitSlop` and `overflow: hidden` are honored; outside a view's bounds,
//! only the area its descendants cover (`MountItem::Overflow`: a dropdown
//! under its field) is looked into, as on iOS and Android. The items a
//! view hosts ([`ViewState::natives`]: editors, headers, dialogs) are drawn
//! above its children and take the pointer first.
//!
//! Items, text fields and selectable text get the pointer events
//! themselves ([`Item`]): a press on them goes to them until it ends.
//! Presses, pans and scroll drags never start on hosted items and text
//! fields (they handle their own clicks, focus and selection drags), as
//! native widgets keep theirs on Linux; mouse drags over selectable text
//! select it rather than pan.
//!
//! Presses follow React Native and the other backends: the innermost view
//! listening to press events gets them (or the pressable text span under
//! the pointer; how it looks while pressed is the app's `activeStyle`,
//! applied by the core from the reported states); inside scroll views a touch reports `onPressDown` only after ~130 ms, as it may start a
//! scroll. A move beyond 6 pt starts the innermost pan or scroll view that
//! takes that direction (only touches and pens drag scroll views: the
//! mouse scrolls with the wheel, the touchpad, the keyboard and the
//! indicator, and its drags go to pans, responders and text selection);
//! beyond 10 pt the press is over.
//!
//! A view with a `panActivation` around the first pointer gates it
//! ([`Gate`], `PanActivation::decide` on every move): the scroll views
//! around the view wait until its pan fails, and never take the drag once
//! it activates; the activation goes to JS with the move's touches
//! (`TouchEvent::activated`), where the view becomes the responder.
//!
//! A scroll stays on the scroll view it began in (a touchpad gesture until
//! it ends, mouse wheel notches while they come within 200 ms), as in
//! browsers: inner views passing under the pointer do not take it over, and
//! its view reaching an edge does not hand the rest to an outer one.
//! Touchpad gestures end by GPUI's phases where the platform has them
//! (macOS, Windows' DirectManipulation; [`touchpad`]): fingers resting stop
//! a glide, lifting them glides on with the gesture's velocity (and the
//! system's momentum that follows is swallowed), as the macOS and Linux
//! backends do. Without phases (Wayland; X11 reports touchpads as wheel
//! lines) a precise scroll ends once its deltas pause. Touchpad pinches
//! (GPUI's `PinchEvent`, [`touchpad_pinch`]) and Ctrl + wheel pinch the
//! view under the pointer; a touchpad pinch over a zoomable scroll view
//! nearer than a view that pinches zooms it around the pointer
//! ([`crate::scroll::pinch`]). Ctrl + wheel never zooms a scroll view.
//!
//! The decisions over plain data (what a pointer going down may start, a
//! press's events, hover changes, hit areas, pinches, wheel latching) are
//! [`nsh_core::input`]'s, shared by the desktop backends.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use nsh_core::{
    Command, EventKind, EventPayload, GestureValues, NodeId, PayloadValue, PointerEvents, ROOT_ID,
    TouchEvent, TouchPhase, TouchPoint, ViewKind,
    geometry::Points,
    input::{
        self, Candidate, Gate, Grab, GrabOptions, HitArea, Link, PAN_SLOP, PRESS_SLOP, Pinch,
        SCROLL_PRESS_DELAY, TOUCHPAD_IDLE, VelocityTracker, WheelLatch, WheelStep, ZOOM_IDLE,
        ZOOM_NOTCH, has_press, laid_out, latch_holds, touchpad_wait, transforms,
    },
    platform::InputModality,
    tailwind::state::{HOVERED, PRESSED},
};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{
    surface::Surface,
    view::{ItemPointer, Native, NshView, ViewState},
};

type Press = input::Press<NshView>;

/// A pinch / rotation in progress.
#[derive(Clone)]
struct Transform {
    view: NshView,
    pinch: bool,
    rotation: bool,
    /// It zooms `view`, a zoomable scroll view, rather than driving its
    /// pinch values.
    zoom: bool,
    scale: f32,
    degrees: f32,
    /// Where the pointer is (root coordinates).
    at: (f32, f32),
}

/// Two touchscreen fingers transforming a view.
struct TwoFinger {
    keys: [Key; 2],
    pinch: Pinch,
    transform: Transform,
}

use crate::keys::{VK_ESCAPE, VK_MENU, VK_TAB};

/// What a pointer did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PointerKind {
    /// A button (or a finger, a pen) went down.
    Down,
    /// It moved (with or without buttons).
    Move,
    /// The button went up.
    Up,
    /// The gesture was taken away (capture lost).
    Cancel,
    /// The mouse left the window.
    Leave,
}

/// Modifier keys.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Modifiers {
    /// Shift.
    pub(crate) shift: bool,
    /// Ctrl.
    pub(crate) ctrl: bool,
    /// Alt.
    pub(crate) alt: bool,
    /// The Windows key.
    pub(crate) meta: bool,
}

impl Modifiers {
    /// As the core's modifiers (`meta` is its `cmd`).
    fn core(self) -> nsh_core::keymap::Modifiers {
        nsh_core::keymap::Modifiers {
            ctrl: self.ctrl,
            alt: self.alt,
            shift: self.shift,
            cmd: self.meta,
            alt_graph: false,
        }
    }
}

/// A mouse, touch or pen event.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PointerEvent {
    /// What happened.
    pub(crate) kind: PointerKind,
    /// Where (points, root coordinates).
    pub(crate) x: f32,
    /// Where.
    pub(crate) y: f32,
    /// The button: 0 left, 1 right, 2 middle, 3 back (X1), 4 forward (X2).
    pub(crate) button: u8,
    /// Which pointer: 1 is the mouse, touch and pen contacts have their own.
    pub(crate) pointer: u32,
    /// A finger.
    pub(crate) touch: bool,
    /// A pen.
    pub(crate) pen: bool,
    /// When (seconds, the surface's clock).
    pub(crate) time: f64,
    /// Modifiers held.
    pub(crate) modifiers: Modifiers,
    /// Consecutive clicks at the same place (presses).
    pub(crate) clicks: u32,
    /// The mouse button held during a move or as the mouse leaves,
    /// numbered as `button` (GPUI's `MouseMoveEvent::pressed_button`).
    pub(crate) pressed_button: Option<u8>,
}

/// A wheel or touchpad scroll.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WheelEvent {
    /// Where the pointer is (points, root coordinates).
    pub(crate) x: f32,
    /// Where.
    pub(crate) y: f32,
    /// How far to scroll the content (points; positive toward the end:
    /// right, down).
    pub(crate) dx: f32,
    /// How far, vertically.
    pub(crate) dy: f32,
    /// From a precision touchpad or a high-resolution wheel (not whole
    /// notches).
    pub(crate) precise: bool,
    /// Modifiers held (Ctrl + wheel zooms, Shift + wheel scrolls
    /// sideways).
    pub(crate) modifiers: Modifiers,
    /// When (seconds, the surface's clock).
    pub(crate) time: f64,
}

/// A key going down or up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct KeyEvent {
    /// The virtual key code (`VK_*`).
    pub(crate) vk: u16,
    /// Down (or up).
    pub(crate) down: bool,
    /// An auto-repeat of a key held down.
    pub(crate) repeat: bool,
    /// Modifiers held.
    pub(crate) modifiers: Modifiers,
}

/// The mouse cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Cursor {
    /// The arrow.
    #[default]
    Arrow,
    /// A hand (`cursor: pointer`: links).
    Hand,
    /// The I-beam (text).
    Text,
    /// A crosshair.
    Crosshair,
    /// Four arrows.
    Move,
    /// Not allowed.
    NotAllowed,
    /// Resize left and right.
    ResizeEw,
    /// Resize up and down.
    ResizeNs,
    /// Resize northwest and southeast.
    ResizeNwse,
    /// Resize northeast and southwest.
    ResizeNesw,
    /// A column divider (arrows on both sides of a bar).
    ResizeColumn,
    /// A row divider.
    ResizeRow,
    /// Move the top edge up.
    ResizeUp,
    /// Move the bottom edge down.
    ResizeDown,
    /// Move the left edge left.
    ResizeLeft,
    /// Move the right edge right.
    ResizeRight,
    /// Busy.
    Wait,
    /// Working in the background.
    Progress,
    /// Help.
    Help,
    /// No cursor (`cursor: none`).
    Hidden,
}

/// Which device a pointer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    /// The mouse (or touchpad clicks).
    Mouse,
    /// A finger or a pen, by its pointer id; behaves like a finger.
    Touch(u32),
}

/// The pointer input state of a surface.
#[derive(Default)]
pub(crate) struct Input {
    /// The pointers that are down.
    pointers: RefCell<Vec<Pointer>>,
    /// Two fingers pinching / rotating on the touchscreen.
    two: RefCell<Option<TwoFinger>>,
    /// A pinch by Ctrl + wheel, with the generation of its end timer.
    zoom: RefCell<Option<(Transform, u64)>>,
    /// A touchpad pinch ([`touchpad_pinch`]), with its absolute scale.
    pinch: RefCell<Option<(Transform, f32)>>,
    /// A precise (touchpad) scroll.
    wheel: RefCell<Option<Wheel>>,
    /// A timer watches the precise scroll for its pause.
    wheel_watch: Cell<bool>,
    /// When the system's momentum after a touchpad gesture last came (ms):
    /// it is swallowed, as the gesture's view glides by itself.
    momentum: Cell<Option<f64>>,
    /// The cursor the surface was last drawn with: GPUI takes cursors from
    /// frames, so a move that changes it draws again.
    pub(crate) cursor: Cell<Cursor>,
    /// The scroll view mouse wheel notches go to while they keep coming,
    /// whether they scroll horizontally, and when the last one came (ms).
    latch: RefCell<Option<(NshView, bool, f64)>>,
    /// The `onWheel` listener a scroll went to, which keeps the rest of it.
    wheel_listener: RefCell<WheelLatch<NshView>>,
    /// The `onPinch` listener a touchpad pinch went to, to its end, and the
    /// pinch's absolute scale (GPUI's Linux deltas change it).
    pinch_listener: RefCell<WheelLatch<NshView>>,
    pinch_scale: Cell<f32>,
    /// When the gesture [`Input::wheel_listener`] follows last moved (ms):
    /// GPUI tells no end of the momentum after it, so a pause ends it.
    wheel_listener_last: Cell<f64>,
    /// Views that track `HOVERED`.
    hover_tracked: RefCell<FxHashSet<NodeId>>,
    /// Views listening to mouse motion; other apps skip the extra hit test.
    mouse_tracked: RefCell<FxHashSet<NodeId>>,
    /// Views that are hovered now.
    hovered: RefCell<Vec<NshView>>,
    /// The link of a text the mouse is over, with its text view
    /// ([`hover_link`]).
    link_hovered: RefCell<Option<(NshView, nsh_core::TextLink)>>,
    /// The hosted item under the mouse (it gets moves and a leave).
    hover_item: RefCell<Option<Item>>,
    /// Native gesture values by view.
    gestures: RefCell<FxHashMap<NodeId, (NshView, GestureValues)>>,
    /// The JS responder blocks native scrolling and pans.
    js_block: Cell<bool>,
    /// Where the mouse last was (root coordinates): keyboard scrolling
    /// goes to the scroll view under it.
    last: Cell<Option<(f32, f32)>>,
    /// The window [`Input::last`] is in: one of the app's own (its
    /// root node), else the main window. A batch or a modifier change picks
    /// again there, not in the main window.
    last_window: Cell<Option<NodeId>>,
    /// The modifier keys and the mouse button last seen: the mouse events
    /// of views a batch moved under a still mouse carry them.
    modifiers: Cell<Modifiers>,
    /// The mouse button held.
    pub(crate) button: Cell<Option<nsh_core::MouseButton>>,
    /// A key with Alt was taken: Alt's release must not open the window
    /// menu.
    alt_combo: Cell<bool>,
    /// Next touch identifier.
    next_id: Cell<u32>,
    /// Next press generation (invalidates callbacks of earlier ones).
    next_gen: Cell<u64>,
}

impl Input {
    /// A touchpad pinch is going on ([`touchpad_pinch`]): a native one, or
    /// one an `onPinch` listener took (a pinch nothing takes or pinches
    /// is not the surface's, so a lost end cannot keep it).
    pub(crate) fn pinching(&self) -> bool {
        self.pinch.borrow().is_some() || self.pinch_listener.borrow().taker().is_some()
    }
}

/// What a pointer is doing.
#[derive(Debug, Clone, PartialEq)]
enum Mode {
    /// Not past the pan slop yet.
    Idle,
    /// Past it, with nothing to drag.
    Free,
    /// Dragging a pan view.
    Pan(NshView),
    /// Scrolling a scroll view, with where the pointer was at the last
    /// move (the scroll module takes deltas).
    Scroll(NshView, (f32, f32)),
    /// Dragging a scroll view's indicator as a scroll bar's thumb (the
    /// mouse), from where the drag began.
    Thumb(NshView, (f32, f32)),
    /// One of two fingers pinching / rotating.
    TwoFinger,
}

/// Something that takes pointer events itself.
#[derive(Clone)]
enum Item {
    /// An item `view` hosts.
    Hosted(NshView, Native),
    /// A text field.
    Input(NshView),
    /// Selectable text (mouse selection).
    Text(NshView),
    /// A selectable view (mouse selection across its texts).
    Area(NshView),
}

impl Item {
    fn view(&self) -> &NshView {
        match self {
            Item::Hosted(view, _) | Item::Input(view) | Item::Text(view) | Item::Area(view) => view,
        }
    }

    fn same(&self, other: &Item) -> bool {
        match (self, other) {
            (Item::Hosted(_, a), Item::Hosted(_, b)) => Rc::ptr_eq(&a.item, &b.item),
            (Item::Input(a), Item::Input(b))
            | (Item::Text(a), Item::Text(b))
            | (Item::Area(a), Item::Area(b)) => a == b,
            _ => false,
        }
    }

    /// Sends a pointer event at `(x, y)` (root coordinates) in the item's
    /// coordinates; true when it took it.
    fn send(
        &self,
        surface: &Rc<Surface>,
        kind: PointerKind,
        (x, y): (f32, f32),
        clicks: u32,
        modifiers: Modifiers,
    ) -> bool {
        let (lx, ly) = local(self.view(), x, y);
        let mut event = ItemPointer {
            kind,
            x: lx,
            y: ly,
            clicks,
            modifiers,
        };
        match self {
            Item::Hosted(_, native) => {
                event.x -= native.rect.origin.x.0;
                event.y -= native.rect.origin.y.0;
                native.item.pointer(&event)
            }
            Item::Input(view) => crate::text_input::pointer(surface, view, &event),
            Item::Text(view) => crate::text::pointer(surface, view, &event),
            // Areas follow the pointer in root coordinates: autoscrolling
            // moves the area under it.
            Item::Area(_) => crate::selectable_view::pointer(surface, kind, x, y),
        }
    }
}

/// A pointer that is down.
struct Pointer {
    key: Key,
    /// Touch identifier for JS.
    id: u32,
    /// Behaves like a finger (delayed press-in, two-finger gestures).
    touch: bool,
    x: f32,
    y: f32,
    start: (f32, f32),
    /// When it last moved (ms).
    time: f64,
    velocity: VelocityTracker,
    /// The innermost view under it when it went down.
    target: NshView,
    /// The views around it that listen to touches, target outwards.
    path: Vec<NodeId>,
    /// Its touches are reported to JS.
    reporting: bool,
    press: Option<Press>,
    /// The item that took it, which gets its moves and its release.
    item: Option<Item>,
    /// Modifiers when it went down (for its item's events).
    modifiers: Modifiers,
    /// What a drag may start, innermost first.
    candidates: Vec<(NshView, Candidate)>,
    /// The undecided `panActivation` around it.
    gate: Option<Gate>,
    /// The view a second finger would pinch / rotate.
    pinch: Option<NshView>,
    /// Views that track `PRESSED` and are pressed by it.
    pressed: Vec<NshView>,
    mode: Mode,
    /// It moved (a JS responder granted now took it from a native press).
    moved: bool,
}

/// A precise (touchpad) scroll.
struct Wheel {
    view: NshView,
    /// When its last delta came (ms).
    last: f64,
    /// Accumulated deltas, for the velocity.
    total: (f32, f32),
    velocity: VelocityTracker,
    /// Began with the touchpad's phases ([`touchpad`]): it ends when they
    /// say so, not when its deltas pause.
    phased: bool,
    /// Began with fingers resting (a phase with no delta) and has not
    /// scrolled yet.
    held: bool,
}

impl Wheel {
    fn new(view: NshView, time: f64, phased: bool) -> Wheel {
        let mut velocity = VelocityTracker::default();
        velocity.add(time, nsh_core::geometry::point(Points(0.0), Points(0.0)));
        Wheel {
            view,
            last: time,
            total: (0.0, 0.0),
            velocity,
            phased,
            held: false,
        }
    }
}

// --- Timers -------------------------------------------------------------------------

/// Runs `f` on this (main) thread after `ms` milliseconds.
fn after_ms(ms: u64, f: impl FnOnce() + 'static) {
    let _ = crate::rt::after_ms(ms, f);
}

// --- The views' hooks ---------------------------------------------------------------

/// Forgets every gesture (the app stopped).
pub(crate) fn reset(surface: &Surface) {
    let input = &surface.input;
    input.pointers.borrow_mut().clear();
    input.two.borrow_mut().take();
    input.zoom.borrow_mut().take();
    input.pinch.borrow_mut().take();
    input.wheel.borrow_mut().take();
    input.momentum.set(None);
    input.latch.borrow_mut().take();
    input.wheel_listener.borrow_mut().clear();
    input.pinch_listener.borrow_mut().clear();
    input.hover_tracked.borrow_mut().clear();
    input.mouse_tracked.borrow_mut().clear();
    input.hovered.borrow_mut().clear();
    input.link_hovered.borrow_mut().take();
    input.hover_item.borrow_mut().take();
    input.gestures.borrow_mut().clear();
    input.js_block.set(false);
}

/// `TrackStates`.
pub(crate) fn track_states(surface: &Rc<Surface>, view: &NshView, states: u16) {
    {
        let mut s = view.state_mut();
        s.tracked = states;
        // The core keeps the states still reported and forgets the rest
        // (`Core::update_tracking`): so do we, or a change it was not told
        // about (the pointer leaving a view whose hover was tracked
        // throughout) would never reach it. The focus is reported
        // whatever is tracked, so it stays.
        s.states &= input::reported_states(states);
    }
    update_hover_tracking(surface, view);
}

/// Whether hovering `view` matters: for its `hover:` styles (the
/// `HOVERED` state) or its `onMouseEnter` / `onMouseLeave` / `onMouseMove`.
fn hoverable(view: &NshView) -> bool {
    let s = view.state();
    input::hoverable(s.tracked, s.events)
}

fn update_hover_tracking(surface: &Surface, view: &NshView) {
    let id = view.state().id;
    if view.state().events.contains(EventKind::MouseMove) {
        surface.input.mouse_tracked.borrow_mut().insert(id);
    } else {
        surface.input.mouse_tracked.borrow_mut().remove(&id);
    }
    let mut tracked = surface.input.hover_tracked.borrow_mut();
    if hoverable(view) {
        tracked.insert(id);
    } else {
        tracked.remove(&id);
        // Not hovered as far as anyone knows: picked again if hovering it
        // matters again under the pointer.
        surface.input.hovered.borrow_mut().retain(|v| v != view);
    }
}

/// `Remove` / `Delete` of `view`: it and the views inside it leave the
/// hover, their `HOVERED` cleared without `onMouseLeave`, as a removed DOM
/// element hears none. A removed view may outlive its component (a JS
/// cycle keeps its node until a collection), whose handlers must not run.
pub(crate) fn removed(surface: &Surface, view: &NshView) {
    let input = &surface.input;
    let inside = |v: &NshView| {
        let mut at = Some(v.clone());
        while let Some(v) = at {
            if v == *view {
                return true;
            }
            at = v.parent_view();
        }
        false
    };
    if input
        .link_hovered
        .borrow()
        .as_ref()
        .is_some_and(|(v, _)| inside(v))
    {
        input.link_hovered.borrow_mut().take();
    }
    if input.hovered.borrow().is_empty() {
        return;
    }
    let mut gone = Vec::new();
    input.hovered.borrow_mut().retain(|v| {
        if inside(v) {
            gone.push(v.clone());
            return false;
        }
        true
    });
    for v in &gone {
        set_state(surface, v, HOVERED, false);
    }
}

/// Sets (or clears) interaction state `bit` of `view` (pressed, hovered,
/// focused), reporting it when tracked and changed.
pub(crate) fn set_state(surface: &Surface, view: &NshView, bit: u16, on: bool) {
    let (id, next) = {
        let mut s = view.state_mut();
        let Some(next) = input::next_states(s.tracked, s.states, bit, on) else {
            return;
        };
        s.states = next;
        (s.id, next)
    };
    surface.control(|c| c.set_states(id, next));
}

/// `Gestures`.
pub(crate) fn gestures(surface: &Rc<Surface>, view: &NshView, values: GestureValues) {
    let id = view.state().id;
    let mut gestures = surface.input.gestures.borrow_mut();
    if values.is_empty() {
        gestures.remove(&id);
    } else {
        // Entries of views that were removed would keep them alive.
        gestures.retain(|_, (v, _)| v.attached());
        gestures.insert(id, (view.clone(), values));
    }
}

/// The view's events changed.
pub(crate) fn events_changed(surface: &Rc<Surface>, view: &NshView) {
    // Press listeners and the cursor are read when a pointer goes down or
    // moves; hover handlers have the view hovered (from the next pick).
    update_hover_tracking(surface, view);
}

/// The view's props changed.
pub(crate) fn props_changed(_surface: &Rc<Surface>, _view: &NshView) {
    // `pointerEvents`, `hitSlop` and `delayLongPress` are
    // read from the state when a pointer goes down.
}

/// The view's style changed.
pub(crate) fn style_changed(_view: &NshView) {
    // The cursor is read when the window asks for it.
}

/// `SetJsResponder` / `ClearJsResponder`. Runs while the mounter applies a
/// batch: it must not write animations (that borrows the mounter).
pub(crate) fn command(surface: &Rc<Surface>, _id: NodeId, command: &Command) {
    match command {
        Command::SetJsResponder { block } => {
            surface.input.js_block.set(*block);
            let mut pointers = std::mem::take(&mut *surface.input.pointers.borrow_mut());
            for p in &mut pointers {
                // Granted on a move: the JS gesture takes over from the native
                // press (a grant when the finger lands leaves inner presses be,
                // as they would have won the negotiation in React Native).
                if p.moved {
                    cancel_press(surface, p);
                    release_pressed(surface, p);
                }
                if *block && let Mode::Pan(view) = &p.mode {
                    let view = view.clone();
                    pan_end(surface, &view, p, false);
                    p.mode = Mode::Free;
                }
            }
            let mut current = surface.input.pointers.borrow_mut();
            pointers.append(&mut current);
            *current = pointers;
        }
        Command::ClearJsResponder => surface.input.js_block.set(false),
        _ => {}
    }
}

// --- Cursors ------------------------------------------------------------------------

/// The cursor of a CSS `cursor` value, `None` to inherit the parent's.
fn css_cursor(cursor: nsh_core::Cursor) -> Option<Cursor> {
    use nsh_core::Cursor as C;
    Some(match cursor {
        C::Auto => return None,
        C::Default => Cursor::Arrow,
        C::Pointer => Cursor::Hand,
        C::Text => Cursor::Text,
        C::Wait => Cursor::Wait,
        C::Progress => Cursor::Progress,
        C::Help => Cursor::Help,
        C::Crosshair => Cursor::Crosshair,
        C::Move => Cursor::Move,
        // Windows has no grab cursors: the hand offers to take, the four
        // arrows show it is being moved.
        C::Grab => Cursor::Hand,
        C::Grabbing => Cursor::Move,
        C::NotAllowed => Cursor::NotAllowed,
        // Nor zoom cursors.
        C::ZoomIn | C::ZoomOut => Cursor::Crosshair,
        C::ColResize => Cursor::ResizeColumn,
        C::RowResize => Cursor::ResizeRow,
        C::EwResize => Cursor::ResizeEw,
        C::NsResize => Cursor::ResizeNs,
        C::NResize => Cursor::ResizeUp,
        C::SResize => Cursor::ResizeDown,
        C::WResize => Cursor::ResizeLeft,
        C::EResize => Cursor::ResizeRight,
        // GPUI has no single-arrow diagonal cursors.
        C::NwseResize | C::NwResize | C::SeResize => Cursor::ResizeNwse,
        C::NeswResize | C::NeResize | C::SwResize => Cursor::ResizeNesw,
        C::None => Cursor::Hidden,
    })
}

/// A view's own cursor: its style's, the I-beam over text fields and
/// selectable text (a press target keeps the hand), or `None`.
fn view_cursor(s: &ViewState) -> Option<Cursor> {
    css_cursor(s.style.cursor).or_else(|| {
        (s.kind == ViewKind::Input || crate::text::selectable(s)).then_some(Cursor::Text)
    })
}

/// Whether `(x, y)` (root coordinates) is on a pressable link span of text
/// view `view` that sets no cursor of its own: the pointer there wins over
/// the I-beam of selectable text, as on the other desktops.
fn over_link(view: &NshView, x: f32, y: f32) -> bool {
    {
        let s = view.state();
        if css_cursor(s.style.cursor).is_some()
            || s.text.as_ref().is_none_or(|t| t.text.links.is_empty())
        {
            return false;
        }
    }
    let (lx, ly) = local(view, x, y);
    let s = view.state();
    let Some(text) = s.text.as_ref() else {
        return false;
    };
    crate::text::char_at(&s, lx, ly)
        .and_then(|i| text.text.link_at(i))
        .is_some_and(|link| has_press(link.events))
}

/// The cursor over `(x, y)` (root coordinates): the hosted item's there,
/// else the innermost view's that has one.
pub(crate) fn cursor(surface: &Rc<Surface>, x: f32, y: f32) -> Cursor {
    let Some(hit) = pick(&surface.input_root(), x, y, true) else {
        return Cursor::Arrow;
    };
    if let Some(native) = &hit.item {
        let (lx, ly) = local(&hit.view, x, y);
        if let Some(c) = native
            .item
            .cursor(lx - native.rect.origin.x.0, ly - native.rect.origin.y.0)
        {
            return c;
        }
    }
    if over_link(&hit.view, x, y) {
        return Cursor::Hand;
    }
    let in_area = crate::selectable_view::area_of(&hit.view).is_some();
    let mut view = Some(hit.view);
    while let Some(v) = view {
        let s = v.state();
        if let Some(c) = view_cursor(&s) {
            return c;
        }
        if let Some(edge) = s.props.window_resize {
            return resize_cursor(edge);
        }
        if in_area && crate::selectable_view::selects(&s) {
            return Cursor::Text;
        }
        drop(s);
        view = v.parent_view();
    }
    Cursor::Arrow
}

/// Pressing `(x, y)` (root coordinates) drags the window: the nearest view
/// that sets `windowDrag` says so, unless a text field, a hosted item
/// (header buttons, editors) or a view with press or touch handlers is
/// nearer.
pub(crate) fn window_drag(surface: &Surface, x: f32, y: f32) -> bool {
    let Some(hit) = pick(&surface.input_root(), x, y, true) else {
        return false;
    };
    if hit.item.is_some() {
        return false;
    }
    let mut view = Some(hit.view);
    while let Some(v) = view {
        {
            let s = v.state();
            if let Some(drag) = s.props.window_drag {
                return drag;
            }
            if s.kind == ViewKind::Input
                || has_press(s.events)
                || s.events.contains(EventKind::Touch)
            {
                return false;
            }
        }
        view = v.parent_view();
    }
    false
}

/// The cursor over a view that resizes the window by `edge`.
pub(crate) fn resize_cursor(edge: nsh_core::desktop::ResizeEdge) -> Cursor {
    use nsh_core::desktop::ResizeEdge as E;
    match edge {
        E::Top | E::Bottom => Cursor::ResizeNs,
        E::Left | E::Right => Cursor::ResizeEw,
        E::TopLeft | E::BottomRight => Cursor::ResizeNwse,
        E::TopRight | E::BottomLeft => Cursor::ResizeNesw,
    }
}

/// What the view at `(x, y)` (root coordinates) does to the window when
/// pressed: the nearest view that sets `windowControl` or `windowResize`
/// says, unless a text field or a hosted item is nearer.
pub(crate) fn window_part(surface: &Surface, x: f32, y: f32) -> Option<WindowPart> {
    let hit = pick(&surface.input_root(), x, y, true)?;
    if hit.item.is_some() {
        return None;
    }
    let mut view = Some(hit.view);
    while let Some(v) = view {
        {
            let s = v.state();
            if let Some(part) = WindowPart::of(&s.props) {
                return Some(part);
            }
            if s.kind == ViewKind::Input {
                return None;
            }
        }
        view = v.parent_view();
    }
    None
}

/// A part of the window an app's view stands for (`desktop={{
/// windowControl }}` / `{{ windowResize }}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowPart {
    /// A system button: minimize, maximize or close.
    Control(nsh_core::desktop::WindowControl),
    /// An edge or a corner that resizes the window.
    Resize(nsh_core::desktop::ResizeEdge),
}

impl WindowPart {
    fn of(props: &nsh_core::ViewProps) -> Option<WindowPart> {
        props
            .window_control
            .map(WindowPart::Control)
            .or(props.window_resize.map(WindowPart::Resize))
    }
}

/// The views that stand for parts of the window, as rectangles in root
/// coordinates (transforms are not followed), for platforms that hit-test
/// them themselves (Windows' snap layouts on the maximize button).
pub(crate) fn window_part_rects(
    surface: &Surface,
) -> Vec<(WindowPart, nsh_core::Bounds<nsh_core::Points>)> {
    fn walk(
        view: &NshView,
        origin: (f32, f32),
        out: &mut Vec<(WindowPart, nsh_core::Bounds<nsh_core::Points>)>,
    ) {
        let s = view.state();
        if s.style.hidden || s.concealed || s.props.pointer_events == PointerEvents::None {
            return;
        }
        if let Some(part) = WindowPart::of(&s.props) {
            let r = crate::geom::rect(
                origin.0,
                origin.1,
                s.frame.size.width.0,
                s.frame.size.height.0,
            );
            out.push((part, r));
            return;
        }
        view.with_children(|children| {
            for child in children {
                let o = {
                    let c = child.state();
                    s.child_origin(c.frame, c.shift)
                };
                walk(child, (origin.0 + o.0, origin.1 + o.1), out);
            }
        });
    }
    let mut out = Vec::new();
    walk(&surface.input_root(), (0.0, 0.0), &mut out);
    out
}

/// Where pressing drags the window, as rectangles in root coordinates:
/// what [`window_drag`] answers point by point, for platforms that
/// hit-test drag areas themselves (Windows, `crate::chrome`). The views
/// that set `windowDrag`, less what is nearer and takes presses (text
/// fields, hosted items, views with press or touch handlers or with
/// `windowDrag: false`). Transforms are not followed.
pub(crate) fn window_drag_rects(surface: &Surface) -> Vec<nsh_core::Bounds<nsh_core::Points>> {
    let mut drag = Vec::new();
    let mut block = Vec::new();
    collect_drag(
        &surface.input_root(),
        (0.0, 0.0),
        false,
        &mut drag,
        &mut block,
    );
    for b in &block {
        drag = drag
            .into_iter()
            .flat_map(|r| crate::geom::subtract(r, *b))
            .collect();
    }
    drag
}

fn collect_drag(
    view: &NshView,
    origin: (f32, f32),
    mut inside: bool,
    drag: &mut Vec<nsh_core::Bounds<nsh_core::Points>>,
    block: &mut Vec<nsh_core::Bounds<nsh_core::Points>>,
) {
    let s = view.state();
    if s.style.hidden || s.concealed || s.props.pointer_events == PointerEvents::None {
        return;
    }
    let r = crate::geom::rect(
        origin.0,
        origin.1,
        s.frame.size.width.0,
        s.frame.size.height.0,
    );
    match s.props.window_drag {
        Some(true) => {
            drag.push(r);
            inside = true;
        }
        Some(false) => {
            if inside {
                block.push(r);
            }
            inside = false;
        }
        None => {
            if inside
                && (s.kind == ViewKind::Input
                    || has_press(s.events)
                    || s.events.contains(EventKind::Touch))
            {
                block.push(r);
                inside = false;
            }
        }
    }
    if inside {
        for n in &s.natives {
            let n = n.rect;
            block.push(crate::geom::rect(
                origin.0 + n.origin.x.0,
                origin.1 + n.origin.y.0,
                n.size.width.0,
                n.size.height.0,
            ));
        }
    }
    view.with_children(|children| {
        for child in children {
            let o = {
                let c = child.state();
                s.child_origin(c.frame, c.shift)
            };
            collect_drag(child, (origin.0 + o.0, origin.1 + o.1), inside, drag, block);
        }
    });
}

/// Whether a secondary click at `(x, y)` (root coordinates) on a window
/// drag area goes to the app instead of opening the window menu: the view
/// under it, or one around it up to the nearest view that sets
/// `windowDrag: true`, listens to `onContextMenu` (nearer than a text
/// field). Listeners further out, the root's included, leave the window
/// menu to the drag area.
pub(crate) fn hears_context_menu(root: &NshView, x: f32, y: f32) -> bool {
    let Some(hit) = pick(root, x, y, true) else {
        return false;
    };
    let mut view = Some(hit.view);
    while let Some(v) = view {
        {
            let s = v.state();
            if s.events.contains(EventKind::ContextMenu) {
                return true;
            }
            if s.kind == ViewKind::Input || s.props.window_drag == Some(true) {
                return false;
            }
        }
        view = v.parent_view();
    }
    false
}

/// Whether `view` takes a context menu asked for without a pointer: it
/// listens to `onContextMenu` (AccessKit's `ShowContextMenu` action).
pub(crate) fn hears_show_menu(view: &NshView) -> bool {
    view.state().events.contains(EventKind::ContextMenu)
}

/// A context menu asked for on `view` without a pointer (AccessKit's
/// `ShowContextMenu`): the view, or the nearest around it that listens to
/// `onContextMenu`, hears it with no pointer at its bottom-start corner
/// ([`nsh_core::input::context_menu_anchor`]), unless a text field or
/// selectable text is nearer. True when a view heard it.
pub(crate) fn show_context_menu(surface: &Rc<Surface>, view: &NshView) -> bool {
    let rtl = surface.mounter.try_borrow().is_ok_and(|m| m.rtl);
    let area = crate::selectable_view::area_of(view);
    let mut at = Some(view.clone());
    while let Some(v) = at {
        let (id, listens, stop, size) = {
            let s = v.state();
            (
                s.id,
                s.events.contains(EventKind::ContextMenu),
                s.kind == ViewKind::Input || crate::text::selectable(&s),
                s.frame.size,
            )
        };
        if listens {
            let position = nsh_core::input::context_menu_anchor(size, rtl);
            let (page_x, page_y) = v
                .to_root()
                .and_then(|m| m.map(position.x.0, position.y.0))
                .unwrap_or((position.x.0, position.y.0));
            let event = nsh_core::ContextMenuEvent::new(
                position,
                nsh_core::geometry::point(Points(page_x), Points(page_y)),
                Default::default(),
                None,
            );
            surface.event(id, EventKind::ContextMenu, EventPayload::ContextMenu(event));
            return true;
        }
        if stop || area.as_ref() == Some(&v) {
            return false;
        }
        at = v.parent_view();
    }
    false
}

/// A secondary click at `(x, y)` (root coordinates): the nearest view
/// around the one under it that listens to `onContextMenu` hears it,
/// unless a text field or selectable text is nearer: that shows its edit
/// menu.
fn context_menu(surface: &Rc<Surface>, x: f32, y: f32, modifiers: Modifiers) {
    let Some(hit) = pick(&surface.input_root(), x, y, true) else {
        return;
    };
    let area = crate::selectable_view::area_of(&hit.view);
    let mut view = Some(hit.view);
    while let Some(v) = view {
        let (id, listens, input, selectable) = {
            let s = v.state();
            (
                s.id,
                s.events.contains(EventKind::ContextMenu),
                s.kind == ViewKind::Input,
                crate::text::selectable(&s),
            )
        };
        if listens {
            let (location_x, location_y) = local(&v, x, y);
            let event = nsh_core::ContextMenuEvent::new(
                nsh_core::geometry::point(Points(location_x), Points(location_y)),
                nsh_core::geometry::point(Points(x), Points(y)),
                modifiers.core(),
                Some(nsh_core::PointerType::Mouse),
            );
            surface.event(id, EventKind::ContextMenu, EventPayload::ContextMenu(event));
            return;
        }
        if input {
            crate::text_input::context_menu(surface, &v);
            return;
        }
        // Texts in a selectable view select with it.
        match &area {
            Some(area) if *area == v => {
                crate::selectable_view::context_menu(surface, area);
                return;
            }
            None if selectable => {
                crate::text::context_menu(surface, &v);
                return;
            }
            _ => {}
        }
        view = v.parent_view();
    }
}

/// The closest view under `(x, y)` (root points) that listens to
/// `onFileDrop`, within its modal ([`crate::file_drop`]).
pub(crate) fn file_drop_target(surface: &Surface, x: f32, y: f32) -> Option<NshView> {
    let mut view = pick(&surface.input_root(), x, y, true)?.view;
    loop {
        if view.state().events.contains(EventKind::FileDrop) {
            return Some(view);
        }
        if view.kind() == ViewKind::Modal || view.id() == ROOT_ID {
            return None;
        }
        view = view.parent_view()?;
    }
}

// --- Events from the window ---------------------------------------------------------

/// A pointer event from the window.
pub(crate) fn pointer(surface: &Rc<Surface>, event: PointerEvent) {
    // Before the press acts: the focus it moves does not show
    // (`focus-visible:`).
    if matches!(event.kind, PointerKind::Down) {
        surface.control(|c| c.set_input_modality(InputModality::Pointer));
    }
    let key = if event.touch || event.pen {
        Key::Touch(event.pointer)
    } else {
        Key::Mouse
    };
    let (x, y) = (event.x, event.y);
    let time = event.time * 1000.0;
    let mouse = key == Key::Mouse;
    if mouse {
        surface.input.modifiers.set(event.modifiers);
        surface.input.button.set(match event.kind {
            PointerKind::Down => mouse_button(event.button),
            PointerKind::Move | PointerKind::Leave => event.pressed_button.and_then(mouse_button),
            PointerKind::Up | PointerKind::Cancel => None,
        });
    }
    match event.kind {
        PointerKind::Down => {
            // The secondary button (GPUI's macOS window already turns a
            // Control-click into one).
            if mouse && event.button == 1 {
                context_menu(surface, x, y, event.modifiers);
                return;
            }
            // Any press elsewhere clears a text selection.
            crate::text::window_pressed(surface, x, y);
            crate::selectable_view::window_pressed(surface, x, y);
            if mouse {
                surface.input.last.set(Some((x, y)));
                surface
                    .input
                    .last_window
                    .set(crate::window::entered(surface));
                match event.button {
                    0 => {}
                    // The mouse's back button goes back, as in browsers.
                    3 => {
                        crate::navigation::go_back(surface);
                        return;
                    }
                    _ => return,
                }
            }
            down(surface, key, x, y, time, event.clicks, event.modifiers);
        }
        PointerKind::Move => {
            if mouse {
                surface.input.last.set(Some((x, y)));
                surface
                    .input
                    .last_window
                    .set(crate::window::entered(surface));
                let button = surface.input.button.get();
                let hit = hover(surface, x, y, event.modifiers, button);
                mouse_moved(surface, hit.as_ref(), (x, y), event.modifiers, button);
            }
            motion(surface, key, x, y, time);
        }
        PointerKind::Up => {
            if mouse {
                surface.input.last.set(Some((x, y)));
                if let Some(released) = mouse_button(event.button) {
                    mouse_up(surface, x, y, event.modifiers, released);
                }
                if event.button != 0 {
                    return;
                }
            }
            up(surface, key, Some((x, y)), time, false);
        }
        // Where a cancel happens means nothing: the pointer stays where it
        // last was.
        PointerKind::Cancel => up(surface, key, None, time, true),
        // The views it was over hear it leave from where it last was.
        PointerKind::Leave => {
            let at = surface.input.last.take().unwrap_or((x, y));
            let button = surface.input.button.get();
            set_hovered(surface, Vec::new(), at, event.modifiers, button);
            hover_link(surface, None, at, event.modifiers, button);
            set_hover_item(surface, None, (x, y), event.modifiers);
        }
    }
}

/// `onWheel` for a wheel by `delta` from the window, in `phase` of a
/// touchpad gesture (precise deltas): the nearest view around the one
/// under the pointer that listens hears it ([`input::wheel_listener`]),
/// and one scroll stays where it went ([`WheelLatch`]: a gesture and the
/// system's momentum after it on the view its first move found, steps on
/// theirs while they keep coming; a scroll going on in a scroll view is
/// only observed). Returns whether that view takes the wheel, so nothing
/// scrolls or zooms natively.
pub(crate) fn wheel_event(
    surface: &Rc<Surface>,
    event: &WheelEvent,
    delta: nsh_core::WheelDelta,
    phase: Option<GesturePhase>,
) -> bool {
    let (x, y) = (event.x, event.y);
    let input = &surface.input;
    let time = event.time * 1000.0;
    // The axis the scroll views take it on: Shift turns a mouse's vertical
    // notches horizontal (`wheel`), and the latch is kept on that axis.
    let horizontal = if !event.precise && event.dx == 0.0 && event.modifiers.shift {
        event.dy != 0.0
    } else {
        event.dx.abs() > event.dy.abs()
    };
    let mut gesture = input.wheel_listener.borrow().in_gesture();
    if gesture && time - input.wheel_listener_last.get() > TOUCHPAD_IDLE {
        input.wheel_listener.borrow_mut().clear();
        gesture = false;
    }
    input.wheel_listener_last.set(time);
    let step = match phase {
        Some(GesturePhase::Began) => WheelStep::Begin,
        // The fingers lifted: the system's momentum (moves without a
        // phase) goes on where the gesture went.
        Some(GesturePhase::Moved | GesturePhase::Ended) if gesture => WheelStep::Continue,
        Some(GesturePhase::Cancelled) if gesture => WheelStep::End,
        _ => WheelStep::Discrete {
            horizontal,
            precise: event.precise,
            time,
        },
    };
    let moved = delta.xy() != (0.0, 0.0);
    let scrolling = input.wheel.borrow().is_some()
        || input
            .momentum
            .get()
            .is_some_and(|last| time - last < TOUCHPAD_IDLE)
        || input
            .latch
            .borrow()
            .as_ref()
            .is_some_and(|(view, h, last)| latch_holds(*h, *last, horizontal, time) && shown(view));
    // Whether a listener had this scroll before (a new gesture has none
    // yet, whatever the last one left).
    let took = step != WheelStep::Begin && input.wheel_listener.borrow().taker().is_some();
    let routed = input.wheel_listener.borrow_mut().route(
        step,
        moved,
        scrolling,
        |v| shown(v) && v.state().events.contains(EventKind::Wheel),
        || {
            let hit = pick(&surface.input_root(), x, y, true)?;
            let (view, takes) = input::wheel_listener(
                chain(&hit.view),
                |v| v.state().events.contains(EventKind::Wheel),
                // A multiline field scrolls its own lines.
                |v| matches!(v.kind(), ViewKind::Scroll | ViewKind::Input),
            )?;
            let along = input::wheel_along(
                view.state().props.pan_activation,
                horizontal,
                event.modifiers.ctrl,
            );
            Some((view, takes && along))
        },
    );
    let Some((view, takes)) = routed else {
        return false;
    };
    if takes && !took && matches!(phase, Some(GesturePhase::Moved)) {
        // A scroll view held this gesture for the resting fingers: it lets
        // go.
        wheel_input(
            surface,
            x,
            y,
            0.0,
            0.0,
            time,
            WheelInput::Stop { fling: false },
        );
    }
    if !moved {
        return takes;
    }
    let (location_x, location_y) = local(&view, x, y);
    let wheel = nsh_core::WheelEvent::new(
        nsh_core::geometry::point(Points(location_x), Points(location_y)),
        nsh_core::geometry::point(Points(x), Points(y)),
        delta,
        event.modifiers.core(),
    );
    let id = view.state().id;
    surface.event(id, EventKind::Wheel, EventPayload::Wheel(wheel));
    takes
}

/// A wheel event from the window.
pub(crate) fn wheel(surface: &Rc<Surface>, event: WheelEvent) -> bool {
    let (x, y) = (event.x, event.y);
    surface.input.last.set(Some((x, y)));
    surface
        .input
        .last_window
        .set(crate::window::entered(surface));
    surface.input.modifiers.set(event.modifiers);
    let (mut dx, mut dy) = (event.dx, event.dy);
    // Mice have no pinch: Ctrl + wheel pinches, as it zooms on desktops
    // (precision touchpads pinch this way too).
    if event.modifiers.ctrl && dy != 0.0 && wheel_zoom(surface, x, y, dy) {
        return true;
    }
    if !event.precise && dx == 0.0 && event.modifiers.shift {
        (dx, dy) = (dy, dx);
    }
    let kind = if event.precise {
        WheelInput::Touchpad { phased: false }
    } else {
        WheelInput::Step
    };
    wheel_input(surface, x, y, dx, dy, event.time * 1000.0, kind)
}

/// A key the surface synthesized (a menu role's edit key, the window's own
/// Tab, the test agent's presses), not one GPUI reported: no raw
/// notification follows, as no platform source reported it. True when
/// handled. Only key downs (and their repeats) go to the modules; ups are
/// not acted on.
pub(crate) fn key(surface: &Rc<Surface>, event: KeyEvent) -> bool {
    window_key(surface, event, None)
}

/// A key GPUI reported: the virtual-key event the shared input code reads
/// and, when the focused view hears raw keys (or captures them), the key
/// as the source reported it ([`crate::keys::RawKey`]). True when handled.
pub(crate) fn window_key(
    surface: &Rc<Surface>,
    event: KeyEvent,
    raw: Option<crate::keys::RawKey>,
) -> bool {
    // Before the key acts: the focus it moves shows (`focus-visible:`). A
    // modifier alone (Shift, Control, Alt, the Windows / Command keys)
    // does not count.
    const MODIFIERS: [u16; 11] = [
        0x10, 0x11, 0x12, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x5B, 0x5C,
    ];
    if event.down && !MODIFIERS.contains(&event.vk) {
        surface.control(|c| c.set_input_modality(InputModality::Keyboard));
    }
    if event.down && event.vk == VK_ESCAPE {
        crate::text_input::disarm(surface);
    }
    if event.down && crate::text_input::hold_key(surface, &event, raw.as_ref()) {
        return true;
    }
    key_now_raw(surface, event, raw)
}

/// A key from the window, or one that waited behind typed text for the
/// next field ([`crate::text_input`]), with the key as the source reported
/// it: the view with the keyboard focus hears it after the app's shortcuts
/// and before the native defaults, which a capture rule suppresses. True
/// when handled.
pub(crate) fn key_now_raw(
    surface: &Rc<Surface>,
    event: KeyEvent,
    raw: Option<crate::keys::RawKey>,
) -> bool {
    let input = &surface.input;
    // The source's own key, for a key no virtual key code names: the app's
    // bindings and capture rules match it (`shift+/` for GPUI's `?`).
    let source = source_stroke(&event, raw.as_ref()).copied();
    if !event.down {
        crate::keymap::released(surface, &event);
        if let Some(stroke) = source {
            crate::keymap::released_stroke(surface, &stroke);
        }
        // The source's own release reaches the focused view, whatever went
        // down on it (GPUI sends no synthetic releases).
        let captured = raw.as_ref().is_some_and(|raw| notify_raw(surface, raw));
        // `DefWindowProc` opens the window menu when Alt is released after
        // it saw no other key: swallow the release once Alt + key was ours.
        return (event.vk == VK_MENU && input.alt_combo.replace(false)) || captured;
    }
    // The window's shortcuts (full screen, the dev host's reload) work
    // wherever the focus is.
    let shortcut = surface.shortcuts.borrow().iter().any(|f| f(&event));
    let editing = crate::text_input::focused(surface).is_some();
    let mut handled = shortcut
        || crate::system::key(surface, &event)
        || crate::keymap::key_stroke(
            surface,
            &event,
            editing,
            source,
            raw.as_ref().and_then(|r| r.typed()),
        );
    // The focused view hears the key as the source reported it, and a
    // capture rule over it runs no native default. A text field or a
    // native component owns its keys: its ancestors hear none of them.
    if !handled
        && !editing
        && let Some(raw) = &raw
    {
        handled = notify_raw(surface, raw);
    }
    handled = handled
        || crate::chrome::shortcut(surface, &event)
        || crate::text_input::key(surface, &event)
        || crate::text::key(surface, &event)
        || crate::selectable_view::key(surface, &event)
        || crate::navigation::key_pressed(surface, &event)
        || crate::key_focus::key(surface, &event)
        || {
            let (x, y) = input.last.get().unwrap_or((-1.0, -1.0));
            crate::scroll::key(surface, &event, x, y)
        }
        || tab(surface, &event);
    if handled && event.modifiers.alt {
        input.alt_combo.set(true);
    }
    handled
}

/// The source's canonical shortcut stroke of a key nsh has no virtual key
/// code for (`shift+/` for GPUI's `?`), for the shared keymap's bindings
/// and for capture rules. A key with a code keeps the code's meaning.
fn source_stroke<'a>(
    event: &KeyEvent,
    raw: Option<&'a crate::keys::RawKey>,
) -> Option<&'a nsh_core::keymap::Keystroke> {
    if event.vk != 0 {
        return None;
    }
    raw?.stroke()
}

/// Whether the focused view or an enabled ancestor hears raw keys
/// (`onKeyDown` / `onKeyUp`) or captures them: only then is a key needed
/// as the source reported it.
pub(crate) fn hears_keys(surface: &Surface) -> bool {
    let Some(view) = crate::key_focus::focused(surface) else {
        return false;
    };
    // A window of the app's own keeps its keys: its focused view hears
    // them only where the input root says the keys come in.
    let window = crate::window::entered(surface).unwrap_or(ROOT_ID);
    if crate::window::root_of(surface, &view) != window {
        return false;
    }
    hears_chain(surface, Some(view))
}

/// The view a keyboard interest or capture walk goes to from `view`: the
/// logical parent the core points it at ([`nsh_core::ViewProps::key_parent`]:
/// an overlay's content is mounted in a portal host, at the root, while it
/// is logically inside the view that opened it), else the mounted parent.
/// A `key_parent` naming no mounted view ends the walk: the logical
/// ancestor is gone, and the mounted parent is not where its keys go.
fn key_parent(surface: &Surface, view: &NshView) -> Option<NshView> {
    let logical = view.state().props.key_parent;
    match logical {
        Some(id) => surface.view(id),
        None => view.parent_view(),
    }
}

/// Whether `view` or an enabled ancestor hears raw keys or captures them,
/// by the logical tree (`key_parent`).
fn hears_chain(surface: &Surface, mut current: Option<NshView>) -> bool {
    while let Some(view) = current {
        {
            let state = view.state();
            if state.events.contains(EventKind::KeyDown)
                || state.events.contains(EventKind::KeyUp)
                || !state.props.key_capture.is_none()
            {
                return true;
            }
        }
        current = key_parent(surface, &view);
    }
    false
}

/// Reports a key as the source reported it to the focused view of the
/// window it came in (`EventKind::KeyDown` / `KeyUp`): the core bubbles it
/// to the view's enabled ancestors. The capture rules mounted over that
/// view, and their canonical shortcut keystrokes, decide
/// `default_prevented` for this transition, anew. True when the policy
/// took it: no native default follows.
pub(crate) fn notify_raw(surface: &Surface, raw: &crate::keys::RawKey) -> bool {
    let Some(view) = crate::key_focus::focused(surface) else {
        return false;
    };
    let window = crate::window::entered(surface).unwrap_or(ROOT_ID);
    if crate::window::root_of(surface, &view) != window {
        return false;
    }
    // A keymap alone may have needed the raw key (its stroke): a view that
    // neither listens nor captures hears no notification.
    if !hears_chain(surface, Some(view.clone())) {
        return false;
    }
    let mut event = raw.event(false);
    // The same decision the engine makes for a browser page
    // (`Core::key_captured`), from the source's own key for a key with no
    // virtual code; an engine on its own thread cannot answer it before
    // the platform's default, so the mounted rules are read here.
    let captured = captures(surface, &view, raw.stroke());
    event.default_prevented = captured;
    // GPUI gives a key no time of its own: it is timed as it arrives, on
    // the clock of the pointer's touches.
    event.timestamp = surface.clock() * 1000.0;
    let kind = if raw.down {
        EventKind::KeyDown
    } else {
        EventKind::KeyUp
    };
    surface.event(view.id(), kind, EventPayload::Key(event));
    captured
}

/// Whether the focused `view` or an enabled ancestor captures the key of
/// canonical shortcut `stroke` (`capture_keys`), by the logical tree
/// (`key_parent`): a captured key notifies and runs no native default.
fn captures(
    surface: &Surface,
    view: &NshView,
    stroke: Option<&nsh_core::keymap::Keystroke>,
) -> bool {
    let mut current = Some(view.clone());
    while let Some(view) = current {
        {
            let state = view.state();
            if !state.props.accessibility.state.disabled
                && state.props.key_capture.captures_key(stroke)
            {
                return true;
            }
        }
        current = key_parent(surface, &view);
    }
    false
}

/// A key from the window while one of the surface's native components has
/// the keyboard focus; true when handled. GPUI gives the component the key
/// first (its key bindings, then its key listeners), so this sees only
/// keys the component let through: the window's shortcuts, then the app's
/// bindings as while a text field is edited (a binding whose `when` is
/// `auto` leaves typing keys to the component), then the menu's shortcuts.
/// Every other key stays the component's.
pub(crate) fn component_key(
    surface: &Rc<Surface>,
    event: KeyEvent,
    raw: Option<&crate::keys::RawKey>,
) -> bool {
    // A key the component let through that nsh has no code for matches by
    // the source's stroke, as while no component has the focus.
    let source = source_stroke(&event, raw).copied();
    if !event.down {
        crate::keymap::released(surface, &event);
        if let Some(stroke) = source {
            crate::keymap::released_stroke(surface, &stroke);
        }
        return event.vk == VK_MENU && surface.input.alt_combo.replace(false);
    }
    if event.vk == VK_ESCAPE {
        crate::text_input::disarm(surface);
    }
    let handled = surface.shortcuts.borrow().iter().any(|f| f(&event))
        || crate::keymap::key_stroke(surface, &event, true, source, raw.and_then(|r| r.typed()))
        || crate::chrome::shortcut(surface, &event);
    if handled && event.modifiers.alt {
        surface.input.alt_combo.set(true);
    }
    handled
}

/// Tab and Shift + Tab move the keyboard focus between the text fields (and
/// the native components that take the keyboard), in tree order (GTK's focus chain does this on Linux), within the newest
/// modal: the views under it never get the focus. The field reached has
/// its text selected, as in Windows' dialogs. Past the last field (the
/// first with Shift) the key is not taken: the window's focus moves on to
/// the embedding app's next tab stop, or wraps around when there is none
/// ([`crate::app`], [`tab_to_edge`]). In a modal it wraps around: nothing
/// behind the modal takes the focus.
fn tab(surface: &Rc<Surface>, event: &KeyEvent) -> bool {
    let m = event.modifiers;
    if event.vk != VK_TAB || m.ctrl || m.alt || m.meta {
        return false;
    }
    let mut stops = Vec::new();
    collect_stops(
        surface,
        &crate::navigation::focus_scope(surface),
        &mut stops,
    );
    if stops.is_empty() {
        return false;
    }
    let focused = crate::text_input::focused(surface)
        .or_else(|| crate::native::focused_component(surface).and_then(|id| surface.view(id)))
        .or_else(|| crate::key_focus::focused(surface));
    let current = focused.and_then(|f| stops.iter().position(|v| *v == f));
    // Past the ends the window's focus moves on ([`tab_to_edge`]), except
    // in a modal, which keeps it.
    let wrap = crate::navigation::focus_in_modal(surface);
    let Some(next) = input::tab_stop(current, stops.len(), m.shift, wrap) else {
        return false;
    };
    focus_stop(surface, &stops[next]);
    true
}

/// Focuses the first Tab stop (the last with `shift`), reached with Tab
/// from outside them: from the embedding app's widgets, or past the last
/// stop when the window has no other tab stop (they wrap around, as in the
/// other backends' windows). True when there is one.
pub(crate) fn tab_to_edge(surface: &Rc<Surface>, shift: bool) -> bool {
    let mut stops = Vec::new();
    collect_stops(
        surface,
        &crate::navigation::focus_scope(surface),
        &mut stops,
    );
    let next = if shift { stops.last() } else { stops.first() };
    match next {
        Some(view) => {
            focus_stop(surface, view);
            true
        }
        None => false,
    }
}

/// Moves the keyboard focus to a field, a native component, or a custom view.
fn focus_stop(surface: &Rc<Surface>, view: &NshView) {
    match view.kind() {
        ViewKind::Native => crate::native::tab_to(surface, view.id()),
        ViewKind::Input => crate::text_input::tab_to(view),
        _ => crate::key_focus::focus(surface, view),
    }
}

/// The Tab stops shown under `view`, in tree order (a scroll view's
/// content as it is on screen; a shown overlay's content after the view it
/// follows, [`input::tab_order`]): enabled fields, focusable custom views,
/// and native components that take the keyboard.
fn collect_stops(surface: &Surface, view: &NshView, out: &mut Vec<NshView>) {
    let skipped = |view: &NshView| {
        let s = view.state();
        s.style.hidden || s.concealed || s.props.pointer_events == PointerEvents::None
    };
    let order = input::tab_order(
        view.clone(),
        |view| {
            if skipped(view) {
                return Vec::new();
            }
            view.with_children_in_reading_order(<[NshView]>::to_vec)
        },
        NshView::id,
        |view| view.state().props.tab_after,
    );
    out.extend(order.into_iter().filter(|view| {
        if skipped(view) {
            return false;
        }
        let s = view.state();
        match s.kind {
            ViewKind::Input => !s.props.accessibility.state.disabled,
            ViewKind::Native => crate::native::focusable(surface, s.id),
            _ => s.props.focus_stop(s.events.contains(EventKind::Press)),
        }
    }));
}

/// Whether a press at `(x, y)` (root coordinates) lands on a view that
/// takes the keyboard: an enabled field, a native component that does, or
/// a view marked focusable.
pub(crate) fn focusable_at(surface: &Surface, x: f32, y: f32) -> bool {
    let Some(hit) = pick(&surface.input_root(), x, y, true) else {
        return false;
    };
    chain(&hit.view).iter().any(|view| {
        let s = view.state();
        match s.kind {
            ViewKind::Input => !s.props.accessibility.state.disabled,
            ViewKind::Native => crate::native::focusable(surface, s.id),
            _ => s.props.focusable == Some(true),
        }
    })
}

// --- Hit testing --------------------------------------------------------------------

/// Whether a press at `(x, y)` (root coordinates) lands on a view in
/// `root` that takes it, the root aside, as if it were `box-none`: where a
/// window whose `pointerEvents` is `"box-none"` takes the pointer.
pub(crate) fn takes_pointer(root: &NshView, x: f32, y: f32) -> bool {
    pick(root, x, y, true).is_some_and(|hit| hit.item.is_some() || hit.view.id() != root.id())
}

/// A rectangle in root coordinates: x, y, width, height.
type Area = (f32, f32, f32, f32);

/// The rectangles (root coordinates) a window whose `pointerEvents` is
/// `"box-none"` takes the pointer in, as [`takes_pointer`] decides it at
/// each point ([`pick_in`]'s rules): each view that takes the pointer by
/// its box with its hit slop, and each item it hosts, within the areas the
/// views around them let the pointer into. A transformed view counts by
/// its bounds and a `clipPath` by its box.
pub(crate) fn pointer_rects(root: &NshView) -> Vec<nsh_core::Bounds<Points>> {
    let mut out = Vec::new();
    rects_in(root, &crate::geom::Mat4::new(), None, true, &mut out);
    out
}

fn rects_in(
    view: &NshView,
    to_root: &crate::geom::Mat4,
    limit: Option<Area>,
    root: bool,
    out: &mut Vec<nsh_core::Bounds<Points>>,
) {
    let s = view.state();
    if s.style.hidden
        || s.concealed
        || s.props.pointer_events == PointerEvents::None
        || s.live.as_ref().is_some_and(|l| l.dying())
    {
        return;
    }
    let pe = s.props.pointer_events;
    let (w, h) = (s.frame.size.width.0, s.frame.size.height.0);
    let slop = s.props.hit_slop;
    let mapped = |x: f32, y: f32, w: f32, h: f32| to_root.bounds(x, y, w, h);
    let mut push = |area: Option<Area>, within: Option<Area>| {
        if let Some((x, y, w, h)) = area.and_then(|a| intersect(a, within))
            && w > 0.0
            && h > 0.0
        {
            out.push(crate::geom::rect(x, y, w, h));
        }
    };
    let slopped = (
        -slop.left.0,
        -slop.top.0,
        w + slop.left.0 + slop.right.0,
        h + slop.top.0 + slop.bottom.0,
    );
    // A `clipPath` bounds the view, its hit slop and what is in it.
    let limit = match s.style.clip_path() {
        Some(clip) => {
            let b = clip.resolve(s.frame.size).0;
            let b = mapped(b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0);
            match b.and_then(|b| intersect(b, limit)) {
                Some(l) => Some(l),
                None => return,
            }
        }
        None => limit,
    };
    // The root is `box-none`.
    if !root && pe != PointerEvents::BoxNone {
        push(mapped(slopped.0, slopped.1, slopped.2, slopped.3), limit);
    }
    let frame = mapped(0.0, 0.0, w, h);
    let clipped = s.clips() || s.style.clip_path().is_some();
    // Hosted items, drawn above the children and clipped with them.
    for native in &s.natives {
        let r = native.rect;
        let within = if clipped {
            frame.and_then(|f| intersect(f, limit))
        } else {
            limit
        };
        push(
            mapped(r.origin.x.0, r.origin.y.0, r.size.width.0, r.size.height.0),
            within,
        );
    }
    if pe == PointerEvents::BoxOnly {
        return;
    }
    // Where its children are looked into ([`input::hit_area`]); a bound
    // that cannot be mapped (behind the viewer) lets nothing in.
    let bound = if s.clips() {
        Some(frame)
    } else if laid_out(s.kind, s.id) {
        let around = match s.overflow {
            Some(o) => union(
                slopped,
                (o.origin.x.0, o.origin.y.0, o.size.width.0, o.size.height.0),
            ),
            None => slopped,
        };
        Some(mapped(around.0, around.1, around.2, around.3))
    } else {
        None
    };
    let limit = match bound {
        None => limit,
        Some(bound) => match bound.and_then(|b| intersect(b, limit)) {
            Some(l) => Some(l),
            None => return,
        },
    };
    view.with_children(|kids| {
        for child in kids {
            let m = {
                let c = child.state();
                s.child_matrix(&c)
            };
            rects_in(
                child,
                &crate::geom::Mat4::mul(&m, to_root),
                limit,
                false,
                out,
            );
        }
    });
}

/// `a` within `b` (`None`: no bound), if they overlap.
fn intersect(a: Area, b: Option<Area>) -> Option<Area> {
    let Some(b) = b else { return Some(a) };
    let x = a.0.max(b.0);
    let y = a.1.max(b.1);
    let right = (a.0 + a.2).min(b.0 + b.2);
    let bottom = (a.1 + a.3).min(b.1 + b.3);
    (right > x && bottom > y).then_some((x, y, right - x, bottom - y))
}

/// The box around `a` and `b`.
fn union(a: Area, b: Area) -> Area {
    let x = a.0.min(b.0);
    let y = a.1.min(b.1);
    let right = (a.0 + a.2).max(b.0 + b.2);
    let bottom = (a.1 + a.3).max(b.1 + b.3);
    (x, y, right - x, bottom - y)
}

/// What is under a point.
struct Hit {
    /// The innermost view.
    view: NshView,
    /// The item it hosts that the point is on.
    item: Option<Native>,
}

/// The innermost view at `(x, y)` (root coordinates); hosted items are
/// looked at only with `items`.
fn pick(root: &NshView, x: f32, y: f32, items: bool) -> Option<Hit> {
    pick_in(root, x, y, items)
}

fn pick_in(view: &NshView, x: f32, y: f32, items: bool) -> Option<Hit> {
    let s = view.state();
    // Views animating out after their removal are gone for the pointer.
    if s.style.hidden
        || s.concealed
        || s.props.pointer_events == PointerEvents::None
        || s.live.as_ref().is_some_and(|l| l.dying())
    {
        return None;
    }
    let pe = s.props.pointer_events;
    let clip = s.clips() || s.style.clip_path().is_some();
    let at = nsh_core::geometry::point(Points(x), Points(y));
    let HitArea {
        inside,
        in_slop,
        children,
        ..
    } = input::hit_area(
        at,
        s.frame.size,
        s.props.hit_slop,
        s.overflow,
        s.clips(),
        laid_out(s.kind, s.id),
    )
    .clipped(s.style.clip_path(), at, s.frame.size);
    // Hosted items are drawn above the children, clipped with them.
    if items && !s.natives.is_empty() && (!clip || inside) {
        let natives = s.natives.clone();
        drop(s);
        for native in natives.iter().rev() {
            let r = native.rect;
            if native.item.hit(
                x - r.origin.x.0,
                y - r.origin.y.0,
                (r.size.width.0, r.size.height.0),
            ) {
                return Some(Hit {
                    view: view.clone(),
                    item: Some(native.clone()),
                });
            }
        }
    } else {
        drop(s);
    }
    let own = || {
        (pe != PointerEvents::BoxNone && in_slop).then(|| Hit {
            view: view.clone(),
            item: None,
        })
    };
    if !children || pe == PointerEvents::BoxOnly {
        return own();
    }
    let found = view.with_children(|kids| {
        let s = view.state();
        kids.iter().rev().find_map(|child| {
            let (cx, cy) = {
                let c = child.state();
                if c.transform().is_none() && s.child_scale() == 1.0 {
                    let (ox, oy) = s.child_origin(c.frame, c.shift);
                    (x - ox, y - oy)
                } else {
                    s.child_matrix(&c).unproject(x, y)?
                }
            };
            pick_in(child, cx, cy, items)
        })
    });
    found.or_else(own)
}

/// `view` and its ancestors, innermost first.
fn chain(view: &NshView) -> Vec<NshView> {
    let mut out = vec![view.clone()];
    let mut current = view.parent_view();
    while let Some(v) = current {
        current = v.parent_view();
        out.push(v);
    }
    out
}

/// The selectable view a mouse press on `view` selects in: the area around
/// it, unless `view` is a text that is `selectable={false}` or a view
/// between them pans or handles touches itself.
fn area_press(surface: &Surface, view: &NshView) -> Option<NshView> {
    let area = crate::selectable_view::area_of(view)?;
    if !crate::selectable_view::takes(view) {
        return None;
    }
    let mut current = Some(view.clone());
    while let Some(v) = current {
        let s = v.state();
        let values = gesture_values(surface, &v, s.id);
        if values.pan_x.is_some()
            || values.pan_y.is_some()
            || [EventKind::Touch, EventKind::PanStart, EventKind::PanEnd]
                .into_iter()
                .any(|k| s.events.contains(k))
        {
            return None;
        }
        drop(s);
        if v == area {
            break;
        }
        current = v.parent_view();
    }
    Some(area)
}

/// A point in root coordinates in `view`'s.
fn local(view: &NshView, x: f32, y: f32) -> (f32, f32) {
    view.to_root()
        .and_then(|m| m.unproject(x, y))
        .unwrap_or((x, y))
}

fn gesture_values(surface: &Surface, view: &NshView, id: NodeId) -> GestureValues {
    surface
        .input
        .gestures
        .borrow()
        .get(&id)
        .filter(|(v, _)| v == view)
        .map(|(_, values)| *values)
        .unwrap_or_default()
}

// --- Pointers -----------------------------------------------------------------------

fn take(surface: &Surface, key: Key) -> Option<Pointer> {
    let mut pointers = surface.input.pointers.borrow_mut();
    let i = pointers.iter().position(|p| p.key == key)?;
    Some(pointers.swap_remove(i))
}

fn put(surface: &Surface, p: Pointer) {
    surface.input.pointers.borrow_mut().push(p);
}

/// Selecting with the mouse (a drag that began, or a double or triple
/// click that selected a word or paragraph) takes the keyboard from the
/// focused text field when the press was outside it, as in browsers: the
/// field would otherwise swallow Cmd/Ctrl + C (even with nothing selected in
/// it) and the text just selected could not be copied. The field blurs as
/// for `blur()`, so its composition, caret and `onBlur` follow. A plain
/// click on a button or a link in selectable text keeps the focus, and so
/// does a press inside the field. Touch never selects this way. "Inside"
/// follows the mounted parents: a portaled overlay that belongs to the
/// field logically counts as outside it.
fn blur_field_for_selection(surface: &Rc<Surface>, hit: &NshView) {
    let Some(field) = crate::text_input::focused(surface) else {
        return;
    };
    if !chain(hit).contains(&field) {
        crate::text_input::blur_all(surface);
    }
}

fn down(
    surface: &Rc<Surface>,
    key: Key,
    x: f32,
    y: f32,
    time: f64,
    clicks: u32,
    modifiers: Modifiers,
) {
    // A release we never saw (the window lost the capture).
    if let Some(stale) = take(surface, key) {
        finish(surface, stale, true);
    }
    let Some(mut hit) = pick(&surface.input_root(), x, y, true) else {
        return;
    };
    crate::key_focus::pointer_down(surface, &hit.view);
    let touch = key != Key::Mouse;
    let mut item = None;
    if let Some(native) = hit.item.take() {
        let hosted = Item::Hosted(hit.view.clone(), native);
        if hosted.send(surface, PointerKind::Down, (x, y), clicks, modifiers) {
            item = Some(hosted);
        } else {
            // The item declined: the views below it get the press.
            let Some(below) = pick(&surface.input_root(), x, y, false) else {
                return;
            };
            hit = below;
        }
    }
    // The mouse drags an indicator as a scroll bar: its thumb follows the
    // pointer, where a drag on the content moves the content with it.
    let thumb = (!touch && item.is_none())
        .then(|| {
            chain(&hit.view).into_iter().find(|v| {
                let (lx, ly) = local(v, x, y);
                crate::scroll::grabs_thumb(v, lx, ly)
            })
        })
        .flatten();
    if let Some(view) = thumb {
        let input = &surface.input;
        if input.pointers.borrow().is_empty() {
            input.js_block.set(false);
        }
        let id = input.next_id.get();
        input.next_id.set(id.wrapping_add(1));
        let mut p = Pointer {
            key,
            id,
            touch,
            x,
            y,
            start: (x, y),
            time,
            velocity: VelocityTracker::default(),
            target: view.clone(),
            path: Vec::new(),
            reporting: false,
            press: None,
            item: None,
            modifiers,
            candidates: Vec::new(),
            gate: None,
            pinch: None,
            pressed: Vec::new(),
            mode: Mode::Thumb(view.clone(), (x, y)),
            moved: false,
        };
        p.velocity
            .add(time, nsh_core::geometry::point(Points(x), Points(y)));
        crate::scroll::thumb_begin(surface, &view);
        put(surface, p);
        return;
    }
    if item.is_none()
        && !touch
        && hit.view.kind() != ViewKind::Input
        && let Some(area) = area_press(surface, &hit.view)
    {
        // Mouse drags in a selectable view select across its texts; its
        // texts never select alone.
        crate::selectable_view::down(surface, &area, &hit.view, (x, y), clicks, modifiers.shift);
        if clicks >= 2 {
            blur_field_for_selection(surface, &hit.view);
        }
        item = Some(Item::Area(area));
    }
    if item.is_none() {
        let candidate = if hit.view.kind() == ViewKind::Input {
            Some(Item::Input(hit.view.clone()))
        } else if !touch && crate::text::selectable(&hit.view.state()) {
            // Mouse drags over selectable text select it rather than
            // pan.
            Some(Item::Text(hit.view.clone()))
        } else {
            None
        };
        if let Some(c) = candidate {
            c.send(surface, PointerKind::Down, (x, y), clicks, modifiers);
            if clicks >= 2 && matches!(c, Item::Text(_)) {
                blur_field_for_selection(surface, &hit.view);
            }
            item = Some(c);
        }
    }
    let native = matches!(item, Some(Item::Hosted(..) | Item::Input(_)));
    let selects = matches!(item, Some(Item::Text(_) | Item::Area(_)));
    let input = &surface.input;
    if input.pointers.borrow().is_empty() {
        input.js_block.set(false);
    }
    let views = chain(&hit.view);
    if !native
        && let Some(target) = views
            .iter()
            .find(|view| view.state().props.focusable == Some(true))
    {
        crate::key_focus::focus(surface, target);
    }
    // The gate follows the first pointer only, as on the other platforms.
    let first = input.pointers.borrow().is_empty();
    // Where the pointer is from the edges of the root it is measured in.
    let root_size = surface.input_root().state().frame.size;
    let options = GrabOptions::new(touch, native, selects, first)
        .start(nsh_core::geometry::point(Points(x), Points(y)), root_size);
    let mut grab = Grab::default();
    for v in &views {
        let s = v.state();
        let link = Link::new(
            s.id,
            s.events,
            s.tracked,
            gesture_values(surface, v, s.id),
            s.scroll.as_ref().map(|scroll| scroll.horizontal),
            s.props.pan_activation,
        );
        grab.add(v, &link, options);
    }
    let Grab {
        path,
        candidates,
        pinch,
        pressed,
        in_scroll,
        gate,
        ..
    } = grab;
    let press = if native {
        None
    } else {
        find_press(surface, &hit.view, &views, x, y, modifiers, clicks)
    };
    let id = input.next_id.get();
    input.next_id.set(id.wrapping_add(1));
    let mut p = Pointer {
        key,
        id,
        touch,
        x,
        y,
        start: (x, y),
        time,
        velocity: VelocityTracker::default(),
        target: hit.view,
        reporting: !path.is_empty(),
        path,
        press,
        item,
        modifiers,
        candidates,
        gate,
        pinch,
        pressed,
        mode: Mode::Idle,
        moved: false,
    };
    p.velocity
        .add(time, nsh_core::geometry::point(Points(x), Points(y)));
    if p.reporting {
        report(surface, TouchPhase::Start, &p, None);
    }
    for v in &p.pressed {
        set_state(surface, v, PRESSED, true);
    }
    if touch && start_two_finger(surface, &mut p) {
        put(surface, p);
        return;
    }
    if let Some(press) = &mut p.press {
        let generation = press.generation;
        if touch && in_scroll {
            after(
                surface,
                key,
                generation,
                SCROLL_PRESS_DELAY,
                |surface, p| {
                    let at = (p.x, p.y);
                    if let Some(press) = &mut p.press {
                        press_in(surface, press, at);
                    }
                },
            );
        } else {
            press_in(surface, press, (x, y));
        }
        if press.events.contains(EventKind::LongPress) {
            let delay = press.long_delay.max(0.0) as u64;
            after(surface, key, generation, delay, |surface, p| {
                let at = (p.x, p.y);
                let Some(press) = &mut p.press else { return };
                press_in(surface, press, at);
                press.long = true;
                press_event(surface, press, EventKind::LongPress, at);
            });
        }
    }
    put(surface, p);
}

fn motion(surface: &Rc<Surface>, key: Key, x: f32, y: f32, time: f64) {
    let Some(mut p) = take(surface, key) else {
        return;
    };
    if p.x == x && p.y == y {
        put(surface, p);
        return;
    }
    p.x = x;
    p.y = y;
    p.time = time;
    p.velocity
        .add(time, nsh_core::geometry::point(Points(x), Points(y)));
    if let Some(item) = &p.item {
        let taken = item.send(surface, PointerKind::Move, (x, y), 1, p.modifiers);
        // The drag selecting text has begun.
        if taken && matches!(item, Item::Text(_) | Item::Area(_)) {
            blur_field_for_selection(surface, &p.target);
        }
    }
    let moved = std::mem::replace(&mut p.moved, true);
    let (tx, ty) = (x - p.start.0, y - p.start.1);
    let activated = Gate::step(&mut p.gate, &mut p.candidates, Points(tx), Points(ty));
    // The view's JS responder takes the drag over: nothing native starts
    // meanwhile, but the view's own pan.
    if p.mode == Mode::Idle && input::activation_frees(activated, &p.candidates) {
        p.mode = Mode::Free;
    }
    if p.reporting {
        report(surface, TouchPhase::Move, &p, activated);
    }
    if p.mode == Mode::TwoFinger {
        put(surface, p);
        two_finger_moved(surface);
        return;
    }
    let distance = tx.hypot(ty);
    // JS hears of the first move only now: give its responder a chance to
    // take the gesture (and block native drags) before one starts.
    let js_pending = p.reporting && !moved;
    if p.mode == Mode::Idle && distance > PAN_SLOP.0 && !js_pending {
        // While the gate decides, or a pan's `panActivation`, the candidates
        // around wait (the pointer stays idle and they are asked again on
        // the next move).
        if !input::waits(&p.candidates, p.gate.as_ref(), Points(tx), Points(ty)) {
            p.mode = Mode::Free;
        }
        let started = if surface.input.js_block.get() {
            None
        } else {
            input::startable(&p.candidates, p.gate.as_ref(), Points(tx), Points(ty)).cloned()
        };
        match started {
            Some((view, Candidate::Pan { .. })) => {
                p.gate = None;
                pan_start(surface, &view, &p);
                p.mode = Mode::Pan(view);
            }
            Some((view, Candidate::Scroll { .. })) => {
                // The scroll view takes the touches over from JS.
                if p.reporting {
                    report(surface, TouchPhase::Cancel, &p, None);
                    p.reporting = false;
                }
                p.gate = None;
                crate::scroll::drag_begin(surface, &view);
                // The drag scrolls from where it began: the slop is not lost.
                crate::scroll::drag_move(surface, &view, tx, ty);
                p.mode = Mode::Scroll(view, (x, y));
                cancel_press(surface, &mut p);
                release_pressed(surface, &mut p);
                put(surface, p);
                return;
            }
            None => {}
        }
    }
    if matches!(p.mode, Mode::Pan(_) | Mode::Scroll(..)) || distance > PRESS_SLOP.0 {
        cancel_press(surface, &mut p);
        release_pressed(surface, &mut p);
    }
    match &mut p.mode {
        Mode::Pan(view) => {
            let view = view.clone();
            pan_move(surface, &view, tx, ty);
        }
        Mode::Scroll(view, last) => {
            let (dx, dy) = (x - last.0, y - last.1);
            *last = (x, y);
            let view = view.clone();
            crate::scroll::drag_move(surface, &view, dx, dy);
        }
        Mode::Thumb(view, origin) => {
            let view = view.clone();
            crate::scroll::thumb_move(surface, &view, x - origin.0, y - origin.1);
        }
        _ => {}
    }
    put(surface, p);
}

/// The pointer lifted at `at` (or was cancelled where it last was).
fn up(surface: &Rc<Surface>, key: Key, at: Option<(f32, f32)>, time: f64, cancelled: bool) {
    let Some(mut p) = take(surface, key) else {
        return;
    };
    if let Some((x, y)) = at {
        // The release's own movement still scrolls or pans.
        if let Mode::Scroll(view, last) = &mut p.mode
            && (x, y) != *last
        {
            let (dx, dy) = (x - last.0, y - last.1);
            *last = (x, y);
            let view = view.clone();
            crate::scroll::drag_move(surface, &view, dx, dy);
        }
        if let Mode::Thumb(view, origin) = &p.mode {
            let view = view.clone();
            crate::scroll::thumb_move(surface, &view, x - origin.0, y - origin.1);
        }
        p.x = x;
        p.y = y;
    }
    p.time = time;
    p.velocity
        .add(time, nsh_core::geometry::point(Points(p.x), Points(p.y)));
    finish(surface, p, cancelled);
}

/// The pointer lifted (or was cancelled): ends what it did.
fn finish(surface: &Rc<Surface>, mut p: Pointer, cancelled: bool) {
    if let Some(item) = p.item.take() {
        let kind = if cancelled {
            PointerKind::Cancel
        } else {
            PointerKind::Up
        };
        item.send(surface, kind, (p.x, p.y), 1, p.modifiers);
    }
    if p.reporting {
        let phase = if cancelled {
            TouchPhase::Cancel
        } else {
            TouchPhase::End
        };
        report(surface, phase, &p, None);
    }
    release_pressed(surface, &mut p);
    let mode = std::mem::replace(&mut p.mode, Mode::Free);
    match mode {
        Mode::TwoFinger => end_two_finger(surface),
        Mode::Pan(view) => {
            pan_move(surface, &view, p.x - p.start.0, p.y - p.start.1);
            pan_end(surface, &view, &p, true);
        }
        Mode::Scroll(view, _) => {
            let (vx, vy) = p.velocity.velocity();
            crate::scroll::drag_end(surface, &view, vx, vy);
        }
        Mode::Thumb(view, _) => crate::scroll::thumb_end(surface, &view),
        Mode::Idle | Mode::Free => {
            if let Some(mut press) = p.press.take() {
                let at = (p.x, p.y);
                if cancelled {
                    press_out(surface, &mut press, false, at);
                } else {
                    // A quick tap inside a scroll view: the press in now.
                    press_in(surface, &mut press, at);
                    let inside = released_inside(&press.view, p.x, p.y);
                    press_out(surface, &mut press, inside, at);
                }
            }
        }
    }
}

/// Sends the touches of the reporting pointers, `changed` being the one
/// that `phase` is about (it is not in the list while it is handled), and
/// the view whose pan activation fired with it.
fn report(surface: &Surface, phase: TouchPhase, changed: &Pointer, activated: Option<NodeId>) {
    let points = {
        let pointers = surface.input.pointers.borrow();
        pointers
            .iter()
            .chain(std::iter::once(changed))
            .filter(|p| p.reporting)
            .map(|p| {
                let is_changed = std::ptr::eq(p, changed);
                let (lx, ly) = local(&p.target, p.x, p.y);
                TouchPoint {
                    id: p.id,
                    target: p.target.id(),
                    // JS keeps a finger's path from its start.
                    path: if phase == TouchPhase::Start && is_changed {
                        p.path.clone()
                    } else {
                        Vec::new()
                    },
                    page: nsh_core::geometry::point(Points(p.x), Points(p.y)),
                    location: nsh_core::geometry::point(Points(lx), Points(ly)),
                    changed: is_changed,
                    pointer_type: if p.key == Key::Mouse {
                        nsh_core::PointerType::Mouse
                    } else {
                        nsh_core::PointerType::Touch
                    },
                    pressure: TouchPoint::default_pressure(phase, is_changed),
                    tilt_x: 0.0,
                    tilt_y: 0.0,
                    coalesced: Vec::new(),
                    eraser: false,
                    barrel: false,
                }
            })
            .collect()
    };
    let event = TouchEvent {
        phase,
        timestamp: changed.time,
        points,
        modifiers: changed.modifiers.core(),
        activated,
    };
    surface.event(
        ROOT_ID,
        EventKind::Touch,
        EventPayload::Touch(Box::new(event)),
    );
}

/// Runs `f` on pointer `key` after `ms` unless its press `generation` ended.
fn after(
    surface: &Rc<Surface>,
    key: Key,
    generation: u64,
    ms: u64,
    f: impl FnOnce(&Rc<Surface>, &mut Pointer) + 'static,
) {
    let weak = Rc::downgrade(surface);
    after_ms(ms, move || {
        let Some(surface) = weak.upgrade() else {
            return;
        };
        let Some(mut p) = take(&surface, key) else {
            return;
        };
        if p.press
            .as_ref()
            .is_some_and(|press| press.generation == generation)
        {
            f(&surface, &mut p);
        }
        put(&surface, p);
    });
}

fn release_pressed(surface: &Surface, p: &mut Pointer) {
    for v in p.pressed.drain(..) {
        set_state(surface, &v, PRESSED, false);
    }
}

// --- Presses ------------------------------------------------------------------------

/// The press a pointer down at `(x, y)` on `target` starts: the pressable
/// text span under it, else the innermost enabled view listening to
/// presses.
fn find_press(
    surface: &Surface,
    target: &NshView,
    views: &[NshView],
    x: f32,
    y: f32,
    modifiers: Modifiers,
    clicks: u32,
) -> Option<Press> {
    let generation = surface.input.next_gen.get();
    surface.input.next_gen.set(generation + 1);
    {
        let s = target.state();
        if let Some(text) = &s.text
            && !text.text.links.is_empty()
        {
            drop(s);
            let (lx, ly) = local(target, x, y);
            let s = target.state();
            let text = s.text.as_ref()?;
            let link = crate::text::char_at(&s, lx, ly).and_then(|i| text.text.link_at(i));
            if let Some(link) = link
                && has_press(link.events)
            {
                return Some(
                    Press::new(
                        target.clone(),
                        link.node,
                        link.events,
                        s.props.long_press_delay,
                        generation,
                    )
                    .clicked(modifiers.core(), clicks),
                );
            }
        }
    }
    nsh_core::input::pick_press(
        views.iter().map(|v| {
            let s = v.state();
            (
                v.clone(),
                s.id,
                s.events,
                s.props.long_press_delay,
                s.props.accessibility.state.disabled,
            )
        }),
        generation,
    )
    .map(|p| p.clicked(modifiers.core(), clicks))
}

fn press_in(surface: &Rc<Surface>, press: &mut Press, at: (f32, f32)) {
    if let Some(kind) = press.press_in() {
        press_event(surface, press, kind, at);
    }
}

/// Ends a press: `onPressUp`, then `onPress` if `fire` (released inside)
/// and it was no long press. `at` is the pointer in root coordinates.
fn press_out(surface: &Rc<Surface>, press: &mut Press, fire: bool, at: (f32, f32)) {
    for kind in press.press_out(fire) {
        press_event(surface, press, kind, at);
    }
}

/// Sends `kind` of `press` with the pointer at `(x, y)` (root coordinates).
fn press_event(surface: &Surface, press: &Press, kind: EventKind, (x, y): (f32, f32)) {
    log::debug!(target: "nsh::input", "{} on {}", kind.prop_name(), press.node);
    let (location_x, location_y) = local(&press.view, x, y);
    let event = nsh_core::PressEvent {
        position: nsh_core::geometry::point(Points(location_x), Points(location_y)),
        page_position: nsh_core::geometry::point(Points(x), Points(y)),
        modifiers: press.modifiers,
        clicks: press.clicks,
    };
    surface.event(press.target(kind), kind, EventPayload::Press(event));
}

fn cancel_press(surface: &Rc<Surface>, p: &mut Pointer) {
    if let Some(mut press) = p.press.take() {
        press_out(surface, &mut press, false, (p.x, p.y));
    }
}

/// Whether a release at `(x, y)` (root coordinates) is on `view`, its hit
/// slop and a small tolerance around them.
fn released_inside(view: &NshView, x: f32, y: f32) -> bool {
    let (lx, ly) = local(view, x, y);
    let s = view.state();
    input::released_inside(
        nsh_core::geometry::point(Points(lx), Points(ly)),
        s.frame.size,
        s.props.hit_slop,
    )
}

// --- Pans ---------------------------------------------------------------------------

fn pan_payload(surface: &Surface, id: NodeId, p: &Pointer, t: (f32, f32)) -> EventPayload {
    let (value_x, value_y) = surface.anim.borrow().pan_values(id);
    let v = p.velocity.velocity();
    EventPayload::Pan {
        origin: nsh_core::geometry::point(Points(p.start.0), Points(p.start.1)),
        translation: nsh_core::geometry::point(Points(t.0), Points(t.1)),
        velocity_x: v.0,
        velocity_y: v.1,
        value_x: value_x.map(Points),
        value_y: value_y.map(Points),
    }
}

fn pan_start(surface: &Rc<Surface>, view: &NshView, p: &Pointer) {
    let (id, events) = {
        let s = view.state();
        (s.id, s.events)
    };
    surface.anim.borrow_mut().pan_began(id);
    if events.contains(EventKind::PanStart) {
        let payload = pan_payload(surface, id, p, (0.0, 0.0));
        surface.event(id, EventKind::PanStart, payload);
    }
}

fn pan_move(surface: &Rc<Surface>, view: &NshView, tx: f32, ty: f32) {
    let id = view.state().id;
    surface.anim.borrow_mut().pan_moved(id, tx, ty);
    surface.write_animations();
    surface.ensure_ticking();
}

/// Reports the end of a pan (`write`: the values may be written now; not
/// while a batch is applied).
fn pan_end(surface: &Rc<Surface>, view: &NshView, p: &Pointer, write: bool) {
    let (id, events) = {
        let s = view.state();
        (s.id, s.events)
    };
    if write {
        surface.write_animations();
    }
    if events.contains(EventKind::PanEnd) {
        let t = (p.x - p.start.0, p.y - p.start.1);
        let payload = pan_payload(surface, id, p, t);
        surface.event(id, EventKind::PanEnd, payload);
    }
}

// --- Pinch and rotation -------------------------------------------------------------

fn transform_payload(key: &'static str, amount: f32) -> EventPayload {
    EventPayload::Map(vec![
        (key, PayloadValue::Number(amount as f64)),
        ("velocity", PayloadValue::Number(0.0)),
    ])
}

fn transform_view(surface: &Surface, view: &NshView) -> Transform {
    let (id, events) = {
        let s = view.state();
        (s.id, s.events)
    };
    let (pinch, rotation) = transforms(&gesture_values(surface, view, id), events);
    Transform {
        view: view.clone(),
        pinch,
        rotation,
        zoom: false,
        scale: 1.0,
        degrees: 0.0,
        at: (0.0, 0.0),
    }
}

/// Whether a pinch at `view` pinches it: it zooms (a zoomable scroll
/// view) or has native pinch values.
fn pinches(surface: &Rc<Surface>, view: &NshView) -> bool {
    if crate::scroll::pinches(surface, view) {
        return true;
    }
    let s = view.state();
    transforms(&gesture_values(surface, view, s.id), s.events).0
}

/// The pinch of `view` ([`pinches`]) at `(x, y)` (root coordinates): it
/// zooms a zoomable scroll view, nearer than the pinch values it may also
/// have.
fn pinch_view(surface: &Rc<Surface>, view: &NshView, x: f32, y: f32) -> Transform {
    let mut t = transform_view(surface, view);
    t.rotation = false;
    t.zoom = crate::scroll::pinches(surface, view);
    t.at = (x, y);
    t
}

fn transform_begin(surface: &Rc<Surface>, t: &Transform) {
    if t.zoom {
        return crate::scroll::pinch_begin(surface, &t.view);
    }
    let (id, events) = {
        let s = t.view.state();
        (s.id, s.events)
    };
    {
        let mut anim = surface.anim.borrow_mut();
        if t.pinch {
            anim.transform_began(id, false);
        }
        if t.rotation {
            anim.transform_began(id, true);
        }
    }
    if t.pinch && events.contains(EventKind::PinchStart) {
        surface.event(id, EventKind::PinchStart, transform_payload("scale", 1.0));
    }
    if t.rotation && events.contains(EventKind::RotationStart) {
        let payload = transform_payload("rotation", 0.0);
        surface.event(id, EventKind::RotationStart, payload);
    }
}

fn transform_move(surface: &Rc<Surface>, t: &Transform) {
    if t.zoom {
        let (x, y) = local(&t.view, t.at.0, t.at.1);
        return crate::scroll::pinch(surface, &t.view, t.scale, x, y);
    }
    let id = t.view.state().id;
    {
        let mut anim = surface.anim.borrow_mut();
        if t.pinch {
            anim.transform_moved(id, false, t.scale);
        }
        if t.rotation {
            anim.transform_moved(id, true, t.degrees);
        }
    }
    surface.write_animations();
    surface.ensure_ticking();
}

fn transform_end(surface: &Rc<Surface>, t: &Transform) {
    if t.zoom {
        let (x, y) = local(&t.view, t.at.0, t.at.1);
        return crate::scroll::pinch_end(surface, &t.view, x, y);
    }
    let (id, events) = {
        let s = t.view.state();
        (s.id, s.events)
    };
    if t.pinch && events.contains(EventKind::PinchEnd) {
        surface.event(id, EventKind::PinchEnd, transform_payload("scale", t.scale));
    }
    if t.rotation && events.contains(EventKind::RotationEnd) {
        let payload = transform_payload("rotation", t.degrees);
        surface.event(id, EventKind::RotationEnd, payload);
    }
}

/// A second finger went down (`p`, not in the list yet): pinches /
/// rotates the view either finger would, ending what the first one did.
fn start_two_finger(surface: &Rc<Surface>, p: &mut Pointer) -> bool {
    let other = {
        let pointers = surface.input.pointers.borrow();
        let mut touches = pointers.iter().filter(|o| o.touch);
        match (touches.next(), touches.next()) {
            (Some(o), None) => o.key,
            _ => return false,
        }
    };
    let Some(mut o) = take(surface, other) else {
        return false;
    };
    let Some(view) = p.pinch.clone().or_else(|| o.pinch.clone()) else {
        put(surface, o);
        return false;
    };
    for q in [&mut *p, &mut o] {
        cancel_press(surface, q);
        release_pressed(surface, q);
    }
    match std::mem::replace(&mut o.mode, Mode::TwoFinger) {
        Mode::Pan(pan) => pan_end(surface, &pan, &o, true),
        Mode::Scroll(scroll, _) => crate::scroll::drag_end(surface, &scroll, 0.0, 0.0),
        _ => {}
    }
    p.mode = Mode::TwoFinger;
    let transform = transform_view(surface, &view);
    transform_begin(surface, &transform);
    *surface.input.two.borrow_mut() = Some(TwoFinger {
        keys: [o.key, p.key],
        pinch: Pinch::new(
            nsh_core::geometry::point(Points(o.x), Points(o.y)),
            nsh_core::geometry::point(Points(p.x), Points(p.y)),
        ),
        transform,
    });
    put(surface, o);
    true
}

fn two_finger_moved(surface: &Rc<Surface>) {
    let transform = {
        let mut two = surface.input.two.borrow_mut();
        let Some(t) = two.as_mut() else { return };
        let positions = {
            let pointers = surface.input.pointers.borrow();
            let at = |key: Key| {
                let p = pointers.iter().find(|p| p.key == key)?;
                Some(nsh_core::geometry::point(Points(p.x), Points(p.y)))
            };
            at(t.keys[0]).zip(at(t.keys[1]))
        };
        let Some((a, b)) = positions else { return };
        let (scale, rotation) = t.pinch.at(a, b);
        t.transform.scale = scale;
        t.transform.degrees = rotation.0.to_degrees();
        t.transform.clone()
    };
    transform_move(surface, &transform);
}

/// A finger of the pair lifted: the gesture ends, the other finger does
/// nothing more until it lifts.
fn end_two_finger(surface: &Rc<Surface>) {
    let Some(t) = surface.input.two.borrow_mut().take() else {
        return;
    };
    for p in surface.input.pointers.borrow_mut().iter_mut() {
        if t.keys.contains(&p.key) {
            p.mode = Mode::Free;
        }
    }
    transform_end(surface, &t.transform);
}

/// A Ctrl + wheel step of `dy` points (negative: zooms in) at `(x, y)`:
/// pinches the view under it that pinches, ending once the steps stop.
/// Returns whether a view took it.
fn wheel_zoom(surface: &Rc<Surface>, x: f32, y: f32, dy: f32) -> bool {
    let input = &surface.input;
    let generation = input.next_gen.get();
    input.next_gen.set(generation + 1);
    let current = input.zoom.borrow_mut().take();
    let mut t = match current {
        Some((t, _)) => t,
        None => {
            let Some(hit) = pick(&surface.input_root(), x, y, true) else {
                return false;
            };
            // Only views with pinch values: Ctrl + wheel never zooms a
            // scroll view, it scrolls it.
            let view = chain(&hit.view).into_iter().find(|v| {
                let s = v.state();
                transforms(&gesture_values(surface, v, s.id), s.events).0
            });
            let Some(view) = view else { return false };
            let mut t = transform_view(surface, &view);
            t.rotation = false;
            transform_begin(surface, &t);
            t
        }
    };
    t.scale *= zoom_factor(dy);
    transform_move(surface, &t);
    *input.zoom.borrow_mut() = Some((t, generation));
    let weak = Rc::downgrade(surface);
    after_ms(ZOOM_IDLE, move || {
        let Some(surface) = weak.upgrade() else {
            return;
        };
        let ended = {
            let mut zoom = surface.input.zoom.borrow_mut();
            match zoom.as_ref() {
                Some((_, g)) if *g == generation => zoom.take(),
                _ => None,
            }
        };
        if let Some((t, _)) = ended {
            transform_end(&surface, &t);
        }
    });
    true
}

/// The scale a Ctrl + wheel scroll of `dy` points pinches by: one notch is
/// one [`input::ZOOM_STEP`], scrolling up zooms in.
fn zoom_factor(dy: f32) -> f32 {
    input::zoom_factor(dy / ZOOM_NOTCH.0)
}

// --- Hover --------------------------------------------------------------------------

/// The mouse moved to `(x, y)` with `button` held: updates `HOVERED`
/// along the views under it and the hosted item under it; returns what is
/// under it.
fn hover(
    surface: &Rc<Surface>,
    x: f32,
    y: f32,
    modifiers: Modifiers,
    button: Option<nsh_core::MouseButton>,
) -> Option<Hit> {
    let input = &surface.input;
    let tracking = !input.hover_tracked.borrow().is_empty() || !input.hovered.borrow().is_empty();
    let pressed = input.pointers.borrow().iter().any(|p| p.key == Key::Mouse);
    let hit = pick(&surface.input_root(), x, y, true);
    // The scroll views under the mouse show their indicators.
    if let Some(hit) = &hit {
        for v in chain(&hit.view)
            .iter()
            .filter(|v| v.kind() == ViewKind::Scroll)
        {
            crate::scroll::hovered(surface, v);
        }
    }
    if tracking {
        let views = match &hit {
            Some(hit) => chain(&hit.view).into_iter().filter(hoverable).collect(),
            None => Vec::new(),
        };
        set_hovered(surface, views, (x, y), modifiers, button);
    }
    // The same pick says which link of a text the mouse is over.
    let link = hit
        .as_ref()
        .filter(|h| h.item.is_none())
        .and_then(|h| link_under(&h.view, x, y).map(|l| (h.view.clone(), l)));
    hover_link(surface, link, (x, y), modifiers, button);
    // While the mouse is down, its moves go to what it pressed.
    if !pressed {
        let item = hit
            .as_ref()
            .and_then(|h| h.item.clone().map(|n| Item::Hosted(h.view.clone(), n)));
        set_hover_item(surface, item, (x, y), modifiers);
    }
    hit
}

/// The link of `view`'s text under the mouse at `(x, y)` (root
/// coordinates), if any.
fn link_under(view: &NshView, x: f32, y: f32) -> Option<nsh_core::TextLink> {
    if view
        .state()
        .text
        .as_ref()
        .is_none_or(|t| t.text.links.is_empty())
    {
        return None;
    }
    let (lx, ly) = local(view, x, y);
    let s = view.state();
    let text = s.text.as_ref()?;
    crate::text::char_at(&s, lx, ly).and_then(|i| text.text.link_at(i).copied())
}

/// The mouse at `at` (root coordinates) is over `link` of a text view
/// (none: no link): a link listening hears `onMouseEnter` when the mouse
/// comes over its characters and `onMouseLeave` when it leaves them, as a
/// view does (the core shows a link's hint, its URL, by them).
fn hover_link(
    surface: &Surface,
    link: Option<(NshView, nsh_core::TextLink)>,
    (x, y): (f32, f32),
    modifiers: Modifiers,
    button: Option<nsh_core::MouseButton>,
) {
    let input = &surface.input;
    let same = input.link_hovered.borrow().as_ref().map(|(_, l)| l.node)
        == link.as_ref().map(|(_, l)| l.node);
    let moved = same.then_some(EventKind::MouseMove);
    let old = if same {
        None
    } else {
        input.link_hovered.replace(link.clone())
    };
    for (kind, hovered) in [
        (EventKind::MouseLeave, old),
        (moved.unwrap_or(EventKind::MouseEnter), link),
    ] {
        // A move tells a link that hears the pointer coming (its hint
        // follows the pointer while it waits).
        let listens = |l: &nsh_core::TextLink| {
            l.events.contains(if kind == EventKind::MouseMove {
                EventKind::MouseEnter
            } else {
                kind
            })
        };
        if let Some((view, l)) = hovered
            && listens(&l)
        {
            let (lx, ly) = local(&view, x, y);
            let event = nsh_core::MouseEvent::new(
                nsh_core::geometry::point(Points(lx), Points(ly)),
                nsh_core::geometry::point(Points(x), Points(y)),
                modifiers.core(),
                button,
            );
            surface.event(l.node, kind, EventPayload::Mouse(event));
        }
    }
}

/// `onMouseMove` with the mouse at `at` (root coordinates) over `hit`,
/// `modifiers` and `button` held: the views under it and the views they
/// are inside that listen hear it, inside out, each with the position in
/// it. Real motion and modifier changes only: views a batch moves under a
/// still mouse are entered ([`rehover`]), not moved over.
fn mouse_moved(
    surface: &Surface,
    hit: Option<&Hit>,
    at: (f32, f32),
    modifiers: Modifiers,
    button: Option<nsh_core::MouseButton>,
) {
    if surface.input.mouse_tracked.borrow().is_empty() {
        return;
    }
    let Some(hit) = hit else {
        return;
    };
    for view in chain(&hit.view) {
        mouse_event(surface, &view, EventKind::MouseMove, at, modifiers, button);
    }
}

/// `kind` (`onMouseEnter`, `onMouseLeave`, `onMouseMove`) of `view`, if it
/// listens, with the mouse at `(x, y)` (root coordinates).
fn mouse_event(
    surface: &Surface,
    view: &NshView,
    kind: EventKind,
    (x, y): (f32, f32),
    modifiers: Modifiers,
    button: Option<nsh_core::MouseButton>,
) {
    let id = {
        let s = view.state();
        if !s.events.contains(kind) {
            return;
        }
        s.id
    };
    let (location_x, location_y) = local(view, x, y);
    let event = nsh_core::MouseEvent::new(
        nsh_core::geometry::point(Points(location_x), Points(location_y)),
        nsh_core::geometry::point(Points(x), Points(y)),
        modifiers.core(),
        button,
    );
    surface.event(id, kind, EventPayload::Mouse(event));
}

/// `onMouseUp` of the views under the mouse at `(x, y)` (root coordinates)
/// and the views they are inside, inside out, each with the mouse in it and
/// the button that was released.
fn mouse_up(
    surface: &Surface,
    x: f32,
    y: f32,
    modifiers: Modifiers,
    button: nsh_core::MouseButton,
) {
    let Some(hit) = pick(&surface.input_root(), x, y, true) else {
        return;
    };
    for view in chain(&hit.view) {
        let id = {
            let state = view.state();
            if !state.events.contains(EventKind::MouseUp) {
                continue;
            }
            state.id
        };
        let (location_x, location_y) = local(&view, x, y);
        let event = nsh_core::MouseEvent::released(
            nsh_core::geometry::point(Points(location_x), Points(location_y)),
            nsh_core::geometry::point(Points(x), Points(y)),
            modifiers.core(),
            button,
        );
        surface.event(id, EventKind::MouseUp, EventPayload::Mouse(event));
    }
}

/// A mouse button numbered as [`PointerEvent::button`] numbers them.
fn mouse_button(button: u8) -> Option<nsh_core::MouseButton> {
    use nsh_core::MouseButton as B;
    Some(match button {
        0 => B::Left,
        1 => B::Right,
        2 => B::Middle,
        3 => B::Back,
        4 => B::Forward,
        _ => return None,
    })
}

/// The views under the mouse are `views` (innermost first), the mouse at
/// `at` (root coordinates): those it left hear so from the inside out,
/// then those it came over from the outside in, as with the DOM's
/// `mouseleave` / `mouseenter`.
fn set_hovered(
    surface: &Surface,
    views: Vec<NshView>,
    at: (f32, f32),
    modifiers: Modifiers,
    button: Option<nsh_core::MouseButton>,
) {
    let old = std::mem::replace(&mut *surface.input.hovered.borrow_mut(), views.clone());
    let (left, entered) = input::hover_changes(&old, &views);
    for v in left {
        set_state(surface, v, HOVERED, false);
        mouse_event(surface, v, EventKind::MouseLeave, at, modifiers, button);
    }
    for v in entered {
        set_state(surface, v, HOVERED, true);
        mouse_event(surface, v, EventKind::MouseEnter, at, modifiers, button);
    }
}

/// The keyboard's modifiers changed (`modifiers` held now): while the
/// mouse rests over the surface with no button down, the views under it
/// that listen hear `onMouseMove` again where it is, with the new
/// modifiers (an editor underlines a definition while Mod is held), as
/// they would on the next move.
pub(crate) fn modifiers_changed(surface: &Surface, modifiers: Modifiers) {
    let input = &surface.input;
    input.modifiers.set(modifiers);
    if input.button.get().is_some() || input.pointers.borrow().iter().any(|p| p.key == Key::Mouse) {
        return;
    }
    if let Some((x, y)) = input.last.get() {
        let _in = crate::window::enter(surface, input.last_window.get());
        let hit = pick(&surface.input_root(), x, y, true);
        mouse_moved(surface, hit.as_ref(), (x, y), modifiers, None);
    }
}

/// Picks the hovered views again under a mouse that did not move: after a
/// batch or a scroll moved views under it (or away), as on macOS.
pub(crate) fn rehover(surface: &Surface) {
    let input = &surface.input;
    if input.hover_tracked.borrow().is_empty() && input.hovered.borrow().is_empty() {
        return;
    }
    let Some((x, y)) = input.last.get() else {
        return;
    };
    let _in = crate::window::enter(surface, input.last_window.get());
    let views = match pick(&surface.input_root(), x, y, true) {
        Some(hit) => chain(&hit.view).into_iter().filter(hoverable).collect(),
        None => Vec::new(),
    };
    set_hovered(
        surface,
        views,
        (x, y),
        input.modifiers.get(),
        input.button.get(),
    );
}

/// The hosted item under the mouse is `item`: the one it left hears so,
/// the one under it gets the move.
fn set_hover_item(surface: &Rc<Surface>, item: Option<Item>, at: (f32, f32), modifiers: Modifiers) {
    let old = std::mem::replace(&mut *surface.input.hover_item.borrow_mut(), item.clone());
    if let Some(old) = old
        && !item.as_ref().is_some_and(|i| i.same(&old))
    {
        old.send(surface, PointerKind::Leave, at, 0, modifiers);
    }
    if let Some(item) = item {
        item.send(surface, PointerKind::Move, at, 0, modifiers);
    }
}

// --- Wheel and touchpad scrolling ---------------------------------------------------

/// How a scroll event scrolls.
#[derive(Debug, Clone, Copy, PartialEq)]
enum WheelInput {
    /// A mouse wheel notch (points).
    Step,
    /// A precise (touchpad) scroll moved by points; `phased` when its
    /// gesture has phases (it ends by them rather than a pause).
    Touchpad { phased: bool },
    /// The precise scroll ended: by its phase (`fling`: it glides on with
    /// its velocity) or a pause.
    Stop { fling: bool },
}

/// The innermost scroll view or multiline field at `(x, y)` that can move
/// by `(dx, dy)` (a new gesture falls through at an edge). Scroll views
/// along the wheel's axis take it: a vertical wheel over a carousel
/// scrolls the page around it, as in browsers; horizontal views take
/// vertical wheels only where nothing around scrolls vertically.
fn scroll_target(surface: &Surface, x: f32, y: f32, dx: f32, dy: f32) -> Option<NshView> {
    let hit = pick(&surface.input_root(), x, y, true)?;
    input::scroll_target(
        chain(&hit.view),
        Points(dx),
        Points(dy),
        |v| {
            if v.kind() == ViewKind::Input {
                (crate::text_input::can_scroll(v, -1.0) || crate::text_input::can_scroll(v, 1.0))
                    .then_some(false)
            } else {
                v.state().scroll.as_ref().map(|s| s.horizontal)
            }
        },
        |v| match v.kind() {
            ViewKind::Input => dy.abs() > dx.abs() && crate::text_input::can_scroll(v, dy),
            ViewKind::Scroll => crate::scroll::can_scroll(v, dx, dy),
            _ => false,
        },
    )
}

/// Apply a delta to the latched target, even when it has reached its edge.
fn scroll_wheel(surface: &Rc<Surface>, view: &NshView, dx: f32, dy: f32) {
    if view.kind() == ViewKind::Input {
        crate::text_input::wheel(view, dy);
    } else {
        crate::scroll::wheel(surface, view, dx, dy);
    }
}

/// Whether `view` is still shown in its surface.
fn shown(view: &NshView) -> bool {
    if !view.attached() {
        return false;
    }
    let mut current = Some(view.clone());
    while let Some(v) = current {
        {
            let s = v.state();
            if s.style.hidden || s.concealed {
                return false;
            }
        }
        current = v.parent_view();
    }
    true
}

/// A scroll event at `(x, y)` (`time` in ms); returns whether a scroll
/// view took it.
fn wheel_input(
    surface: &Rc<Surface>,
    x: f32,
    y: f32,
    dx: f32,
    dy: f32,
    time: f64,
    kind: WheelInput,
) -> bool {
    let input = &surface.input;
    match kind {
        WheelInput::Step => {
            if dx == 0.0 && dy == 0.0 {
                return false;
            }
            // One scroll stays on its view, as in browsers: an inner view
            // passing under the pointer does not take it over, and the view
            // reaching its edge does not hand the rest to an outer one.
            let horizontal = dx.abs() > dy.abs();
            let latched = match &*input.latch.borrow() {
                Some((view, h, last))
                    if latch_holds(*h, *last, horizontal, time) && shown(view) =>
                {
                    Some(view.clone())
                }
                _ => None,
            };
            let Some(view) = latched.or_else(|| scroll_target(surface, x, y, dx, dy)) else {
                input.latch.borrow_mut().take();
                return false;
            };
            *input.latch.borrow_mut() = Some((view.clone(), horizontal, time));
            // Lines of `LINE` points, or the view's own (`wheelLineHeight`);
            // a `smoothWheel` view glides them on Chromium's curve.
            let (dx, dy) = if view.kind() == ViewKind::Scroll {
                let line = crate::events::LINE;
                let line = nsh_core::geometry::point(Points(line), Points(line));
                match crate::scroll::wheel_notch(surface, &view, dx, dy, line) {
                    Some(d) => d,
                    None => return true,
                }
            } else {
                (dx, dy)
            };
            // Without a begin, the scroll module takes it as a mouse wheel:
            // it settles (and snaps) by itself once the notches stop.
            scroll_wheel(surface, &view, dx, dy);
            true
        }
        WheelInput::Touchpad { phased } => {
            // Phaseless devices and a field's native momentum expire by idle
            // time, including when the timer has not run before this event.
            let expired = input
                .wheel
                .borrow()
                .as_ref()
                .is_some_and(|w| !w.phased && time - w.last >= TOUCHPAD_IDLE);
            if expired {
                wheel_input(
                    surface,
                    x,
                    y,
                    0.0,
                    0.0,
                    time,
                    WheelInput::Stop { fling: false },
                );
            }
            if dx == 0.0 && dy == 0.0 {
                return input.wheel.borrow().is_some();
            }
            if input.wheel.borrow().is_none() && swallow_momentum(input, time) {
                return true;
            }
            // After a hold the scroll goes where it points: the held view
            // keeps it only if it scrolls that way.
            let held = match &*input.wheel.borrow() {
                Some(w) if w.held => Some(w.view.clone()),
                _ => None,
            };
            if let Some(held) = held {
                if scroll_target(surface, x, y, dx, dy).as_ref() == Some(&held) {
                    *input.wheel.borrow_mut() = Some(Wheel::new(held, time, phased));
                } else {
                    input.wheel.borrow_mut().take();
                    crate::scroll::wheel_end(surface, &held, 0.0, 0.0);
                }
            }
            if input.wheel.borrow().is_none() {
                let Some(view) = scroll_target(surface, x, y, dx, dy) else {
                    return false;
                };
                *input.wheel.borrow_mut() = Some(Wheel::new(view.clone(), time, phased));
                if view.kind() == ViewKind::Scroll {
                    crate::scroll::wheel_begin(surface, &view);
                }
            }
            let view = {
                let mut wheel = input.wheel.borrow_mut();
                let Some(w) = wheel.as_mut() else {
                    return false;
                };
                w.last = time;
                w.total.0 += dx;
                w.total.1 += dy;
                w.velocity.add(
                    time,
                    nsh_core::geometry::point(Points(w.total.0), Points(w.total.1)),
                );
                w.view.clone()
            };
            if !phased {
                watch_touchpad(surface);
            }
            scroll_wheel(surface, &view, dx, dy);
            true
        }
        WheelInput::Stop { fling } => {
            let Some(mut w) = input.wheel.borrow_mut().take() else {
                return false;
            };
            // Fields have no scroll-view physics. Keep their target for the
            // system's momentum, then release it on idle or a new begin.
            if w.view.kind() == ViewKind::Input {
                if fling && !w.held {
                    w.phased = false;
                    w.last = time;
                    *input.wheel.borrow_mut() = Some(w);
                    watch_touchpad(surface);
                }
                return true;
            }
            // A gesture that ended by its phase (fingers lifted) glides on
            // with its velocity, and the system's momentum that follows is
            // swallowed; one that ended by a pause glides no more (Windows'
            // own inertia comes as more deltas, which it took).
            let (vx, vy) = if fling && !w.held {
                w.velocity.add(
                    time,
                    nsh_core::geometry::point(Points(w.total.0), Points(w.total.1)),
                );
                input.momentum.set(Some(time));
                w.velocity.velocity()
            } else {
                (0.0, 0.0)
            };
            crate::scroll::wheel_end(surface, &w.view, vx, vy);
            true
        }
    }
}

/// Whether a precise scroll delta at `time` (ms), with no gesture going
/// on, is the system's momentum after a gesture that ended by its phase
/// (which glides by itself): deltas that keep coming after it are.
fn swallow_momentum(input: &Input, time: f64) -> bool {
    match input.momentum.get() {
        Some(last) if time - last < TOUCHPAD_IDLE => {
            input.momentum.set(Some(time));
            true
        }
        _ => {
            input.momentum.set(None);
            false
        }
    }
}

/// The phase of a touchpad gesture (GPUI's `TouchPhase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GesturePhase {
    /// Fingers touched (the event may have no delta yet).
    Began,
    /// They moved (or the system's momentum moved, with no phase).
    Moved,
    /// They lifted.
    Ended,
    /// The system took the gesture.
    Cancelled,
}

/// A touchpad scroll event in `phase`: [`wheel`] with the gesture's begin
/// and end. Fingers resting on the touchpad stop a glide; lifting them
/// glides on with the gesture's velocity. Touchpads whose events have no
/// phases (every event [`GesturePhase::Moved`]) end once they pause.
pub(crate) fn touchpad(surface: &Rc<Surface>, event: WheelEvent, phase: GesturePhase) -> bool {
    let input = &surface.input;
    let time = event.time * 1000.0;
    let (x, y) = (event.x, event.y);
    match phase {
        GesturePhase::Began => {
            input.momentum.set(None);
            wheel_input(
                surface,
                x,
                y,
                0.0,
                0.0,
                time,
                WheelInput::Stop { fling: false },
            );
            if event.dx == 0.0 && event.dy == 0.0 {
                touchpad_hold(surface, x, y, time);
                return input.wheel.borrow().is_some();
            }
        }
        GesturePhase::Moved => {
            // A held gesture whose fingers lifted without scrolling (the
            // system cancelled it: GPUI sends a phaseless empty event).
            let held = input.wheel.borrow().as_ref().is_some_and(|w| w.held);
            if held && event.dx == 0.0 && event.dy == 0.0 {
                wheel_input(
                    surface,
                    x,
                    y,
                    0.0,
                    0.0,
                    time,
                    WheelInput::Stop { fling: false },
                );
                return true;
            }
        }
        GesturePhase::Ended | GesturePhase::Cancelled => {}
    }
    let phased =
        phase != GesturePhase::Moved || input.wheel.borrow().as_ref().is_some_and(|w| w.phased);
    if event.modifiers.ctrl && event.dy != 0.0 && wheel_zoom(surface, x, y, event.dy) {
        return true;
    }
    let ongoing = input.wheel.borrow().is_some();
    let handled = wheel_input(
        surface,
        x,
        y,
        event.dx,
        event.dy,
        time,
        WheelInput::Touchpad { phased },
    );
    if matches!(phase, GesturePhase::Ended | GesturePhase::Cancelled) {
        let fling = phase == GesturePhase::Ended;
        wheel_input(surface, x, y, 0.0, 0.0, time, WheelInput::Stop { fling });
    }
    handled || ongoing
}

/// A touchpad pinch event in `phase` at `(x, y)`: `delta` is GPUI's (the
/// change of the scale: relative to the last one on macOS and Windows, of
/// the gesture's absolute scale on Linux). Pinches the view under the
/// pointer that pinches, from the gesture's begin to its end.
pub(crate) fn touchpad_pinch(
    surface: &Rc<Surface>,
    x: f32,
    y: f32,
    delta: f32,
    phase: GesturePhase,
) {
    let input = &surface.input;
    if pinch_event(surface, x, y, delta, phase) {
        return;
    }
    if phase == GesturePhase::Began {
        if let Some((old, _)) = input.pinch.borrow_mut().take() {
            transform_end(surface, &old);
        }
        let Some(hit) = pick(&surface.input_root(), x, y, true) else {
            return;
        };
        let view = chain(&hit.view).into_iter().find(|v| pinches(surface, v));
        let Some(view) = view else { return };
        let t = pinch_view(surface, &view, x, y);
        transform_begin(surface, &t);
        *input.pinch.borrow_mut() = Some((t, 1.0));
    }
    if delta != 0.0 {
        let t = {
            let mut pinch = input.pinch.borrow_mut();
            let Some((t, absolute)) = pinch.as_mut() else {
                return;
            };
            *absolute = pinch_scale(t.scale, *absolute, delta);
            t.scale = *absolute;
            t.at = (x, y);
            t.clone()
        };
        transform_move(surface, &t);
    }
    if matches!(phase, GesturePhase::Ended | GesturePhase::Cancelled)
        && let Some((t, _)) = input.pinch.borrow_mut().take()
    {
        transform_end(surface, &t);
    }
}

/// `onPinch` for a touchpad pinch event in `phase` at `(x, y)` (`delta`:
/// GPUI's): the nearest view around the one under the pointer that
/// listens hears the pinch from its start to its end ([`WheelLatch`]).
/// Returns whether that view takes it ([`input::wheel_listener`]: no view
/// that pinches natively is nearer, nor is it one), so nothing pinches
/// natively.
fn pinch_event(surface: &Rc<Surface>, x: f32, y: f32, delta: f32, phase: GesturePhase) -> bool {
    let input = &surface.input;
    let (step, pinch_phase) = match phase {
        GesturePhase::Began => {
            input.pinch_scale.set(1.0);
            (WheelStep::Begin, nsh_core::PinchPhase::Start)
        }
        GesturePhase::Moved => (WheelStep::Continue, nsh_core::PinchPhase::Move),
        GesturePhase::Ended | GesturePhase::Cancelled => {
            (WheelStep::End, nsh_core::PinchPhase::End)
        }
    };
    let routed = input.pinch_listener.borrow_mut().route(
        step,
        true,
        false,
        |v| shown(v) && v.state().events.contains(EventKind::Pinch),
        || {
            let hit = pick(&surface.input_root(), x, y, true)?;
            input::wheel_listener(
                chain(&hit.view),
                |v| v.state().events.contains(EventKind::Pinch),
                |v| pinches(surface, v),
            )
        },
    );
    let Some((view, takes)) = routed else {
        return false;
    };
    // The change of scale since the last event: GPUI's on macOS and
    // Windows; on Linux its delta changes the gesture's absolute scale.
    let relative = if cfg!(target_os = "linux") {
        let before = input.pinch_scale.get().max(0.01);
        input.pinch_scale.set(before + delta);
        (before + delta) / before - 1.0
    } else {
        delta
    };
    let (location_x, location_y) = local(&view, x, y);
    let pinch = nsh_core::PinchEvent::new(
        nsh_core::geometry::point(Points(location_x), Points(location_y)),
        nsh_core::geometry::point(Points(x), Points(y)),
        nsh_core::geometry::Percentage(relative),
        pinch_phase,
        input.modifiers.get().core(),
    );
    let id = view.state().id;
    surface.event(id, EventKind::Pinch, EventPayload::Pinch(pinch));
    takes
}

/// The scale of a touchpad pinch at `scale` (its absolute scale so far
/// `absolute`) after GPUI's `delta`.
fn pinch_scale(scale: f32, absolute: f32, delta: f32) -> f32 {
    let next = if cfg!(target_os = "linux") {
        // The platform's absolute scale changed by `delta`.
        absolute + delta
    } else {
        scale * (1.0 + delta)
    };
    next.max(0.01)
}

/// Fingers rest on the touchpad at `(x, y)`: hold the field or scroll view
/// under them, stopping a scroll view's glide until they scroll or lift.
fn touchpad_hold(surface: &Rc<Surface>, x: f32, y: f32, time: f64) {
    let Some(hit) = pick(&surface.input_root(), x, y, true) else {
        return;
    };
    let Some(view) = chain(&hit.view).into_iter().find(|v| {
        v.kind() == ViewKind::Scroll
            || (v.kind() == ViewKind::Input
                && (crate::text_input::can_scroll(v, -1.0)
                    || crate::text_input::can_scroll(v, 1.0)))
    }) else {
        return;
    };
    let mut wheel = Wheel::new(view.clone(), time, true);
    wheel.held = true;
    *surface.input.wheel.borrow_mut() = Some(wheel);
    if view.kind() == ViewKind::Scroll {
        crate::scroll::wheel_begin(surface, &view);
    }
}

/// Watches the precise scroll for the pause that ends it.
fn watch_touchpad(surface: &Rc<Surface>) {
    if surface.input.wheel_watch.replace(true) {
        return;
    }
    check_touchpad(surface, TOUCHPAD_IDLE);
}

fn check_touchpad(surface: &Rc<Surface>, ms: f64) {
    let weak = Rc::downgrade(surface);
    after_ms(ms.ceil() as u64, move || {
        let Some(surface) = weak.upgrade() else {
            return;
        };
        let now = surface.clock() * 1000.0;
        // Phased gestures end by their phases (fingers may rest a while).
        let last = surface
            .input
            .wheel
            .borrow()
            .as_ref()
            .filter(|w| !w.phased)
            .map(|w| w.last);
        match touchpad_wait(last, now) {
            Some(wait) => check_touchpad(&surface, wait),
            None => {
                surface.input.wheel_watch.set(false);
                if last.is_some() {
                    let stop = WheelInput::Stop { fling: false };
                    wheel_input(&surface, 0.0, 0.0, 0.0, 0.0, now, stop);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use nsh_core::{EdgeInsets, Points, TransformKind};

    use super::*;
    use crate::view::Hosted;

    fn view(
        parent: &NshView,
        id: NodeId,
        kind: ViewKind,
        frame: nsh_core::Bounds<Points>,
    ) -> NshView {
        let v = NshView::new(id, kind);
        v.state_mut().frame = frame;
        v.insert_before(parent, None);
        v
    }

    fn root() -> NshView {
        let root = NshView::new(ROOT_ID, ViewKind::View);
        root.state_mut().frame = crate::geom::rect(0.0, 0.0, 400.0, 400.0);
        root.set_invalidate(Rc::new(|| {}));
        root
    }

    fn at(root: &NshView, x: f32, y: f32) -> Option<NodeId> {
        pick(root, x, y, true).map(|h| h.view.id())
    }

    use crate::geom::rect;

    /// A title bar 200 × 40 at (10, 10) that drags the window, inside
    /// `parent`, with a text field at (100, 5) in it and a sibling view
    /// below it at (10, 60): (bar, field, sibling).
    fn title_bar(parent: &NshView) -> (NshView, NshView, NshView) {
        let bar = view(parent, 2, ViewKind::View, rect(10.0, 10.0, 200.0, 40.0));
        bar.state_mut().props.window_drag = Some(true);
        let field = view(&bar, 4, ViewKind::Input, rect(100.0, 5.0, 80.0, 30.0));
        let sibling = view(parent, 6, ViewKind::View, rect(10.0, 60.0, 200.0, 40.0));
        (bar, field, sibling)
    }

    fn listens(view: &NshView) {
        view.state_mut().events.set(EventKind::ContextMenu, true);
    }

    #[test]
    fn a_drag_area_s_own_listener_hears_its_secondary_click() {
        let root = root();
        let (bar, _, _) = title_bar(&root);
        listens(&bar);
        assert!(hears_context_menu(&root, 30.0, 30.0));
        // So does a listener inside it.
        let root = self::root();
        let (bar, _, _) = title_bar(&root);
        listens(&view(&bar, 8, ViewKind::View, rect(0.0, 0.0, 50.0, 40.0)));
        assert!(hears_context_menu(&root, 30.0, 30.0));
        assert!(!hears_context_menu(&root, 80.0, 30.0));
    }

    #[test]
    fn a_listener_around_a_drag_area_leaves_it_the_window_menu() {
        let root = root();
        let parent = view(&root, 10, ViewKind::View, rect(0.0, 0.0, 300.0, 200.0));
        listens(&parent);
        title_bar(&parent);
        assert!(!hears_context_menu(&root, 30.0, 30.0));
    }

    #[test]
    fn a_root_listener_leaves_a_drag_area_the_window_menu() {
        let root = root();
        listens(&root);
        title_bar(&root);
        assert!(!hears_context_menu(&root, 30.0, 30.0));
    }

    #[test]
    fn a_field_in_a_listening_drag_area_keeps_its_edit_menu() {
        let root = root();
        let (bar, _, _) = title_bar(&root);
        listens(&bar);
        assert!(!hears_context_menu(&root, 130.0, 30.0));
        assert!(hears_context_menu(&root, 30.0, 30.0));
    }

    #[test]
    fn a_listening_sibling_leaves_a_drag_area_the_window_menu() {
        let root = root();
        let (_, _, sibling) = title_bar(&root);
        listens(&sibling);
        assert!(!hears_context_menu(&root, 30.0, 30.0));
    }

    #[test]
    fn a_drag_area_with_no_listener_keeps_the_window_menu() {
        let root = root();
        title_bar(&root);
        assert!(!hears_context_menu(&root, 30.0, 30.0));
    }

    #[test]
    fn picks_the_innermost_topmost_view() {
        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(10.0, 10.0, 100.0, 100.0));
        view(&a, 4, ViewKind::View, rect(10.0, 10.0, 20.0, 20.0));
        // Above `a`, overlapping it.
        view(&root, 6, ViewKind::View, rect(80.0, 80.0, 50.0, 50.0));
        assert_eq!(at(&root, 25.0, 25.0), Some(4));
        assert_eq!(at(&root, 50.0, 50.0), Some(2));
        assert_eq!(at(&root, 90.0, 90.0), Some(6));
        assert_eq!(at(&root, 300.0, 300.0), Some(ROOT_ID));
    }

    #[test]
    fn hidden_and_concealed_views_are_not_hit() {
        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        a.state_mut().style.hidden = true;
        let b = view(&root, 4, ViewKind::View, rect(200.0, 0.0, 100.0, 100.0));
        b.state_mut().concealed = true;
        assert_eq!(at(&root, 50.0, 50.0), Some(ROOT_ID));
        assert_eq!(at(&root, 250.0, 50.0), Some(ROOT_ID));
    }

    #[test]
    fn pointer_events() {
        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        view(&a, 4, ViewKind::View, rect(0.0, 0.0, 50.0, 50.0));
        a.state_mut().props.pointer_events = PointerEvents::BoxNone;
        assert_eq!(at(&root, 25.0, 25.0), Some(4));
        assert_eq!(at(&root, 75.0, 75.0), Some(ROOT_ID));
        a.state_mut().props.pointer_events = PointerEvents::BoxOnly;
        assert_eq!(at(&root, 25.0, 25.0), Some(2));
        a.state_mut().props.pointer_events = PointerEvents::None;
        assert_eq!(at(&root, 25.0, 25.0), Some(ROOT_ID));
    }

    #[test]
    fn a_box_none_window_takes_the_pointer_over_its_views_only() {
        let root = root();
        // A panel at the top of a window larger than it.
        let panel = view(&root, 2, ViewKind::View, rect(100.0, 0.0, 200.0, 80.0));
        view(&panel, 4, ViewKind::View, rect(10.0, 10.0, 40.0, 40.0));
        assert!(takes_pointer(&root, 120.0, 20.0));
        assert!(takes_pointer(&root, 250.0, 60.0));
        // Below and beside it: the root's own, so nothing.
        assert!(!takes_pointer(&root, 200.0, 200.0));
        assert!(!takes_pointer(&root, 20.0, 20.0));
        // A view filling the root takes it, as in a `box-none` view…
        let fill = view(&root, 6, ViewKind::View, rect(0.0, 0.0, 400.0, 400.0));
        assert!(takes_pointer(&root, 200.0, 200.0));
        // …unless it is `box-none` itself.
        fill.state_mut().props.pointer_events = PointerEvents::BoxNone;
        assert!(!takes_pointer(&root, 200.0, 200.0));
        // Views the pointer cannot reach take nothing.
        let hidden = view(&fill, 8, ViewKind::View, rect(0.0, 300.0, 100.0, 100.0));
        hidden.state_mut().style.hidden = true;
        let none = view(&fill, 10, ViewKind::View, rect(200.0, 300.0, 100.0, 100.0));
        none.state_mut().props.pointer_events = PointerEvents::None;
        assert!(!takes_pointer(&root, 50.0, 350.0));
        assert!(!takes_pointer(&root, 250.0, 350.0));
        // A panel's hit slop reaches past its frame.
        panel.state_mut().props.hit_slop = EdgeInsets {
            bottom: Points(10.0),
            ..Default::default()
        };
        assert!(takes_pointer(&root, 200.0, 85.0));
        assert!(!takes_pointer(&root, 200.0, 95.0));
    }

    /// Whether `rects` hold `(x, y)`.
    fn in_rects(rects: &[nsh_core::Bounds<Points>], x: f32, y: f32) -> bool {
        rects.iter().any(|r| {
            x >= r.origin.x.0
                && y >= r.origin.y.0
                && x < r.origin.x.0 + r.size.width.0
                && y < r.origin.y.0 + r.size.height.0
        })
    }

    #[test]
    fn a_box_none_windows_rects_are_where_it_takes_the_pointer() {
        let root = root();
        // A `box-none` container filling the window, holding a panel with a
        // hit slop and a button inside it.
        let fill = view(&root, 2, ViewKind::View, rect(0.0, 0.0, 400.0, 400.0));
        fill.state_mut().props.pointer_events = PointerEvents::BoxNone;
        let panel = view(&fill, 4, ViewKind::View, rect(100.0, 20.0, 200.0, 80.0));
        panel.state_mut().props.hit_slop = EdgeInsets {
            bottom: Points(10.0),
            ..Default::default()
        };
        view(&panel, 6, ViewKind::View, rect(10.0, 10.0, 40.0, 40.0));
        // A menu clipped by its parent, which `overflow: hidden` cuts at
        // its bottom edge.
        let clip = view(&fill, 8, ViewKind::View, rect(20.0, 200.0, 100.0, 50.0));
        clip.state_mut().style.overflow_hidden = true;
        view(&clip, 10, ViewKind::View, rect(0.0, 30.0, 100.0, 100.0));
        // A dropdown below its field, reached through the overflow area.
        let field = view(&fill, 12, ViewKind::View, rect(200.0, 200.0, 100.0, 30.0));
        field.state_mut().overflow = Some(rect(0.0, 0.0, 100.0, 90.0));
        view(&field, 14, ViewKind::View, rect(0.0, 30.0, 100.0, 60.0));
        // `box-only`: what is in it outside it takes nothing.
        let only = view(&fill, 16, ViewKind::View, rect(20.0, 300.0, 50.0, 50.0));
        only.state_mut().props.pointer_events = PointerEvents::BoxOnly;
        view(&only, 18, ViewKind::View, rect(60.0, 0.0, 50.0, 50.0));
        // Hidden and `none` views take nothing.
        let hidden = view(&fill, 20, ViewKind::View, rect(300.0, 300.0, 50.0, 50.0));
        hidden.state_mut().style.hidden = true;
        let none = view(&fill, 22, ViewKind::View, rect(200.0, 330.0, 50.0, 50.0));
        none.state_mut().props.pointer_events = PointerEvents::None;
        // A `clipPath` inset by 10 cuts the view and what is in it.
        let cut = view(&fill, 24, ViewKind::View, rect(320.0, 20.0, 60.0, 60.0));
        cut.state_mut().style.effects = Some(std::sync::Arc::new(nsh_core::Effects {
            clip_path: Some(nsh_core::ClipInset::new().inset(Points(10.0))),
            ..Default::default()
        }));
        view(&cut, 26, ViewKind::View, rect(0.0, 40.0, 60.0, 60.0));
        // A `clipPath` reaching 20 past the view: what is in it outside the
        // view (through its overflow area) is taken up to the clip.
        let wide = view(&fill, 28, ViewKind::View, rect(320.0, 300.0, 40.0, 40.0));
        {
            let mut w = wide.state_mut();
            w.style.effects = Some(std::sync::Arc::new(nsh_core::Effects {
                clip_path: Some(nsh_core::ClipInset::new().inset(Points(-20.0))),
                ..Default::default()
            }));
            w.overflow = Some(rect(0.0, 0.0, 80.0, 40.0));
        }
        view(&wide, 30, ViewKind::View, rect(45.0, 0.0, 10.0, 10.0));
        view(&wide, 32, ViewKind::View, rect(65.0, 0.0, 10.0, 10.0));
        let rects = pointer_rects(&root);
        // The rectangles are exactly where a press is taken.
        for y in (0..400).step_by(5) {
            for x in (0..400).step_by(5) {
                let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
                assert_eq!(
                    in_rects(&rects, x, y),
                    takes_pointer(&root, x, y),
                    "at ({x}, {y})"
                );
            }
        }
        assert!(in_rects(&rects, 150.0, 105.0), "the panel's hit slop");
        assert!(!in_rects(&rects, 50.0, 260.0), "clipped by its parent");
        assert!(in_rects(&rects, 250.0, 280.0), "in the overflow area");
        assert!(!in_rects(&rects, 100.0, 320.0), "outside a box-only view");
        assert!(!in_rects(&rects, 325.0, 50.0), "outside a clip path");
        assert!(!in_rects(&rects, 350.0, 100.0), "below a clip path");
        assert!(in_rects(&rects, 350.0, 50.0), "inside a clip path");
        assert!(
            in_rects(&rects, 370.0, 305.0),
            "past the view, inside its clip path"
        );
        assert!(!in_rects(&rects, 390.0, 305.0), "past its clip path");
    }

    #[test]
    fn a_transformed_view_counts_by_its_bounds() {
        let root = root();
        // Scaled around its center: 50..150 becomes 0..200.
        let a = view(&root, 2, ViewKind::View, rect(50.0, 50.0, 100.0, 100.0));
        a.state_mut()
            .style
            .transform
            .push(TransformKind::Scale, 2.0);
        let rects = pointer_rects(&root);
        assert_eq!(rects, vec![rect(0.0, 0.0, 200.0, 200.0)]);
        assert!(takes_pointer(&root, 10.0, 10.0));
    }

    #[test]
    fn hit_slop_extends_the_view() {
        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(100.0, 100.0, 20.0, 20.0));
        a.state_mut().props.hit_slop = EdgeInsets {
            top: Points(10.0),
            right: Points(10.0),
            bottom: Points(10.0),
            left: Points(10.0),
        };
        assert_eq!(at(&root, 95.0, 125.0), Some(2));
        assert_eq!(at(&root, 85.0, 125.0), Some(ROOT_ID));
    }

    #[test]
    fn overflow_hidden_clips_and_overflow_areas_extend() {
        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        // A dropdown below its field.
        view(&a, 4, ViewKind::View, rect(0.0, 100.0, 100.0, 50.0));
        assert_eq!(at(&root, 50.0, 120.0), Some(ROOT_ID));
        a.state_mut().overflow = Some(rect(0.0, 0.0, 100.0, 150.0));
        assert_eq!(at(&root, 50.0, 120.0), Some(4));
        a.state_mut().style.overflow_hidden = true;
        assert_eq!(at(&root, 50.0, 120.0), Some(ROOT_ID));
    }

    #[test]
    fn scroll_offsets_and_mirrored_lists() {
        let root = root();
        let s = view(&root, 2, ViewKind::Scroll, rect(0.0, 0.0, 200.0, 200.0));
        view(&s, 4, ViewKind::View, rect(0.0, 300.0, 200.0, 50.0));
        assert_eq!(at(&root, 100.0, 20.0), Some(2));
        s.state_mut().scroll.as_mut().unwrap().y = Points(290.0);
        assert_eq!(at(&root, 100.0, 20.0), Some(4));
        let m = view(&root, 6, ViewKind::Scroll, rect(0.0, 250.0, 200.0, 100.0));
        view(&m, 8, ViewKind::View, rect(0.0, 0.0, 50.0, 100.0));
        m.state_mut().scroll.as_mut().unwrap().mirrored = true;
        assert_eq!(at(&root, 175.0, 300.0), Some(8));
        assert_eq!(at(&root, 25.0, 300.0), Some(6));
    }

    #[test]
    fn transforms_move_the_hit_area() {
        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        a.state_mut()
            .style
            .transform
            .push(TransformKind::TranslateX, 200.0);
        assert_eq!(at(&root, 50.0, 50.0), Some(ROOT_ID));
        assert_eq!(at(&root, 250.0, 50.0), Some(2));
        // Scaled around its center: 50..150 becomes 0..200.
        let b = view(&root, 4, ViewKind::View, rect(50.0, 250.0, 100.0, 100.0));
        b.state_mut()
            .style
            .transform
            .push(TransformKind::Scale, 2.0);
        assert_eq!(at(&root, 10.0, 210.0), Some(4));
        // Rotated in 3D with perspective: still hit at its middle, but not
        // at the corner that turned away.
        let c = view(&root, 6, ViewKind::View, rect(250.0, 250.0, 100.0, 100.0));
        {
            let mut s = c.state_mut();
            s.style.transform.push(TransformKind::Perspective, 300.0);
            s.style.transform.push(TransformKind::RotateY, 60.0);
        }
        assert_eq!(at(&root, 300.0, 300.0), Some(6));
        assert_eq!(at(&root, 252.0, 300.0), Some(ROOT_ID));
    }

    struct Square;

    impl Hosted for Square {
        fn draw(&self, _cx: &mut crate::render::DrawCx<'_>, _size: (f32, f32)) {}
    }

    #[test]
    fn hosted_items_are_above_children() {
        let root = root();
        let a = view(&root, 2, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        view(&a, 4, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        let item: Rc<dyn Hosted> = Rc::new(Square);
        a.set_native(&item, rect(0.0, 0.0, 50.0, 50.0));
        let hit = pick(&root, 25.0, 25.0, true).unwrap();
        assert_eq!(hit.view.id(), 2);
        assert!(hit.item.is_some_and(|n| Rc::ptr_eq(&n.item, &item)));
        let below = pick(&root, 25.0, 25.0, false).unwrap();
        assert_eq!(below.view.id(), 4);
        assert!(below.item.is_none());
        assert_eq!(at(&root, 75.0, 75.0), Some(4));
    }

    #[test]
    fn a_tall_scroll_views_bar_stays_in_view() {
        // A horizontal scroll view 1000 tall in a vertical one 200 tall
        // scrolled down by 600: the bar runs along the bottom of what is
        // visible of it, where the mouse grabs it.
        let root = root();
        let outer = view(&root, 2, ViewKind::Scroll, rect(10.0, 10.0, 200.0, 200.0));
        outer.state_mut().scroll.as_mut().unwrap().y = Points(600.0);
        let inner = view(&outer, 4, ViewKind::Scroll, rect(0.0, 0.0, 200.0, 1000.0));
        {
            let mut s = inner.state_mut();
            let scroll = s.scroll.as_mut().unwrap();
            scroll.horizontal = true;
            scroll.indicator = true;
            scroll.content = nsh_core::geometry::size(Points(800.0), Points(1000.0));
        }
        let visible = inner.visible_bounds();
        assert!((visible.origin.y.0 - 600.0).abs() < 1e-3, "{visible:?}");
        assert!((visible.size.height.0 - 200.0).abs() < 1e-3, "{visible:?}");
        assert!((visible.size.width.0 - 200.0).abs() < 1e-3, "{visible:?}");
        assert!(crate::scroll::grabs_thumb(&inner, 20.0, 797.0));
        assert!(!crate::scroll::grabs_thumb(&inner, 20.0, 997.0));
    }

    #[test]
    fn local_points_go_through_the_chain() {
        let root = root();
        let s = view(&root, 2, ViewKind::Scroll, rect(10.0, 10.0, 200.0, 200.0));
        s.state_mut().scroll.as_mut().unwrap().y = Points(40.0);
        let c = view(&s, 4, ViewKind::View, rect(5.0, 50.0, 50.0, 50.0));
        let (x, y) = local(&c, 20.0, 30.0);
        assert!((x - 5.0).abs() < 1e-4 && (y - 10.0).abs() < 1e-4, "{x} {y}");
    }

    #[test]
    fn cursors() {
        use nsh_core::Cursor as C;
        assert_eq!(css_cursor(C::Auto), None);
        assert_eq!(css_cursor(C::Default), Some(Cursor::Arrow));
        assert_eq!(css_cursor(C::Pointer), Some(Cursor::Hand));
        assert_eq!(css_cursor(C::NotAllowed), Some(Cursor::NotAllowed));
        assert_eq!(css_cursor(C::None), Some(Cursor::Hidden));
        assert_eq!(css_cursor(C::NwseResize), Some(Cursor::ResizeNwse));
        assert_eq!(css_cursor(C::NeswResize), Some(Cursor::ResizeNesw));
        // Dividers keep their barred cursors; edges get plain arrows (#4535).
        assert_eq!(css_cursor(C::ColResize), Some(Cursor::ResizeColumn));
        assert_eq!(css_cursor(C::RowResize), Some(Cursor::ResizeRow));
        assert_eq!(css_cursor(C::EwResize), Some(Cursor::ResizeEw));
        assert_eq!(css_cursor(C::NsResize), Some(Cursor::ResizeNs));
        assert_eq!(css_cursor(C::EResize), Some(Cursor::ResizeRight));
        assert_eq!(css_cursor(C::NResize), Some(Cursor::ResizeUp));
    }

    #[test]
    fn ctrl_wheel_zooms_by_notches() {
        assert!((zoom_factor(-ZOOM_NOTCH.0) - 1.1).abs() < 1e-5);
        assert!((zoom_factor(2.0 * ZOOM_NOTCH.0) - 1.0 / 1.21).abs() < 1e-5);
    }

    fn move_to(surface: &Rc<Surface>, x: f32, y: f32) {
        pointer(
            surface,
            PointerEvent {
                kind: PointerKind::Move,
                x,
                y,
                button: 0,
                pointer: 1,
                touch: false,
                pen: false,
                time: 1.0,
                modifiers: Modifiers::default(),
                clicks: 0,
                pressed_button: None,
            },
        );
    }

    fn hovered_ids(surface: &Surface) -> Vec<NodeId> {
        surface
            .input
            .hovered
            .borrow()
            .iter()
            .map(NshView::id)
            .collect()
    }

    /// A surface with a focused field 4 and a selectable text 6 (inside a
    /// selectable view 5 when `area`) beside it. The text has no layout (no
    /// text engine in tests), which selecting does not need to begin.
    fn field_and_text(area: bool) -> (Rc<Surface>, NshView, NshView) {
        let surface = Surface::new(nsh_engine::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        let field = view(
            &surface.root,
            4,
            ViewKind::Input,
            rect(0.0, 0.0, 100.0, 30.0),
        );
        let parent = if area {
            let a = view(
                &surface.root,
                5,
                ViewKind::View,
                rect(0.0, 100.0, 200.0, 100.0),
            );
            a.state_mut().props.selectable_view = true;
            a
        } else {
            surface.root.clone()
        };
        let y = if area { 0.0 } else { 100.0 };
        let text = view(&parent, 6, ViewKind::Text, rect(0.0, y, 100.0, 30.0));
        let content = nsh_core::AttributedText {
            text: "hello world".into(),
            selectable: Some(true),
            ..Default::default()
        };
        crate::text::set(
            &text,
            &std::sync::Arc::new(content),
            &nsh_core::TextLayout(std::sync::Arc::new(())),
            rect(0.0, 0.0, 100.0, 30.0),
        );
        crate::text_input::focus_for_test(&surface, &field);
        (surface, field, text)
    }

    fn cmd_c(down: bool) -> KeyEvent {
        let mac = cfg!(target_os = "macos");
        KeyEvent {
            vk: 0x43,
            down,
            repeat: false,
            modifiers: Modifiers {
                meta: mac,
                ctrl: !mac,
                ..Default::default()
            },
        }
    }

    /// Presses at `(10, y)` with `key`, then drags 40 points right (past
    /// the selection slop) and releases.
    fn press_and_drag(surface: &Rc<Surface>, key: Key, y: f32, clicks: u32, drag: bool) {
        down(surface, key, 10.0, y, 1.0, clicks, Modifiers::default());
        if drag {
            motion(surface, key, 50.0, y, 1.1);
        }
        up(surface, key, Some((50.0, y)), 1.2, false);
    }

    fn focused_is(surface: &Rc<Surface>, field: &NshView) -> bool {
        crate::text_input::focused(surface).as_ref() == Some(field)
    }

    fn assert_copy_goes_to_selection(surface: &Rc<Surface>, field: &NshView) {
        assert!(!focused_is(surface, field));
        assert!(!crate::text_input::key(surface, &cmd_c(true)));
    }

    #[test]
    fn dragging_selectable_text_blurs_the_field_and_copy_goes_to_the_selection() {
        let (surface, field, _) = field_and_text(false);
        assert!(focused_is(&surface, &field));
        assert!(!crate::text_input::key(&surface, &cmd_c(true)));
        press_and_drag(&surface, Key::Mouse, 110.0, 1, true);
        assert_copy_goes_to_selection(&surface, &field);
        crate::text_input::surface_stopped(surface.key());
    }

    #[test]
    fn dragging_in_a_selectable_view_blurs_the_field() {
        let (surface, field, _) = field_and_text(true);
        assert!(focused_is(&surface, &field));
        assert!(!crate::text_input::key(&surface, &cmd_c(true)));
        press_and_drag(&surface, Key::Mouse, 110.0, 1, true);
        assert_copy_goes_to_selection(&surface, &field);
        crate::text_input::surface_stopped(surface.key());
    }

    #[test]
    fn a_plain_click_keeps_the_field_focused() {
        for area in [false, true] {
            let (surface, field, _) = field_and_text(area);
            press_and_drag(&surface, Key::Mouse, 110.0, 1, false);
            assert!(focused_is(&surface, &field), "area: {area}");
            crate::text_input::surface_stopped(surface.key());
        }
    }

    #[test]
    fn a_double_click_selecting_a_word_blurs_the_field() {
        for area in [false, true] {
            let (surface, field, _) = field_and_text(area);
            press_and_drag(&surface, Key::Mouse, 110.0, 2, false);
            assert!(!focused_is(&surface, &field), "area: {area}");
            crate::text_input::surface_stopped(surface.key());
        }
    }

    #[test]
    fn a_touch_drag_over_selectable_text_keeps_the_focus() {
        for area in [false, true] {
            let (surface, field, _) = field_and_text(area);
            press_and_drag(&surface, Key::Touch(1), 110.0, 1, true);
            assert!(focused_is(&surface, &field), "area: {area}");
            crate::text_input::surface_stopped(surface.key());
        }
    }

    #[test]
    fn dragging_inside_the_field_keeps_the_focus() {
        let (surface, field, _) = field_and_text(false);
        press_and_drag(&surface, Key::Mouse, 10.0, 1, true);
        assert!(focused_is(&surface, &field));
        // A selectable text inside the field counts as inside it.
        let inner = view(&field, 8, ViewKind::Text, rect(0.0, 0.0, 50.0, 30.0));
        blur_field_for_selection(&surface, &inner);
        assert!(focused_is(&surface, &field));
        crate::text_input::surface_stopped(surface.key());
    }

    #[test]
    fn hover_listeners_are_hovered_along_the_chain() {
        let surface = Surface::new(nsh_engine::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        let outer = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 200.0, 200.0),
        );
        let inner = view(&outer, 4, ViewKind::View, rect(10.0, 10.0, 50.0, 50.0));
        // Neither listens nor styles hovers: never hovered.
        let quiet = view(&outer, 6, ViewKind::View, rect(100.0, 100.0, 50.0, 50.0));
        outer.state_mut().events.set(EventKind::MouseLeave, true);
        events_changed(&surface, &outer);
        inner.state_mut().events.set(EventKind::MouseEnter, true);
        events_changed(&surface, &inner);

        move_to(&surface, 20.0, 20.0);
        assert_eq!(hovered_ids(&surface), vec![4, 2]);
        move_to(&surface, 120.0, 120.0);
        assert_eq!(hovered_ids(&surface), vec![2]);
        move_to(&surface, 300.0, 300.0);
        assert!(hovered_ids(&surface).is_empty());

        // A listener that stops listening is no longer hovered.
        move_to(&surface, 20.0, 20.0);
        inner.state_mut().events.set(EventKind::MouseEnter, false);
        events_changed(&surface, &inner);
        assert_eq!(hovered_ids(&surface), vec![2]);

        // A move listener alone has its view hovered.
        quiet.state_mut().events.set(EventKind::MouseMove, true);
        events_changed(&surface, &quiet);
        move_to(&surface, 120.0, 120.0);
        assert_eq!(hovered_ids(&surface), vec![6, 2]);
    }

    #[test]
    fn a_batch_rehovers_under_a_still_mouse() {
        let surface = Surface::new(nsh_engine::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        move_to(&surface, 20.0, 20.0);
        assert!(hovered_ids(&surface).is_empty());
        // A listening view appears under the mouse without it moving.
        let v = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 100.0, 100.0),
        );
        v.state_mut().events.set(EventKind::MouseEnter, true);
        events_changed(&surface, &v);
        rehover(&surface);
        assert_eq!(hovered_ids(&surface), vec![2]);
    }

    /// A surface with a 300 × 400 vertical scroll view over 2000 points.
    fn scrolling_surface() -> (Rc<Surface>, NshView) {
        let surface = Surface::new(nsh_engine::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 300.0, 400.0);
        let scroll = view(
            &surface.root,
            2,
            ViewKind::Scroll,
            rect(0.0, 0.0, 300.0, 400.0),
        );
        {
            let mut state = scroll.state_mut();
            let s = state.scroll.as_mut().unwrap();
            s.content = nsh_core::geometry::size(Points(300.0), Points(2000.0));
            s.behavior.enabled = true;
        }
        (surface, scroll)
    }

    fn pad(surface: &Rc<Surface>, dy: f32, time: f64, phase: GesturePhase) {
        let event = WheelEvent {
            x: 100.0,
            y: 100.0,
            dx: 0.0,
            dy,
            precise: true,
            modifiers: Modifiers::default(),
            time,
        };
        touchpad(surface, event, phase);
    }

    fn offset(view: &NshView) -> f32 {
        view.state().scroll.as_ref().unwrap().y.0
    }

    #[test]
    fn touchpad_phases_begin_and_end_the_gesture() {
        let (surface, scroll) = scrolling_surface();
        pad(&surface, 10.0, 1.0, GesturePhase::Began);
        assert!(
            surface
                .input
                .wheel
                .borrow()
                .as_ref()
                .is_some_and(|w| w.phased)
        );
        pad(&surface, 10.0, 1.016, GesturePhase::Moved);
        pad(&surface, 10.0, 1.032, GesturePhase::Moved);
        assert_eq!(offset(&scroll), 30.0);
        pad(&surface, 0.0, 1.040, GesturePhase::Ended);
        assert!(surface.input.wheel.borrow().is_none());
        // The system's momentum that follows is swallowed: the view glides
        // by itself.
        pad(&surface, 8.0, 1.056, GesturePhase::Moved);
        pad(&surface, 6.0, 1.072, GesturePhase::Moved);
        assert_eq!(offset(&scroll), 30.0);
        assert!(surface.input.wheel.borrow().is_none());
        // Deltas after a pause are a new scroll.
        pad(&surface, 5.0, 1.5, GesturePhase::Moved);
        assert!(
            surface
                .input
                .wheel
                .borrow()
                .as_ref()
                .is_some_and(|w| !w.phased)
        );
        assert_eq!(offset(&scroll), 35.0);
    }

    #[test]
    fn resting_fingers_hold_until_they_scroll_or_lift() {
        let (surface, scroll) = scrolling_surface();
        pad(&surface, 0.0, 1.0, GesturePhase::Began);
        assert!(
            surface
                .input
                .wheel
                .borrow()
                .as_ref()
                .is_some_and(|w| w.held)
        );
        // Lifted without scrolling (cancelled: a phaseless empty event).
        pad(&surface, 0.0, 1.1, GesturePhase::Moved);
        assert!(surface.input.wheel.borrow().is_none());
        pad(&surface, 0.0, 2.0, GesturePhase::Began);
        pad(&surface, 12.0, 2.016, GesturePhase::Moved);
        let wheel = surface.input.wheel.borrow();
        let w = wheel.as_ref().unwrap();
        assert!(w.phased && !w.held);
        assert_eq!(offset(&scroll), 12.0);
    }

    #[test]
    fn a_touchpad_fling_carries_its_velocity() {
        let mut w = Wheel::new(NshView::new(2, ViewKind::Scroll), 0.0, true);
        for i in 1..=6 {
            w.total.1 += 10.0;
            w.velocity.add(
                i as f64 * 10.0,
                nsh_core::geometry::point(Points(0.0), Points(w.total.1)),
            );
        }
        let (_, vy) = w.velocity.velocity();
        assert!((vy - 1000.0).abs() < 1.0, "{vy}");
    }

    #[test]
    fn touchpad_pinch_scales() {
        if cfg!(target_os = "linux") {
            // Deltas change the gesture's absolute scale.
            assert!((pinch_scale(1.0, 1.0, 0.25) - 1.25).abs() < 1e-6);
            assert!((pinch_scale(1.25, 1.25, 0.25) - 1.5).abs() < 1e-6);
        } else {
            assert!((pinch_scale(2.0, 2.0, 0.1) - 2.2).abs() < 1e-6);
        }
        assert_eq!(pinch_scale(0.02, 0.02, -5.0), 0.01);
    }

    /// A surface with a 400 × 400 scroll view zooming up to 4× over a
    /// 400 × 400 picture with a 20 × 20 badge at (80, 80): (surface,
    /// scroll view, badge).
    fn zooming_surface() -> (Rc<Surface>, NshView, NshView) {
        let surface = Surface::new(nsh_engine::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        let frame = rect(0.0, 0.0, 400.0, 400.0);
        let scroll = view(&surface.root, 2, ViewKind::Scroll, frame);
        let picture = view(&scroll, 4, ViewKind::View, frame);
        let badge = view(&picture, 6, ViewKind::View, rect(80.0, 80.0, 20.0, 20.0));
        let behavior = nsh_core::ScrollBehavior {
            max_zoom: 4.0,
            ..Default::default()
        };
        crate::scroll::behavior(&surface, &scroll, &behavior);
        let size = nsh_core::geometry::size(Points(400.0), Points(400.0));
        crate::scroll::content(&surface, &scroll, size);
        (surface, scroll, badge)
    }

    fn zoom(scroll: &NshView) -> (f32, f32, f32) {
        let state = scroll.state();
        let s = state.scroll.as_ref().unwrap();
        (s.zoom, s.x.0, s.y.0)
    }

    #[test]
    fn zoomed_content_is_hit_where_it_is_drawn() {
        let (surface, scroll, badge) = zooming_surface();
        let root = surface.input_root();
        assert_eq!(at(&root, 90.0, 90.0), Some(6));
        assert_eq!(at(&root, 170.0, 170.0), Some(4));
        let zoom_to = nsh_core::Command::ZoomTo {
            scale: 2.0,
            center: Some(nsh_core::geometry::point(Points(0.0), Points(0.0))),
            animated: false,
        };
        crate::scroll::command(&surface, &scroll, &zoom_to);
        assert_eq!(zoom(&scroll), (2.0, 0.0, 0.0));
        // The badge is drawn at (160, 160), 40 × 40.
        assert_eq!(at(&root, 90.0, 90.0), Some(4));
        assert_eq!(at(&root, 170.0, 170.0), Some(6));
        assert_eq!(at(&root, 195.0, 195.0), Some(6));
        assert_eq!(local(&badge, 180.0, 180.0), (10.0, 10.0));
        let m = badge.to_root().unwrap();
        assert_eq!(m.map(20.0, 20.0), Some((200.0, 200.0)));
        // Panned by the wheel, both ways.
        crate::scroll::wheel(&surface, &scroll, 40.0, 60.0);
        assert_eq!(zoom(&scroll), (2.0, 40.0, 60.0));
        assert_eq!(at(&root, 125.0, 105.0), Some(6));
    }

    #[test]
    fn touchpad_pinches_zoom_around_the_pointer_and_ctrl_wheel_does_not() {
        let (surface, scroll, _) = zooming_surface();
        let ctrl = Modifiers {
            ctrl: true,
            ..Default::default()
        };
        for _ in 0..5 {
            wheel(
                &surface,
                WheelEvent {
                    x: 100.0,
                    y: 100.0,
                    dx: 0.0,
                    dy: -ZOOM_NOTCH.0,
                    precise: false,
                    modifiers: ctrl,
                    time: 0.0,
                },
            );
        }
        assert_eq!(zoom(&scroll), (1.0, 0.0, 0.0));
        assert!(surface.input.zoom.borrow().is_none());

        // A touchpad pinch at (300, 200).
        touchpad_pinch(&surface, 300.0, 200.0, 0.0, GesturePhase::Began);
        touchpad_pinch(&surface, 300.0, 200.0, 1.0, GesturePhase::Moved);
        let (z, x, y) = zoom(&scroll);
        assert!(z > 1.5, "{z}");
        assert!((x - 300.0 * (z - 1.0)).abs() < 1e-3, "{x}");
        assert!((y - 200.0 * (z - 1.0)).abs() < 1e-3, "{y}");
        touchpad_pinch(&surface, 300.0, 200.0, 0.0, GesturePhase::Ended);
        assert_eq!(zoom(&scroll).0, z);
    }

    // --- Raw keys -----------------------------------------------------------------

    /// A GPUI keystroke as a platform reports it, with no modifiers.
    fn stroke_of(key: &str, key_char: Option<&str>) -> gpui::Keystroke {
        gpui::Keystroke {
            modifiers: Default::default(),
            key: key.to_string(),
            key_char: key_char.map(str::to_string),
        }
    }

    /// A down (or up) key from the window for virtual key code `vk` (0:
    /// none), as GPUI reported its raw key.
    fn press(surface: &Rc<Surface>, vk: u16, down: bool, raw: crate::keys::RawKey) -> bool {
        window_key(
            surface,
            KeyEvent {
                vk,
                down,
                repeat: false,
                modifiers: Modifiers::default(),
            },
            Some(raw),
        )
    }

    /// A surface whose root draws, with a focusable view 2 that has the
    /// keyboard focus (as a `focus()` from the app gives it).
    fn focused_surface() -> (Rc<Surface>, NshView) {
        let surface = Surface::new(nsh_engine::Environment::default());
        surface.root.set_invalidate(Rc::new(|| {}));
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        let focused = view(
            &surface.root,
            2,
            ViewKind::View,
            rect(0.0, 0.0, 100.0, 100.0),
        );
        focused.state_mut().props.focusable = Some(true);
        crate::key_focus::focus(&surface, &focused);
        (surface, focused)
    }

    #[test]
    fn hardware_keys_tab_between_custom_views_and_capture_keeps_the_focus() {
        let (surface, first) = focused_surface();
        let second = view(
            &surface.root,
            4,
            ViewKind::View,
            rect(0.0, 120.0, 100.0, 100.0),
        );
        second.state_mut().events.set(EventKind::Press, true);
        crate::key_focus::clear(&surface);
        let tab = || crate::keys::RawKey::down(&stroke_of("tab", None), false);

        assert!(press(&surface, VK_TAB, true, tab()));
        assert_eq!(crate::key_focus::focused(&surface), Some(first.clone()));
        first.state_mut().props.key_capture = nsh_core::KeyCapture::All;
        assert!(press(&surface, VK_TAB, true, tab()));
        assert_eq!(crate::key_focus::focused(&surface), Some(first.clone()));
        first.state_mut().props.key_capture = nsh_core::KeyCapture::None;
        assert!(press(&surface, VK_TAB, true, tab()));
        assert_eq!(crate::key_focus::focused(&surface), Some(second.clone()));
        // The embedding window gets Tab after the final stop.
        assert!(!press(&surface, VK_TAB, true, tab()));
        assert_eq!(crate::key_focus::focused(&surface), Some(second));
    }

    #[test]
    fn a_pointer_press_focuses_an_explicit_custom_view_without_a_press_handler() {
        let (surface, first) = focused_surface();
        crate::key_focus::clear(&surface);
        down(
            &surface,
            Key::Mouse,
            10.0,
            10.0,
            1.0,
            1,
            Modifiers::default(),
        );
        assert_eq!(crate::key_focus::focused(&surface), Some(first));
    }

    #[test]
    fn capture_rules_apply_from_the_focus_up_through_its_ancestors() {
        let root = root();
        let outer = view(&root, 2, ViewKind::View, rect(0.0, 0.0, 300.0, 300.0));
        let inner = view(&outer, 4, ViewKind::View, rect(0.0, 0.0, 100.0, 100.0));
        let sibling = view(&root, 6, ViewKind::View, rect(0.0, 300.0, 100.0, 100.0));
        // Ordinary views: the walk follows the mounted parents.
        let surface = Surface::new(nsh_engine::Environment::default());
        let shift_a = || {
            let mut stroke = stroke_of("a", Some("A"));
            stroke.modifiers.shift = true;
            stroke
        };
        // The stroke the input code matches: the source's own key and
        // modifiers, as `keys::RawKey` derives it.
        let captured = |view: &NshView, k: &gpui::Keystroke| {
            let raw = crate::keys::RawKey::down(k, false);
            captures(&surface, view, raw.stroke())
        };

        // A rule over the focused view captures the keys it names, as the
        // keymap spells them: Shift+A is `a` with Shift.
        outer.state_mut().props.key_capture = nsh_core::KeyCapture::keys([
            nsh_core::keymap::Keystroke::parse_with("shift+a", false).unwrap(),
        ]);
        assert!(captured(&inner, &shift_a()));
        assert!(!captured(&inner, &stroke_of("a", Some("a"))));
        // Caps Lock reports the typed `A` with no Shift: it is the `a` key,
        // so the `shift+a` rule does not take it.
        assert!(!captured(&inner, &stroke_of("a", Some("A"))));
        // A sibling's rule is not over the focus.
        sibling.state_mut().props.key_capture = nsh_core::KeyCapture::All;
        assert!(!captured(&inner, &stroke_of("a", Some("a"))));
        // A disabled view captures nothing.
        outer.state_mut().props.accessibility.state.disabled = true;
        assert!(!captured(&inner, &shift_a()));
        outer.state_mut().props.accessibility.state.disabled = false;
        // Shift+/ arrives as GPUI's `?`: a rule naming the US key captures
        // it, through the keymap's canonical stroke for matching (the
        // payload keeps the source's `?`).
        outer.state_mut().props.key_capture = nsh_core::KeyCapture::keys([
            nsh_core::keymap::Keystroke::parse_with("shift+/", false).unwrap(),
        ]);
        let question = stroke_of("?", Some("?"));
        assert!(captured(&inner, &question));
        // A rule naming another key does not.
        assert!(!captured(&inner, &stroke_of("a", Some("a"))));
        // `All` takes the keys no shortcut can name.
        outer.state_mut().props.key_capture = nsh_core::KeyCapture::All;
        assert!(captured(&inner, &question));
        assert!(captured(&inner, &stroke_of("é", Some("é"))));
        assert!(captured(&inner, &stroke_of("dead_acute", None)));
        // The focus' own rule is looked at first, then its ancestors'.
        inner.state_mut().props.key_capture = nsh_core::KeyCapture::None;
        assert!(captured(&inner, &stroke_of("é", Some("é"))));
    }

    /// Core mounts an overlay's content in a portal host at the root while
    /// its logical parent stays where it was opened
    /// (`ViewProps::key_parent`). Keyboard interest and capture follow that
    /// logical tree: the content is captured by an ancestor that is not its
    /// mounted parent, and a sibling portal captures nothing of another's
    /// ancestors.
    #[test]
    fn a_portaled_overlays_keys_follow_its_logical_ancestors() {
        use nsh_core::MountItem;

        let surface = Surface::new(nsh_engine::Environment::default());
        surface.root.set_invalidate(Rc::new(|| {}));
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        // 2: the logical ancestor; 3: the portal host at the root; 4: the
        // overlay's content, mounted in 3 and logically inside 2; 5: a
        // sibling portal's content in 3, logically inside 6, which has no
        // keys. ROOT_ID is reserved for the surface itself.
        let tree: [(NodeId, NodeId); 5] =
            [(2, ROOT_ID), (3, ROOT_ID), (4, 3), (5, 3), (6, ROOT_ID)];
        for &(id, parent) in &tree {
            let mut mounter = surface.mounter.borrow_mut();
            mounter.apply(
                &surface,
                &MountItem::Create {
                    id,
                    kind: ViewKind::View,
                },
            );
            mounter.apply(
                &surface,
                &MountItem::Insert {
                    parent,
                    child: id,
                    before: None,
                },
            );
        }
        surface.mounter.borrow_mut().end_batch(&surface);
        let ancestor = surface.view(2).unwrap();
        let host = surface.view(3).unwrap();
        let content = surface.view(4).unwrap();
        let sibling = surface.view(5).unwrap();
        // The core's Insert parent is the portal host, not the logical one.
        assert_eq!(content.parent_view(), Some(host.clone()));
        {
            let mut state = content.state_mut();
            state.props.focusable = Some(true);
            state.props.key_parent = Some(2);
        }
        {
            let mut state = sibling.state_mut();
            state.props.focusable = Some(true);
            state.props.key_parent = Some(6);
        }
        let raw = || crate::keys::RawKey::down(&stroke_of("?", Some("?")), false);
        // The source's payload is untouched, its matching stroke is the
        // keymap's.
        assert_eq!(raw().event(false).key, "?");
        assert!(!raw().event(false).modifiers.shift);
        assert_eq!(
            raw().stroke().map(|stroke| stroke.key),
            Some(nsh_core::keymap::Key::Char('/'))
        );
        // The logical ancestor captures every key; the content itself has
        // no rule and no listener.
        ancestor.state_mut().props.key_capture = nsh_core::KeyCapture::All;
        crate::key_focus::focus(&surface, &content);
        assert_eq!(crate::key_focus::focused(&surface), Some(content.clone()));
        assert!(hears_keys(&surface));
        assert!(captures(&surface, &content, raw().stroke()));
        assert!(press(&surface, 0, true, raw()));
        // The sibling portal's focus finds none of the other's ancestors.
        crate::key_focus::focus(&surface, &sibling);
        assert_eq!(crate::key_focus::focused(&surface), Some(sibling.clone()));
        assert!(!hears_keys(&surface));
        assert!(!captures(&surface, &sibling, raw().stroke()));
        // Interest alone, through the logical ancestor, for both
        // transitions; it captures nothing.
        crate::key_focus::focus(&surface, &content);
        ancestor.state_mut().props.key_capture = nsh_core::KeyCapture::None;
        ancestor.state_mut().events.set(EventKind::KeyDown, true);
        assert!(hears_keys(&surface));
        assert!(!captures(&surface, &content, raw().stroke()));
        ancestor.state_mut().events.set(EventKind::KeyDown, false);
        ancestor.state_mut().events.set(EventKind::KeyUp, true);
        assert!(hears_keys(&surface));
        // A `key_parent` naming no mounted view ends the walk: the mounted
        // portal host is not where the content's keys go.
        content.state_mut().props.key_parent = Some(99);
        assert!(!hears_keys(&surface));
        assert!(!captures(&surface, &content, raw().stroke()));
    }

    #[test]
    fn a_captured_key_runs_no_native_default_and_is_reported_handled() {
        let (surface, focused) = focused_surface();
        assert_eq!(crate::key_focus::focused(&surface), Some(focused.clone()));
        // A printable key nothing else takes: it is heard, and nothing
        // takes it.
        let raw = || crate::keys::RawKey::down(&stroke_of("q", Some("q")), false);
        assert!(!press(&surface, 0x51, true, raw()));
        // The focus captures every key: the platform keeps it.
        focused.state_mut().props.key_capture = nsh_core::KeyCapture::All;
        assert!(press(&surface, 0x51, true, raw()));
        // So does a key nsh has no virtual key code for.
        let question = || crate::keys::RawKey::down(&stroke_of("?", Some("?")), false);
        assert!(press(&surface, 0, true, question()));
        // A release is the source's own transition, captured anew.
        assert!(press(
            &surface,
            0,
            false,
            crate::keys::RawKey::up(&stroke_of("?", Some("?")))
        ));
        // Shift+/ arrives as the source's `?`: a rule naming it captures
        // the key through the real routing, and the payload is not rewritten.
        focused.state_mut().props.key_capture = nsh_core::KeyCapture::keys([
            nsh_core::keymap::Keystroke::parse_with("shift+/", false).unwrap(),
        ]);
        assert!(press(&surface, 0, true, question()));
        // A listening rule that does not match leaves the key to the
        // platform's defaults.
        focused.state_mut().props.key_capture = nsh_core::KeyCapture::keys([
            nsh_core::keymap::Keystroke::parse_with("a", false).unwrap(),
        ]);
        assert!(!press(&surface, 0x51, true, raw()));
        assert!(press(
            &surface,
            0x41,
            true,
            crate::keys::RawKey::down(&stroke_of("a", Some("a")), false)
        ));
    }

    #[test]
    fn a_no_virtual_code_key_runs_its_binding_before_capture() {
        use std::sync::Arc;

        use nsh_core::keymap::{KeyBinding, Keymap, Keystroke, When};

        let (surface, focused) = focused_surface();
        let shift_slash = Keystroke::parse_with("shift+/", false).unwrap();
        // The app binds the key GPUI reports as `?`, which has no virtual
        // key code: the shared table matches the source's stroke.
        crate::keymap::set(
            &surface,
            Arc::new(Keymap::new(vec![KeyBinding::new(
                1,
                shift_slash,
                When::Auto,
                false,
            )])),
        );
        let question = || crate::keys::RawKey::down(&stroke_of("?", Some("?")), false);
        // The binding takes the key before any capture rule or default, and
        // does not need one.
        assert!(press(&surface, 0, true, question()));
        crate::keymap::forget_held(&surface);
        focused.state_mut().props.key_capture = nsh_core::KeyCapture::All;
        assert!(press(&surface, 0, true, question()));
        // A binding that passes the key through leaves it to the capture
        // rule, which then takes it.
        crate::keymap::forget_held(&surface);
        crate::keymap::set(
            &surface,
            Arc::new(Keymap::new(vec![
                KeyBinding::new(2, shift_slash, When::Auto, false).passing_through(true),
            ])),
        );
        focused.state_mut().props.key_capture = nsh_core::KeyCapture::None;
        assert!(!press(&surface, 0, true, question()));
        focused.state_mut().props.key_capture = nsh_core::KeyCapture::All;
        assert!(press(&surface, 0, true, question()));
    }

    /// `nsh test --target gpui`'s key step reaches the raw path: the
    /// explicit keystroke is the source, so bindings and capture decide it
    /// as they do a window's own keys.
    #[cfg(feature = "dev")]
    #[test]
    fn a_test_steps_key_goes_through_the_raw_router() {
        use std::sync::Arc;

        use nsh_core::keymap::{KeyBinding, Keymap, Keystroke, When};

        let (surface, focused) = focused_surface();
        let shift_slash = Keystroke::parse_with("shift+/", false).unwrap();
        // Nothing takes it: the step's key goes on.
        assert!(!crate::synth::press_keys(&surface, &shift_slash));
        // The focus captures it, through the same raw notification real
        // keys send.
        focused.state_mut().props.key_capture = nsh_core::KeyCapture::All;
        assert!(crate::synth::press_keys(&surface, &shift_slash));
        // A passing binding leaves it to capture, a consuming one takes it
        // first.
        crate::keymap::forget_held(&surface);
        crate::keymap::set(
            &surface,
            Arc::new(Keymap::new(vec![
                KeyBinding::new(1, shift_slash, When::Auto, false).passing_through(true),
            ])),
        );
        focused.state_mut().props.key_capture = nsh_core::KeyCapture::None;
        assert!(!crate::synth::press_keys(&surface, &shift_slash));
        focused.state_mut().props.key_capture = nsh_core::KeyCapture::All;
        assert!(crate::synth::press_keys(&surface, &shift_slash));
        crate::keymap::forget_held(&surface);
        crate::keymap::set(
            &surface,
            Arc::new(Keymap::new(vec![KeyBinding::new(
                2,
                shift_slash,
                When::Auto,
                false,
            )])),
        );
        focused.state_mut().props.key_capture = nsh_core::KeyCapture::None;
        assert!(crate::synth::press_keys(&surface, &shift_slash));
    }

    #[test]
    fn only_a_focused_view_that_hears_or_captures_builds_raw_keys() {
        let (surface, focused) = focused_surface();
        // A view with the focus and no listener or rule: the ordinary
        // fast path.
        assert!(!hears_keys(&surface));
        focused.state_mut().events.set(EventKind::KeyDown, true);
        assert!(hears_keys(&surface));
        focused.state_mut().events.set(EventKind::KeyDown, false);
        // A capture rule alone hears them: it decides without a listener.
        focused.state_mut().props.key_capture = nsh_core::KeyCapture::All;
        assert!(hears_keys(&surface));
        // A release listener alone does too.
        focused.state_mut().props.key_capture = nsh_core::KeyCapture::None;
        focused.state_mut().events.set(EventKind::KeyUp, true);
        assert!(hears_keys(&surface));
        // Nothing focused (a click leaves the view): no raw key.
        focused.state_mut().events.set(EventKind::KeyUp, false);
        crate::key_focus::clear(&surface);
        assert!(!hears_keys(&surface));
    }
}
