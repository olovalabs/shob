use std::{
    cell::RefCell,
    cmp::Ordering,
    collections::VecDeque,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Element, ElementId, GlobalElementId,
    Hitbox, HitboxBehavior, InspectorElementId, LayoutId, ListOffset, Pixels, Point, ScrollEvent,
    Style, Window, point, px, relative, size,
};
use sum_tree::{Bias, ContextLessSummary, Item, SeekTarget, SumTree};

const TAIL_SLOP: f64 = 16.0;
const JUMP_DURATION: Duration = Duration::from_millis(220);

struct ItemNavigation {
    row: usize,
    motion: Option<(Instant, f64)>,
}

#[derive(Clone, Copy)]
struct RowHeight(f64);

#[derive(Clone, Default)]
struct Extent {
    rows: usize,
    height: f64,
}

impl Item for RowHeight {
    type Summary = Extent;

    fn summary(&self, _: ()) -> Extent {
        Extent {
            rows: 1,
            height: self.0,
        }
    }
}

impl ContextLessSummary for Extent {
    fn zero() -> Self {
        Self::default()
    }

    fn add_summary(&mut self, other: &Self) {
        self.rows += other.rows;
        self.height += other.height;
    }
}

struct RowIndex(usize);

impl SeekTarget<'_, Extent, Extent> for RowIndex {
    fn cmp(&self, extent: &Extent, _: ()) -> Ordering {
        Ord::cmp(&self.0, &extent.rows)
    }
}

impl SeekTarget<'_, Extent, Extent> for RowHeight {
    fn cmp(&self, extent: &Extent, _: ()) -> Ordering {
        self.0.total_cmp(&extent.height)
    }
}

struct Geometry {
    rows: SumTree<RowHeight>,
    hint: RowHeight,
    viewport: Bounds<Pixels>,
    visible_items: Range<usize>,
    measured_viewport: bool,
    navigation: Option<ItemNavigation>,
    anchor: ListOffset,
    following: bool,
    flow_height_delta: Pixels,
    flow_correction: Pixels,
}

impl Geometry {
    fn max(&self) -> f64 {
        (self.rows.summary().height - f64::from(self.viewport.size.height.as_f32())).max(0.)
    }

    fn item_top(&self, row: usize) -> f64 {
        let mut cursor = self.rows.cursor::<Extent>(());
        cursor.seek(&RowIndex(row), Bias::Right);
        cursor.start().height
    }

    fn top(&self) -> f64 {
        if self.following {
            self.max()
        } else {
            self.item_top(self.anchor.item_ix) + f64::from(self.anchor.offset_in_item.as_f32())
        }
    }

    fn at(&self, top: f64) -> ListOffset {
        if top == 0. {
            return ListOffset::default();
        }
        let mut cursor = self.rows.cursor::<Extent>(());
        cursor.seek(&RowHeight(top), Bias::Right);
        let start = cursor.start();
        ListOffset {
            item_ix: start.rows,
            offset_in_item: px((top - start.height) as f32),
        }
    }

    fn move_to(&mut self, top: f64, follow: bool) -> bool {
        let top = top.clamp(0., self.max());
        if self.following == follow && self.top() == top {
            return false;
        }
        self.following = follow;
        self.anchor = self.at(if follow { self.max() } else { top });
        true
    }

    fn advance_navigation(&mut self, now: Instant, reduce_motion: bool) -> bool {
        let Some(ItemNavigation {
            row,
            motion: Some((started, last_eased)),
        }) = self.navigation
        else {
            return false;
        };
        let t = now.saturating_duration_since(started).as_secs_f64() / JUMP_DURATION.as_secs_f64();
        if t >= 1. || reduce_motion {
            self.anchor = ListOffset {
                item_ix: row,
                offset_in_item: px(0.),
            };
            self.navigation = Some(ItemNavigation { row, motion: None });
            return false;
        }
        let max = self.max();
        let target = self.item_top(row).min(max);
        // Cold rows use estimates. Animate at most two screenfuls around the destination.
        let reach = f64::from(self.viewport.size.height.as_f32()) * 2.;
        let start = self.top().min(max).clamp(target - reach, target + reach);
        let eased = 1. - (1. - t).powi(3);
        let fraction = (eased - last_eased) / (1. - last_eased);
        self.move_to(start + (target - start) * fraction, false);
        self.navigation = Some(ItemNavigation {
            row,
            motion: Some((started, eased)),
        });
        true
    }

    fn replace(&mut self, range: Range<usize>, heights: impl IntoIterator<Item = RowHeight>) {
        let mut cursor = self.rows.cursor::<Extent>(());
        let mut rows = cursor.slice(&RowIndex(range.start), Bias::Right);
        cursor.seek_forward(&RowIndex(range.end), Bias::Right);
        rows.extend(heights, ());
        rows.append(cursor.suffix(), ());
        drop(cursor);
        self.rows = rows;
    }
}

/// Variable-height transcript geometry. A detached reader is anchored to a row, not to
/// the sum of estimated heights above it. Only explicit user navigation can reattach it.
#[derive(Clone)]
pub struct TranscriptListState(Rc<RefCell<Geometry>>);

impl TranscriptListState {
    pub fn new(height_hint: Pixels) -> Self {
        Self(Rc::new(RefCell::new(Geometry {
            rows: SumTree::default(),
            hint: RowHeight(f64::from(height_hint.as_f32())),
            viewport: Bounds::default(),
            visible_items: 0..0,
            measured_viewport: false,
            navigation: None,
            anchor: ListOffset::default(),
            following: true,
            flow_height_delta: px(0.),
            flow_correction: px(0.),
        })))
    }

    pub fn item_count(&self) -> usize {
        self.0.borrow().rows.summary().rows
    }

    pub fn reset(&self, count: usize) {
        let mut state = self.0.borrow_mut();
        state.rows = SumTree::from_iter(std::iter::repeat_n(state.hint, count), ());
        state.anchor = ListOffset::default();
        state.following = true;
        state.visible_items = 0..0;
        state.measured_viewport = false;
        state.navigation = None;
    }

    pub fn splice(&self, range: Range<usize>, count: usize) {
        let mut state = self.0.borrow_mut();
        let hint = state.hint;
        if range.start < state.visible_items.end {
            state.measured_viewport = false;
        }
        state.replace(range.clone(), std::iter::repeat_n(hint, count));
        if let Some(nav) = &mut state.navigation {
            if range.contains(&nav.row) {
                state.navigation = None;
            } else if range.end <= nav.row {
                nav.row = nav.row - range.len() + count;
            }
        }
        if range.contains(&state.anchor.item_ix) {
            state.anchor = ListOffset {
                item_ix: range.start,
                offset_in_item: px(0.),
            };
        } else if range.end <= state.anchor.item_ix {
            state.anchor.item_ix += count;
            state.anchor.item_ix -= range.len();
        }
    }

    pub fn logical_scroll_top(&self) -> ListOffset {
        self.0.borrow().anchor
    }

    pub fn scroll_to(&self, anchor: ListOffset) {
        let mut state = self.0.borrow_mut();
        state.following = false;
        state.navigation = None;
        state.anchor = anchor;
    }

    pub fn jump_to_item(&self, row: usize, animate: bool) {
        let mut state = self.0.borrow_mut();
        state.measured_viewport = false;
        if animate && state.max() > 0. {
            if state.following {
                state.anchor = state.at(state.max());
                state.following = false;
            }
            state.navigation = Some(ItemNavigation {
                row,
                motion: Some((Instant::now(), 0.)),
            });
        } else {
            state.following = false;
            state.anchor = ListOffset {
                item_ix: row,
                offset_in_item: px(0.),
            };
            state.navigation = Some(ItemNavigation { row, motion: None });
        }
    }

    pub fn navigation_item(&self) -> Option<usize> {
        self.0.borrow().navigation.as_ref().map(|nav| nav.row)
    }

    pub fn visible_items(&self) -> Range<usize> {
        self.0.borrow().visible_items.clone()
    }

    /// The item is below both the last fully measured viewport and the current estimated one.
    pub fn is_item_below_viewport(&self, row: usize, viewport_height: Option<Pixels>) -> bool {
        let state = self.0.borrow();
        if state.following
            || !state.measured_viewport
            || state
                .navigation
                .as_ref()
                .is_some_and(|nav| nav.motion.is_some())
            || row < state.visible_items.end
            || row >= state.rows.summary().rows
        {
            return false;
        }

        let height = viewport_height
            .unwrap_or_default()
            .max(state.viewport.size.height);
        state.item_top(row) - state.top().min(state.max()) >= f64::from(height.as_f32())
    }

    pub fn follow_tail(&self) {
        let mut state = self.0.borrow_mut();
        state.navigation = None;
        state.move_to(f64::INFINITY, true);
    }

    pub fn pause_following_tail(&self) {
        let mut state = self.0.borrow_mut();
        if state.following {
            state.anchor = state.at(state.max());
            state.following = false;
        }
    }

    pub fn is_following_tail(&self) -> bool {
        self.0.borrow().following
    }

    pub fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0.borrow().viewport
    }

    pub fn scroll_px_offset_for_scrollbar(&self) -> Point<Pixels> {
        let state = self.0.borrow();
        point(px(0.), px(-state.top().min(state.max()) as f32))
    }

    pub fn max_offset_for_scrollbar(&self) -> Point<Pixels> {
        point(px(0.), px(self.0.borrow().max() as f32))
    }

    pub fn set_offset_from_scrollbar(&self, offset: Point<Pixels>) {
        let mut state = self.0.borrow_mut();
        state.navigation = None;
        let top = f64::from(-offset.y.as_f32());
        let max = state.max();
        state.move_to(top, max > 0. && top as f32 >= max as f32);
    }

    pub fn scroll_by(&self, distance: Pixels) -> bool {
        let mut state = self.0.borrow_mut();
        let max = state.max();
        if distance == px(0.) || max == 0. {
            return false;
        }
        let was_navigating = state.navigation.take().is_some();
        let top = state.top().min(max) + f64::from(distance.as_f32());
        // Move away from the end even for a subpixel reversal; proximity only
        // counts when the reader is deliberately moving towards the end.
        state.move_to(top, distance > px(0.) && top >= max - TAIL_SLOP) || was_navigating
    }

    pub fn is_scrolled_to_end(&self) -> Option<bool> {
        let state = self.0.borrow();
        let max = state.max();
        (max > 0.).then(|| state.top() >= max)
    }

    pub fn bounds_for_item(&self, index: usize) -> Option<Bounds<Pixels>> {
        let state = self.0.borrow();
        let mut cursor = state.rows.cursor::<Extent>(());
        cursor.seek(&RowIndex(index), Bias::Right);
        let origin =
            state.viewport.origin + point(px(0.), px((cursor.start().height - state.top()) as f32));
        Some(Bounds {
            origin,
            size: size(state.viewport.size.width, px(cursor.item()?.0 as f32)),
        })
    }

    pub(crate) fn record_flow_measurement(
        &self,
        row: usize,
        height_delta: Pixels,
        correction: Pixels,
    ) {
        let mut state = self.0.borrow_mut();
        state.flow_height_delta += height_delta;
        if !state.following && state.anchor.item_ix == row {
            state.flow_correction += correction;
        }
    }
}

/// A viewport-dependent row must be laid out against the real viewport, not
/// prepainted into a retained, translated whole-row scroll layer.
pub struct TranscriptList<F> {
    state: TranscriptListState,
    render_row: F,
}

pub fn transcript_list<F>(state: TranscriptListState, render_row: F) -> TranscriptList<F>
where
    F: FnMut(usize, &mut Window, &mut App) -> (AnyElement, bool) + 'static,
{
    TranscriptList { state, render_row }
}

struct LaidOutRow {
    element: AnyElement,
    height: f64,
    previous_height: f64,
}

pub struct TranscriptPrepaint {
    hitbox: Hitbox,
    rows: VecDeque<LaidOutRow>,
}

impl<F> Element for TranscriptList<F>
where
    F: FnMut(usize, &mut Window, &mut App) -> (AnyElement, bool) + 'static,
{
    type RequestLayoutState = ();
    type PrepaintState = TranscriptPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            size: size(relative(1.).into(), relative(1.).into()),
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> TranscriptPrepaint {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let mut rows = VecDeque::new();
        let mut state = self.state.0.borrow_mut();
        state.viewport = bounds;
        state.measured_viewport = false;
        let count = state.rows.summary().rows;
        let viewport_height = f64::from(bounds.size.height.as_f32());
        if viewport_height <= 0. || count == 0 {
            state.visible_items = 0..0;
            return TranscriptPrepaint { hitbox, rows };
        }
        if state
            .navigation
            .as_ref()
            .is_some_and(|nav| nav.motion.is_some())
            && state.advance_navigation(Instant::now(), cx.reduce_motion())
        {
            window.request_animation_frame();
        }

        let available = size(
            AvailableSpace::Definite(bounds.size.width),
            AvailableSpace::MinContent,
        );
        let mut measurements_ready = true;
        let mut measure = |index, previous: &RowHeight, window: &mut Window, cx: &mut App| {
            let (mut element, ready) = (self.render_row)(index, window, cx);
            measurements_ready &= ready;
            let height = f64::from(
                element
                    .layout_as_root(available, window, cx)
                    .height
                    .as_f32(),
            )
            .max(1.);
            // A remount may be waiting for Markdown; keep its last measured extent
            // instead of scrolling into a transient native-text fallback.
            let height = if ready {
                height
            } else {
                height.max(previous.0)
            };
            LaidOutRow {
                element,
                height,
                previous_height: previous.0,
            }
        };
        let mut start = if state.following {
            count
        } else {
            state.anchor.item_ix.min(count - 1)
        };
        let mut end = start;
        let mut inset = if state.following {
            0.
        } else {
            f64::from(state.anchor.offset_in_item.as_f32())
        };
        let mut height = 0.;
        let mut cursor = state.rows.cursor::<Extent>(());
        cursor.seek(&RowIndex(start), Bias::Right);
        while height - inset < viewport_height
            && let Some(previous) = cursor.item()
        {
            let row = measure(end, previous, window, cx);
            if end == start {
                inset = inset.clamp(0., (row.height - 0.01).max(0.));
            }
            height += row.height;
            rows.push_back(row);
            end += 1;
            cursor.next();
        }
        if height - inset < viewport_height {
            cursor.seek(&RowIndex(start), Bias::Right);
            while height < viewport_height && start > 0 {
                cursor.prev();
                start -= 1;
                let row = measure(
                    start,
                    cursor.item().expect("preceding transcript row"),
                    window,
                    cx,
                );
                height += row.height;
                rows.push_front(row);
            }
            inset = (height - viewport_height).max(0.);
        }
        drop(cursor);
        // Flow reports changes during prepaint, once the block at the viewport's top is known.
        state.anchor = ListOffset {
            item_ix: start,
            offset_in_item: px(inset as f32),
        };
        state.visible_items = start..end;
        drop(state);

        let mask = Some(ContentMask { bounds });
        let mut relayout = false;
        let mut changed = rows.len()..rows.len();
        window.with_content_mask(mask, |window| {
            let mut y = -inset;
            for (index, row) in rows.iter_mut().enumerate() {
                row.element
                    .prepaint_at(bounds.origin + point(px(0.), px(y as f32)), window, cx);
                y += row.height;
                let delta = std::mem::take(&mut self.state.0.borrow_mut().flow_height_delta);
                row.height = (row.height + f64::from(delta.as_f32())).max(1.);
                relayout |= delta != px(0.);
                if row.height != row.previous_height {
                    changed.start = changed.start.min(index);
                    changed.end = index + 1;
                }
            }
        });
        let mut state = self.state.0.borrow_mut();
        let correction = std::mem::take(&mut state.flow_correction);
        state.anchor.offset_in_item = (state.anchor.offset_in_item + correction).max(px(0.));
        if !changed.is_empty() {
            let range = start + changed.start..start + changed.end;
            state.replace(range, rows.range(changed).map(|row| RowHeight(row.height)));
        }
        state.measured_viewport = measurements_ready
            && !relayout
            && correction == px(0.)
            && height - inset >= viewport_height;
        if relayout || correction != px(0.) {
            cx.notify(window.current_view());
        }
        TranscriptPrepaint { hitbox, rows }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepaint: &mut TranscriptPrepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let state = self.state.clone();
        let hitbox = prepaint.hitbox.id;
        let view = window.current_view();
        // Reverse-order bubble dispatch gives nested horizontal scrollers first refusal.
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase.bubble() && hitbox.should_handle_scroll(window) {
                let distance = -event.delta.pixel_delta(px(20.)).y;
                if distance != px(0.) {
                    if state.scroll_by(distance) {
                        cx.notify(view);
                    }
                    cx.stop_propagation();
                }
            }
        });
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for row in &mut prepaint.rows {
                row.element.paint(window, cx);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offscreen_items_need_a_complete_detached_viewport() {
        let list = TranscriptListState::new(px(20.));
        list.reset(12);
        assert!(!list.is_item_below_viewport(11, None));

        let start = ListOffset {
            item_ix: 2,
            offset_in_item: px(0.),
        };
        list.scroll_to(start);
        {
            let mut state = list.0.borrow_mut();
            state.viewport.size = size(px(200.), px(60.));
            state.visible_items = 2..5;
            state.measured_viewport = true;
        }
        assert!(!list.is_item_below_viewport(4, None));
        assert!(list.is_item_below_viewport(5, None));
        assert!(!list.is_item_below_viewport(5, Some(px(61.))));
        assert!(!list.is_item_below_viewport(12, None));

        list.scroll_by(px(5.));
        assert!(!list.is_item_below_viewport(5, None));
        assert!(list.is_item_below_viewport(6, None));
        list.scroll_to(start);
        list.splice(5..5, 1);
        assert!(list.is_item_below_viewport(5, None));
        list.splice(4..5, 1);
        assert!(!list.is_item_below_viewport(6, None));

        list.0.borrow_mut().measured_viewport = true;
        list.follow_tail();
        assert!(!list.is_item_below_viewport(11, None));
        list.scroll_to(start);
        list.jump_to_item(2, true);
        assert!(!list.is_item_below_viewport(11, None));
    }
}
