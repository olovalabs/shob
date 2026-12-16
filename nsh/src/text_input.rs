//! Text inputs: an editor of nsh's own, laid out with GPUI's text system
//! ([`layout`]) and painted through [`DrawCx`], hosted in the input's view
//! at the content box the core laid out (inside padding and border), so
//! the editor clips and transforms with its view and nothing ever covers
//! it.
//!
//! The view draws the decoration (background, border, corners) from the
//! core's style like any other view; the editor ([`InputState`], a
//! [`Hosted`] item) draws the selection, the text or the placeholder, the
//! IME's composition (underlined, at the caret) and the caret, which
//! blinks on a main-thread timer ([`crate::rt::after_ms`]), not on the
//! frame ticker, so a focused field costs no frames between blinks.
//!
//! The editing itself (text, selection, caret stops, words, undo) is
//! [`model`] (nsh-core's `text_edit`); this file turns pointer,
//! key and input method calls into its operations and its changes into
//! events.
//!
//! Text arrives through GPUI's input handler, never as key downs: while
//! an editable field has the focus, the surface's element registers its
//! [`crate::app::AppView`] as the window's input handler
//! (`Window::handle_input`), and the view hands every call to [`ime`]
//! here. Typed characters come as `replace_text_in_range` once the key
//! down was not taken (keys the field takes, as Backspace or Ctrl+A, stop
//! there); input methods mark text (`replace_and_mark_text_in_range`, the
//! composition shown underlined at the caret, the clause being converted
//! thicker) and commit it, and ask where the caret is
//! (`bounds_for_range`) to place their candidate window.
//!
//! Every user edit increments the input's edit count and reports
//! `onChangeText` with it (always, as the engine keeps the text); a value
//! from JS based on an older count is stale and dropped, so fast typing is
//! never overwritten. Programmatic changes (JS values) report nothing but
//! the selection. Lengths and offsets JS sees are UTF-16 units.
//!
//! Focus is one field per surface. The window's (and the embedding app's)
//! focus is followed apart from it: a surface that is not focused keeps
//! its focused field (with no caret) and gets it back when focused again.
//! Text typed after Enter, a binding, or a focus move waits until the
//! engine has handled that key, then goes to the field that has the
//! keyboard.
//!
//! Return follows the config's `submit()`: a single line submits; a
//! multiline input whose return submits does so on a plain return (or
//! Ctrl+Return), while Shift+Return and Alt+Return still insert a line
//! break. Input methods take the keys they use while they compose, so a
//! return that commits a composition submits nothing.
//!
//! `onKeyPress` reports what typing inserts and deletes, as UIKit does
//! (nothing for pasted text, no Backspace for a selection typed over), and
//! Escape, as on the other desktops.
//!
//! Shortcuts use the platform's command key: Ctrl, or Command on macOS
//! (where Option moves by words and Command to the line's edges).
//!
//! Input accessory views (`inputAccessoryViewID`) belong over a software
//! keyboard and have no meaning on the desktop: they are never shown.

mod layout;

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ops::Range,
    rc::Rc,
    sync::Arc,
};

use gpui::{Font, FontFeatures, FontStyle, FontWeight, SharedString, TextSystem, px};
use nsh_core::{
    AutoCapitalize, Color, EventKind, EventPayload, InputConfig, NodeId, PayloadValue, Points,
    ReturnKeyType, SubmitBehavior, TextAlign,
    tailwind::state,
    text_edit::{self as model, Composition, Model, Unit, key_of, pasted, utf16_to_byte},
};
use rustc_hash::FxHashMap;

use self::layout::{Layout, Style};
use crate::{
    input::{KeyEvent, Modifiers, PointerKind},
    keys::{
        VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_INSERT, VK_LEFT, VK_NEXT,
        VK_PRIOR, VK_RETURN, VK_RIGHT, VK_TAB, VK_UP,
    },
    render::DrawCx,
    surface::Surface,
    view::{Hosted, ItemPointer, NshView},
};

/// The caret's width (points).
const CARET_WIDTH: f32 = 1.0;

/// How long the caret shows, and then hides, while it blinks (ms).
const BLINK_MS: u64 = 530;

/// How many blinks the caret makes after the last edit, caret move or
/// focus change before it stays shown: GTK's `gtk-cursor-blink-timeout`
/// (10 s), as GTK apps on Linux do. Each blink draws a frame, so a field
/// left focused would otherwise wake the process and the GPU twice a second
/// for as long as the window stays open. macOS and Windows blink for good.
const BLINKS: Option<u32> = if cfg!(target_os = "linux") {
    Some((10_000 / BLINK_MS) as u32)
} else {
    None
};

/// What a drag that started with a press selects by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drag {
    /// Characters, from where it was pressed.
    Char,
    /// Whole words, from the word double-clicked (its range).
    Word(usize, usize),
    /// Whole lines, from the line triple-clicked.
    Line(usize, usize),
    /// The whole text, selected by the press that focused a field that
    /// selects on focus (`selectTextOnFocus`); dragging away from where it
    /// was pressed (the offset) selects characters from there instead.
    All(usize),
}

/// The text input `view` holds now (`None`: it is no input).
#[cfg(feature = "dev")]
pub(crate) fn current_text(view: &crate::view::NshView) -> Option<String> {
    let input = view.state().input.clone()?;
    let text = input.model.borrow().text().to_owned();
    Some(text)
}

/// The native side of an input view ([`crate::view::ViewState::input`]),
/// and the editor it hosts.
pub(crate) struct InputState {
    /// The surface's key ([`Surface::by_key`]): `focus()` and `blur()`
    /// come with the view only.
    surface: u64,
    /// The input view's node (`EngineControl::input_scroll`).
    id: NodeId,
    /// The app's text system (`None` outside a GPUI app: nothing is laid
    /// out).
    system: Option<Arc<TextSystem>>,
    model: RefCell<Model>,
    config: RefCell<InputConfig>,
    /// A configuration was applied (auto focus happens on the first).
    configured: Cell<bool>,
    /// Content box; the whole view until the core sends one.
    content: Cell<Option<nsh_core::Bounds<Points>>>,
    /// The size the editor was hosted (and last drawn) at.
    size: Cell<(f32, f32)>,
    /// User edits reported to the engine.
    count: Cell<u32>,
    /// Selection as last reported (UTF-16).
    reported: Cell<(u32, u32)>,
    /// The caret as last reported, in the view.
    reported_caret: Cell<nsh_core::Bounds<Points>>,
    /// The composition as last reported (`onCompositionChange`): its text
    /// while one is in progress.
    composed: RefCell<Option<String>>,
    /// A value from JS (text, count) that arrived while the input method
    /// composed, applied when the composition ends: replacing the text
    /// under a composition would drop it without the input method knowing.
    pending: RefCell<Option<(String, u32)>>,
    /// The animated text color, if a native animation sets one.
    anim_color: Cell<Option<Color>>,
    /// It has the surface's focus.
    focused: Cell<bool>,
    /// The surface has the window's focus (the caret shows).
    active: Cell<bool>,
    /// The blinking caret's phase.
    caret_on: Cell<bool>,
    /// Scroll offset of the text: horizontal for one line, vertical for
    /// several.
    scroll: Cell<f32>,
    reveal_on_layout: Cell<bool>,
    /// The scroll of several lines as last reported to a bar of the app's
    /// (`InputConfig::report_scroll`): offset, text height, width, viewport
    /// height. `None` until reported (again).
    reported_scroll: Cell<Option<(f32, f32, f32, f32)>>,
    /// The x the caret keeps while it moves up and down lines.
    goal_x: Cell<Option<f32>>,
    /// A press is selecting.
    drag: Cell<Option<Drag>>,
    /// The font, made from the config's style, and the font generation it
    /// was resolved at.
    style: RefCell<Option<(u64, Style)>>,
    /// The shown text, laid out (cleared by every change).
    layout: RefCell<Option<Rc<Layout>>>,
    /// The placeholder, laid out.
    placeholder: RefCell<Option<Rc<Layout>>>,
}

impl InputState {
    fn new(surface: u64, id: NodeId, system: Option<Arc<TextSystem>>) -> Self {
        InputState {
            surface,
            id,
            system,
            model: RefCell::default(),
            config: RefCell::default(),
            configured: Cell::new(false),
            content: Cell::new(None),
            size: Cell::new((0.0, 0.0)),
            count: Cell::new(0),
            reported: Cell::new((0, 0)),
            reported_caret: Cell::new(nsh_core::Bounds::default()),
            composed: RefCell::new(None),
            pending: RefCell::new(None),
            anim_color: Cell::new(None),
            focused: Cell::new(false),
            active: Cell::new(true),
            caret_on: Cell::new(true),
            scroll: Cell::new(0.0),
            reveal_on_layout: Cell::new(false),
            reported_scroll: Cell::new(None),
            goal_x: Cell::new(None),
            drag: Cell::new(None),
            style: RefCell::new(None),
            layout: RefCell::new(None),
            placeholder: RefCell::new(None),
        }
    }

    fn multiline(&self) -> bool {
        self.config.borrow().multiline
    }

    fn secure(&self) -> bool {
        self.config.borrow().secure
    }

    fn composing(&self) -> bool {
        self.model
            .borrow()
            .composition
            .as_ref()
            .is_some_and(|c| !c.text.is_empty())
    }

    /// The text changed what it shows.
    fn relayout(&self) {
        self.layout.borrow_mut().take();
    }

    fn set_size(&self, size: (f32, f32)) {
        if self.size.replace(size) != size {
            self.relayout();
            self.placeholder.borrow_mut().take();
        }
    }

    /// The font of the config's style.
    fn style(&self) -> Style {
        if let Some((_, s)) = &*self.style.borrow() {
            return s.clone();
        }
        let config = self.config.borrow();
        let s = &config.style;
        let line_height = if !config.multiline {
            0.0
        } else if s.line_height.0 > 0.0 {
            s.line_height.0
        } else if s.line_height_multiple > 0.0 {
            s.line_height_multiple * s.font_size.0
        } else {
            0.0
        };
        let generation = crate::text::font_generation();
        let style = Style {
            font: font(self.system.as_ref(), s),
            size: s.font_size.0.max(1.0),
            line_height,
            spacing: s.letter_spacing.0,
        };
        *self.style.borrow_mut() = Some((generation, style.clone()));
        style
    }

    /// Drops the font and what was laid out in it when a font was
    /// registered since it was resolved (its family may be that one).
    fn fonts_current(&self) {
        let stale = matches!(
            &*self.style.borrow(),
            Some((g, _)) if *g != crate::text::font_generation()
        );
        if stale {
            self.style.borrow_mut().take();
            self.relayout();
            self.placeholder.borrow_mut().take();
        }
    }

    /// The shown text, laid out: one unwrapped line, placed by
    /// [`InputState::origin`], or lines wrapped in the editor's width and
    /// aligned.
    fn layout(&self) -> Option<Rc<Layout>> {
        self.fonts_current();
        if let Some(l) = &*self.layout.borrow() {
            return Some(l.clone());
        }
        let system = self.system.as_ref()?;
        let multiline = self.multiline();
        let text: String = {
            let model = self.model.borrow();
            if self.secure() {
                // UIKit's and Android's bullet.
                "\u{2022}".repeat(model.display().chars().count())
            } else {
                model.display().into_owned()
            }
        };
        let width = self.size.get().0.max(1.0);
        let align = xalign(&self.config.borrow());
        let layout = Rc::new(layout::layout(
            system,
            &text,
            &self.style(),
            multiline.then_some(width),
            align,
            None,
        ));
        if self.reveal_on_layout.replace(false) {
            self.reveal_in(&layout);
        }
        *self.layout.borrow_mut() = Some(layout.clone());
        Some(layout)
    }

    /// The placeholder, laid out (cut with an ellipsis on one line).
    fn placeholder_layout(&self) -> Option<Rc<Layout>> {
        self.fonts_current();
        if let Some(l) = &*self.placeholder.borrow() {
            return Some(l.clone());
        }
        let system = self.system.as_ref()?;
        let (text, align, multiline) = {
            let c = self.config.borrow();
            if c.placeholder.is_empty() {
                return None;
            }
            (c.placeholder.clone(), xalign(&c), c.multiline)
        };
        let width = self.size.get().0.max(1.0);
        let text = if multiline {
            text
        } else {
            text.replace('\n', " ")
        };
        let layout = Rc::new(layout::layout(
            system,
            &text,
            &self.style(),
            multiline.then_some(width),
            align,
            (!multiline).then_some(width),
        ));
        *self.placeholder.borrow_mut() = Some(layout.clone());
        Some(layout)
    }

    /// Where the layout's origin goes in the editor: one line is centered
    /// vertically, aligned while it fits and scrolled when it does not;
    /// several lines scroll vertically.
    fn origin(&self, layout: &Layout) -> (f32, f32) {
        let (w, h) = self.size.get();
        if self.multiline() {
            let max = (layout.height - h).max(0.0);
            let scroll = self.scroll.get().clamp(0.0, max);
            self.scroll.set(scroll);
            return (0.0, -scroll);
        }
        let text_w = layout.width;
        let y = (h - layout.height) / 2.0;
        if text_w + CARET_WIDTH <= w {
            self.scroll.set(0.0);
            let align = xalign(&self.config.borrow());
            let x = ((w - text_w) * align)
                .min(w - text_w - CARET_WIDTH)
                .max(0.0);
            return (x, y);
        }
        let max = text_w + CARET_WIDTH - w;
        let scroll = self.scroll.get().clamp(0.0, max);
        self.scroll.set(scroll);
        (-scroll, y)
    }

    /// The caret's rectangle in editor coordinates (x, y, height) at
    /// shown position `pos`, or at the caret.
    fn caret_rect(&self, pos: Option<u32>) -> Option<(f32, f32, f32)> {
        let layout = self.layout()?;
        let pos = pos.unwrap_or_else(|| self.model.borrow().display_caret(self.secure()));
        let (ox, oy) = self.origin(&layout);
        let (x, y, h) = layout.caret(pos);
        Some((ox + x, oy + y, h))
    }

    /// The text offset at editor point `(x, y)`.
    fn hit(&self, x: f32, y: f32) -> usize {
        let Some(layout) = self.layout() else {
            return 0;
        };
        let (ox, oy) = self.origin(&layout);
        let pos = layout.hit(x - ox, y - oy);
        self.model.borrow().text_at(pos, self.secure())
    }

    /// Scrolls so that the caret shows.
    fn reveal(&self) {
        if let Some(layout) = self.layout() {
            self.reveal_in(&layout);
        }
    }

    fn reveal_in(&self, layout: &Layout) {
        let pos = self.model.borrow().display_caret(self.secure());
        let (x, y, h) = layout.caret(pos);
        let (w, height) = self.size.get();
        let scroll = self.scroll.get();
        let scroll = if self.multiline() {
            if y < scroll {
                y
            } else if y + h > scroll + height {
                y + h - height
            } else {
                scroll
            }
        } else if x < scroll {
            x
        } else if x + CARET_WIDTH > scroll + w {
            x + CARET_WIDTH - w
        } else {
            scroll
        };
        self.scroll.set(scroll);
        // Clamped to the text.
        self.origin(layout);
    }

    /// Reports how far several lines scrolled, the text's height and the
    /// viewport's to a bar of the app's that follows them
    /// (`InputConfig::report_scroll`), when any of them changed since
    /// last reported. Called with the clamped scroll ([`InputState::origin`]).
    fn report_scroll(&self, layout: &Layout) {
        {
            let config = self.config.borrow();
            if !config.report_scroll || !config.multiline {
                return;
            }
        }
        let (w, h) = self.size.get();
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let content = layout.height.max(h);
        let now = (self.scroll.get(), content, w, h);
        if self.reported_scroll.replace(Some(now)) == Some(now) {
            return;
        }
        let Some(surface) = Surface::by_key(self.surface) else {
            return;
        };
        surface.control(|c| {
            c.input_scroll(
                self.id,
                nsh_core::geometry::point(Points::ZERO, Points(now.0)),
                nsh_core::geometry::size(Points(w), Points(content)),
                nsh_core::geometry::size(Points(w), Points(h)),
            );
        });
    }

    /// The caret shows (again) for a whole blink: typing and moving never
    /// leave it hidden.
    fn wake_caret(&self) {
        self.caret_on.set(true);
        blink::restart();
    }

    fn text_color(&self) -> Color {
        self.anim_color
            .get()
            .unwrap_or_else(|| self.config.borrow().style.color)
    }
}

impl Hosted for InputState {
    fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32)) {
        self.set_size(size);
        let Some(layout) = self.layout() else { return };
        let (w, h) = size;
        let multiline = self.multiline();
        if multiline {
            cx.push_clip_rect(0.0, 0.0, w, h);
        } else {
            // One line may be taller than its box: it stays centered and the
            // view's bounds clip it.
            cx.push_clip_rect(0.0, -1.0e4, w, 2.0e4);
        }
        let (ox, oy) = self.origin(&layout);
        // Every change of the scroll, the text or the size draws again, so
        // a built-in bar hears of each here.
        self.report_scroll(&layout);
        let config = self.config.borrow();
        let model = self.model.borrow();
        let secure = config.secure;
        let color = self.text_color();
        let focused = self.focused.get();

        if focused && model.has_selection() {
            let (s, e) = model.selection();
            let (s, e) = (model.to_display(s, secure), model.to_display(e, secure));
            // iOS tints the selection with the system blue when there is
            // no `selectionColor`.
            let tint = config
                .selection_color
                .unwrap_or(Color::rgba(0x00, 0x7a, 0xff, 0xff))
                .with_alpha(0.3);
            for (x, y, rw, rh) in layout.rects(s, e) {
                // An empty line of the selection still shows a sliver.
                cx.fill_rect(
                    crate::geom::rect(ox + x, oy + y, rw.max(4.0), rh),
                    [0.0; 4],
                    tint,
                );
            }
        }

        let composing = model
            .composition
            .as_ref()
            .is_some_and(|c| !c.text.is_empty());
        if model.text().is_empty() && !composing {
            if let Some(placeholder) = self.placeholder_layout() {
                let tint = config
                    .placeholder_color
                    .unwrap_or_else(|| color.with_alpha(0.5));
                let y = if multiline {
                    oy
                } else {
                    (h - placeholder.height) / 2.0
                };
                paint_glyphs(cx, &placeholder, 0.0, y, tint);
            }
        } else {
            paint_glyphs(cx, &layout, ox, oy, color);
        }

        if let Some(c) = model.composition.as_ref().filter(|c| !c.text.is_empty()) {
            let start = model.to_display(model.caret(), secure);
            let len = if secure {
                c.text.chars().count() as u32
            } else {
                model::utf16_len(&c.text) as u32
            };
            let thin = 1.0 / cx.scale.max(1.0);
            let underline = |cx: &mut DrawCx<'_>, from: u32, len: u32, width: f32| {
                for (x, y, rw, rh) in layout.rects(from, from + len) {
                    let y = oy + y + rh - width - thin;
                    let w = (rw - 2.0 * thin).max(0.0);
                    cx.fill_rect(
                        crate::geom::rect(ox + x + thin, y, w, width),
                        [0.0; 4],
                        color,
                    );
                }
            };
            underline(cx, start, len, thin.max(1.0));
            if let Some((ts, te)) = c.target.filter(|_| !secure) {
                let from = start + model::utf16_len(&c.text[..ts]) as u32;
                let len = model::utf16_len(&c.text[ts..te]) as u32;
                underline(cx, from, len, 2.0);
            }
        }

        let caret_shown = focused
            && self.active.get()
            && self.caret_on.get()
            && config.editable
            && !config.caret_hidden
            && (!model.has_selection() || composing);
        if caret_shown {
            let pos = model.display_caret(secure);
            let (x, y, ch) = layout.drawn_caret(pos);
            // On whole pixels, so that the caret stays sharp.
            let snap = |v: f32| (v * cx.scale).round() / cx.scale;
            let x = snap(ox + x);
            let tint = config.caret_color.unwrap_or(color);
            cx.fill_rect(
                crate::geom::rect(x, oy + y, CARET_WIDTH, ch),
                [0.0; 4],
                tint,
            );
        }
        drop(model);
        drop(config);
        cx.pop();
    }

    fn hit(&self, _x: f32, _y: f32, _size: (f32, f32)) -> bool {
        // The pointer goes to the input's view ([`pointer`]), padding
        // included, so that a press anywhere in the field places the caret.
        false
    }

    fn cursor(&self, _x: f32, _y: f32) -> Option<crate::input::Cursor> {
        Some(crate::input::Cursor::Text)
    }
}

/// Paints `layout`'s glyphs with its origin at `(ox, oy)` (current
/// coordinates).
fn paint_glyphs(cx: &mut DrawCx<'_>, layout: &Layout, ox: f32, oy: f32, color: Color) {
    if cx.culled() || layout.glyphs.is_empty() {
        return;
    }
    let size = px(layout.size * cx.transform_scale());
    // Only the glyphs the clip shows: a long line scrolled in a narrow
    // field would otherwise hand GPUI every glyph of it each frame. A
    // glyph reaches about its size from its origin; two sizes of slack
    // keep wide glyphs, overhangs and emoji at the edges.
    let reach = size * 2.0;
    let clip = cx.clip;
    let (left, right) = (clip.left() - reach, clip.right() + reach);
    let (top, bottom) = (clip.top() - reach, clip.bottom() + reach);
    let mut glyphs = Vec::new();
    for line in &layout.lines {
        let y = oy + line.y + line.baseline;
        for g in &layout.glyphs[line.glyphs.clone()] {
            let p = cx.map(ox + line.x + g.x, y);
            if p.x >= left && p.x <= right && p.y >= top && p.y <= bottom {
                glyphs.push((p, *g));
            }
        }
    }
    let tint = cx.color(color);
    cx.paint(|window, _| {
        for (p, g) in glyphs {
            let result = if g.emoji {
                window.paint_emoji(p, g.font, g.id, size)
            } else {
                window.paint_glyph(p, g.font, g.id, size, tint)
            };
            if let Err(err) = result {
                log::debug!("text input: cannot paint a glyph: {err}");
            }
        }
    });
}

/// The font of a text style, resolved as the engine's text resolves it
/// ([`crate::text::resolved_font`]: the first family of a `fontFamily`
/// list the system has, the others as fallbacks), so that a field's text
/// measures as the core measured it. Resolved once per style (and font
/// registration), not per frame.
fn font(system: Option<&Arc<TextSystem>>, s: &nsh_core::ResolvedTextStyle) -> Font {
    if let Some(system) = system {
        return crate::text::resolved_font(system, s);
    }
    // No text system (nothing is laid out): the UI font.
    Font {
        family: SharedString::from(crate::text::ui_family().to_string()),
        features: FontFeatures::default(),
        fallbacks: None,
        weight: FontWeight(s.font_weight as f32),
        style: if s.italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
    }
}

/// The horizontal alignment of the text (0: left, 1: right).
fn xalign(config: &InputConfig) -> f32 {
    match config.align {
        TextAlign::Center => 0.5,
        TextAlign::Right => 1.0,
        TextAlign::Left | TextAlign::Justify => 0.0,
        TextAlign::Auto if config.rtl => 1.0,
        TextAlign::Auto => 0.0,
    }
}

// --- Focus -------------------------------------------------------------------

/// What waits for the next field.
enum Held {
    Text(String),
    /// A key, with the key as the source reported it (when the focus
    /// hears raw keys).
    Key(KeyEvent, Option<crate::keys::RawKey>),
}

/// A surface's focused field, and whether the surface has the window's
/// focus.
#[derive(Default)]
struct Focus {
    view: Option<NshView>,
    inactive: bool,
    /// Text typed after an action that can move focus, and the editing
    /// keys typed after that text. The field that has the keyboard when
    /// the engine catches up takes them, in order.
    pending: VecDeque<Held>,
    /// [`Surface::clock`] time after which `pending` is dropped. None when
    /// nothing armed the queue.
    until: Option<f64>,
    /// The events sent up to the action that armed the queue
    /// ([`Surface::events_sent`]). Until the engine has handled them, the
    /// field with the keyboard may be about to lose it.
    after: u64,
    /// `set_focus` is on the stack. Text typed now waits for the field it
    /// settles on.
    changing: bool,
}

thread_local! {
    /// The focus of each surface of this thread, by surface key.
    static FOCUS: RefCell<FxHashMap<u64, Focus>> = RefCell::default();
}

/// The input of a view: a function, so that the view's state is not
/// borrowed through an `if let` block (focusing borrows it mutably).
fn input_of(view: &NshView) -> Option<Rc<InputState>> {
    view.state().input.clone()
}

/// The field's text, whether it is read-only and whether it is secure, for
/// accessibility's value ([`crate::access`]).
pub(crate) fn accessible_value(view: &NshView) -> Option<crate::access::FieldValue> {
    let input = input_of(view)?;
    let config = input.config.borrow();
    Some(crate::access::FieldValue {
        text: if config.secure {
            String::new()
        } else {
            input.model.borrow().text().to_owned()
        },
        read_only: !config.editable,
        password: config.secure,
    })
}

/// Replaces the field's text as typing it would (an assistive
/// technology's set value): `maxLength` applies and the change is
/// reported. False when it cannot (read-only).
pub(crate) fn set_accessible_value(surface: &Rc<Surface>, view: &NshView, text: &str) -> bool {
    let Some(input) = input_of(view) else {
        return false;
    };
    if !input.config.borrow().editable {
        return false;
    }
    let text = pasted(text, input.multiline());
    input.model.borrow_mut().select_all();
    if text.is_empty() {
        let deleted = input.model.borrow_mut().delete(Unit::Char, false);
        after_edit(surface, view, &input, deleted);
    } else {
        insert(surface, view, &input, &text, false);
    }
    true
}

/// The field that has the keyboard focus.
pub(crate) fn focused(surface: &Surface) -> Option<NshView> {
    let view = FOCUS.with(|f| f.borrow().get(&surface.key()).and_then(|f| f.view.clone()))?;
    // A field the app removed loses the focus quietly (its node is gone).
    if view.attached() && view.state().input.is_some() {
        return Some(view);
    }
    if let Some(input) = input_of(&view) {
        input.focused.set(false);
    }
    FOCUS.with(|f| {
        if let Some(f) = f.borrow_mut().get_mut(&surface.key()) {
            f.view = None;
        }
    });
    blink::update();
    None
}

fn window_active(surface: &Surface) -> bool {
    FOCUS.with(|f| f.borrow().get(&surface.key()).is_none_or(|f| !f.inactive))
}

/// How long text waits for a field after the action that armed it, in
/// seconds of [`Surface::clock`].
const HOLD: f64 = 3.0;

/// Moves the surface's focus to `view` (or nowhere), reporting the blur of
/// the field that had it, then the focus of the new one. Text typed while
/// this runs, or while the queue is armed, is given to the field that ends
/// up focused, ahead of text it receives later.
fn set_focus(surface: &Rc<Surface>, view: Option<&NshView>) {
    let old = focused(surface);
    set_changing(surface, true);
    if old.as_ref() != view {
        move_focus(surface, view, old.as_ref());
        if let Some(view) = view {
            select_on_focus(surface, view);
        }
        // The new field's value may still be on its way from the engine,
        // after what the old one reported. Text typed now waits for it.
        if view.is_some() {
            arm(surface);
        }
    } else if view.is_some() {
        // The host can own the window's focus while this field keeps the surface's.
        surface.window_focus_requested.set(true);
        surface.invalidate();
    }
    set_changing(surface, false);
    flush_pending(surface);
}

/// `selectTextOnFocus`: the field that just took the focus selects its
/// whole text, decided here as the focus arrives rather than by JS, and
/// before text typed meanwhile is given to it (which then replaces it).
fn select_on_focus(surface: &Surface, view: &NshView) {
    let Some(input) = input_of(view) else {
        return;
    };
    if !input.focused.get() || !input.config.borrow().select_text_on_focus {
        return;
    }
    input.model.borrow_mut().select_all();
    input.goal_x.set(None);
    after_edit(surface, view, &input, false);
}

fn set_changing(surface: &Surface, changing: bool) {
    FOCUS.with(|f| {
        f.borrow_mut().entry(surface.key()).or_default().changing = changing;
    });
}

fn move_focus(surface: &Rc<Surface>, view: Option<&NshView>, old: Option<&NshView>) {
    if let Some(old) = old {
        if let Some(input) = input_of(old) {
            input.focused.set(false);
            input.drag.set(None);
            // What the input method composed is dropped with the focus
            // (the handler that would commit it is no longer registered).
            input.model.borrow_mut().composition = None;
            input.relayout();
            report_composition(surface, old, &input);
        }
        FOCUS.with(|f| f.borrow_mut().entry(surface.key()).or_default().view = None);
        crate::input::set_state(surface, old, state::FOCUSED, false);
        send(surface, old, EventKind::Blur, || EventPayload::None);
        old.changed();
    }
    if let Some(view) = view
        && let Some(input) = input_of(view)
    {
        crate::key_focus::clear(surface);
        FOCUS.with(|f| f.borrow_mut().entry(surface.key()).or_default().view = Some(view.clone()));
        surface.window_focus_requested.set(true);
        input.focused.set(true);
        input.active.set(window_active(surface));
        input.wake_caret();
        input.reveal();
        crate::input::set_state(surface, view, state::FOCUSED, true);
        send(surface, view, EventKind::Focus, || EventPayload::None);
        // The scroll views around bring the field into view.
        crate::scroll::reveal(surface, view);
        crate::access::focus_changed(surface, view);
        view.changed();
    }
    blink::update();
    // The input handler is registered (or not) by the next frame.
    surface.invalidate();
}

/// An action that can move focus just ran. Text typed now waits for the
/// field that takes the keyboard.
pub(crate) fn arm(surface: &Surface) {
    let until = surface.clock() + HOLD;
    let after = surface.events_sent();
    FOCUS.with(|f| {
        let mut map = f.borrow_mut();
        let focus = map.entry(surface.key()).or_default();
        focus.until = Some(until);
        focus.after = after;
    });
}

/// The engine has not yet handled the action that armed the queue. The
/// field with the keyboard may be about to lose it.
fn behind(surface: &Surface) -> bool {
    let after = FOCUS.with(|f| f.borrow().get(&surface.key()).map_or(0, |f| f.after));
    surface.events_handled() < after
}

/// The engine handled more events ([`Surface::events_handled`]), and what
/// they changed is applied. What waits goes to the field that now has the
/// keyboard.
pub(crate) fn engine_caught_up(surface: &Rc<Surface>) {
    if armed(surface) && !behind(surface) {
        flush_pending(surface);
    }
}

/// Keeps a key down for the next field when text typed before it waits
/// there. The key comes after that text. True when kept. A key that types
/// a character is not kept. Its text comes through the input method, and
/// waits as text.
pub(crate) fn hold_key(
    surface: &Surface,
    event: &KeyEvent,
    raw: Option<&crate::keys::RawKey>,
) -> bool {
    let m = event.modifiers;
    let edits = matches!(
        event.vk,
        VK_RETURN
            | VK_BACK
            | VK_DELETE
            | VK_TAB
            | VK_LEFT
            | VK_RIGHT
            | VK_UP
            | VK_DOWN
            | VK_HOME
            | VK_END
            | VK_PRIOR
            | VK_NEXT
    );
    let chord = (m.ctrl || m.alt || m.meta) && !crate::keymap::modifier(event.vk);
    if !(edits || chord) || !armed(surface) {
        return false;
    }
    FOCUS.with(|f| {
        let mut map = f.borrow_mut();
        let Some(focus) = map.get_mut(&surface.key()) else {
            return false;
        };
        if focus.pending.is_empty() {
            return false;
        }
        focus.pending.push_back(Held::Key(*event, raw.cloned()));
        true
    })
}

/// The app is taking `view` out. When the field with the keyboard is in
/// it, text typed before the next field takes the keyboard waits for that
/// field, as after an action that can move focus. The field lets go of the
/// keyboard at once, with no `onBlur`, as a removed DOM element: a removal
/// animation or a departing screen keeps it attached a while, when keys
/// must not reach the gone component.
pub(crate) fn removing(surface: &Surface, view: &NshView) {
    let Some(field) = FOCUS.with(|f| f.borrow().get(&surface.key()).and_then(|f| f.view.clone()))
    else {
        return;
    };
    let mut at = Some(field.clone());
    while let Some(node) = at {
        if node == *view {
            arm(surface);
            if let Some(input) = input_of(&field) {
                input.focused.set(false);
                input.drag.set(None);
                input.model.borrow_mut().composition = None;
                input.relayout();
                report_composition(surface, &field, &input);
            }
            FOCUS.with(|f| {
                if let Some(f) = f.borrow_mut().get_mut(&surface.key()) {
                    f.view = None;
                }
            });
            crate::input::set_state(surface, &field, state::FOCUSED, false);
            field.changed();
            blink::update();
            surface.invalidate();
            return;
        }
        at = node.parent_view();
    }
}

/// Drops text waiting for a field. Escape, or the window going inactive.
pub(crate) fn disarm(surface: &Surface) {
    FOCUS.with(|f| {
        if let Some(focus) = f.borrow_mut().get_mut(&surface.key()) {
            focus.pending.clear();
            focus.until = None;
        }
    });
}

/// Drops the queue when its time has passed. True while `set_focus` is
/// on the stack or the queue is still inside that time.
fn armed(surface: &Surface) -> bool {
    let now = surface.clock();
    FOCUS.with(|f| {
        let mut map = f.borrow_mut();
        let Some(focus) = map.get_mut(&surface.key()) else {
            return false;
        };
        if focus.changing {
            return true;
        }
        match focus.until {
            Some(until) if now < until => true,
            Some(_) => {
                focus.pending.clear();
                focus.until = None;
                false
            }
            None => false,
        }
    })
}

/// Queues `text` while the queue is armed and the engine has not handled
/// the key that armed it, or while focus is moving. False when the
/// character goes to the focused field, or nowhere.
fn queue_if_unsettled(surface: &Surface, text: &str) -> bool {
    let plain: String = text.chars().filter(|c| !c.is_control()).collect();
    if plain.is_empty() {
        return false;
    }
    let waiting = armed(surface);
    if wants_text(surface) && !waiting {
        return false;
    }
    if wants_text(surface) {
        let (changing, waits) = FOCUS.with(|f| {
            f.borrow()
                .get(&surface.key())
                .map_or((false, false), |focus| {
                    (focus.changing, !focus.pending.is_empty())
                })
        });
        if !changing && !waits && !behind(surface) {
            // The field has the keyboard. Later text is its own.
            disarm(surface);
            return false;
        }
    }
    if !waiting {
        return false;
    }
    FOCUS.with(|f| {
        let mut map = f.borrow_mut();
        let pending = &mut map.entry(surface.key()).or_default().pending;
        match pending.back_mut() {
            Some(Held::Text(text)) => text.push_str(&plain),
            _ => pending.push_back(Held::Text(plain)),
        }
    });
    true
}

/// Gives what waits to the focused field, in order. Text is inserted. A
/// key goes to the field as if typed now. It stops while the engine has
/// not handled a key that armed the queue again, and with no field yet,
/// while the queue is armed. A field taking the last of it ends the wait.
fn flush_pending(surface: &Rc<Surface>) {
    if !armed(surface) && !wants_text(surface) {
        disarm(surface);
    }
    let mut taken = false;
    loop {
        if behind(surface) {
            return;
        }
        let next = FOCUS.with(|f| {
            f.borrow_mut()
                .get_mut(&surface.key())
                .and_then(|focus| focus.pending.pop_front())
        });
        let Some(next) = next else {
            break;
        };
        match next {
            Held::Text(text) => {
                let Some((view, input)) =
                    ime::field(surface).filter(|(_, input)| input.config.borrow().editable)
                else {
                    if armed(surface) {
                        FOCUS.with(|f| {
                            let mut map = f.borrow_mut();
                            let focus = map.entry(surface.key()).or_default();
                            focus.pending.push_front(Held::Text(text));
                        });
                    }
                    return;
                };
                insert(surface, &view, &input, &text, true);
            }
            Held::Key(event, raw) => {
                crate::input::key_now_raw(surface, event, raw);
            }
        }
        taken = true;
    }
    if taken && !behind(surface) {
        disarm(surface);
    }
}

/// The surface's focus in its window (the window is active and the
/// surface's view has GPUI's focus): the focused field keeps the focus
/// when it goes (an app in the background keeps its field), without a
/// caret. Called on every frame; only changes act (true: the field drawn
/// in this frame shows its caret wrong, draw another).
pub(crate) fn window_focus(surface: &Rc<Surface>, has_focus: bool) -> bool {
    let changed = FOCUS.with(|f| {
        let mut f = f.borrow_mut();
        let entry = f.entry(surface.key()).or_default();
        let changed = entry.inactive == has_focus;
        entry.inactive = !has_focus;
        changed
    });
    if changed && !has_focus {
        disarm(surface);
    }
    if !changed {
        return false;
    }
    blink::update();
    let Some(view) = focused(surface) else {
        return false;
    };
    let Some(input) = input_of(&view) else {
        return false;
    };
    input.active.set(has_focus);
    input.drag.set(None);
    input.caret_on.set(true);
    view.changed();
    true
}

/// The surface's window was presented or stopped being presented
/// (`observe_window_visibility`). A hidden window draws no frames, but a
/// window that keeps the keyboard while hidden would still blink its
/// caret: the timer, the view's notify and GPUI's frame request woke the
/// process twice a second for nothing. Shown again, the caret shows at
/// once and blinks from there.
/// The state is the surface's, not its focus entry's, so a reload while
/// hidden (which forgets the focus) keeps the caret still.
pub(crate) fn window_visibility(surface: &Rc<Surface>, visible: bool) {
    if surface.window_hidden.replace(!visible) == !visible {
        return;
    }
    if visible
        && let Some(view) = focused(surface)
        && let Some(input) = input_of(&view)
    {
        input.caret_on.set(true);
        view.changed();
    }
    blink::update();
}

/// The surface with `key` stopped (its app or its view went): its focus
/// is forgotten, so neither the field nor the caret's timer outlive it.
pub(crate) fn surface_stopped(key: u64) {
    FOCUS.with(|f| f.borrow_mut().remove(&key));
    blink::update();
}

/// True while the surface's focused field takes text: the surface
/// registers the window's input handler then.
pub(crate) fn wants_text(surface: &Surface) -> bool {
    focused(surface)
        .and_then(|v| input_of(&v))
        .is_some_and(|input| input.config.borrow().editable)
}

// --- The input method ---------------------------------------------------------

/// GPUI's input handler calls ([`crate::app::AppView`]'s
/// `EntityInputHandler`), for the surface's focused field. Ranges are
/// UTF-16 offsets of the field's text with the composition in it at the
/// caret (what the input method sees); the marked range is the
/// composition.
pub(crate) mod ime {
    use super::*;

    /// The focused field and its input.
    pub(super) fn field(surface: &Surface) -> Option<(NshView, Rc<InputState>)> {
        let view = focused(surface)?;
        let input = input_of(&view)?;
        Some((view, input))
    }

    /// The UTF-16 range of the composition, if there is one.
    pub(super) fn marked(model: &Model) -> Option<Range<usize>> {
        let c = model.composition.as_ref().filter(|c| !c.text.is_empty())?;
        let start = model::byte_to_utf16(model.text(), model.caret()) as usize;
        Some(start..start + model::utf16_len(&c.text))
    }

    /// The byte range of the text (without the composition) at UTF-16
    /// range `range` of what the input method sees.
    fn text_range(model: &Model, range: &Range<usize>) -> (usize, usize) {
        let at = |u: usize| model.text_at(u as u32, false);
        let (s, e) = (at(range.start), at(range.end));
        (s.min(e), s.max(e))
    }

    /// `text_for_range`: nothing of a password.
    pub(crate) fn text_for_range(
        surface: &Surface,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
    ) -> Option<String> {
        let (_, input) = field(surface)?;
        if input.secure() {
            return None;
        }
        let model = input.model.borrow();
        let shown = model.display();
        let s = utf16_to_byte(&shown, range.start as u32);
        let e = utf16_to_byte(&shown, range.end as u32).max(s);
        *adjusted = Some(
            model::byte_to_utf16(&shown, s) as usize..model::byte_to_utf16(&shown, e) as usize,
        );
        Some(shown[s..e].to_owned())
    }

    /// `selected_text_range`: the selection, or the caret in the
    /// composition while there is one.
    pub(crate) fn selected_text_range(surface: &Surface) -> Option<gpui::UTF16Selection> {
        let (_, input) = field(surface)?;
        let model = input.model.borrow();
        if marked(&model).is_some() {
            let at = model.display_caret(false) as usize;
            return Some(gpui::UTF16Selection {
                range: at..at,
                reversed: false,
            });
        }
        let text = model.text();
        let (s, e) = model.selection();
        Some(gpui::UTF16Selection {
            range: model::byte_to_utf16(text, s) as usize..model::byte_to_utf16(text, e) as usize,
            reversed: s < e && model.caret() == s,
        })
    }

    /// `marked_text_range`.
    pub(crate) fn marked_text_range(surface: &Surface) -> Option<Range<usize>> {
        let (_, input) = field(surface)?;
        let model = input.model.borrow();
        marked(&model)
    }

    /// `unmark_text`: what is composed is kept, as typed.
    pub(crate) fn unmark_text(surface: &Rc<Surface>) {
        let Some((view, input)) = field(surface) else {
            return;
        };
        let text = input
            .model
            .borrow_mut()
            .composition
            .take()
            .map(|c| c.text)
            .unwrap_or_default();
        input.relayout();
        if text.is_empty() {
            input.reveal();
            view.changed();
        } else {
            insert(surface, &view, &input, &text, true);
        }
        report_composition(surface, &view, &input);
    }

    /// `replace_text_in_range`: typed or committed text replaces the
    /// composition, else `range` (if given), else the selection.
    pub(crate) fn replace_text_in_range(
        surface: &Rc<Surface>,
        range: Option<Range<usize>>,
        text: &str,
    ) {
        // No field yet, or the engine has not handled the key that may
        // move focus. Keep the text, in order, for the field that has the
        // keyboard when that key is handled.
        if super::queue_if_unsettled(surface, text) {
            return;
        }
        let Some((view, input)) = field(surface) else {
            return;
        };
        let composed = input.model.borrow_mut().composition.take().is_some();
        if composed {
            input.relayout();
        } else if let Some(range) = &range {
            let mut model = input.model.borrow_mut();
            let (s, e) = text_range(&model, range);
            model.select(s, e);
        }
        // Control characters are keys (Return, Backspace, Tab, Escape),
        // handled (or not) as such.
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if text.is_empty() {
            if composed {
                input.reveal();
                view.changed();
                report_composition(surface, &view, &input);
            }
            return;
        }
        insert(surface, &view, &input, &text, true);
        if composed {
            // After the committed text's `onChangeText`.
            report_composition(surface, &view, &input);
        }
    }

    /// `replace_and_mark_text_in_range`: the composition becomes
    /// `text`, its caret (and converted clause) at `selected` (UTF-16 in
    /// `text`); empty text ends it. What starts a composition replaces
    /// the selection (or `range`).
    pub(crate) fn replace_and_mark_text_in_range(
        surface: &Rc<Surface>,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
    ) {
        // A composition needs a settled field. Text typed while the
        // engine has not handled the key that may move focus is committed
        // onto the next field instead of marking the one that is leaving.
        if super::queue_if_unsettled(surface, text) {
            return;
        }
        let Some((view, input)) = field(surface) else {
            return;
        };
        if !input.config.borrow().editable {
            return;
        }
        let starts = input.model.borrow().composition.is_none();
        if starts && !text.is_empty() {
            if let Some(range) = &range {
                let mut model = input.model.borrow_mut();
                let (s, e) = text_range(&model, range);
                model.select(s, e);
            }
            if input.model.borrow().has_selection() {
                let deleted = input.model.borrow_mut().delete(Unit::Char, false);
                after_edit(surface, &view, &input, deleted);
            }
        }
        input.model.borrow_mut().composition = composition(text, selected);
        input.relayout();
        input.goal_x.set(None);
        input.wake_caret();
        input.reveal();
        view.changed();
        report_composition(surface, &view, &input);
    }

    /// `bounds_for_range`: where the range shows, in window coordinates
    /// (input methods put their candidates below it).
    pub(crate) fn bounds_for_range(
        surface: &Surface,
        range: Range<usize>,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        let (view, input) = field(surface)?;
        let (start, end) = {
            let model = input.model.borrow();
            if input.secure() {
                // Bullets: one shown unit per character.
                let shown = model.display();
                let units = |u: usize| {
                    let b = utf16_to_byte(&shown, u as u32);
                    shown[..b].chars().count() as u32
                };
                (units(range.start), units(range.end))
            } else {
                (range.start as u32, range.end as u32)
            }
        };
        let (x0, y0, h) = input.caret_rect(Some(start))?;
        let (x1, y1, _) = input.caret_rect(Some(end))?;
        let x1 = if y1 == y0 { x1.max(x0) } else { x0 };
        let content = content_rect(&view, &input);
        let m = view.to_root()?;
        let (ox, oy) = surface.origin.get();
        let (Some(a), Some(b)) = (
            m.map(content.origin.x.0 + x0, content.origin.y.0 + y0),
            m.map(
                content.origin.x.0 + x1 + CARET_WIDTH,
                content.origin.y.0 + y0 + h,
            ),
        ) else {
            return None;
        };
        Some(crate::render::bounds(
            ox + a.0.min(b.0),
            oy + a.1.min(b.1),
            (b.0 - a.0).abs(),
            (b.1 - a.1).abs(),
        ))
    }

    /// `character_index_for_point` (window coordinates).
    pub(crate) fn character_index_for_point(
        surface: &Surface,
        point: gpui::Point<gpui::Pixels>,
    ) -> Option<usize> {
        let (view, input) = field(surface)?;
        let (ox, oy) = surface.origin.get();
        let m = view.to_root()?;
        let (x, y) = m.unproject(f32::from(point.x) - ox, f32::from(point.y) - oy)?;
        let content = content_rect(&view, &input);
        let at = input.hit(x - content.origin.x.0, y - content.origin.y.0);
        let model = input.model.borrow();
        Some(model::byte_to_utf16(model.text(), at) as usize)
    }

    /// `set_selected_text_range`.
    pub(crate) fn set_selected_text_range(surface: &Rc<Surface>, range: Range<usize>) {
        let Some((view, input)) = field(surface) else {
            return;
        };
        if input.composing() {
            return;
        }
        {
            let mut model = input.model.borrow_mut();
            let (s, e) = text_range(&model, &range);
            model.select(s, e);
        }
        input.goal_x.set(None);
        after_edit(surface, &view, &input, false);
    }

    /// `text_length_utf16`.
    pub(crate) fn text_length_utf16(surface: &Surface) -> Option<usize> {
        let (_, input) = field(surface)?;
        let model = input.model.borrow();
        Some(model::utf16_len(&model.display()))
    }

    /// `text_input_configuration`: what the field wants of input methods
    /// and on-screen keyboards.
    pub(crate) fn configuration(surface: &Surface) -> gpui::TextInputConfiguration {
        let Some((_, input)) = field(surface) else {
            return Default::default();
        };
        let c = input.config.borrow();
        configuration_of(&c)
    }
}

/// The composition `text` with its caret (and converted clause) at
/// `selected` (UTF-16 in `text`); `None` when the text is empty.
fn composition(text: &str, selected: Option<Range<usize>>) -> Option<Composition> {
    if text.is_empty() {
        return None;
    }
    let (cursor, target) = match selected {
        Some(r) => {
            let (s, e) = (
                utf16_to_byte(text, r.start as u32),
                utf16_to_byte(text, r.end as u32),
            );
            (e, (s < e).then_some((s, e)))
        }
        None => (text.len(), None),
    };
    Some(Composition::new(text.to_owned(), cursor, target))
}

/// What a field's config asks of input methods and on-screen keyboards.
fn configuration_of(c: &InputConfig) -> gpui::TextInputConfiguration {
    use gpui::{Autocapitalize, TextInputAction};
    // A password shown as plain text is never capitalized or corrected,
    // as a secure one is.
    let plain = !c.secure && !c.visible_password();
    gpui::TextInputConfiguration {
        autocorrect: c.auto_correct && plain,
        autocapitalize: match c.auto_capitalize {
            _ if !plain => Autocapitalize::None,
            AutoCapitalize::None => Autocapitalize::None,
            AutoCapitalize::Sentences => Autocapitalize::Sentences,
            AutoCapitalize::Words => Autocapitalize::Words,
            AutoCapitalize::Characters => Autocapitalize::Characters,
        },
        suggestions: c.auto_correct && plain,
        input_action: match c.return_key {
            ReturnKeyType::Default if c.multiline => TextInputAction::Enter,
            ReturnKeyType::Default => TextInputAction::Unspecified,
            ReturnKeyType::Done => TextInputAction::Done,
            ReturnKeyType::Go => TextInputAction::Go,
            ReturnKeyType::Next => TextInputAction::Next,
            ReturnKeyType::Search => TextInputAction::Search,
            ReturnKeyType::Send => TextInputAction::Send,
        },
    }
}

// --- Edits and events ----------------------------------------------------------

/// Sends `kind` if JS listens to it.
fn send(
    surface: &Surface,
    view: &NshView,
    kind: EventKind,
    payload: impl FnOnce() -> EventPayload,
) {
    let (id, listens) = {
        let s = view.state();
        (s.id, s.events.contains(kind))
    };
    if listens {
        surface.event(id, kind, payload());
    }
}

fn key_press(surface: &Surface, view: &NshView, key: &str) {
    send(surface, view, EventKind::KeyPress, || {
        EventPayload::Map(vec![("key", PayloadValue::Str(key.to_owned()))])
    });
}

/// Reports the selection if it moved and JS listens, then the caret.
fn report_selection(surface: &Surface, view: &NshView, input: &InputState) {
    if view.state().events.contains(EventKind::SelectionChange) {
        let range = {
            let model = input.model.borrow();
            let (s, e) = model.selection();
            let text = model.text();
            (model::byte_to_utf16(text, s), model::byte_to_utf16(text, e))
        };
        if input.reported.replace(range) != range {
            send(surface, view, EventKind::SelectionChange, || {
                EventPayload::Map(vec![
                    ("start", PayloadValue::Number(range.0 as f64)),
                    ("end", PayloadValue::Number(range.1 as f64)),
                ])
            });
        }
    }
    report_caret(surface, view, input);
}

/// `onCaretMove` if the caret moved (with the selection, or as the text
/// scrolled or wrapped again) and JS listens.
fn report_caret(surface: &Surface, view: &NshView, input: &InputState) {
    // Only an input that edits shows a caret.
    if !input.focused.get() || !view.state().events.contains(EventKind::CaretMove) {
        return;
    }
    let caret: nsh_core::Bounds<Points> = caret_bounds(view, input);
    if input.reported_caret.replace(caret) != caret {
        send(surface, view, EventKind::CaretMove, || {
            EventPayload::caret(caret)
        });
    }
}

/// The caret in the input view's coordinates (`onCaretMove`'s `bounds`):
/// in the content box, scrolled with the text.
fn caret_bounds(view: &NshView, input: &InputState) -> nsh_core::Bounds<Points> {
    let Some((x, y, h)) = input.caret_rect(None) else {
        return nsh_core::Bounds::default();
    };
    let content = content_rect(view, input);
    nsh_core::Bounds {
        origin: nsh_core::geometry::point(
            content.origin.x + Points(x),
            content.origin.y + Points(y),
        ),
        size: nsh_core::geometry::size(Points(CARET_WIDTH), Points(h)),
    }
}

/// Reports the composition if it started, changed or ended since last
/// reported (and JS listens); once it ended, applies the value JS set
/// meanwhile. Called after every change of the composition, after the
/// `onChangeText` of what it committed.
fn report_composition(surface: &Surface, view: &NshView, input: &InputState) {
    let now = input
        .model
        .borrow()
        .composition
        .as_ref()
        .filter(|c| !c.text.is_empty())
        .map(|c| c.text.clone());
    if *input.composed.borrow() != now {
        input.composed.replace(now.clone());
        send(surface, view, EventKind::CompositionChange, || {
            EventPayload::Map(vec![
                ("composing", PayloadValue::Bool(now.is_some())),
                ("text", PayloadValue::Str(now.unwrap_or_default())),
            ])
        });
    }
    if input.composed.borrow().is_none() {
        let pending = input.pending.borrow_mut().take();
        if let Some((text, count)) = pending {
            set_value(view, input, &text, count);
        }
    }
}

/// After a user edit (`changed`: the text changed) or a caret movement:
/// reports the text with a new edit count, then the selection, and shows
/// the caret.
fn after_edit(surface: &Surface, view: &NshView, input: &InputState, changed: bool) {
    if changed {
        input.relayout();
        let count = input.count.get() + 1;
        input.count.set(count);
        let text = input.model.borrow().text().to_owned();
        // Always reported: the engine keeps the text for layout and for
        // dropping stale values, whether JS listens or not.
        surface.event(
            view.id(),
            EventKind::ChangeText,
            EventPayload::Text { text, count },
        );
    }
    input.wake_caret();
    if changed && !input.multiline() {
        // Shape the new line when a draw, hit test or caret observer needs it.
        // Several edits can arrive before any of them reads the layout.
        input.reveal_on_layout.set(true);
    } else {
        input.reveal();
    }
    report_selection(surface, view, input);
    view.changed();
}

/// Inserts typed, pasted or composed text (clipped to `maxLength`);
/// `typed` text is reported as a key press.
fn insert(surface: &Surface, view: &NshView, input: &InputState, text: &str, typed: bool) {
    if !input.config.borrow().editable {
        return;
    }
    let max = input.config.borrow().max_length;
    let inserted = input.model.borrow_mut().insert(text, max);
    input.goal_x.set(None);
    if let Some(fit) = &inserted
        && !fit.is_empty()
        && typed
    {
        key_press(surface, view, key_of(fit));
    }
    after_edit(surface, view, input, inserted.is_some());
}

/// Return submitted the input (`blur`: and unfocuses it).
fn submit(surface: &Rc<Surface>, view: &NshView, input: &InputState, blur: bool) {
    key_press(surface, view, "Enter");
    let text = input.model.borrow().text().to_owned();
    let count = input.count.get();
    send(surface, view, EventKind::SubmitEditing, || {
        EventPayload::Text { text, count }
    });
    // A submit may move focus, so text typed after it waits.
    arm(surface);
    if blur {
        set_focus(surface, None);
    }
}

/// What a return with `modifiers` does in an input whose return does
/// `behavior`: `None` inserts a line break, `Some(blur)` submits (and
/// unfocuses). Shift+Return and Alt+Return break the line of a multiline
/// input that submits, as in desktop chat apps.
fn return_key(behavior: SubmitBehavior, multiline: bool, modifiers: Modifiers) -> Option<bool> {
    match behavior {
        _ if multiline && (modifiers.shift || modifiers.alt) => None,
        SubmitBehavior::Newline if multiline => None,
        SubmitBehavior::Submit => Some(false),
        SubmitBehavior::BlurAndSubmit | SubmitBehavior::Newline => Some(true),
    }
}

// --- Contracts -----------------------------------------------------------------

/// Sets up an input view.
pub(crate) fn create(surface: &Rc<Surface>, view: &NshView) {
    let system = surface.text_system.borrow().clone();
    let input = Rc::new(InputState::new(surface.key(), view.id(), system));
    input.active.set(window_active(surface));
    view.state_mut().input = Some(input);
}

/// `Input`.
pub(crate) fn config(surface: &Rc<Surface>, view: &NshView, config: &InputConfig) {
    let Some(input) = input_of(view) else {
        return;
    };
    {
        let old = input.config.borrow();
        let font_changed = old.style != config.style || old.multiline != config.multiline;
        let shown_changed = font_changed
            || old.secure != config.secure
            || old.align != config.align
            || old.rtl != config.rtl;
        drop(old);
        if font_changed {
            input.style.borrow_mut().take();
        }
        if shown_changed {
            input.relayout();
        }
        input.placeholder.borrow_mut().take();
        if config.multiline != input.multiline() {
            input.reveal_on_layout.set(false);
            input.scroll.set(0.0);
        }
    }
    let editable_changed = input.config.borrow().editable != config.editable;
    *input.config.borrow_mut() = config.clone();
    if editable_changed && input.focused.get() {
        // The input handler comes or goes with the next frame.
        surface.invalidate();
    }
    let first = !input.configured.replace(true);
    if first && config.auto_focus {
        auto_focus(surface, view);
    }
    place(view, &input);
    // A bar of the app's (newly) following the text hears where it is
    // now, once placed (else on the first draw).
    input.reported_scroll.set(None);
    if config.report_scroll
        && config.multiline
        && let Some(layout) = input.layout()
    {
        input.origin(&layout);
        input.report_scroll(&layout);
    }
}

/// Focuses the field once it is on screen (the batch that made it may
/// insert it after configuring it).
fn auto_focus(surface: &Rc<Surface>, view: &NshView) {
    if view.attached() {
        return set_focus(surface, Some(view));
    }
    let view = view.clone();
    let mut frames = 0;
    // The batch that inserts it ticks the surface even while no frames are
    // drawn ([`Surface::deadline`]).
    surface.on_draw(move |surface, _| {
        frames += 1;
        if view.attached() {
            set_focus(surface, Some(&view));
            return false;
        }
        frames < 30 && view.state().input.is_some()
    });
}

/// The content box in the view.
fn content_rect(view: &NshView, input: &InputState) -> nsh_core::Bounds<Points> {
    input.content.get().unwrap_or_else(|| {
        let f = view.state().frame;
        nsh_core::Bounds {
            origin: nsh_core::Point {
                x: Points(0.0),
                y: Points(0.0),
            },
            size: nsh_core::Size {
                width: f.size.width,
                height: f.size.height,
            },
        }
    })
}

/// Hosts the editor at the content box.
fn place(view: &NshView, input: &Rc<InputState>) {
    let content = content_rect(view, input);
    if content.size.width.0 <= 0.0 || content.size.height.0 <= 0.0 {
        return;
    }
    input.set_size((content.size.width.0, content.size.height.0));
    let item: Rc<dyn Hosted> = input.clone();
    view.set_native(&item, content);
}

/// `InputValue`: JS's text, unless the user typed since JS saw `count`.
/// While the input method composes, the value waits for the composition
/// to end (the newest one; whether it is stale is decided then). True
/// when it is dropped as stale now: a selection JS set with it is stale
/// too.
pub(crate) fn value(view: &NshView, text: &str, count: u32) -> bool {
    let Some(input) = input_of(view) else {
        return false;
    };
    if input.composing() {
        input.pending.replace(Some((text.to_owned(), count)));
        return false;
    }
    let stale = count < input.count.get();
    set_value(view, &input, text, count);
    stale
}

/// The value JS set that waits for the composition to end (tests).
#[cfg(all(test, feature = "shot"))]
pub(crate) fn pending_value(view: &NshView) -> Option<String> {
    let input = input_of(view)?;
    let pending = input.pending.borrow();
    pending.as_ref().map(|(text, _)| text.clone())
}

/// Applies JS's `text` unless the user edited since JS saw `count`.
fn set_value(view: &NshView, input: &InputState, text: &str, count: u32) {
    if count < input.count.get() || input.model.borrow().text() == text {
        return;
    }
    input.model.borrow_mut().set_text(text);
    input.relayout();
    if input.focused.get() {
        input.reveal();
    }
    view.changed();
}

/// The view's animated values changed (a frame of a native animation):
/// the text takes an animated color.
pub(crate) fn animated(view: &NshView) {
    let (input, color) = {
        let s = view.state();
        let Some(input) = s.input.clone() else { return };
        (input, s.anim.color)
    };
    if input.anim_color.replace(color) != color {
        view.changed();
    }
}

/// `InputContent`: where the text goes inside the view.
pub(crate) fn content(view: &NshView, content: nsh_core::Bounds<Points>) {
    let Some(input) = input_of(view) else {
        return;
    };
    input.content.set(Some(content));
    place(view, &input);
    if input.focused.get() {
        input.reveal();
        if let Some(surface) = surface_of(view) {
            report_caret(&surface, view, &input);
        }
    }
}

/// An input accessory inserted into `parent`. There is no software
/// keyboard to show it over on the desktop, so it stays unmounted.
pub(crate) fn accessory(_surface: &Rc<Surface>, _parent: &NshView, child: &NshView) {
    log::debug!("input accessory {} is not shown on the desktop", child.id());
}

/// The surface of an input view.
fn surface_of(view: &NshView) -> Option<Rc<Surface>> {
    let key = view.state().input.as_ref()?.surface;
    Surface::by_key(key)
}

/// `focus()`.
pub(crate) fn focus(view: &NshView) {
    if let Some(surface) = surface_of(view) {
        set_focus(&surface, Some(view));
    }
}

/// `blur()`.
pub(crate) fn blur(view: &NshView) {
    if let Some(surface) = surface_of(view)
        && focused(&surface).as_ref() == Some(view)
    {
        set_focus(&surface, None);
    }
}

/// Sets `view` up as an input and focuses it, for tests of the pointer.
#[cfg(test)]
pub(crate) fn focus_for_test(surface: &Rc<Surface>, view: &NshView) {
    create(surface, view);
    set_focus(surface, Some(view));
}

/// Blurs whatever field has the focus.
pub(crate) fn blur_all(surface: &Rc<Surface>) {
    set_focus(surface, None);
}

/// Focuses `view`, reached with Tab: as in desktop dialogs, its text is
/// selected.
pub(crate) fn tab_to(view: &NshView) {
    let Some(surface) = surface_of(view) else {
        return;
    };
    set_focus(&surface, Some(view));
    if let Some(input) = input_of(view)
        && input.focused.get()
    {
        input.model.borrow_mut().select_all();
        after_edit(&surface, view, &input, false);
    }
}

/// `setSelection` (UTF-16 offsets).
pub(crate) fn set_selection(view: &NshView, start: u32, end: u32) {
    let Some(input) = input_of(view) else {
        return;
    };
    {
        let mut model = input.model.borrow_mut();
        let text = model.text();
        let (s, e) = (utf16_to_byte(text, start), utf16_to_byte(text, end));
        model.select(s, e);
    }
    input.goal_x.set(None);
    if input.focused.get() {
        input.wake_caret();
        input.reveal();
    }
    if let Some(surface) = surface_of(view) {
        report_selection(&surface, view, &input);
    }
    view.changed();
}

/// Characters typed into the focused field (the test agent's), as the
/// input handler's `replace_text_in_range` brings them.
#[cfg(any(feature = "dev", all(test, feature = "shot")))]
pub(crate) fn char_input(surface: &Rc<Surface>, text: &str) {
    ime::replace_text_in_range(surface, None, text);
}

/// An input method's composition in the focused field, as
/// `replace_and_mark_text_in_range` makes it; empty text ends it.
#[cfg(all(test, feature = "shot"))]
pub(crate) fn mark(surface: &Rc<Surface>, text: &str) {
    ime::replace_and_mark_text_in_range(surface, None, text, None);
}

/// A pointer event on input `view` (its coordinates); true when handled.
pub(crate) fn pointer(surface: &Rc<Surface>, view: &NshView, event: &ItemPointer) -> bool {
    let Some(input) = input_of(view) else {
        return false;
    };
    let content = content_rect(view, &input);
    let (x, y) = (event.x - content.origin.x.0, event.y - content.origin.y.0);
    match event.kind {
        PointerKind::Down => {
            if input.composing() && focused(surface).as_ref() == Some(view) {
                // What is composed is kept, where it was typed (GPUI resets
                // the input method on a press).
                ime::unmark_text(surface);
            }
            // A plain click that focuses a field selecting on focus keeps
            // the whole text `set_focus` selected; Shift-clicks, multiple
            // clicks and clicks in the focused field select as usual.
            let keep_all = !input.focused.get()
                && event.clicks <= 1
                && !event.modifiers.shift
                && input.config.borrow().select_text_on_focus;
            // A Shift-press that focuses the field extends the selection
            // the field kept rather than the one focusing selects.
            let kept = (event.modifiers.shift && !input.focused.get()).then(|| {
                let model = input.model.borrow();
                let ((start, end), caret) = (model.selection(), model.caret());
                (if caret == start { end } else { start }, caret)
            });
            set_focus(surface, Some(view));
            if let Some((anchor, caret)) = kept {
                input.model.borrow_mut().select(anchor, caret);
            }
            let at = input.hit(x, y);
            let secure = input.secure();
            let drag = {
                let mut model = input.model.borrow_mut();
                match event.clicks {
                    0 | 1 if keep_all && input.focused.get() => Drag::All(at),
                    0 | 1 => {
                        model.move_to(at, event.modifiers.shift);
                        Drag::Char
                    }
                    // A double click in a password selects it all: words
                    // would tell where its spaces are.
                    2 if !secure => {
                        let (s, e) = model.word_at(at);
                        model.select(s, e);
                        Drag::Word(s, e)
                    }
                    _ => {
                        let (s, e) = if input.multiline() && !secure {
                            model.line_at(at)
                        } else {
                            (0, model.text().len())
                        };
                        model.select(s, e);
                        Drag::Line(s, e)
                    }
                }
            };
            input.drag.set(Some(drag));
            input.goal_x.set(None);
            after_edit(surface, view, &input, false);
            true
        }
        PointerKind::Move => {
            let Some(drag) = input.drag.get() else {
                return false;
            };
            let at = input.hit(x, y);
            {
                let mut model = input.model.borrow_mut();
                match drag {
                    Drag::All(from) => {
                        // Until the pointer leaves the offset it pressed,
                        // the whole text stays selected.
                        if at == from {
                            return true;
                        }
                        model.select(from, at);
                        input.drag.set(Some(Drag::Char));
                    }
                    Drag::Char => model.move_to(at, true),
                    Drag::Word(s, e) | Drag::Line(s, e) => {
                        let (ws, we) = match drag {
                            Drag::Word(..) => model.word_at(at),
                            _ if input.multiline() => model.line_at(at),
                            _ => (0, model.text().len()),
                        };
                        if at < s {
                            model.select(e, ws);
                        } else {
                            model.select(s, we.max(e));
                        }
                    }
                }
            }
            after_edit(surface, view, &input, false);
            true
        }
        PointerKind::Up | PointerKind::Cancel => input.drag.take().is_some(),
        PointerKind::Leave => false,
    }
}

/// Whether a multiline field can move in the requested direction.
/// Target selection must not move the text before the gesture is latched.
pub(crate) fn can_scroll(view: &NshView, dy: f32) -> bool {
    let Some(input) = input_of(view).filter(|input| input.multiline()) else {
        return false;
    };
    let Some(layout) = input.layout() else {
        return false;
    };
    let max = (layout.height - input.size.get().1).max(0.0);
    let before = input.scroll.get().clamp(0.0, max);
    (before + dy).clamp(0.0, max) != before
}

/// A wheel over input `view`: scrolls the lines of a multiline field that
/// do not fit. True when it scrolled (an outer scroll view does not).
pub(crate) fn wheel(view: &NshView, dy: f32) -> bool {
    let Some(input) = input_of(view) else {
        return false;
    };
    if !input.multiline() {
        return false;
    }
    let Some(layout) = input.layout() else {
        return false;
    };
    let before = input.scroll.get();
    input.scroll.set(before + dy);
    input.origin(&layout);
    let moved = input.scroll.get() != before;
    if moved {
        view.changed();
        input.report_scroll(&layout);
        if input.focused.get()
            && let Some(surface) = surface_of(view)
        {
            report_caret(&surface, view, &input);
        }
    }
    moved
}

/// `Command::ScrollTo` for a multiline input: scrolls its text to `y`,
/// clamped to the lines that do not fit (a built-in bar's drags).
pub(crate) fn scroll_to(view: &NshView, y: Points) {
    let Some(input) = input_of(view) else {
        return;
    };
    if !input.multiline() {
        return;
    }
    let Some(layout) = input.layout() else {
        return;
    };
    let before = input.scroll.get();
    input.scroll.set(y.0);
    // Clamped to the text.
    input.origin(&layout);
    if input.scroll.get() != before {
        view.changed();
        input.report_scroll(&layout);
        if input.focused.get()
            && let Some(surface) = surface_of(view)
        {
            report_caret(&surface, view, &input);
        }
    }
}

/// A right click on field `view`: it takes the focus (keeping its
/// selection) and shows the edit menu, each item the field's own key.
/// The menu is made once the app is at hand (Paste is enabled by what
/// the clipboard holds).
pub(crate) fn context_menu(surface: &Rc<Surface>, view: &NshView) {
    if input_of(view).is_none() {
        return;
    }
    if focused(surface).as_ref() != Some(view) {
        set_focus(surface, Some(view));
    }
    let key = surface.key();
    let view = view.clone();
    crate::rt::on_app(move |cx| {
        let item = cx.read_from_clipboard();
        // Images and files paste too while the app listens to pastes.
        let listens = view.state().events.contains(EventKind::Paste);
        let has_text = item
            .as_ref()
            .and_then(|item| item.text())
            .is_some_and(|t| !t.is_empty())
            || (listens
                && item.iter().flat_map(|item| item.entries()).any(|entry| {
                    matches!(
                        entry,
                        gpui::ClipboardEntry::Image(_) | gpui::ClipboardEntry::ExternalPaths(_)
                    )
                }));
        if let Some(surface) = Surface::by_key(key)
            && let Some(input) = input_of(&view)
        {
            crate::chrome::popup_actions(&surface, menu_items(&input, has_text, &surface));
        }
    });
}

/// The edit menu of a field (`has_text`: the clipboard holds text).
fn menu_items(
    input: &InputState,
    has_text: bool,
    surface: &Surface,
) -> Vec<crate::chrome::LocalItem> {
    use nsh_core::desktop::MenuRole;

    use crate::chrome::LocalItem;
    let (editable, secure) = {
        let c = input.config.borrow();
        (c.editable, c.secure)
    };
    let (selected, can_undo, empty, all) = {
        let m = input.model.borrow();
        let (s, e) = m.selection();
        (
            m.has_selection(),
            m.can_undo(),
            m.text().is_empty(),
            s == 0 && e == m.text().len(),
        )
    };
    let item = |role: Option<MenuRole>,
                label: std::borrow::Cow<'static, str>,
                enabled: bool,
                vk: u16,
                cmd: bool| {
        LocalItem::Item {
            role,
            label,
            enabled,
            action: Rc::new(move |s: &Rc<Surface>| {
                let event = KeyEvent {
                    vk,
                    down: true,
                    repeat: false,
                    modifiers: if cmd { command() } else { Modifiers::default() },
                };
                key(s, &event);
            }),
        }
    };
    vec![
        item(
            Some(MenuRole::Undo),
            "".into(),
            editable && can_undo,
            0x5A,
            true,
        ),
        LocalItem::Separator,
        item(
            Some(MenuRole::Cut),
            "".into(),
            editable && selected && !secure,
            0x58,
            true,
        ),
        item(
            Some(MenuRole::Copy),
            "".into(),
            selected && !secure,
            0x43,
            true,
        ),
        item(
            Some(MenuRole::Paste),
            "".into(),
            editable && has_text,
            0x56,
            true,
        ),
        item(
            None,
            crate::chrome::delete_label(surface).into(),
            editable && selected,
            VK_DELETE,
            false,
        ),
        LocalItem::Separator,
        item(
            Some(MenuRole::SelectAll),
            "".into(),
            !empty && !all,
            0x41,
            true,
        ),
    ]
}

/// The modifiers of the platform's command key alone.
fn command() -> Modifiers {
    if cfg!(target_os = "macos") {
        Modifiers {
            meta: true,
            ..Default::default()
        }
    } else {
        Modifiers {
            ctrl: true,
            ..Default::default()
        }
    }
}

/// The platform's command key (Ctrl; Command on macOS) is held, with no
/// Alt.
fn is_command(m: Modifiers) -> bool {
    !m.alt
        && if cfg!(target_os = "macos") {
            m.meta && !m.ctrl
        } else {
            m.ctrl && !m.meta
        }
}

/// How far the arrows and deletions with `m` go: a word with Ctrl (Option
/// on macOS).
fn unit_of(m: Modifiers) -> Unit {
    let word = if cfg!(target_os = "macos") {
        m.alt
    } else {
        m.ctrl
    };
    if word { Unit::Word } else { Unit::Char }
}

/// A key for the focused field; true when handled.
pub(crate) fn key(surface: &Rc<Surface>, event: &KeyEvent) -> bool {
    if !event.down {
        return false;
    }
    let Some(view) = focused(surface) else {
        return false;
    };
    let Some(input) = input_of(&view) else {
        return false;
    };
    let m = event.modifiers;
    let (editable, secure, multiline) = {
        let c = input.config.borrow();
        (c.editable, c.secure, c.multiline)
    };
    let mac = cfg!(target_os = "macos");
    let unit = unit_of(m);
    let vk = event.vk;
    // Movements: the caret goes, the text stays.
    let moved = |f: &dyn Fn(&mut Model)| {
        f(&mut input.model.borrow_mut());
        after_edit(surface, &view, &input, false);
        true
    };
    // Command+Left / Right on macOS: the line's edges (Home / End's).
    let edge = mac && m.meta && (vk == VK_LEFT || vk == VK_RIGHT);
    match vk {
        // The input method takes the keys it composes with.
        _ if input.composing() => false,
        // Alt+Left goes back, from a field too (`navigation::key_pressed`),
        // except on macOS where Option moves by words.
        _ if (vk == VK_LEFT || vk == VK_RIGHT) && !edge && (!m.alt || mac) => {
            input.goal_x.set(None);
            moved(&|model| model.step(unit, vk == VK_RIGHT, m.shift))
        }
        _ if vk == VK_HOME || vk == VK_END || edge => {
            input.goal_x.set(None);
            let end = vk == VK_END || vk == VK_RIGHT;
            let to = if multiline && !(m.ctrl && !mac) {
                line_edge(&input, end)
            } else if end {
                input.model.borrow().text().len()
            } else {
                0
            };
            moved(&|model| model.move_to(to, m.shift))
        }
        // Command+Up / Down on macOS: the text's edges.
        _ if mac && m.meta && (vk == VK_UP || vk == VK_DOWN) => {
            input.goal_x.set(None);
            let to = if vk == VK_DOWN {
                input.model.borrow().text().len()
            } else {
                0
            };
            moved(&|model| model.move_to(to, m.shift))
        }
        _ if multiline && (vk == VK_UP || vk == VK_DOWN || vk == VK_PRIOR || vk == VK_NEXT) => {
            let page = vk == VK_PRIOR || vk == VK_NEXT;
            let down = vk == VK_DOWN || vk == VK_NEXT;
            let to = vertical(&input, down, page);
            moved(&|model| model.move_to(to, m.shift))
        }
        _ if vk == VK_BACK || vk == VK_DELETE => {
            if !editable {
                return true;
            }
            if vk == VK_DELETE && m.shift && !m.ctrl {
                // Shift+Delete cuts, as in Windows' and GTK's editors.
                return cut(surface, &view, &input, secure);
            }
            let (deleted, empty) = {
                let mut model = input.model.borrow_mut();
                let empty = model.text().is_empty();
                if mac && m.meta && !model.has_selection() {
                    // Command+Backspace deletes to the line's start.
                    let caret = model.caret();
                    let to = if vk == VK_BACK {
                        model.text()[..caret].rfind('\n').map_or(0, |i| i + 1)
                    } else {
                        model.text()[caret..]
                            .find('\n')
                            .map_or(model.text().len(), |i| caret + i)
                    };
                    model.move_to(to, true);
                }
                (model.delete(unit, vk == VK_DELETE), empty)
            };
            // Backspace in an empty field deletes nothing but is still a
            // key press.
            if deleted || empty {
                key_press(surface, &view, "Backspace");
            }
            input.goal_x.set(None);
            after_edit(surface, &view, &input, deleted);
            true
        }
        _ if vk == VK_RETURN => {
            let behavior = input.config.borrow().submit();
            match return_key(behavior, multiline, m) {
                None => insert(surface, &view, &input, "\n", true),
                Some(blur) => submit(surface, &view, &input, blur),
            }
            true
        }
        // Reported as on the other desktops; navigation then takes the
        // focus from the field (`navigation::key_pressed`).
        _ if vk == VK_ESCAPE => {
            if !m.ctrl && !m.alt && !event.repeat {
                key_press(surface, &view, "Escape");
            }
            false
        }
        _ if is_command(m) => match vk {
            0x41 => moved(&|model| model.select_all()),
            0x43 => copy(&input, secure),
            _ if vk == VK_INSERT && !m.shift => copy(&input, secure),
            0x58 => {
                if editable {
                    cut(surface, &view, &input, secure);
                }
                true
            }
            0x56 => {
                if editable {
                    paste(surface, &view);
                }
                true
            }
            0x5A if !m.shift => {
                if editable && input.model.borrow_mut().undo() {
                    after_edit(surface, &view, &input, true);
                }
                true
            }
            0x59 | 0x5A => {
                if editable && input.model.borrow_mut().redo() {
                    after_edit(surface, &view, &input, true);
                }
                true
            }
            _ => false,
        },
        _ if vk == VK_INSERT && m.shift && !m.ctrl => {
            if editable {
                paste(surface, &view);
            }
            true
        }
        _ => false,
    }
}

/// True if there was a selection to copy. A password is never copied.
fn copy(input: &InputState, secure: bool) -> bool {
    let text = {
        let model = input.model.borrow();
        if secure || !model.has_selection() {
            return false;
        }
        model.selected().to_owned()
    };
    crate::rt::on_app(move |cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text)));
    true
}

fn cut(surface: &Surface, view: &NshView, input: &InputState, secure: bool) -> bool {
    if secure || !input.model.borrow().has_selection() {
        return true;
    }
    copy(input, secure);
    let deleted = input.model.borrow_mut().delete(Unit::Char, false);
    if deleted {
        key_press(surface, view, "Backspace");
    }
    after_edit(surface, view, input, deleted);
    true
}

/// Pastes the clipboard into `view` (once the app is at hand: the
/// clipboard is read with it, only on the user's paste), if it still has
/// the focus then: reports what it holds (`onPaste`) if the app listens,
/// then inserts its text as `pasteBehavior` says.
fn paste(surface: &Surface, view: &NshView) {
    let key = surface.key();
    let view = view.clone();
    crate::rt::on_app(move |cx| {
        let item = cx.read_from_clipboard();
        let Some(surface) = Surface::by_key(key) else {
            return;
        };
        if focused(&surface).as_ref() != Some(&view) {
            return;
        }
        let Some(input) = input_of(&view) else {
            return;
        };
        let text = item.as_ref().and_then(|item| item.text());
        paste_content(&surface, &view, &input, pasted_content(text, item));
    });
}

/// Pastes `paste` into `view` as the user's paste of it does: reports it
/// (`onPaste`) if the app listens, then inserts its text as
/// `pasteBehavior` says.
fn paste_content(
    surface: &Rc<Surface>,
    view: &NshView,
    input: &InputState,
    paste: nsh_core::PasteEvent,
) {
    let text = paste.text.clone();
    if view.state().events.contains(EventKind::Paste) {
        surface.event(
            view.id(),
            EventKind::Paste,
            EventPayload::Paste(Box::new(paste)),
        );
    }
    if input.config.borrow().paste_behavior != nsh_core::PasteBehavior::Insert {
        return;
    }
    let text = pasted(&text, input.multiline());
    if !text.is_empty() {
        insert(surface, view, input, &text, false);
    }
}

/// The test agent's paste of `content` into the focused input, without
/// the system's clipboard.
#[cfg(feature = "dev")]
pub(crate) fn paste_focused(
    surface: &Rc<Surface>,
    content: nsh_core::PasteEvent,
) -> Result<(), String> {
    let view = focused(surface).ok_or("no focused input to paste into")?;
    let input = input_of(&view).ok_or("the focused view is no input")?;
    if !input.config.borrow().editable {
        return Err("the focused input is read-only".into());
    }
    paste_content(surface, &view, &input, content);
    Ok(())
}

/// A clipboard image as `onPaste` hands it over: named and typed by the
/// format GPUI read it as. Guessed from its bytes (`PastedFile::image`), an
/// SVG, an ICO or a Netpbm image would be named `image.png`.
fn pasted_image(image: gpui::Image) -> nsh_core::PastedFile {
    nsh_core::PastedFile::new(
        format!("image.{}", image.format.extension()),
        image.format.mime_type(),
        image.bytes,
    )
}

/// What clipboard `item` holds, for `onPaste`: `text`, its images and its
/// local files' `file:` URLs.
fn pasted_content(text: Option<String>, item: Option<gpui::ClipboardItem>) -> nsh_core::PasteEvent {
    let mut paste = nsh_core::PasteEvent::new(text.unwrap_or_default());
    for entry in item.into_iter().flat_map(|item| item.into_entries()) {
        match entry {
            gpui::ClipboardEntry::Image(image) => paste.files.push(pasted_image(image)),
            gpui::ClipboardEntry::ExternalPaths(paths) => paste.uris.extend(
                paths
                    .paths()
                    .iter()
                    .filter(|path| path.is_absolute())
                    .map(|path| nsh_core::platform::clipboard::file_url(&path.to_string_lossy())),
            ),
            _ => {}
        }
    }
    paste
}

/// The start or end of the caret's visual line (wrapped lines included).
fn line_edge(input: &InputState, end: bool) -> usize {
    let Some(layout) = input.layout() else {
        return 0;
    };
    let secure = input.secure();
    let pos = input.model.borrow().display_caret(secure);
    let (start, stop) = layout.line_edges(pos);
    input
        .model
        .borrow()
        .text_at(if end { stop } else { start }, secure)
}

/// Where Up / Down (a line) or Page Up / Down (a box) takes the caret,
/// keeping its x.
fn vertical(input: &InputState, down: bool, page: bool) -> usize {
    let Some(layout) = input.layout() else {
        return 0;
    };
    let secure = input.secure();
    let pos = input.model.borrow().display_caret(secure);
    let (x, y, h) = layout.caret(pos);
    let goal = *input.goal_x.get().get_or_insert(x);
    input.goal_x.set(Some(goal));
    let step = if page { input.size.get().1.max(h) } else { h };
    let target = if down {
        y + h / 2.0 + step
    } else {
        y + h / 2.0 - step
    };
    let model = input.model.borrow();
    if target < 0.0 {
        return 0;
    }
    if target > layout.height {
        return model.text().len();
    }
    let at = layout.hit(goal, target);
    model.text_at(at, secure)
}

// --- The caret's blinking ----------------------------------------------------

/// The caret blinks on one main-thread timer for all surfaces, running
/// only while some field has the focus of a focused surface whose window
/// is presented; restarting
/// it (typing, moving) starts a new generation, and older timers stop.
mod blink {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        /// The current timer's generation.
        static GENERATION: Cell<u64> = const { Cell::new(0) };
        /// A timer runs.
        static RUNNING: Cell<bool> = const { Cell::new(false) };
        /// Blinks made since the timer started over.
        static BLINKED: Cell<u32> = const { Cell::new(0) };
    }

    /// The fields whose caret shows now.
    pub(super) fn carets() -> Vec<NshView> {
        FOCUS.with(|f| {
            f.borrow()
                .iter()
                .filter(|(key, f)| {
                    !f.inactive && Surface::by_key(**key).is_some_and(|s| !s.window_hidden.get())
                })
                .filter_map(|(_, f)| f.view.clone())
                .collect()
        })
    }

    /// Starts or stops the timer as fields gain and lose the focus.
    pub(super) fn update() {
        let wanted = !carets().is_empty();
        if wanted && !RUNNING.with(Cell::get) {
            restart();
        } else if !wanted {
            GENERATION.with(|g| g.set(g.get() + 1));
            RUNNING.with(|r| r.set(false));
        }
    }

    /// Starts the timer over, so a caret just shown stays for a period.
    pub(super) fn restart() {
        if carets().is_empty() {
            return;
        }
        let generation = GENERATION.with(|g| {
            g.set(g.get() + 1);
            g.get()
        });
        RUNNING.with(|r| r.set(true));
        BLINKED.with(|b| b.set(0));
        schedule(generation);
    }

    /// Whether the caret has blinked for long enough: it stays shown.
    pub(super) fn tired(blinked: u32) -> bool {
        BLINKS.is_some_and(|n| blinked >= n)
    }

    fn schedule(generation: u64) {
        crate::rt::after_ms(BLINK_MS, move || {
            if GENERATION.with(Cell::get) != generation {
                return;
            }
            let views = carets();
            if views.is_empty() {
                RUNNING.with(|r| r.set(false));
                return;
            }
            let blinked = BLINKED.with(|b| {
                b.set(b.get() + 1);
                b.get()
            });
            // Done blinking: the caret stays shown (and the timer stops)
            // until the next edit, caret move or focus change starts it over.
            let tired = tired(blinked);
            for view in views {
                if let Some(input) = input_of(&view) {
                    let on = tired || !input.caret_on.get();
                    if input.caret_on.replace(on) != on {
                        view.changed();
                    }
                }
            }
            if tired {
                RUNNING.with(|r| r.set(false));
                return;
            }
            schedule(generation);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_images_keep_the_format_the_clipboard_gave() {
        let svg = b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec();
        let ico = b"\0\0\x01\0\x01\0".to_vec();
        let png = b"\x89PNG\r\n\x1a\n".to_vec();
        let item = gpui::ClipboardItem {
            entries: vec![
                gpui::ClipboardEntry::Image(gpui::Image::from_bytes(
                    gpui::ImageFormat::Svg,
                    svg.clone(),
                )),
                gpui::ClipboardEntry::Image(gpui::Image::from_bytes(gpui::ImageFormat::Ico, ico)),
                gpui::ClipboardEntry::Image(gpui::Image::from_bytes(gpui::ImageFormat::Png, png)),
            ],
        };
        let paste = pasted_content(None, Some(item));
        let files: Vec<_> = paste
            .files
            .iter()
            .map(|f| (f.name.as_str(), f.mime.as_str()))
            .collect();
        assert_eq!(
            files,
            [
                ("image.svg", "image/svg+xml"),
                ("image.ico", "image/ico"),
                ("image.png", "image/png"),
            ]
        );
        assert_eq!(paste.files[0].data, svg);
    }

    #[test]
    fn copy_only_handles_a_selection_it_can_copy() {
        let surface = Surface::new(nsh_engine::Environment::default());
        let field = NshView::new(4, nsh_core::ViewKind::Input);
        field.insert_before(&surface.root, None);
        focus_for_test(&surface, &field);
        let input = input_of(&field).unwrap();
        input.model.borrow_mut().set_text("hello");
        input.model.borrow_mut().select(5, 5);
        let mac = cfg!(target_os = "macos");
        let copy = KeyEvent {
            vk: 0x43,
            down: true,
            repeat: false,
            modifiers: Modifiers {
                ctrl: !mac,
                meta: mac,
                ..Default::default()
            },
        };
        assert!(!key(&surface, &copy));
        input.model.borrow_mut().select(0, 5);
        assert!(key(&surface, &copy));
        input.config.borrow_mut().secure = true;
        assert!(!key(&surface, &copy));
        surface_stopped(surface.key());
    }

    #[test]
    fn removing_a_composing_field_reports_the_end_without_committing() {
        let surface = Surface::new(nsh_engine::Environment::default());
        let field = NshView::new(4, nsh_core::ViewKind::Input);
        field.insert_before(&surface.root, None);
        focus_for_test(&surface, &field);
        ime::replace_and_mark_text_in_range(&surface, None, "ni", None);
        let input = input_of(&field).unwrap();
        assert_eq!(input.composed.borrow().as_deref(), Some("ni"));

        removing(&surface, &field);

        assert!(input.composed.borrow().is_none());
        assert!(input.model.borrow().text().is_empty());
        assert!(focused(&surface).is_none());
        surface_stopped(surface.key());
    }

    /// A field sets its text in the font a text view of the same style is
    /// set in: the first family of its `fontFamily` list the system has,
    /// the others it has as fallbacks, never the whole list as one family
    /// (#3622).
    #[test]
    fn fields_resolve_font_family_lists() {
        // macOS makes its text system on the main thread only.
        if cfg!(target_os = "macos") || !crate::text::tests::lists_fonts() {
            return;
        }
        let system = crate::text::tests::system();
        let names = system.all_font_names();
        let plain = |n: &&String| !n.contains([',', '"', '\'', '\\']);
        let Some(a) = names.iter().find(plain) else {
            return;
        };
        let Some(b) = names
            .iter()
            .filter(plain)
            .find(|n| !n.eq_ignore_ascii_case(a))
        else {
            return;
        };
        let text = crate::text::GpuiTextEngine::new(system.clone(), crate::text::ui_family());
        let field = InputState::new(0, 4, Some(system.clone()));
        let font = |family: &str| {
            let style = nsh_core::ResolvedTextStyle {
                font_family: Some(nsh_core::FontFamily::new(family)),
                font_size: Points(16.0),
                ..Default::default()
            };
            field.config.borrow_mut().style = style;
            field.style.borrow_mut().take();
            let font = field.style().font;
            assert_eq!(font, text.font(&style), "{family}");
            font
        };
        let first_fallback = |font: &Font| {
            font.fallbacks
                .as_ref()
                .and_then(|f| f.fallback_list().first().cloned())
        };

        // One family.
        assert_eq!(&*font(a).family, a.as_str());

        // A quoted list: its first family, the next one first among the
        // fallbacks.
        let listed = font(&format!("\"{a}\", \"{b}\", sans-serif"));
        assert_eq!(&*listed.family, a.as_str());
        assert_eq!(first_fallback(&listed).as_ref(), Some(b));

        // A list whose first family is missing: the next one.
        let missing = font(&format!("\"No Such Family 3622\", \"{b}\", sans-serif"));
        assert_eq!(&*missing.family, b.as_str());

        // Only a generic family after a missing one: what a text view
        // takes (checked above), not the list.
        let generic = font("\"No Such Family 3622\", sans-serif");
        assert!(!generic.family.contains([',', '"']), "{generic:?}");
    }

    /// Use a cached layout so routing tests need neither a window nor fonts.
    fn scrolling_field() -> (Rc<Surface>, NshView, Rc<InputState>, NshView) {
        let surface = Surface::new(nsh_engine::Environment::default());
        surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 400.0, 400.0);
        let outer = NshView::new(2, nsh_core::ViewKind::Scroll);
        outer.state_mut().frame = crate::geom::rect(0.0, 0.0, 400.0, 400.0);
        {
            let mut state = outer.state_mut();
            let scroll = state.scroll.as_mut().unwrap();
            scroll.content = nsh_core::geometry::size(Points(400.0), Points(2000.0));
            scroll.behavior.enabled = true;
        }
        outer.insert_before(&surface.root, None);
        let field = NshView::new(4, nsh_core::ViewKind::Input);
        field.state_mut().frame = crate::geom::rect(0.0, 0.0, 200.0, 100.0);
        field.insert_before(&outer, None);
        let input = Rc::new(InputState::new(0, 4, None));
        input.config.borrow_mut().multiline = true;
        input.size.set((200.0, 100.0));
        *input.layout.borrow_mut() = Some(Rc::new(Layout {
            lines: vec![],
            glyphs: vec![],
            size: 14.0,
            width: 200.0,
            height: 500.0,
        }));
        field.state_mut().input = Some(input.clone());
        (surface, field, input, outer)
    }

    fn scroll_event(x: f32, dy: f32, time: f64, precise: bool) -> crate::input::WheelEvent {
        crate::input::WheelEvent {
            x,
            y: 50.0,
            dx: 0.0,
            dy,
            time,
            precise,
            modifiers: Modifiers::default(),
        }
    }

    fn outer_offset(outer: &NshView) -> f32 {
        outer.state().scroll.as_ref().unwrap().y.0
    }

    #[test]
    fn multiline_touchpad_keeps_the_field_through_edges_and_momentum() {
        use crate::input::{GesturePhase::*, touchpad};
        let (surface, _, input, outer) = scrolling_field();
        // Resting fingers hold the field until movement selects its axis.
        touchpad(&surface, scroll_event(50.0, 0.0, 1.0, true), Began);
        touchpad(&surface, scroll_event(50.0, 30.0, 1.016, true), Moved);
        assert_eq!(input.scroll.get(), 30.0);
        // Moving the pointer outside the field does not retarget the gesture.
        touchpad(&surface, scroll_event(300.0, 500.0, 1.032, true), Moved);
        assert_eq!(input.scroll.get(), 400.0);
        touchpad(&surface, scroll_event(300.0, 0.0, 1.040, true), Ended);
        touchpad(&surface, scroll_event(300.0, 20.0, 1.056, true), Moved);
        assert_eq!(outer_offset(&outer), 0.0);
        // Native inertia really moves the text, rather than being swallowed.
        touchpad(&surface, scroll_event(300.0, -15.0, 1.072, true), Moved);
        assert_eq!(input.scroll.get(), 385.0);
        touchpad(&surface, scroll_event(300.0, 10.0, 2.0, true), Moved);
        assert_eq!(outer_offset(&outer), 10.0);
    }

    #[test]
    fn multiline_wheel_latches_until_idle_and_falls_through_at_an_initial_edge() {
        let (surface, _, input, outer) = scrolling_field();
        crate::input::wheel(&surface, scroll_event(50.0, 500.0, 1.0, false));
        assert_eq!(input.scroll.get(), 400.0);
        crate::input::wheel(&surface, scroll_event(300.0, 20.0, 1.016, false));
        assert_eq!(outer_offset(&outer), 0.0);
        crate::input::wheel(&surface, scroll_event(50.0, 20.0, 2.0, false));
        assert!(outer_offset(&outer) > 0.0);
    }

    #[test]
    fn multiline_touchpad_does_not_steal_an_outer_gesture() {
        use crate::input::{GesturePhase::*, touchpad};
        let (surface, _, input, outer) = scrolling_field();
        touchpad(&surface, scroll_event(300.0, 10.0, 1.0, true), Began);
        touchpad(&surface, scroll_event(50.0, 10.0, 1.016, true), Moved);
        assert_eq!(input.scroll.get(), 0.0);
        assert_eq!(outer_offset(&outer), 20.0);
    }

    #[test]
    fn multiline_touchpad_new_begin_and_cancel_release_the_field() {
        use crate::input::{GesturePhase::*, touchpad};
        for end in [Ended, Cancelled] {
            let (surface, _, input, outer) = scrolling_field();
            touchpad(&surface, scroll_event(50.0, 10.0, 1.0, true), Began);
            touchpad(&surface, scroll_event(50.0, 0.0, 1.016, true), end);
            let next = if end == Cancelled { Moved } else { Began };
            touchpad(&surface, scroll_event(300.0, 10.0, 1.032, true), next);
            assert_eq!(input.scroll.get(), 10.0);
            assert_eq!(outer_offset(&outer), 10.0);
        }
    }

    #[test]
    fn multiline_phaseless_pixels_scroll_and_do_not_leak_at_the_edge() {
        use crate::input::{GesturePhase::Moved, touchpad};
        let (surface, _, input, outer) = scrolling_field();
        touchpad(&surface, scroll_event(50.0, 500.0, 1.0, true), Moved);
        touchpad(&surface, scroll_event(50.0, 20.0, 1.016, true), Moved);
        assert_eq!(input.scroll.get(), 400.0);
        assert_eq!(outer_offset(&outer), 0.0);
        touchpad(&surface, scroll_event(50.0, 20.0, 2.0, true), Moved);
        assert_eq!(outer_offset(&outer), 20.0);
    }

    #[test]
    fn single_line_and_fitting_fields_leave_scroll_to_the_parent() {
        use crate::input::{GesturePhase::Began, touchpad};
        for multiline in [true, false] {
            let (surface, _, input, outer) = scrolling_field();
            input.config.borrow_mut().multiline = multiline;
            if multiline {
                input.size.set((200.0, 600.0));
            }
            touchpad(&surface, scroll_event(50.0, 20.0, 1.0, true), Began);
            assert_eq!(input.scroll.get(), 0.0);
            assert_eq!(outer_offset(&outer), 20.0);
        }
    }

    #[test]
    fn multiline_scroll_respects_horizontal_and_shift_wheels() {
        for precise in [true, false] {
            let (surface, _, input, outer) = scrolling_field();
            {
                let mut state = outer.state_mut();
                let scroll = state.scroll.as_mut().unwrap();
                scroll.horizontal = true;
                scroll.content = nsh_core::geometry::size(Points(2000.0), Points(400.0));
            }
            let mut event = scroll_event(50.0, 20.0, 1.0, precise);
            if precise {
                event.dx = 30.0;
                crate::input::touchpad(&surface, event, crate::input::GesturePhase::Began);
            } else {
                event.modifiers.shift = true;
                crate::input::wheel(&surface, event);
            }
            assert_eq!(input.scroll.get(), 0.0);
            assert!(outer.state().scroll.as_ref().unwrap().x.0 > 0.0);
        }
    }

    #[test]
    fn multiline_top_edge_can_start_on_the_parent() {
        let (surface, field, input, outer) = scrolling_field();
        // Put the parent partway down and keep the field under the pointer.
        outer.state_mut().scroll.as_mut().unwrap().y = Points(100.0);
        field.state_mut().frame.origin.y = Points(100.0);
        crate::input::touchpad(
            &surface,
            scroll_event(50.0, -20.0, 1.0, true),
            crate::input::GesturePhase::Began,
        );
        assert_eq!(input.scroll.get(), 0.0);
        assert_eq!(outer_offset(&outer), 80.0);
    }

    #[test]
    fn multiline_standalone_field_handles_resting_fingers_and_pixels() {
        use crate::input::{GesturePhase::*, touchpad};
        let (surface, field, input, outer) = scrolling_field();
        field.insert_before(&surface.root, None);
        // The field is a sibling, not inside the scroll view.
        assert!(touchpad(
            &surface,
            scroll_event(50.0, 0.0, 1.0, true),
            Began
        ));
        assert!(touchpad(
            &surface,
            scroll_event(50.0, 20.0, 1.016, true),
            Moved
        ));
        assert_eq!(input.scroll.get(), 20.0);
        assert_eq!(outer_offset(&outer), 0.0);
    }

    #[test]
    fn alignment() {
        let mut c = InputConfig::default();
        assert_eq!(xalign(&c), 0.0);
        c.rtl = true;
        assert_eq!(xalign(&c), 1.0);
        c.align = TextAlign::Center;
        assert_eq!(xalign(&c), 0.5);
        c.align = TextAlign::Justify;
        assert_eq!(xalign(&c), 0.0);
    }

    #[test]
    fn returns() {
        use SubmitBehavior::*;
        let none = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..none
        };
        let alt = Modifiers { alt: true, ..none };
        let ctrl = Modifiers { ctrl: true, ..none };
        // A single line always submits.
        assert_eq!(return_key(BlurAndSubmit, false, none), Some(true));
        assert_eq!(return_key(Submit, false, shift), Some(false));
        // Several lines: as `submitBehavior` says; Shift and Alt break the
        // line.
        assert_eq!(return_key(Newline, true, none), None);
        assert_eq!(return_key(Submit, true, none), Some(false));
        assert_eq!(return_key(BlurAndSubmit, true, ctrl), Some(true));
        assert_eq!(return_key(Submit, true, shift), None);
        assert_eq!(return_key(BlurAndSubmit, true, alt), None);
    }

    #[test]
    fn compositions() {
        assert_eq!(composition("", None), None);
        let c = composition("nǐ hǎo", None).unwrap();
        assert_eq!(c.cursor, c.text.len());
        assert_eq!(c.target, None);
        // The caret after "nǐ" (UTF-16 2), a clause over "hǎo".
        let c = composition("nǐ hǎo", Some(2..2)).unwrap();
        assert_eq!((c.cursor, c.target), (3, None));
        let c = composition("nǐ hǎo", Some(3..6)).unwrap();
        assert_eq!((c.cursor, c.target), (8, Some((4, 8))));
    }

    #[test]
    fn input_configuration() {
        use gpui::{Autocapitalize, TextInputAction};
        let mut c = InputConfig::default();
        let g = configuration_of(&c);
        assert!(g.autocorrect);
        assert_eq!(g.autocapitalize, Autocapitalize::Sentences);
        assert_eq!(g.input_action, TextInputAction::Unspecified);
        c.multiline = true;
        assert_eq!(configuration_of(&c).input_action, TextInputAction::Enter);
        c.return_key = ReturnKeyType::Send;
        assert_eq!(configuration_of(&c).input_action, TextInputAction::Send);
        // Passwords get no corrections or capitals, shown as plain text too.
        c.secure = true;
        let g = configuration_of(&c);
        assert!(!g.autocorrect && !g.suggestions);
        assert_eq!(g.autocapitalize, Autocapitalize::None);
        c.secure = false;
        c.auto_fill = nsh_core::AutoFill::Password;
        let g = configuration_of(&c);
        assert!(!g.autocorrect && !g.suggestions);
        assert_eq!(g.autocapitalize, Autocapitalize::None);
    }

    #[test]
    fn command_keys() {
        let cmd = command();
        assert!(is_command(cmd));
        assert!(!is_command(Modifiers { alt: true, ..cmd }));
        assert!(!is_command(Modifiers::default()));
        assert_eq!(unit_of(Modifiers::default()), Unit::Char);
    }

    /// A stopped surface's focus is dropped, and carets of surfaces that
    /// are gone never blink.
    #[test]
    fn stopped_surfaces_forget_their_focus() {
        let key = u64::MAX - 7;
        let view = NshView::new(2, nsh_core::ViewKind::Input);
        FOCUS.with(|f| {
            f.borrow_mut().insert(
                key,
                Focus {
                    view: Some(view),
                    inactive: false,
                    ..Default::default()
                },
            )
        });
        // No surface has that key: its field shows no caret.
        assert!(blink::carets().is_empty());
        surface_stopped(key);
        assert!(FOCUS.with(|f| !f.borrow().contains_key(&key)));
    }

    /// A field keeps the focus of a window that is no longer presented,
    /// but its caret stops blinking until the window is shown again.
    #[test]
    fn hidden_windows_blink_no_caret() {
        let surface = Surface::new(nsh_engine::Environment::default());
        let view = NshView::new(2, nsh_core::ViewKind::Input);
        FOCUS.with(|f| {
            f.borrow_mut().insert(
                surface.key(),
                Focus {
                    view: Some(view),
                    ..Default::default()
                },
            )
        });
        assert_eq!(blink::carets().len(), 1);
        window_visibility(&surface, false);
        assert!(blink::carets().is_empty());
        // The field keeps the focus.
        assert!(FOCUS.with(|f| f.borrow()[&surface.key()].view.is_some()));
        // Shown again, it blinks.
        window_visibility(&surface, true);
        assert!(!surface.window_hidden.get());
        surface_stopped(surface.key());
    }

    /// A reload while the window is hidden forgets the focus but not the
    /// window's visibility: the field the reloaded app focuses (autoFocus)
    /// does not blink until the window is shown.
    #[test]
    fn a_reload_while_hidden_keeps_the_caret_still() {
        let surface = Surface::new(nsh_engine::Environment::default());
        window_visibility(&surface, false);
        // `Surface::stop` (a reload) forgets the surface's focus.
        surface_stopped(surface.key());
        let view = NshView::new(3, nsh_core::ViewKind::Input);
        FOCUS.with(|f| {
            f.borrow_mut().insert(
                surface.key(),
                Focus {
                    view: Some(view),
                    ..Default::default()
                },
            )
        });
        assert!(blink::carets().is_empty());
        // Shown again, it blinks (the test's field, never mounted, is then
        // dropped as a removed one would be).
        window_visibility(&surface, true);
        assert!(!surface.window_hidden.get());
        surface_stopped(surface.key());
    }

    /// On Linux the caret stops blinking, shown, after GTK's ten seconds.
    #[test]
    fn carets_stop_blinking() {
        assert!(!blink::tired(0));
        assert_eq!(blink::tired(18), cfg!(target_os = "linux"));
        assert_eq!(blink::tired(u32::MAX), BLINKS.is_some());
    }

    /// What the input method sees of a composition.
    #[test]
    fn ime_ranges() {
        let mut m = Model::default();
        m.set_text("ab");
        m.select(1, 1);
        m.composition = composition("中文", None);
        assert_eq!(ime::marked(&m), Some(1..3));
        assert_eq!(m.display(), "a中文b");
        assert_eq!(m.display_caret(false), 3);
        // Offsets in the composition go to the caret; after it, back to
        // the text.
        assert_eq!(m.text_at(2, false), 1);
        assert_eq!(m.text_at(4, false), 2);
    }
}
