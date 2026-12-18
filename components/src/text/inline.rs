use std::{
    ops::Range,
    rc::Rc,
    sync::{Arc, Mutex},
};

use gpui::{
    App, BorderStyle, Bounds, CursorStyle, Edges, Element, ElementId, GlobalElementId, Half,
    HighlightStyle, Hitbox, HitboxBehavior, InspectorElementId, LayoutId, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, SharedString, StyledText, TextAlign, TextLayout, Window, point,
    px, quad,
};

use crate::{ActiveTheme, global_state::GlobalState, input::Selection, text::node::LinkMark};

// Reserve one em in the shaped text only. The joiner keeps the icon with its label.
const ICON_SLOT: &str = "\u{2003}\u{2060}";

pub(super) struct Inline {
    id: ElementId,
    text: SharedString,
    links: Rc<Vec<(Range<usize>, LinkMark)>>,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    code_ranges: Vec<Range<usize>>,
    code_background: gpui::Hsla,
    agent_pane: Option<usize>,
    styled_text: StyledText,

    state: Arc<Mutex<InlineState>>,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct InlineState {
    pub(super) text: SharedString,
    pub(super) selection: Option<Selection>,
}

impl InlineState {
    pub(crate) fn set_text(&mut self, text: SharedString) {
        self.text = text;
    }
}

impl Inline {
    pub(super) fn new(
        id: impl Into<ElementId>,
        state: Arc<Mutex<InlineState>>,
        links: Vec<(Range<usize>, LinkMark)>,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
    ) -> Self {
        let text = state.lock().unwrap().text.clone();
        Self {
            id: id.into(),
            links: Rc::new(links),
            highlights,
            code_ranges: Vec::new(),
            code_background: gpui::transparent_black(),
            agent_pane: None,
            text: text.clone(),
            styled_text: StyledText::new(text),
            state,
        }
    }

    pub(super) fn code_ranges(
        mut self,
        mut ranges: Vec<Range<usize>>,
        background: gpui::Hsla,
    ) -> Self {
        ranges.retain(|range| range.start < range.end);
        ranges.sort_unstable_by_key(|range| range.start);
        ranges.dedup_by(|next, previous| {
            if next.start < previous.end {
                previous.end = previous.end.max(next.end);
                true
            } else {
                false
            }
        });
        self.code_ranges = ranges;
        self.code_background = background;
        if self.links.iter().any(|(_, link)| link.icon.is_some()) {
            self.layout_file_icons();
        }
        self
    }

    fn layout_file_icons(&mut self) {
        let mut text = String::with_capacity(self.text.len() + self.links.len() * ICON_SLOT.len());
        let mut copied = 0;
        let mut extra = 0;
        let mut highlights = self
            .highlights
            .iter_mut()
            .map(|(range, _)| range)
            .peekable();
        let mut code = self.code_ranges.iter_mut().peekable();
        for (range, link) in Rc::make_mut(&mut self.links) {
            let start = range.start;
            range.start += extra;
            if link.icon.is_some() {
                while let Some(span) = highlights.next_if(|span| span.start < start) {
                    span.start += extra;
                    span.end += extra;
                }
                while let Some(span) = code.next_if(|span| span.start < start) {
                    span.start += extra;
                    span.end += extra;
                }
                text.push_str(&self.text[copied..start]);
                text.push_str(ICON_SLOT);
                copied = start;
                extra += ICON_SLOT.len();
            }
            range.end += extra;
        }
        for span in highlights.chain(code) {
            span.start += extra;
            span.end += extra;
        }
        text.push_str(&self.text[copied..]);
        self.text = text.into();
        if self.highlights.is_empty() {
            self.styled_text = StyledText::new(self.text.clone());
        }
    }

    fn source_offset(&self, offset: usize) -> usize {
        let mut source = offset;
        for (range, link) in self
            .links
            .iter()
            .take_while(|(range, _)| range.start < offset)
        {
            if link.icon.is_some() {
                source -= (offset - range.start).min(ICON_SLOT.len());
            }
        }
        source
    }

    pub(super) fn agent_pane(mut self, pane: Option<usize>) -> Self {
        self.agent_pane = pane;
        self
    }

    fn link_for_position<'a>(
        layout: &TextLayout,
        links: &'a [(Range<usize>, LinkMark)],
        position: Point<Pixels>,
    ) -> Option<&'a LinkMark> {
        let offset = layout.index_for_position(position).ok()?;
        for (range, link) in links.iter() {
            if range.contains(&offset) {
                return Some(link);
            }
        }

        None
    }

    #[allow(unused)]
    fn paint_selected_bounds(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        window.paint_quad(gpui::PaintQuad {
            bounds,
            background: cx.theme().selection.alpha(0.01).into(),
            corner_radii: gpui::Corners::default(),
            border_color: gpui::transparent_black(),
            border_style: BorderStyle::default(),
            border_widths: gpui::Edges::all(px(0.)),
        });
    }

    fn layout_selections(
        &self,
        text_layout: &TextLayout,
        window: &mut Window,
        cx: &mut App,
    ) -> (bool, bool, Option<Selection>) {
        let Some(text_view_state) = GlobalState::global(cx).text_view_state() else {
            return (false, false, None);
        };

        let text_view_state = text_view_state.read(cx);
        let is_selectable = text_view_state.is_selectable();
        if !text_view_state.has_selection() {
            return (is_selectable, false, None);
        }

        let line_height = window.line_height();
        let selection_bounds = text_view_state.selection_bounds();
        if let Some(line) = text_layout.line_layout_for_index(0)
            && let Ok(selection) = simple_selection(
                &self.text,
                &line,
                text_layout.bounds().origin,
                &selection_bounds,
                line_height,
            )
        {
            return (true, true, selection);
        }

        let mut selection: Option<Selection> = None;
        let mut offset = 0;
        let mut chars = self.text.chars().peekable();
        while let Some(c) = chars.next() {
            let Some(pos) = text_layout.position_for_index(offset) else {
                offset += c.len_utf8();
                continue;
            };

            let mut char_width = line_height.half();
            if let Some(next_pos) = text_layout.position_for_index(offset + 1) {
                if next_pos.y == pos.y {
                    char_width = next_pos.x - pos.x;
                }
            }

            if point_in_text_selection(pos, char_width, &selection_bounds, line_height) {
                if selection.is_none() {
                    selection = Some((offset..offset).into());
                }

                let next_offset = offset + c.len_utf8();
                selection.as_mut().unwrap().end = next_offset;
            }

            offset += c.len_utf8();
        }

        (true, true, selection)
    }

    fn paint_code_backgrounds(&self, layout: &TextLayout, window: &mut Window) {
        if self.code_ranges.is_empty() || self.code_background.a == 0.0 {
            return;
        }

        let bounds = layout.bounds();
        let line_height = layout.line_height();
        let text_style = window.text_style();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let chip_height = (font_size * 1.12).min((line_height - px(2.)).max(px(0.)));
        let radius = (font_size * 0.22).min(chip_height.half());
        let mut top = bounds.top() + (line_height - chip_height).half();
        let mut source_line_start = 0;
        let mut code = self.code_ranges.iter().peekable();

        // Paint one rounded background per visual fragment, without adding text
        // runs or changing the layout used by selection, copy, or link hit-testing.
        for line in layout.line_layouts() {
            let unwrapped = &line.unwrapped_layout;
            let mut glyphs = unwrapped.runs.iter().flat_map(|run| &run.glyphs).peekable();
            let mut x_for = |index| {
                while glyphs.peek().is_some_and(|glyph| glyph.index < index) {
                    glyphs.next();
                }
                glyphs
                    .peek()
                    .map_or(unwrapped.width, |glyph| glyph.position.x)
            };
            let mut start = 0;
            let mut start_x = px(0.);
            let breaks = line.wrap_boundaries.iter().map(|boundary| {
                let glyph = &unwrapped.runs[boundary.run_ix].glyphs[boundary.glyph_ix];
                (glyph.index, glyph.position.x)
            });
            for (end, end_x) in breaks.chain([(line.len(), unwrapped.width)]) {
                let row = source_line_start + start..source_line_start + end;
                while code.peek().is_some_and(|span| span.end <= row.start) {
                    code.next();
                }

                let row_width = end_x - start_x;
                let origin_x = bounds.left()
                    + match text_style.text_align {
                        TextAlign::Left => px(0.),
                        TextAlign::Center => (bounds.size.width - row_width).half(),
                        TextAlign::Right => bounds.size.width - row_width,
                    };
                while let Some(span) = code.peek().filter(|span| span.start < row.end) {
                    let from = span.start.max(row.start);
                    let to = span.end.min(row.end);
                    let left = origin_x + x_for(from - source_line_start) - start_x;
                    let right = origin_x + x_for(to - source_line_start) - start_x;
                    if from < to && left < right {
                        // Only borrow room from whitespace. Tight punctuation,
                        // such as the parentheses around a file name, stays plain.
                        let left = if from > row.start
                            && self.text[..from].ends_with(char::is_whitespace)
                        {
                            (left - px(2.)).max(bounds.left())
                        } else {
                            left
                        };
                        let right =
                            if to < row.end && self.text[to..].starts_with(char::is_whitespace) {
                                (right + px(2.)).min(bounds.right())
                            } else {
                                right
                            };
                        window.paint_quad(
                            gpui::fill(
                                Bounds::from_corners(
                                    point(left, top),
                                    point(right, top + chip_height),
                                ),
                                self.code_background,
                            )
                            .corner_radii(radius),
                        );
                    }

                    if span.end > row.end {
                        break;
                    }
                    code.next();
                }
                if code.peek().is_none() {
                    return;
                }

                start = end;
                start_x = end_x;
                top += line_height;
            }
            source_line_start += line.len() + 1;
        }
    }

    fn paint_selection(
        selection: &Selection,
        text_layout: &TextLayout,
        bounds: &Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut start = selection.start;
        let mut end = selection.end;
        if end < start {
            std::mem::swap(&mut start, &mut end);
        }
        let Some(start_position) = text_layout.position_for_index(start) else {
            return;
        };
        let Some(end_position) = text_layout.position_for_index(end) else {
            return;
        };

        let line_height = text_layout.line_height();
        if start_position.y == end_position.y {
            window.paint_quad(quad(
                Bounds::from_corners(
                    start_position,
                    point(end_position.x, end_position.y + line_height),
                ),
                px(0.),
                cx.theme().selection,
                Edges::default(),
                gpui::transparent_black(),
                BorderStyle::default(),
            ));
        } else {
            window.paint_quad(quad(
                Bounds::from_corners(
                    start_position,
                    point(bounds.right(), start_position.y + line_height),
                ),
                px(0.),
                cx.theme().selection,
                Edges::default(),
                gpui::transparent_black(),
                BorderStyle::default(),
            ));

            if end_position.y > start_position.y + line_height {
                window.paint_quad(quad(
                    Bounds::from_corners(
                        point(bounds.left(), start_position.y + line_height),
                        point(bounds.right(), end_position.y),
                    ),
                    px(0.),
                    cx.theme().selection,
                    Edges::default(),
                    gpui::transparent_black(),
                    BorderStyle::default(),
                ));
            }

            window.paint_quad(quad(
                Bounds::from_corners(
                    point(bounds.left(), end_position.y),
                    point(end_position.x, end_position.y + line_height),
                ),
                px(0.),
                cx.theme().selection,
                Edges::default(),
                gpui::transparent_black(),
                BorderStyle::default(),
            ));
        }
    }
}

impl Element for Inline {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_element_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        if self.highlights.is_empty() {
            // GPUI uses the inherited text style as a single run when needed,
            // so retained plain-text layouts need no explicit runs here.
            return self
                .styled_text
                .request_layout(global_element_id, inspector_id, window, cx);
        }
        let text_style = window.text_style();

        let mut runs = Vec::new();
        let mut ix = 0;
        let mut code_ranges = self.code_ranges.iter().peekable();
        for (range, highlight) in self.highlights.iter() {
            if ix < range.start {
                runs.push(text_style.clone().to_run(range.start - ix));
            }
            let mut style = text_style.clone().highlight(*highlight);
            while code_ranges
                .peek()
                .is_some_and(|code| code.end <= range.start)
            {
                code_ranges.next();
            }
            if code_ranges
                .peek()
                .is_some_and(|code| code.contains(&range.start))
            {
                style.font_family = cx.theme().mono_font_family.clone();
                style.background_color = None;
            }
            runs.push(style.to_run(range.len()));
            ix = range.end;
        }
        if ix < self.text.len() {
            runs.push(text_style.to_run(self.text.len() - ix));
        }

        self.styled_text = StyledText::new(self.text.clone()).with_runs(runs);
        let (layout_id, _) =
            self.styled_text
                .request_layout(global_element_id, inspector_id, window, cx);

        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.styled_text
            .prepaint(id, inspector_id, bounds, &mut (), window, cx);

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        hitbox
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let hitbox = prepaint;

        let text_layout = self.styled_text.layout().clone();
        self.paint_code_backgrounds(&text_layout, window);
        self.styled_text
            .paint(global_id, None, bounds, &mut (), &mut (), window, cx);

        let (is_selectable, is_selection, selection) =
            self.layout_selections(&text_layout, window, cx);

        for (range, link) in self.links.iter() {
            // GPUI maps the start of a wrapped line to the previous line's trailing edge.
            if let Some((path, color)) = link.icon
                && let Some(mut origin) =
                    text_layout.position_for_index(range.start + ICON_SLOT.len())
            {
                let size = window.text_style().font_size.to_pixels(window.rem_size());
                origin.x = (origin.x - size).max(bounds.left());
                origin.y += (text_layout.line_height() - size).half();
                let _ = window.paint_svg(
                    Bounds::new(origin, gpui::size(size, size)),
                    path.into(),
                    None,
                    gpui::TransformationMatrix::unit(),
                    color,
                    cx,
                );
            }
        }

        self.state.lock().unwrap().selection = selection
            .map(|span| (self.source_offset(span.start)..self.source_offset(span.end)).into());

        if is_selection || is_selectable {
            window.set_cursor_style(CursorStyle::IBeam, &hitbox);
        }

        if let Some(selection) = &selection {
            Self::paint_selection(selection, &text_layout, &bounds, window, cx);
        }
        if self.links.is_empty() {
            return;
        }

        let current_view = window.current_view();
        let mut over_link =
            Self::link_for_position(&text_layout, &self.links, window.mouse_position()).is_some();
        if over_link {
            window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
        }
        window.on_mouse_event({
            let hitbox = hitbox.clone();
            let text_layout = text_layout.clone();
            let links = self.links.clone();
            move |event: &MouseMoveEvent, phase, window, cx| {
                if !phase.bubble() || !hitbox.is_hovered(window) {
                    return;
                }
                let updated =
                    Self::link_for_position(&text_layout, &links, event.position).is_some();
                if over_link != updated {
                    over_link = updated;
                    cx.notify(current_view);
                }
            }
        });

        if !is_selection {
            let agent_pane = self.agent_pane;
            window.on_mouse_event({
                let links = self.links.clone();
                let text_layout = text_layout.clone();

                move |event: &MouseUpEvent, phase, window, cx| {
                    if !bounds.contains(&event.position) || !phase.bubble() {
                        return;
                    }

                    if let Some(link) =
                        Self::link_for_position(&text_layout, &links, event.position)
                    {
                        cx.stop_propagation();
                        super::open_link(&link.url, agent_pane, false, window, cx);
                    }
                }
            });
        }
    }
}

// Only the single-row, one-glyph-per-ASCII-byte case has trivial source
// offsets. Reject other shaping (including ligatures) for GPUI's general path.
fn simple_selection(
    text: &str,
    line: &gpui::WrappedLineLayout,
    origin: Point<Pixels>,
    bounds: &Bounds<Pixels>,
    line_height: Pixels,
) -> Result<Option<Selection>, ()> {
    if !line.wrap_boundaries.is_empty() || line.len() != text.len() || !text.is_ascii() {
        return Err(());
    }
    let layout = &line.unwrapped_layout;
    let mut glyphs = layout.runs.iter().flat_map(|run| &run.glyphs).peekable();
    let first_x = glyphs.peek().ok_or(())?.position.x;
    let mut selected: Option<Selection> = None;
    let mut x = origin.x;
    for offset in 0..text.len() {
        if glyphs.next().ok_or(())?.index != offset {
            return Err(());
        }
        // Same origin adjustment as WrappedLineLayout::position_for_index,
        // advancing one glyph rather than rescanning from the first run.
        let next = glyphs.peek().map_or(layout.width, |glyph| glyph.position.x);
        let next_x = origin.x + (next - first_x);
        if point_in_text_selection(point(x, origin.y), next_x - x, bounds, line_height) {
            selected.get_or_insert(Selection::new(offset, offset)).end = offset + 1;
        }
        x = next_x;
    }
    if glyphs.next().is_some() {
        return Err(());
    }
    Ok(selected)
}

fn point_in_text_selection(
    pos: Point<Pixels>,
    char_width: Pixels,
    bounds: &Bounds<Pixels>,
    line_height: Pixels,
) -> bool {
    let top = bounds.top();
    let bottom = bounds.bottom();
    let left = bounds.left();
    let right = bounds.right();

    if pos.y + line_height < top || pos.y >= bottom {
        return false;
    }

    let single_line = (bottom - top) <= line_height;
    if single_line {
        return pos.x + char_width.half() >= left && pos.x + char_width.half() <= right;
    }

    let is_above = pos.y <= top;
    let is_below = pos.y + line_height >= bottom;

    if is_above {
        return pos.x + char_width.half() >= left;
    } else if is_below {
        return pos.x + char_width.half() <= right;
    } else {
        return true;
    }
}

#[cfg(test)]
mod tests {
    use super::point_in_text_selection;
    use gpui::{Bounds, point, px, size};

    fn ascii_line(len: usize) -> gpui::WrappedLineLayout {
        let glyphs = (0..len).map(|index| gpui::ShapedGlyph {
            id: gpui::GlyphId(1),
            position: point(px(1.25 + (index * 6 + index % 3) as f32), px(0.)),
            index,
            is_emoji: false,
        });
        let run = |glyphs| gpui::ShapedRun {
            font_id: gpui::FontId(0),
            glyphs,
        };
        gpui::WrappedLineLayout {
            unwrapped_layout: std::sync::Arc::new(gpui::LineLayout {
                width: px(6. * len as f32 + 1.25),
                len,
                runs: vec![
                    run(glyphs.clone().take(len / 2).collect()),
                    run(glyphs.skip(len / 2).collect()),
                ],
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn reference_selection(
        line: &gpui::WrappedLineLayout,
        origin: gpui::Point<gpui::Pixels>,
        bounds: &Bounds<gpui::Pixels>,
    ) -> Option<super::Selection> {
        let height = px(20.);
        let mut selected = None;
        for offset in 0..line.len() {
            let pos = origin + line.position_for_index(offset, height).unwrap();
            let end = origin + line.position_for_index(offset + 1, height).unwrap();
            if point_in_text_selection(pos, end.x - pos.x, bounds, height) {
                selected
                    .get_or_insert(super::Selection::new(offset, offset))
                    .end = offset + 1;
            }
        }
        selected
    }

    #[test]
    fn simple_selection_matches_gpui_and_rejects_complex_shaping() {
        let text = "explicitly split across shaped runs";
        let mut line = ascii_line(text.len());
        let origin = point(px(17.25), px(13.));
        for y in [-25., 0., 13., 25., 40.] {
            for x in 0..250 {
                for height in [20., 50.] {
                    let bounds = Bounds::new(point(px(x as f32), px(y)), size(px(45.), px(height)));
                    let actual = super::simple_selection(text, &line, origin, &bounds, px(20.));
                    assert_eq!(actual, Ok(reference_selection(&line, origin, &bounds)));
                }
            }
        }
        let bounds = Bounds::new(origin, size(px(20.), px(20.)));
        let rejected = |text: &str, line: &gpui::WrappedLineLayout| {
            super::simple_selection(text, line, origin, &bounds, px(20.)).is_err()
        };
        assert!(rejected("é", &ascii_line(2)));
        assert!(rejected("aa\nbb", &ascii_line(2)));
        line.wrap_boundaries.push(gpui::WrapBoundary {
            run_ix: 1,
            glyph_ix: 0,
        });
        assert!(rejected(text, &line));
        line.wrap_boundaries.clear();
        std::sync::Arc::get_mut(&mut line.unwrapped_layout)
            .unwrap()
            .runs[0]
            .glyphs
            .remove(1);
        assert!(rejected(text, &line));
    }

    #[test]
    #[ignore = "manual selection hit-testing benchmark"]
    fn benchmark_ascii_selection() {
        let text = "x".repeat(8192);
        let line = ascii_line(text.len());
        let origin = point(px(17.25), px(13.));
        let bounds = Bounds::new(origin, size(px(40_000.), px(20.)));
        let start = std::time::Instant::now();
        let expected = reference_selection(&line, origin, &bounds);
        let reference = start.elapsed();
        let start = std::time::Instant::now();
        for _ in 0..100 {
            let actual = super::simple_selection(
                &text,
                std::hint::black_box(&line),
                origin,
                &bounds,
                px(20.),
            );
            assert_eq!(actual, Ok(expected));
        }
        eprintln!(
            "8192 B selection: reference={reference:?}, fast per call={:?}",
            start.elapsed() / 100
        );
    }

    #[test]
    fn test_point_in_text_selection() {
        let line_height = px(20.);
        let char_width = px(10.);
        let bounds = Bounds {
            origin: point(px(50.), px(50.)),
            size: size(px(100.), px(100.)),
        };

        assert!(point_in_text_selection(
            point(px(50.), px(40.)),
            char_width,
            &bounds,
            line_height
        ));

        assert!(point_in_text_selection(
            point(px(50.), px(50.)),
            char_width,
            &bounds,
            line_height
        ));

        assert!(!point_in_text_selection(
            point(px(40.), px(50.)),
            char_width,
            &bounds,
            line_height
        ));

        assert!(point_in_text_selection(
            point(px(160.), px(50.)),
            char_width,
            &bounds,
            line_height
        ));

        assert!(point_in_text_selection(
            point(px(100.), px(70.)),
            char_width,
            &bounds,
            line_height
        ));

        assert!(point_in_text_selection(
            point(px(40.), px(70.)),
            char_width,
            &bounds,
            line_height
        ));

        assert!(point_in_text_selection(
            point(px(160.), px(70.)),
            char_width,
            &bounds,
            line_height
        ));

        assert!(point_in_text_selection(
            point(px(100.), px(140.)),
            char_width,
            &bounds,
            line_height
        ));

        assert!(point_in_text_selection(
            point(px(40.), px(140.)),
            char_width,
            &bounds,
            line_height
        ));

        assert!(!point_in_text_selection(
            point(px(160.), px(140.)),
            char_width,
            &bounds,
            line_height
        ));

        assert!(!point_in_text_selection(
            point(px(100.), px(20.)),
            char_width,
            &bounds,
            line_height
        ));

        assert!(!point_in_text_selection(
            point(px(100.), px(160.)),
            char_width,
            &bounds,
            line_height
        ));
    }
}
