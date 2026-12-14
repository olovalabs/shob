use std::ops::Range;

use gpui::{App, Font, LineFragment, Pixels, Point, ShapedLine, Size, Window, point, px, size};
use ropey::Rope;
use smallvec::SmallVec;

use crate::input::RopeExt;

#[derive(Debug, Clone)]
pub(super) struct LineItem {

    pub(super) wrapped_lines: SmallVec<[Range<usize>; 1]>,
}

impl LineItem {

    #[inline]
    pub(super) fn len(&self) -> usize {
        self.wrapped_lines.last().map_or(0, |range| range.end)
    }

    #[inline]
    pub(super) fn lines_len(&self) -> usize {
        self.wrapped_lines.len()
    }

    pub(super) fn height(&self, line_height: Pixels) -> Pixels {
        self.lines_len() as f32 * line_height
    }
}

#[derive(Debug, Default)]
pub(super) struct LongestRow {

    pub row: usize,

    pub len: usize,
}

impl LongestRow {
    // A long line can span multiple rope leaves. Count bytes without flattening them.
    fn scan(text: ropey::RopeSlice<'_>, mut row: usize) -> Self {
        let mut longest = Self { row, len: 0 };
        let mut len = 0;
        for chunk in text.chunks() {
            let mut parts = chunk.split('\n');
            len += parts.next().unwrap().len();
            for part in parts {
                if len > longest.len {
                    longest = Self { row, len };
                }
                row += 1;
                len = part.len();
            }
        }
        if len > longest.len {
            longest = Self { row, len };
        }
        longest
    }
}

pub(super) struct TextWrapper {
    text: Rope,

    soft_lines: usize,
    font: Font,
    font_size: Pixels,

    wrap_width: Option<Pixels>,

    pub(super) longest_row: LongestRow,

    // Only soft-wrapped text needs per-line geometry. The rope already indexes LF rows.
    pub(super) lines: Vec<LineItem>,

    _initialized: bool,
}

#[allow(unused)]
impl TextWrapper {
    pub(super) fn new(font: Font, font_size: Pixels, wrap_width: Option<Pixels>) -> Self {
        Self {
            text: Rope::new(),
            font,
            font_size,
            wrap_width,
            soft_lines: 0,
            longest_row: LongestRow::default(),
            lines: Vec::new(),
            _initialized: false,
        }
    }

    #[inline]
    pub(super) fn set_default_text(&mut self, text: &Rope) {
        self.text = text.clone();
    }

    #[inline]
    pub(super) fn len(&self) -> usize {
        self.soft_lines
    }

    #[inline]
    pub(super) fn line(&self, row: usize) -> Option<&LineItem> {
        self.lines.get(row)
    }

    pub(super) fn set_wrap_width(&mut self, wrap_width: Option<Pixels>, cx: &mut App) {
        if wrap_width == self.wrap_width {
            return;
        }

        self.wrap_width = wrap_width;
        self.update_all(&self.text.clone(), cx);
    }

    pub(super) fn set_font(&mut self, font: Font, font_size: Pixels, cx: &mut App) {
        if self.font.eq(&font) && self.font_size == font_size {
            return;
        }

        self.font = font;
        self.font_size = font_size;
        if self._initialized && self.wrap_width.is_some() {
            self.update_all(&self.text.clone(), cx);
        }
    }

    pub(super) fn prepare_if_need(&mut self, text: &Rope, cx: &mut App) {
        if self._initialized {
            return;
        }
        self.update_all(text, cx);
    }

    pub(super) fn update(
        &mut self,
        changed_text: &Rope,
        range: &Range<usize>,
        inserted_len: usize,
        cx: &mut App,
    ) {
        if self.wrap_width.is_none() {
            self.update_unwrapped(changed_text, range, inserted_len);
            return;
        }

        let mut line_wrapper = cx
            .text_system()
            .line_wrapper(self.font.clone(), self.font_size);
        self._update(
            changed_text,
            range,
            inserted_len,
            &mut |line_str, wrap_width| {
                line_wrapper
                    .wrap_line(&[LineFragment::text(line_str)], wrap_width, gpui::IndentAdjustment::NoIndent)
                    .collect()
            },
        );
    }

    fn update_unwrapped(&mut self, text: &Rope, range: &Range<usize>, inserted_len: usize) {
        if !self._initialized || (range.start == 0 && range.end == self.text.len()) {
            self.longest_row = LongestRow::scan(text.slice(..), 0);
        } else {
            let first = self.text.offset_to_point(range.start).row;
            let old_end = self.text.offset_to_point(range.end).row;
            let new_end = text.offset_to_point(range.start + inserted_len).row;
            let start = text.line_start_offset(first);
            let end = text.line_end_offset(new_end);
            let changed = LongestRow::scan(text.slice(start..end), first);
            if (first..=old_end).contains(&self.longest_row.row) {
                self.longest_row = if changed.len < self.longest_row.len {
                    LongestRow::scan(text.slice(..), 0)
                } else {
                    changed
                };
            } else if changed.len > self.longest_row.len {
                self.longest_row = changed;
            } else if self.longest_row.row > old_end {
                self.longest_row.row = self.longest_row.row - old_end + new_end;
            }
        }
        self.lines = Vec::new();
        self.soft_lines = text.lines_len();
        self.text = text.clone();
        self._initialized = true;
    }

    pub(super) fn is_unwrapped(&self) -> bool {
        self.wrap_width.is_none()
    }

    pub(super) fn display_row_start(&self, row: usize) -> usize {
        if self.is_unwrapped() {
            row
        } else {
            self.lines.iter().take(row).map(LineItem::lines_len).sum()
        }
    }

    fn _update<F>(
        &mut self,
        changed_text: &Rope,
        range: &Range<usize>,
        inserted_len: usize,
        wrap_line: &mut F,
    ) where
        F: FnMut(&str, Pixels) -> Vec<gpui::Boundary>,
    {

        let start_row = self.text.offset_to_point(range.start).row;
        let start_row = start_row.min(self.lines.len().saturating_sub(1));
        let end_row = self.text.offset_to_point(range.end).row;
        let end_row = end_row.min(self.lines.len().saturating_sub(1));
        let new_start_row = changed_text.offset_to_point(range.start).row;
        let new_end_row = changed_text
            .offset_to_point(range.start + inserted_len)
            .row;
        let mut new_lines = Vec::with_capacity(new_end_row - new_start_row + 1);
        let mut longest_row = LongestRow { row: start_row, len: 0 };
        let mut added_soft_lines = 0;
        let wrap_width = self.wrap_width;

        for row in new_start_row..=new_end_row {
            let ix = row - new_start_row;
            let line = changed_text.slice_line(row);
            let line_str: std::borrow::Cow<'_, str> = line.into();
            let mut wrapped_lines = SmallVec::new();
            let mut prev_boundary_ix = 0;

            if line.len() > longest_row.len {
                longest_row = LongestRow { row: start_row + ix, len: line.len() };
            }

            if let Some(wrap_width) = wrap_width {

                for boundary in wrap_line(&line_str, wrap_width) {
                    wrapped_lines.push(prev_boundary_ix..boundary.ix);
                    prev_boundary_ix = boundary.ix;
                }
            }

            if !line_str[prev_boundary_ix..].is_empty() || prev_boundary_ix == 0 {
                wrapped_lines.push(prev_boundary_ix..line.len());
            }

            added_soft_lines += wrapped_lines.len();
            new_lines.push(LineItem { wrapped_lines });
        }

        if self.lines.is_empty() {
            self.soft_lines = 0;
            self.lines = new_lines;
        } else {
            let old_rows_end = end_row + 1;
            let new_rows_end = start_row + new_lines.len();
            let rows_range = start_row..old_rows_end;
            let replaced_longest = rows_range.contains(&self.longest_row.row);
            self.soft_lines -= self.lines.splice(rows_range, new_lines)
                .map(|line| line.lines_len())
                .sum::<usize>();

            if !replaced_longest && self.longest_row.len >= longest_row.len {
                let mut row = self.longest_row.row;
                if row >= old_rows_end {
                    row = new_rows_end + (row - old_rows_end);
                }
                longest_row = LongestRow { row, len: self.longest_row.len };
            } else if replaced_longest && longest_row.len < self.longest_row.len {
                // Only a shorter replacement of the cached winner can make a
                // previously untracked row the longest.
                let prefix = self.lines.iter().enumerate().take(start_row);
                let suffix = self.lines.iter().enumerate().skip(new_rows_end);
                for (row, line) in prefix.chain(suffix) {
                    let len = line.len();
                    if len > longest_row.len {
                        longest_row = LongestRow { row, len };
                        if len == self.longest_row.len {
                            break;
                        }
                    }
                }
            }
        }

        self._initialized = true;
        self.text = changed_text.clone();
        self.soft_lines += added_soft_lines;
        self.longest_row = longest_row;
    }

    fn update_all(&mut self, text: &Rope, cx: &mut App) {
        self.update(text, &(0..text.len()), text.len(), cx);
    }

    pub(crate) fn offset_to_display_point(&self, offset: usize) -> DisplayPoint {
        let point = self.text.offset_to_point(offset);
        let row = point.row;
        if self.is_unwrapped() {
            return DisplayPoint::new(row, 0, point.column);
        }
        let start = self.text.line_start_offset(row);
        let line = &self.lines[row];
        let wrapped_row = self.display_row_start(row);

        let local_offset = offset.saturating_sub(start);
        for (ix, range) in line.wrapped_lines.iter().enumerate() {
            if range.contains(&local_offset) {
                return DisplayPoint::new(
                    wrapped_row + ix,
                    ix,
                    local_offset.saturating_sub(range.start),
                );
            }
        }

        let last_range = line.wrapped_lines.last().unwrap_or(&(0..0));
        let ix = line.lines_len().saturating_sub(1);
        return DisplayPoint::new(wrapped_row + ix, ix, last_range.len());
    }

    pub(crate) fn display_point_to_offset(&self, point: DisplayPoint) -> usize {
        if self.is_unwrapped() {
            return self.text.line_start_offset(point.row)
                + point.column.min(self.text.line_len(point.row));
        }
        let mut wrapped_row = 0;
        for (row, line) in self.lines.iter().enumerate() {
            if wrapped_row + line.lines_len() > point.row {
                let line_start = self.text.line_start_offset(row);
                let local_row = point.row.saturating_sub(wrapped_row);
                if let Some(range) = line.wrapped_lines.get(local_row) {
                    return line_start + (range.start + point.column).min(range.end);
                } else {

                    return line_start + line.len();
                }
            }

            wrapped_row += line.lines_len();
        }

        return self.text.len();
    }

    pub(crate) fn display_point_to_point(&self, point: DisplayPoint) -> tree_sitter::Point {
        let offset = self.display_point_to_offset(point);
        self.text.offset_to_point(offset)
    }

    pub(crate) fn point_to_display_point(&self, point: tree_sitter::Point) -> DisplayPoint {
        let offset = self.text.point_to_offset(point);
        self.offset_to_display_point(offset)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayPoint {

    pub row: usize,

    pub local_row: usize,

    pub column: usize,
}

impl DisplayPoint {
    pub fn new(row: usize, local_row: usize, column: usize) -> Self {
        Self {
            row,
            local_row,
            column,
        }
    }
}

pub(crate) struct LineLayout {

    len: usize,

    pub(crate) wrapped_lines: SmallVec<[ShapedLine; 1]>,
    pub(crate) longest_width: Pixels,
}

impl LineLayout {
    pub(crate) fn new() -> Self {
        Self {
            len: 0,
            longest_width: px(0.),
            wrapped_lines: SmallVec::new(),
        }
    }

    pub(crate) fn lines(mut self, wrapped_lines: SmallVec<[ShapedLine; 1]>) -> Self {
        self.set_wrapped_lines(wrapped_lines);
        self
    }

    pub(crate) fn set_wrapped_lines(&mut self, wrapped_lines: SmallVec<[ShapedLine; 1]>) {
        self.len = wrapped_lines.iter().map(|l| l.len).sum();
        let width = wrapped_lines
            .iter()
            .map(|l| l.width)
            .max()
            .unwrap_or_default();
        self.longest_width = width;
        self.wrapped_lines = wrapped_lines;
    }

    #[inline]
    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn position_for_index(
        &self,
        offset: usize,
        line_height: Pixels,
    ) -> Option<Point<Pixels>> {
        let mut acc_len = 0;
        let mut offset_y = px(0.);

        for (i, line) in self.wrapped_lines.iter().enumerate() {
            let is_last = i + 1 == self.wrapped_lines.len();
            let line_len = if is_last { line.len + 1 } else { line.len };

            let range = acc_len..(acc_len + line_len);
            if range.contains(&offset) {
                let x = line.x_for_index(offset.saturating_sub(acc_len));
                return Some(point(x, offset_y));
            }
            acc_len += line_len;
            offset_y += line_height;
        }

        None
    }

    pub(super) fn closest_index_for_x(&self, x: Pixels) -> usize {
        let mut acc_len = 0;
        for (i, line) in self.wrapped_lines.iter().enumerate() {
            let is_last = i + 1 == self.wrapped_lines.len();
            if x <= line.width {
                let mut ix = line.closest_index_for_x(x);
                if !is_last && ix == line.text.len() {

                    let c_len = line.text.chars().last().map(|c| c.len_utf8()).unwrap_or(0);
                    ix = ix.saturating_sub(c_len);
                }

                return acc_len + ix;
            }
            acc_len += line.text.len();
        }

        acc_len
    }

    pub(super) fn closest_index_for_position(
        &self,
        pos: Point<Pixels>,
        line_height: Pixels,
    ) -> Option<usize> {
        let mut offset = 0;
        let mut line_top = px(0.);
        for (i, line) in self.wrapped_lines.iter().enumerate() {
            let is_last = i + 1 == self.wrapped_lines.len();
            let line_bottom = line_top + line_height;
            if pos.y >= line_top && pos.y < line_bottom {
                let mut ix = line.closest_index_for_x(pos.x);
                if !is_last && ix == line.text.len() {

                    let c_len = line.text.chars().last().map(|c| c.len_utf8()).unwrap_or(0);
                    ix = ix.saturating_sub(c_len);
                }
                return Some(offset + ix);
            }

            offset += line.text.len();
            line_top = line_bottom;
        }

        None
    }

    pub(super) fn index_for_position(
        &self,
        pos: Point<Pixels>,
        line_height: Pixels,
    ) -> Option<usize> {
        let mut offset = 0;
        let mut line_top = px(0.);
        for line in self.wrapped_lines.iter() {
            let line_bottom = line_top + line_height;
            if pos.y >= line_top && pos.y < line_bottom {
                let ix = line.index_for_x(pos.x)?;
                return Some(offset + ix);
            }

            offset += line.text.len();
            line_top = line_bottom;
        }

        None
    }

    pub(super) fn size(&self, line_height: Pixels) -> Size<Pixels> {
        size(self.longest_width, self.wrapped_lines.len() * line_height)
    }

    pub(super) fn paint(
        &self,
        pos: Point<Pixels>,
        line_height: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        for (ix, line) in self.wrapped_lines.iter().enumerate() {
            _ = line.paint(
                pos + point(px(0.), ix * line_height),
                line_height,
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Boundary, FontFeatures, FontStyle, FontWeight, px};

    #[test]
    fn test_update() {
        let font = gpui::Font {
            family: "Arial".into(),
            weight: FontWeight::default(),
            style: FontStyle::Normal,
            features: FontFeatures::default(),
            fallbacks: None,
        };

        let mut wrapper = TextWrapper::new(font, px(14.), Some(px(100.)));
        let mut text = Rope::from(
            "Hello, 世界!\r\nThis is second line.\nThis is third line.\n这里是第 4 行。",
        );

        fn fake_wrap_line(_line: &str, _wrap_width: Pixels) -> Vec<Boundary> {
            vec![]
        }

        #[track_caller]
        fn assert_wrapper_lines(text: &Rope, wrapper: &TextWrapper, expected_lines: &[&[&str]]) {
            let mut actual_lines = vec![];
            let mut offset = 0;
            for line in wrapper.lines.iter() {
                actual_lines.push(
                    line.wrapped_lines
                        .iter()
                        .map(|range| text.slice(offset + range.start..offset + range.end))
                        .collect::<Vec<_>>(),
                );

                offset += line.len() + 1;
            }
            assert_eq!(actual_lines, expected_lines);
        }

        wrapper._update(&text, &(0..text.len()), text.len(), &mut fake_wrap_line);
        assert_eq!(wrapper.lines.len(), 4);
        assert_wrapper_lines(
            &text,
            &wrapper,
            &[
                &["Hello, 世界!\r"],
                &["This is second line."],
                &["This is third line."],
                &["这里是第 4 行。"],
            ],
        );

        let range = text.len()..text.len();
        let new_text = "New text";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, new_text.len(), &mut fake_wrap_line);
        assert_eq!(
            text.to_string(),
            "Hello, 世界!\r\nThis is second line.\nThis is third line.\n这里是第 4 行。New text"
        );
        assert_eq!(wrapper.lines.len(), 4);
        assert_eq!(wrapper.lines.len(), 4);
        assert_wrapper_lines(
            &text,
            &wrapper,
            &[
                &["Hello, 世界!\r"],
                &["This is second line."],
                &["This is third line."],
                &["这里是第 4 行。New text"],
            ],
        );

        let range = 0..5;
        let new_text = "AAA";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, new_text.len(), &mut fake_wrap_line);
        assert_eq!(
            text.to_string(),
            "AAA, 世界!\r\nThis is second line.\nThis is third line.\n这里是第 4 行。New text"
        );
        assert_eq!(wrapper.lines.len(), 4);
        assert_wrapper_lines(
            &text,
            &wrapper,
            &[
                &["AAA, 世界!\r"],
                &["This is second line."],
                &["This is third line."],
                &["这里是第 4 行。New text"],
            ],
        );

        let start_offset = text.line_start_offset(1);
        let end_offset = text.line_end_offset(1);
        let range = start_offset..end_offset + 1;
        text.replace(range.clone(), "");
        wrapper._update(&text, &range, 0, &mut fake_wrap_line);
        assert_eq!(
            text.to_string(),
            "AAA, 世界!\r\nThis is third line.\n这里是第 4 行。New text"
        );
        assert_eq!(wrapper.lines.len(), 3);
        assert_wrapper_lines(
            &text,
            &wrapper,
            &[
                &["AAA, 世界!\r"],
                &["This is third line."],
                &["这里是第 4 行。New text"],
            ],
        );

        let range = text.line_start_offset(0)..text.line_end_offset(1) + 1;
        let new_text = "This is a new line.\nThis is new line 2.\n";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, new_text.len(), &mut fake_wrap_line);
        assert_eq!(
            text.to_string(),
            "This is a new line.\nThis is new line 2.\n这里是第 4 行。New text"
        );
        assert_eq!(wrapper.lines.len(), 3);
        assert_wrapper_lines(
            &text,
            &wrapper,
            &[
                &["This is a new line."],
                &["This is new line 2."],
                &["这里是第 4 行。New text"],
            ],
        );

        let range = text.len()..text.len();
        let new_text = "\nThis is a new line at the end.";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, new_text.len(), &mut fake_wrap_line);
        assert_eq!(
            text.to_string(),
            "This is a new line.\nThis is new line 2.\n这里是第 4 行。New text\nThis is a new line at the end."
        );
        assert_eq!(wrapper.lines.len(), 4);
        assert_wrapper_lines(
            &text,
            &wrapper,
            &[
                &["This is a new line."],
                &["This is new line 2."],
                &["这里是第 4 行。New text"],
                &["This is a new line at the end."],
            ],
        );

        let range = 0..0;
        let new_text = "This is a new line at the beginning.\n";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, new_text.len(), &mut fake_wrap_line);
        assert_eq!(
            text.to_string(),
            "This is a new line at the beginning.\nThis is a new line.\nThis is new line 2.\n这里是第 4 行。New text\nThis is a new line at the end."
        );
        assert_eq!(wrapper.lines.len(), 5);
        assert_wrapper_lines(
            &text,
            &wrapper,
            &[
                &["This is a new line at the beginning."],
                &["This is a new line."],
                &["This is new line 2."],
                &["这里是第 4 行。New text"],
                &["This is a new line at the end."],
            ],
        );

        let range = 0..text.len();
        let new_text = "";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, new_text.len(), &mut fake_wrap_line);
        assert_eq!(text.to_string(), "");
        assert_eq!(wrapper.lines.len(), 1);
        assert_eq!(wrapper.lines[0].wrapped_lines.as_slice(), &[0..0]);

        let range = 0..text.len();
        let new_text = "This is a full text.\nThis is a second line.";
        text.replace(range.clone(), new_text);
        wrapper._update(&text, &range, text.len(), &mut fake_wrap_line);
        assert_eq!(
            text.to_string(),
            "This is a full text.\nThis is a second line."
        );
        assert_eq!(wrapper.lines.len(), 2);
    }

    #[test]
    fn unwrapped_rows_share_the_source_across_edits_and_wrap_changes() {
        let mut wrapper = TextWrapper::new(gpui::font("Arial"), px(14.), None);
        let mut text = Rope::from(format!("a\r\n\n{}\n終\n", "é".repeat(1200)));
        wrapper.update_unwrapped(&text, &(0..0), text.len());
        assert_eq!(wrapper.lines.capacity(), 0);
        assert_eq!(wrapper.len(), 5);
        assert_eq!((wrapper.longest_row.row, wrapper.longest_row.len), (2, 2400));

        for offset in [0, 1, 2, 3, 4, 6, text.len() - 1, text.len()] {
            let point = wrapper.offset_to_display_point(offset);
            assert_eq!(wrapper.display_point_to_offset(point), offset);
            assert_eq!(point.local_row, 0);
        }
        text.replace(0..0, "before\n");
        wrapper.update_unwrapped(&text, &(0..0), 7);
        assert_eq!(wrapper.longest_row.row, 3);
        let range = text.line_start_offset(3)..text.line_end_offset(3);
        text.replace(range.clone(), "b");
        wrapper.update_unwrapped(&text, &range, 1);
        assert_eq!((wrapper.longest_row.row, wrapper.longest_row.len), (0, 6));

        wrapper.wrap_width = Some(px(90.));
        wrapper._update(&text, &(0..text.len()), text.len(), &mut |_, _| vec![]);
        assert_eq!(wrapper.len(), text.lines_len());
        assert!(wrapper.lines.iter().all(|line| !line.wrapped_lines.spilled()));
        wrapper.wrap_width = None;
        wrapper.update_unwrapped(&text, &(0..text.len()), text.len());
        assert_eq!(wrapper.lines.capacity(), 0);
        assert_eq!(wrapper.len(), text.lines_len());
    }

    #[test]
    #[ignore = "manual editor row-index benchmark"]
    fn unwrapped_editor_row_benchmark() {
        for rows in [1024, 65_536] {
            let source = (" ".repeat(131_072 / rows - 1) + "\n").repeat(rows);
            let text = Rope::from(&source[..source.len() - 1]);
            let mut wrapper = TextWrapper::new(gpui::font("Arial"), px(14.), None);
            let start = std::time::Instant::now();
            wrapper.update_unwrapped(&text, &(0..0), text.len());
            let prepare = start.elapsed();
            assert_eq!(wrapper.lines.capacity(), 0);
            assert_eq!(wrapper.len(), rows);
            let start = std::time::Instant::now();
            for _ in 0..1000 {
                let p = wrapper.offset_to_display_point(std::hint::black_box(text.len()));
                assert_eq!(wrapper.display_point_to_offset(p), text.len());
            }
            eprintln!(
                "rows={rows} bytes={} row_slots={} prepare={prepare:?} eof_roundtrips_1000={:?}",
                text.len(), wrapper.lines.capacity(), start.elapsed()
            );
        }
    }

    #[test]
    fn test_wrapper_splice_bookkeeping() {
        let mut wrapper = TextWrapper::new(gpui::font("Arial"), px(14.), Some(px(100.)));
        let mut text = Rope::new();
        let mut wrap = |line: &str, _: Pixels| {
            line.char_indices()
                .filter_map(|(ix, _)| {
                    (ix > 0 && ix % 2 == 0).then_some(Boundary { ix, next_indent: 0 })
                })
                .collect()
        };
        let mut replace = |range: Range<usize>, replacement: &str, expected| {
            text.replace(range.clone(), replacement);
            wrapper._update(&text, &range, replacement.len(), &mut wrap);
            let actual = (wrapper.longest_row.row, wrapper.longest_row.len, wrapper.len());
            assert_eq!(actual, expected);
        };

        replace(0..0, "abcde\nq\néé\nw", (0, 5, 7));
        replace(0..0, "z\n", (1, 5, 8));
        replace(0..2, "", (0, 5, 7));
        replace(0..5, "x", (2, 4, 5));
        replace(0..0, "zzzz\n", (3, 4, 7));
        replace(0..5, "", (2, 4, 5));
        replace(10..10, "12345", (3, 6, 7));
        replace(10..15, "", (2, 4, 5));
        replace(0..10, "", (0, 0, 1));
    }

    #[test]
    fn test_line_layout() {
        let mut line_layout = LineLayout::new();

        let line1 = ShapedLine::default().with_len(100);
        let line2 = ShapedLine::default().with_len(50);
        let wrapped_lines = smallvec::smallvec![line1, line2];
        line_layout.set_wrapped_lines(wrapped_lines);
        assert_eq!(line_layout.len(), 150);
        assert_eq!(line_layout.wrapped_lines.len(), 2);
    }

    #[test]
    fn test_offset_to_display_point() {
        let font = gpui::Font {
            family: "Arial".into(),
            weight: FontWeight::default(),
            style: FontStyle::Normal,
            features: FontFeatures::default(),
            fallbacks: None,
        };

        let mut wrapper = TextWrapper::new(font, px(14.), Some(px(100.)));
        wrapper.text = Rope::from(
            "Hello, 世界!\r\nThis is second line.\nThis is third line.\n这里是第 4 行。",
        );
        wrapper.lines = vec![

            LineItem {
                wrapped_lines: smallvec::smallvec![0..15],
            },

            LineItem {
                wrapped_lines: smallvec::smallvec![0..10, 10..20],
            },

            LineItem {
                wrapped_lines: smallvec::smallvec![0..9, 9..15, 15..20],
            },

            LineItem {
                wrapped_lines: smallvec::smallvec![0..22],
            },
        ];

        assert_eq!(
            wrapper.offset_to_display_point(12),
            DisplayPoint::new(0, 0, 12)
        );
        assert_eq!(
            wrapper.offset_to_display_point(15),
            DisplayPoint::new(0, 0, 15)
        );

        assert_eq!(
            wrapper.offset_to_display_point(16),
            DisplayPoint::new(1, 0, 0)
        );
        assert_eq!(
            wrapper.offset_to_display_point(21),
            DisplayPoint::new(1, 0, 5)
        );
        assert_eq!(
            wrapper.offset_to_display_point(27),
            DisplayPoint::new(2, 1, 1)
        );
        assert_eq!(
            wrapper.offset_to_display_point(37),
            DisplayPoint::new(3, 0, 0)
        );
        assert_eq!(
            wrapper.offset_to_display_point(54),
            DisplayPoint::new(5, 2, 2)
        );
        assert_eq!(
            wrapper.offset_to_display_point(59),
            DisplayPoint::new(6, 0, 2)
        );

        assert_eq!(
            wrapper.display_point_to_offset(DisplayPoint::new(6, 0, 2)),
            59
        );
        assert_eq!(
            wrapper.display_point_to_offset(DisplayPoint::new(5, 2, 2)),
            54
        );
        assert_eq!(
            wrapper.display_point_to_offset(DisplayPoint::new(3, 0, 0)),
            37
        );
        assert_eq!(
            wrapper.display_point_to_offset(DisplayPoint::new(2, 1, 1)),
            27
        );
        assert_eq!(
            wrapper.display_point_to_offset(DisplayPoint::new(1, 0, 5)),
            21
        );
        assert_eq!(
            wrapper.display_point_to_offset(DisplayPoint::new(1, 0, 0)),
            16
        );
        assert_eq!(
            wrapper.display_point_to_offset(DisplayPoint::new(0, 0, 15)),
            15
        );
    }
}
