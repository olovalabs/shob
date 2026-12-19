use crate::{ChatRole, ChatRow, ChatRowCache, ThemeTokens, agent_appearance};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Bounds, Context, Div, FocusHandle, Hsla, InteractiveElement as _, IntoElement,
    KeyDownEvent, MouseButton, ParentElement as _, Pixels, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, canvas, div, point, px,
    size, svg,
};
use gpui_component::StyledExt as _;
use gpui_component::scroll::TranscriptListState;
use pulldown_cmark::{Event, Options, Parser, TagEnd};
use std::{
    cell::{Cell, RefCell},
    hash::{DefaultHasher, Hash as _, Hasher as _},
    rc::Rc,
    time::{Duration, Instant},
};

pub(super) const SIDE_INSET: Pixels = px(16.);
const HIT_SLOP: Pixels = px(4.);
const MOTION: Duration = Duration::from_millis(150);
pub(super) const PREVIEW_BYTES: usize = 1_500;
const MAX_MARKS: usize = 96;
const MARK_HEIGHT: Pixels = px(2.);
const PREVIEW_WIDTH: Pixels = px(354.);
const PREVIEW_OFFSET: Pixels = px(38.);
const PREVIEW_EDGE: Pixels = px(8.);
const PREVIEW_PADDING: Pixels = px(10.);
const PREVIEW_GAP: Pixels = px(3.);

#[derive(Default)]
pub(super) struct ChatMinimapIndex {
    pub(super) prompts: Vec<usize>,
    replies: Vec<usize>,
    scanned: usize,
}

pub(super) fn preview_prefix(text: &str) -> &str {
    &text[..text.floor_char_boundary(text.len().min(PREVIEW_BYTES))]
}

impl ChatMinimapIndex {
    pub(super) fn invalidate_from(&mut self, row: usize) {
        if row < self.scanned {
            self.scanned = row;
            self.prompts
                .truncate(self.prompts.partition_point(|&ix| ix < row));
            self.replies
                .truncate(self.replies.partition_point(|&ix| ix < row));
        }
    }

    pub(super) fn sync(&mut self, rows: &[ChatRow]) {
        self.invalidate_from(rows.len());
        for (offset, row) in rows[self.scanned..].iter().enumerate() {
            let index = self.scanned + offset;
            match row {
                ChatRow::Message { message, .. } => match message.role {
                    ChatRole::User => self.prompts.push(index),
                    ChatRole::Assistant if !message.text.trim_start().is_empty() => {
                        self.replies.push(index)
                    }
                    _ => {}
                },
                ChatRow::DeferredAssistant { .. } => self.replies.push(index),
                _ => {}
            }
        }
        self.scanned = rows.len();
    }

    fn text<'a>(&self, index: usize, rows: &'a [ChatRow]) -> Option<(&'a str, &'a str)> {
        let &prompt = self.prompts.get(index)?;
        let end = self.prompts.get(index + 1).copied().unwrap_or(rows.len());
        let reply = self
            .replies
            .partition_point(|&row| row < end)
            .checked_sub(1)
            .and_then(|ix| (self.replies[ix] > prompt).then_some(self.replies[ix]));
        let text = |row| match rows.get(row) {
            Some(ChatRow::Message { message, .. }) => message.text.as_str(),
            Some(ChatRow::DeferredAssistant { preview, .. }) => preview.as_str(),
            _ => "",
        };
        Some((text(prompt), reply.map_or("", text)))
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct ChatMinimapViewport {
    bounds: Bounds<Pixels>,
    full_width: bool,
    count: usize,
    visible: Option<(usize, usize)>,
    current: Option<usize>,
    at_end: bool,
}

impl ChatMinimapViewport {
    pub(super) fn measure(
        bounds: Bounds<Pixels>,
        list: &TranscriptListState,
        prompts: &[usize],
        full_width: bool,
    ) -> Self {
        let rows = list.visible_items();
        let after_top = prompts.partition_point(|&row| row <= rows.start);
        let after_visible = prompts.partition_point(|&row| row < rows.end);
        let visible = if rows.is_empty() || after_visible == 0 {
            None
        } else {
            Some((after_top.saturating_sub(1), after_visible - 1))
        };
        let selected = list
            .navigation_item()
            .and_then(|row| prompts.binary_search(&row).ok());
        let first_prompt = prompts.partition_point(|&row| row < rows.start);
        let current = selected.or_else(|| {
            visible.map(|(first, last)| {
                if first_prompt <= last {
                    first_prompt
                } else {
                    first
                }
            })
        });
        Self {
            bounds,
            full_width,
            count: prompts.len(),
            visible,
            current,
            at_end: selected.is_none() && list.is_scrolled_to_end() == Some(true),
        }
    }

    fn rail(self) -> Option<Rail> {
        let height = self.bounds.size.height.as_f32();
        let width = self.bounds.size.width.as_f32();
        if self.count < 2 || height < 64. || width < 108. {
            return None;
        }
        let margin = if self.full_width {
            0.
        } else {
            (width - agent_appearance::COLUMN_WIDTH.as_f32() - SIDE_INSET.as_f32() * 2.).max(0.)
                / 2.
        };
        let gutter = margin + SIDE_INSET.as_f32() + agent_appearance::GUTTER.as_f32();
        let persistent = gutter >= 48.;
        let left = if persistent { 18. } else { 6. };
        let rail_height = (9. * (self.count - 1) as f32)
            .min((height - 236.).max(64.))
            .min(height - 48.);
        Some(Rail {
            left: px(left),
            top: px((height - rail_height) / 2.),
            height: px(rail_height),
            width: px((gutter - left - 2.).min(40.)),
            marks: self
                .count
                .min((rail_height / 6.) as usize + 1)
                .min(MAX_MARKS),
            persistent,
        })
    }

    fn neighbor(self, step: isize) -> Option<usize> {
        if step > 0 && self.at_end {
            return None;
        }
        match self.current {
            Some(current) => current
                .checked_add_signed(step)
                .filter(|&index| index < self.count),
            None if step > 0 && self.count > 0 => Some(0),
            None => None,
        }
    }
}

#[derive(Clone, Copy)]
struct Rail {
    left: Pixels,
    top: Pixels,
    height: Pixels,
    width: Pixels,
    marks: usize,
    persistent: bool,
}

impl Rail {
    fn hit_bounds(self, viewport: ChatMinimapViewport) -> Bounds<Pixels> {
        Bounds::new(
            viewport.bounds.origin + point(self.left, self.top - HIT_SLOP),
            size(self.width, self.height + HIT_SLOP * 2.),
        )
    }

    fn turn_at(self, y: Pixels, count: usize) -> usize {
        let fraction = (y.as_f32() / self.height.as_f32()).clamp(0., 1.);
        (fraction * (count - 1) as f32).round() as usize
    }

    fn mark(self, turn: usize, count: usize) -> usize {
        (turn as f64 / (count - 1) as f64 * (self.marks - 1) as f64).round() as usize
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Colors {
    foreground: Hsla,
    muted: Hsla,
    secondary: Hsla,
    background: Hsla,
    hover: Hsla,
    focus: Hsla,
}

impl From<ThemeTokens> for Colors {
    fn from(tokens: ThemeTokens) -> Self {
        let surface = tokens.chat().surface;
        Self {
            foreground: crate::theme::readable(tokens.chat().foreground, surface),
            muted: tokens.text_muted,
            secondary: crate::theme::readable(
                surface.blend(tokens.text_secondary.opacity(0.87)),
                surface,
            ),
            background: surface,
            hover: tokens.card_hover,
            focus: tokens.ring,
        }
    }
}

#[derive(Clone, Copy)]
struct Tween {
    from: f32,
    to: f32,
    started: Instant,
}

impl Tween {
    fn new(value: f32, now: Instant) -> Self {
        Self {
            from: value,
            to: value,
            started: now,
        }
    }

    fn advance(
        &mut self,
        target: f32,
        now: Instant,
        reduce_motion: bool,
        animating: &mut bool,
    ) -> f32 {
        if reduce_motion {
            *self = Self::new(target, now);
            return target;
        }
        let t = now.saturating_duration_since(self.started).as_secs_f32() / MOTION.as_secs_f32();
        let value = if self.from == self.to || t >= 1. {
            self.to
        } else {
            self.to + (self.from - self.to) * (1. - t).powi(3)
        };
        if target != self.to {
            *self = Self {
                from: value,
                to: target,
                started: now,
            };
        }
        *animating |= value != target;
        value
    }
}

struct Mark {
    length: Tween,
    highlight: Tween,
    painted_length: Pixels,
    painted_color: Hsla,
}

struct Preview {
    index: usize,
    fingerprint: u64,
    prompt: SharedString,
    reply: Option<SharedString>,
}

impl Preview {
    fn fingerprint(prompt: &str, reply: &str) -> u64 {
        let mut hasher = DefaultHasher::new();
        (preview_prefix(prompt), preview_prefix(reply)).hash(&mut hasher);
        hasher.finish()
    }

    fn refresh(slot: &mut Option<Self>, index: usize, prompt: &str, reply: &str) {
        let fingerprint = Self::fingerprint(prompt, reply);
        if slot
            .as_ref()
            .is_some_and(|preview| preview.index == index && preview.fingerprint == fingerprint)
        {
            return;
        }
        let prompt = preview_text(preview_prefix(prompt));
        *slot = Some(Self {
            index,
            fingerprint,
            prompt: if prompt.is_empty() {
                "User message".into()
            } else {
                prompt.into()
            },
            reply: Some(preview_text(preview_prefix(reply)))
                .filter(|text| !text.is_empty())
                .map(Into::into),
        });
    }
}

pub(super) fn preview_text(markdown: &str) -> String {
    let mut line = String::new();
    let mut space = false;
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(markdown, options) {
        match event {
            Event::Text(text) | Event::Code(text) => {
                for ch in text.chars() {
                    if ch.is_whitespace() {
                        space = true;
                    } else {
                        if space && !line.is_empty() {
                            line.push(' ');
                        }
                        line.push(ch);
                        space = false;
                    }
                }
            }
            Event::SoftBreak
            | Event::HardBreak
            | Event::End(
                TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::Item
                | TagEnd::CodeBlock
                | TagEnd::TableCell,
            ) => space = true,
            _ => {}
        }
    }
    line
}

pub(super) struct ChatMinimap {
    rows: Rc<RefCell<ChatRowCache>>,
    list: TranscriptListState,
    transcript: gpui::EntityId,
    pub(super) viewport: Rc<Cell<ChatMinimapViewport>>,
    rail_top: Cell<Pixels>,
    conversation: String,
    colors: Colors,
    focus: FocusHandle,
    pin_focus: FocusHandle,
    _focus_events: [Subscription; 3],
    pointer: Option<usize>,
    keyboard: Option<usize>,
    pinned: Option<usize>,
    pressed_on_rail: bool,
    preview: Option<Preview>,
    preview_bounds: Cell<Option<Bounds<Pixels>>>,
    rail_fade: Tween,
    controls_fade: Tween,
    preview_fade: Tween,
    marks: Vec<Mark>,
    #[cfg(test)]
    render_passes: usize,
}

impl ChatMinimap {
    pub(super) fn new(
        rows: Rc<RefCell<ChatRowCache>>,
        list: TranscriptListState,
        conversation: &str,
        tokens: ThemeTokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        let pin_focus = cx.focus_handle().tab_stop(true);
        let _focus_events = [
            cx.on_focus(&focus, window, |this, _, cx| {
                if this.pointer.is_none() {
                    this.keyboard = Some(this.viewport.get().current.unwrap_or(0));
                }
                cx.notify();
            }),
            cx.on_blur(&focus, window, |this, window, cx| {
                if !this.pin_focus.is_focused(window) {
                    this.keyboard = None;
                    cx.notify();
                }
            }),
            cx.on_blur(&pin_focus, window, |this, window, cx| {
                if !this.focus.is_focused(window) {
                    this.keyboard = None;
                    cx.notify();
                }
            }),
        ];
        let now = Instant::now();
        Self {
            rows,
            list,
            transcript: window.current_view(),
            viewport: Default::default(),
            rail_top: Cell::default(),
            conversation: conversation.into(),
            colors: tokens.into(),
            focus,
            pin_focus,
            _focus_events,
            pointer: None,
            keyboard: None,
            pinned: None,
            pressed_on_rail: false,
            preview: None,
            preview_bounds: Cell::default(),
            rail_fade: Tween::new(0., now),
            controls_fade: Tween::new(0., now),
            preview_fade: Tween::new(0., now),
            marks: Vec::new(),
            #[cfg(test)]
            render_passes: 0,
        }
    }

    pub(super) fn sync_context(
        &mut self,
        conversation: &str,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) {
        let reset = self.conversation != conversation;
        if reset {
            self.conversation.clear();
            self.conversation.push_str(conversation);
            self.pointer = None;
            self.keyboard = None;
            self.pinned = None;
            self.pressed_on_rail = false;
            self.preview = None;
            self.preview_bounds.set(None);
            self.marks.clear();
        }
        let colors = tokens.into();
        if reset || self.colors != colors || self.active_preview_needs_refresh() {
            self.colors = colors;
            cx.notify();
        }
    }

    pub(super) fn active_preview_needs_refresh(&self) -> bool {
        let Some(active) = self.active() else {
            return false;
        };
        let rows = self.rows.borrow();
        rows.minimap
            .as_ref()
            .and_then(|map| map.text(active, &rows.rows))
            .is_some_and(|(prompt, reply)| {
                self.preview.as_ref().is_none_or(|preview| {
                    preview.index != active
                        || preview.fingerprint != Preview::fingerprint(prompt, reply)
                })
            })
    }

    fn active(&self) -> Option<usize> {
        self.pointer.or(self.keyboard).or(self.pinned)
    }

    fn toggle_pin(&mut self, index: usize, cx: &mut Context<Self>) {
        self.pinned = (self.pinned != Some(index)).then_some(index);
        cx.notify();
    }

    fn pointer_in_preview(
        &self,
        rail: Rail,
        viewport: ChatMinimapViewport,
        window: &Window,
    ) -> bool {
        self.preview_bounds.get().is_some_and(|bounds| {
            // The pointer can cross the gap from a tick to the card without dismissing it.
            let left = bounds.left().min(rail.hit_bounds(viewport).right());
            Bounds::new(
                point(left, bounds.top()),
                size(bounds.right() - left, bounds.size.height),
            )
            .contains(&window.mouse_position())
        })
    }

    fn jump(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(row) = self
            .rows
            .borrow()
            .minimap
            .as_ref()
            .and_then(|index_data| index_data.prompts.get(index))
            .copied()
        {
            self.list.jump_to_item(row, !cx.reduce_motion());
            App::notify(cx, self.transcript);
        }
    }

    fn scroll(&mut self, event: &gpui::ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let distance = -event.delta.pixel_delta(px(20.)).y;
        if distance != px(0.) {
            if self.list.scroll_by(distance) {
                App::notify(cx, self.transcript);
            }
            cx.stop_propagation();
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let viewport = self.viewport.get();
        let Some(last) = viewport.count.checked_sub(1) else {
            return;
        };
        if event.keystroke.modifiers.modified() {
            return;
        }
        let base = self.active().or(viewport.current).unwrap_or(0).min(last);
        match event.keystroke.key.as_str() {
            "up" => self.keyboard = Some(base.saturating_sub(1)),
            "down" => self.keyboard = Some((base + 1).min(last)),
            "home" => self.keyboard = Some(0),
            "end" => self.keyboard = Some(last),
            "p" if let Some(index) = self.active() => {
                self.toggle_pin(index, cx);
                cx.stop_propagation();
                return;
            }
            "escape" if self.active().is_some() => {
                self.keyboard = None;
                self.pinned = None;
            }
            _ => return,
        }
        self.pointer = None;
        cx.stop_propagation();
        cx.notify();
    }

    fn arrow(
        &self,
        step: isize,
        rail: Rail,
        opacity: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = self.colors;
        let (id, label, icon, y) = if step < 0 {
            (
                "chat-minimap-previous",
                "Previous turn",
                "icons/chevron-up.svg",
                rail.top - px(24.),
            )
        } else {
            (
                "chat-minimap-next",
                "Next turn",
                "icons/chevron-down.svg",
                rail.top + rail.height + px(4.),
            )
        };
        let enabled = self.viewport.get().neighbor(step).is_some();
        div()
            .id(id)
            .debug_selector(move || id.into())
            .absolute()
            .left(rail.left)
            .top(y)
            .size(px(20.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .opacity(opacity)
            .hover(move |el| el.opacity(1.).bg(colors.hover))
            .focus_visible(move |el| {
                el.opacity(1.)
                    .bg(colors.hover)
                    .border_1()
                    .border_color(colors.focus)
            })
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(label).build(window, cx)
            })
            .on_scroll(cx.listener(Self::scroll))
            .when(enabled, |button| {
                button
                    .tab_index(0)
                    .cursor_pointer()
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(index) = this.viewport.get().neighbor(step) {
                            this.jump(index, cx);
                        }
                    }))
            })
            .child(
                svg()
                    .path(icon)
                    .size(px(14.))
                    .text_color(colors.foreground.opacity(if enabled { 0.9 } else { 0.25 })),
            )
    }

    fn render_preview(
        &self,
        rail: Rail,
        viewport: ChatMinimapViewport,
        opacity: f32,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let preview = self.preview.as_ref()?;
        if opacity == 0. {
            self.preview_bounds.set(None);
            return None;
        }
        let line_height = agent_appearance::line_height(cx);
        let left = rail.left + PREVIEW_OFFSET;
        let width = (viewport.bounds.size.width - left - PREVIEW_EDGE).min(PREVIEW_WIDTH);
        let available = viewport.bounds.size.height - PREVIEW_EDGE * 2.;
        let header_height = line_height + PREVIEW_PADDING * 2.;
        let lines = if preview.reply.is_some() {
            ((available - header_height - PREVIEW_GAP) / line_height)
                .floor()
                .clamp(0., 3.) as usize
        } else {
            0
        };
        let height = header_height
            + if lines == 0 {
                px(0.)
            } else {
                PREVIEW_GAP + line_height * lines as f32
            };
        let center = rail.top
            + rail.height
                * (preview.index.min(viewport.count - 1) as f32 / (viewport.count - 1) as f32);
        let top = (center - height / 2.)
            .max(PREVIEW_EDGE)
            .min((viewport.bounds.size.height - height - PREVIEW_EDGE).max(PREVIEW_EDGE));
        let index = preview.index;
        let pinned = self.pinned == Some(index);
        let label = if pinned {
            "Unpin preview"
        } else {
            "Pin preview"
        };
        let colors = self.colors;
        let entity = cx.entity().downgrade();
        Some(
            agent_appearance::content(div(), cx)
                .id("chat-minimap-preview")
                .debug_selector(|| "chat-minimap-preview".into())
                .absolute()
                .left(left)
                .top(top)
                .w(width)
                .max_h(available)
                .p(PREVIEW_PADDING)
                .rounded(px(14.))
                .bg(colors.background)
                .shadow_md()
                .themed_shadow(cx)
                .opacity(opacity)
                .flex()
                .flex_col()
                .gap(PREVIEW_GAP)
                .overflow_hidden()
                .line_height(line_height)
                .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                    if !hovered
                        && !rail.hit_bounds(viewport).contains(&window.mouse_position())
                        && this.pointer.take().is_some()
                    {
                        cx.notify();
                    }
                }))
                .on_key_down(cx.listener(Self::on_key))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(colors.foreground)
                                .child(preview.prompt.clone()),
                        )
                        .child(
                            div()
                                .id("chat-minimap-pin")
                                .debug_selector(|| "chat-minimap-pin".into())
                                .track_focus(&self.pin_focus)
                                .role(gpui::Role::Button)
                                .aria_label(label)
                                .tooltip(move |window, cx| {
                                    gpui_component::tooltip::Tooltip::new(label).build(window, cx)
                                })
                                .size(px(16.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .cursor_pointer()
                                .hover(move |el| el.bg(colors.hover))
                                .focus_visible(move |el| el.border_1().border_color(colors.focus))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.toggle_pin(index, cx);
                                    this.pin_focus.focus(window, cx);
                                }))
                                .child(
                                    svg()
                                        .path("ui_icons/bookmark.svg")
                                        .size(px(16.))
                                        .text_color(if pinned {
                                            colors.foreground
                                        } else {
                                            colors.secondary
                                        }),
                                ),
                        ),
                )
                .when_some(
                    preview.reply.clone().filter(|_| lines > 0),
                    |card, reply| {
                        card.child(
                            div()
                                .min_w_0()
                                .line_clamp(lines)
                                .text_ellipsis()
                                .text_color(colors.secondary)
                                .child(reply),
                        )
                    },
                )
                .child(
                    canvas(
                        move |bounds, _, cx| {
                            if let Some(entity) = entity.upgrade() {
                                entity.read(cx).preview_bounds.set(Some(bounds));
                            }
                        },
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                ),
        )
    }
}

impl Render for ChatMinimap {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.render_passes += 1;
        }
        let viewport = self.viewport.get();
        let root = div().id("chat-minimap").size_full().relative();
        let Some(rail) = viewport.rail() else {
            return root;
        };
        let now = Instant::now();
        let reduce = cx.reduce_motion();
        let focused = self.focus.is_focused(window) || self.pin_focus.is_focused(window);
        let active = self.active().filter(|&index| index < viewport.count);
        let show_controls = active.is_some() || focused;
        let mut animating = false;
        let rail_opacity = self.rail_fade.advance(
            if rail.persistent || show_controls {
                1.
            } else {
                0.
            },
            now,
            reduce,
            &mut animating,
        );
        let controls_opacity =
            self.controls_fade
                .advance(if focused { 1. } else { 0. }, now, reduce, &mut animating);
        let preview_opacity = self.preview_fade.advance(
            if active.is_some() { 1. } else { 0. },
            now,
            reduce,
            &mut animating,
        );
        if let Some(index) = active {
            let rows = self.rows.borrow();
            if let Some((prompt, reply)) = rows
                .minimap
                .as_ref()
                .and_then(|map| map.text(index, &rows.rows))
            {
                Preview::refresh(&mut self.preview, index, prompt, reply);
            }
        } else if preview_opacity == 0. {
            self.preview = None;
            self.preview_bounds.set(None);
        }
        let visible = viewport
            .visible
            .map(|(start, end)| rail.mark(start, viewport.count)..=rail.mark(end, viewport.count));
        let active_mark = active.map(|index| rail.mark(index, viewport.count));
        let current_mark = viewport
            .current
            .map(|index| rail.mark(index, viewport.count));
        self.marks.truncate(rail.marks);
        for mark in 0..rail.marks {
            let width = match active_mark.map(|active| active.abs_diff(mark)) {
                Some(0) => 25.,
                Some(1) => 19.,
                Some(2) => 13.,
                Some(3) => 9.,
                _ => 6.,
            };
            let highlight = if active_mark == Some(mark) {
                1.
            } else if active_mark.is_none() && current_mark == Some(mark) {
                0.70
            } else if active_mark.is_none()
                && visible.as_ref().is_some_and(|range| range.contains(&mark))
            {
                0.36
            } else {
                0.21
            };
            if mark == self.marks.len() {
                self.marks.push(Mark {
                    length: Tween::new(width, now),
                    highlight: Tween::new(highlight, now),
                    painted_length: px(width),
                    painted_color: self.colors.muted,
                });
            }
            let mark = &mut self.marks[mark];
            mark.painted_length = px(mark.length.advance(width, now, reduce, &mut animating));
            let alpha = mark
                .highlight
                .advance(highlight, now, reduce, &mut animating);
            mark.painted_color = self.colors.foreground.opacity(alpha * rail_opacity);
        }
        if animating {
            window.request_animation_frame();
        }
        let entity = cx.entity().downgrade();
        let rail_entity = entity.clone();
        let focus_color = self.colors.focus;
        let root = root
            .on_mouse_move(cx.listener(move |this, _, window, cx| {
                if this.pointer.is_some()
                    && !rail.hit_bounds(viewport).contains(&window.mouse_position())
                    && !this.pointer_in_preview(rail, viewport, window)
                {
                    this.pointer = None;
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered && this.pointer.take().is_some() {
                    cx.notify();
                }
            }));
        root.child(
            div()
                .id("chat-minimap-rail")
                .debug_selector(|| "chat-minimap-rail".into())
                .absolute()
                .left(rail.left)
                .top(rail.top - HIT_SLOP)
                .w(rail.width)
                .h(rail.height + HIT_SLOP * 2.)
                .track_focus(&self.focus)
                .when(active.is_some(), |rail| {
                    rail.key_context("ChatMinimapPreview")
                })
                .role(gpui::Role::Button)
                .aria_label("Jump to prompt")
                .when_some(
                    self.preview.as_ref().filter(|_| active.is_some()),
                    |rail, preview| rail.aria_description(preview.prompt.clone()),
                )
                .rounded(px(4.))
                .cursor_pointer()
                .focus_visible(move |el| el.bg(focus_color.opacity(0.14)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| {
                        this.pressed_on_rail = true;
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.pressed_on_rail = false),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.pressed_on_rail = false),
                )
                .on_mouse_move(
                    cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                        if event.pressed_button.is_none() {
                            this.pressed_on_rail = false;
                        }
                        if event.pressed_button.is_some() && !this.pressed_on_rail {
                            return;
                        }
                        let index =
                            rail.turn_at(event.position.y - this.rail_top.get(), viewport.count);
                        if this.pointer.replace(index) != Some(index) {
                            this.keyboard = None;
                            cx.notify();
                        }
                    }),
                )
                .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                    if !hovered
                        && !this.pointer_in_preview(rail, viewport, window)
                        && this.pointer.take().is_some()
                    {
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                    let index = if matches!(event, gpui::ClickEvent::Keyboard(_)) {
                        this.active().or(viewport.current).unwrap_or(0)
                    } else {
                        rail.turn_at(event.position().y - this.rail_top.get(), viewport.count)
                    };
                    this.jump(index, cx);
                }))
                .on_key_down(cx.listener(Self::on_key))
                .on_scroll(cx.listener(Self::scroll))
                .child(
                    canvas(
                        move |bounds, _, cx| {
                            if let Some(entity) = rail_entity.upgrade() {
                                entity.read(cx).rail_top.set(bounds.top() + HIT_SLOP);
                            }
                        },
                        move |bounds, (), window, cx| {
                            if rail_opacity == 0. {
                                return;
                            }
                            let Some(entity) = entity.upgrade() else {
                                return;
                            };
                            for (index, mark) in entity.read(cx).marks.iter().enumerate() {
                                let center = bounds.top()
                                    + HIT_SLOP
                                    + rail.height * (index as f32 / (rail.marks - 1) as f32);
                                let bounds = Bounds::new(
                                    point(bounds.left(), (center - MARK_HEIGHT / 2.).round()),
                                    size(mark.painted_length, MARK_HEIGHT),
                                );
                                window.paint_quad(gpui::fill(bounds, mark.painted_color));
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                ),
        )
        .child(self.arrow(-1, rail, controls_opacity, cx))
        .child(self.arrow(1, rail, controls_opacity, cx))
        .children(self.render_preview(rail, viewport, preview_opacity, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resize_tests::{DrawFrame, TestAppContext, open_app};
    use crate::{
        ActiveView, ChatMessage, PaletteScheme, SessionKind, SettingsSection, ThemePreference,
    };
    use gpui::{Modifiers, VisualContext as _};
    use std::{path::PathBuf, sync::Arc};

    #[test]
    fn reindexed_turn_uses_final_reply_and_keeps_newest_live_prefix() {
        let message = |role, text: &str| ChatRow::Message {
            index: 0,
            message: Arc::new(ChatMessage::new(role, text.into())),
            live: false,
            copy_range: None,
        };
        let mut index = ChatMinimapIndex::default();
        let mut rows = vec![
            message(ChatRole::Assistant, "Before any prompt"),
            message(ChatRole::User, "First"),
            message(ChatRole::User, "Second"),
            message(ChatRole::Assistant, "Intermediate"),
            message(ChatRole::Assistant, "The **final** `reply`"),
            message(ChatRole::Assistant, " \n"),
        ];
        index.sync(&rows);
        assert_eq!(index.text(0, &rows), Some(("First", "")));
        assert_eq!(
            index.text(1, &rows),
            Some(("Second", "The **final** `reply`"))
        );
        let mut preview = None;
        Preview::refresh(&mut preview, 1, "Second", index.text(1, &rows).unwrap().1);
        assert_eq!(
            preview.as_ref().unwrap().reply.as_deref(),
            Some("The final reply")
        );

        index.invalidate_from(3);
        rows.truncate(3);
        let reply = format!("{}世界", "a".repeat(PREVIEW_BYTES - 1));
        rows.push(ChatRow::DeferredAssistant {
            index: 3,
            preview: preview_prefix(&reply).into(),
        });
        index.sync(&rows);
        Preview::refresh(&mut preview, 1, "Second", index.text(1, &rows).unwrap().1);
        assert_eq!(preview.unwrap().reply.unwrap().len(), PREVIEW_BYTES - 1);
        let full_prefix = "a".repeat(PREVIEW_BYTES);
        assert_eq!(
            Preview::fingerprint("Second", &full_prefix),
            Preview::fingerprint("Second", &format!("{full_prefix}বাংলা"))
        );
        assert_ne!(
            Preview::fingerprint("Second", &full_prefix),
            Preview::fingerprint("Second", &format!("b{}", &full_prefix[1..]))
        );
    }

    #[test]
    fn full_width_rail_stays_outside_prompt_text_on_wide_screens() {
        let mut viewport = ChatMinimapViewport {
            bounds: Bounds::new(point(px(0.), px(0.)), size(px(1400.), px(800.))),
            count: 4,
            ..Default::default()
        };
        assert!(viewport.rail().unwrap().persistent);
        viewport.full_width = true;
        let rail = viewport.rail().unwrap();
        assert!(!rail.persistent);
        assert!(rail.hit_bounds(viewport).right() < SIDE_INSET + agent_appearance::GUTTER);
    }

    #[test]
    fn motion_retargets_without_a_jump_and_stops_at_rest() {
        let now = Instant::now();
        let mut tween = Tween::new(8., now);
        assert_eq!(tween.advance(24., now, false, &mut false), 8.);
        let halfway = now + MOTION / 2;
        let mid = tween.advance(24., halfway, false, &mut false);
        assert!(mid > 8. && mid < 24.);
        assert_eq!(tween.advance(8., halfway, false, &mut false), mid);
        let mut animating = false;
        assert_eq!(
            tween.advance(8., halfway + MOTION, false, &mut animating),
            8.
        );
        assert!(!animating);
        assert_eq!(tween.advance(24., halfway, true, &mut animating), 24.);
        assert!(!animating);
    }

    #[test]
    fn native_rail_settings_navigation_and_viewport() {
        let mut app = TestAppContext::new();
        let (mut cx, state) = open_app(&mut app);
        let captures = std::env::var_os("SHOB_MINIMAP_SCREENSHOT_DIR").map(PathBuf::from);
        fn capture(cx: &mut gpui::VisualTestContext, dir: Option<&std::path::Path>, name: &str) {
            if let Some(dir) = dir {
                cx.update(|window, _| {
                    window
                        .render_to_image()
                        .unwrap()
                        .save(dir.join(name))
                        .unwrap()
                });
            }
        }
        cx.simulate_resize(size(px(1280.), px(700.)));
        let list = cx.update_window_entity(&state, |state, _, cx| {
            cx.set_reduce_motion(true);
            state.projects[0].sessions[0].kind = SessionKind::Agent;
            let chat = &mut state.pane_mut(1).unwrap().chat;
            chat.active = true;
            cx.notify();
            chat.list_state.clone()
        });
        cx.update_window_entity(&state, |state, _, cx| {
            let chat = &mut state.pane_mut(1).unwrap().chat;
            let messages = chat.visible_messages_mut();
            for i in 0..180 {
                messages.push(Arc::new(ChatMessage::new(
                    ChatRole::User,
                    format!("Prompt {i}"),
                )));
                if i != 0 {
                    let answer = format!(
                        "**Worked on turn {i}.** Here's what changed.\n\n{}",
                        "A longer reply to exercise the transcript viewport. ".repeat(8)
                    );
                    messages.push(Arc::new(ChatMessage::new(ChatRole::Assistant, answer)));
                }
            }
            cx.notify();
        });
        cx.draw_frame().unwrap();
        let rail = cx.debug_bounds("chat-minimap-rail").unwrap();
        let row = cx.debug_bounds("agent-chat-row").unwrap();
        assert!(rail.right() < row.left() + agent_appearance::GUTTER);
        let first = point(rail.center().x, rail.top() + HIT_SLOP);
        let last = point(rail.center().x, rail.bottom() - HIT_SLOP);
        let turn_90 = point(first.x, first.y + (last.y - first.y) * (90. / 179.));
        cx.simulate_mouse_move(turn_90, None, Modifiers::none());
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("chat-minimap-preview").is_some());
        capture(&mut cx, captures.as_deref(), "after-hover.png");
        let (chat_view, minimap) = state.read_with(&cx, |state, cx| {
            let chat = &state.pane_ref(1).unwrap().chat;
            let chat_view = chat.view.borrow().as_ref().unwrap().clone();
            let minimap = chat_view.read(cx).minimap.as_ref().unwrap().clone();
            (chat_view, minimap)
        });
        minimap.read_with(&cx, |minimap, _| {
            assert!(minimap.marks.len() < 180);
            assert_eq!(minimap.rail_top.get(), first.y);
            assert_eq!(
                minimap.preview.as_ref().unwrap().prompt.as_str(),
                "Prompt 90"
            );
            assert_eq!(minimap.viewport.get().visible.unwrap().1, 179);
        });

        let pin = cx.debug_bounds("chat-minimap-pin").unwrap().center();
        let scroll_before_pin = list.logical_scroll_top();
        cx.simulate_mouse_move(
            point(rail.right() + px(2.), turn_90.y),
            None,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(pin, None, Modifiers::none());
        cx.draw_commands();
        assert!(cx.debug_bounds("chat-minimap-pin").is_some());
        cx.simulate_click(pin, Modifiers::none());
        cx.simulate_mouse_move(point(px(940.), turn_90.y), None, Modifiers::none());
        cx.draw_commands();
        minimap.read_with(&cx, |minimap, _| {
            assert_eq!(minimap.pinned, Some(90));
            assert_eq!(minimap.active(), Some(90));
        });
        assert_eq!(list.logical_scroll_top(), scroll_before_pin);

        // Parent content updates must not rebuild a settled preview of another turn.
        cx.run_until_parked();
        cx.draw_commands();
        cx.draw_commands();
        let before = minimap.read_with(&cx, |minimap, _| minimap.render_passes);
        for _ in 0..8 {
            chat_view.update(&mut cx, |_, cx| cx.notify());
            cx.draw_commands();
        }
        minimap.read_with(&cx, |minimap, _| {
            assert_eq!(minimap.render_passes, before);
            assert_eq!(
                minimap.preview.as_ref().unwrap().prompt.as_str(),
                "Prompt 90"
            );
        });
        cx.update_window_entity(&state, |state, _, cx| {
            let chat = &mut state.pane_mut(1).unwrap().chat;
            let reply = &mut chat.messages[180];
            assert_eq!(reply.role, ChatRole::Assistant);
            *reply = Arc::new(ChatMessage::new(
                ChatRole::Assistant,
                "Updated preview".into(),
            ));
            chat.invalidate_message_row(180);
            chat.notify_content(cx);
        });
        cx.draw_commands();
        minimap.read_with(&cx, |minimap, _| {
            assert!(minimap.render_passes > before);
            assert_eq!(
                minimap.preview.as_ref().unwrap().reply.as_deref(),
                Some("Updated preview")
            );
        });
        cx.simulate_keystrokes("escape");
        cx.draw_commands();
        assert!(cx.debug_bounds("chat-minimap-preview").is_none());

        cx.simulate_click(first, Modifiers::none());
        cx.draw_commands();
        cx.draw_commands();
        assert_eq!(list.logical_scroll_top().item_ix, 0);
        assert!(!list.is_following_tail());
        let next = cx.debug_bounds("chat-minimap-next").unwrap().center();
        cx.simulate_click(next, Modifiers::none());
        cx.draw_commands();
        cx.draw_commands();
        assert_eq!(
            list.logical_scroll_top().item_ix,
            1,
            "next should reach an adjacent prompt"
        );
        cx.simulate_click(next, Modifiers::none());
        cx.draw_commands();
        cx.draw_commands();
        assert_eq!(
            list.logical_scroll_top().item_ix,
            3,
            "next should not get stuck on the adjacent prompt"
        );
        let previous = cx.debug_bounds("chat-minimap-previous").unwrap().center();
        cx.simulate_click(previous, Modifiers::none());
        cx.draw_commands();
        cx.draw_commands();
        assert_eq!(list.logical_scroll_top().item_ix, 1);

        cx.simulate_mouse_move(first, None, Modifiers::none());
        cx.simulate_event(gpui::ScrollEvent {
            position: first,
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-280.))),
            modifiers: Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        cx.draw_commands();
        assert!(list.logical_scroll_top().item_ix > 1);
        assert_eq!(list.navigation_item(), None);

        cx.simulate_click(last, Modifiers::none());
        cx.draw_commands();
        cx.draw_commands();
        assert_eq!(list.navigation_item(), Some(357));
        assert!(list.visible_items().contains(&357));

        cx.simulate_click(first, Modifiers::none());
        cx.draw_commands();
        cx.simulate_keystrokes("end escape");
        cx.draw_commands();
        assert!(cx.debug_bounds("chat-minimap-preview").is_none());
        cx.simulate_keystrokes("end up enter");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        cx.draw_commands();
        cx.draw_commands();
        assert_eq!(list.navigation_item(), Some(355));
        cx.simulate_keystrokes("p");
        cx.draw_commands();
        minimap.read_with(&cx, |minimap, _| assert_eq!(minimap.pinned, Some(178)));
        cx.simulate_keystrokes("escape");
        cx.draw_commands();
        assert!(cx.debug_bounds("chat-minimap-preview").is_none());

        cx.simulate_resize(size(px(530.), px(600.)));
        cx.draw_commands();
        cx.draw_commands();
        let narrow = cx.debug_bounds("chat-minimap-rail").unwrap();
        let row = cx.debug_bounds("agent-chat-row").unwrap();
        assert!(narrow.right() < row.left() + agent_appearance::GUTTER);
        cx.simulate_mouse_move(narrow.center(), None, Modifiers::none());
        cx.draw_commands();
        let narrow_preview = cx.debug_bounds("chat-minimap-preview").unwrap();
        minimap.read_with(&cx, |minimap, _| {
            let viewport = minimap.viewport.get().bounds;
            assert!(narrow_preview.right() <= viewport.right() - PREVIEW_EDGE);
            assert!(narrow_preview.bottom() <= viewport.bottom() - PREVIEW_EDGE);
        });
        cx.simulate_resize(size(px(1280.), px(700.)));
        cx.update_window_entity(&state, |state, _, cx| {
            state.active_view = ActiveView::Settings;
            state.settings_section = SettingsSection::Appearance;
            cx.notify();
        });
        cx.draw_frame().unwrap();
        capture(&mut cx, captures.as_deref(), "appearance.png");
        let back = cx.debug_bounds("settings-close-btn").unwrap();
        cx.simulate_click(back.center(), Modifiers::none());
        cx.draw_commands();
        cx.draw_commands();
        assert!(cx.debug_bounds("chat-minimap-rail").is_some());

        if captures.is_some() {
            cx.update_window_entity(&state, |state, window, cx| {
                state.set_theme_preference(ThemePreference::Dark, Some(window), cx);
                state.set_palette_scheme(PaletteScheme::Codex, Some(window), cx);
                let messages = state.pane_mut(1).unwrap().chat.visible_messages_mut();
                messages.clear();
                for i in 0..11 {
                    let prompt = if i == 5 { "How does it work?".into() } else { format!("Review {i}") };
                    messages.push(Arc::new(ChatMessage::new(ChatRole::User, prompt)));
                    messages.push(Arc::new(ChatMessage::new(
                        ChatRole::Assistant,
                        "The workspace uses the same navigation rules. I kept the theme intact and checked the narrow layout before saving the change. The rest of the chat is unchanged.".into(),
                    )));
                }
                cx.notify();
            });
            cx.draw_frame().unwrap();
            let rail = cx.debug_bounds("chat-minimap-rail").unwrap();
            cx.simulate_mouse_move(rail.center(), None, Modifiers::none());
            cx.draw_frame().unwrap();
            capture(&mut cx, captures.as_deref(), "codex-hover.png");
        }
    }
}
