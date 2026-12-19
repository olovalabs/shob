use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Element, ElementId, GlobalElementId,
    InspectorElementId, LayoutId, ParentElement, Pixels, Size, Style, Styled, Window,
    div, point, px, size,
};

use super::{
    StreamingCodeFragment,
    node::{FlowFragment, NodeContext},
    text_view::ParsedContent,
};

/// Append-only source shared by the transcript and its bounded parser worker.
/// Existing chunks are never concatenated or cloned when a paragraph settles.
#[derive(Clone, Default)]
pub struct MarkdownBlocks(Arc<Mutex<Source>>);

#[derive(Default)]
struct Source {
    chunks: Vec<MarkdownChunk>,
    bytes: usize,
    complete: Option<gpui::SharedString>,
    reuse_stream_prefix: bool,
    layout: Option<DocumentLayout>,
}

struct DocumentLayout {
    content_size: Pixels,
    code_line_height: Option<gpui::DefiniteLength>,
    cache: Arc<Mutex<FlowLayoutCache>>,
}

#[derive(Clone)]
pub(super) enum MarkdownChunk {
    Markdown(gpui::SharedString),
    FenceDelimiter(gpui::SharedString),
    Code(StreamingCodeFragment),
}

impl MarkdownChunk {
    fn raw(&self) -> &gpui::SharedString {
        match self {
            Self::Markdown(raw) | Self::FenceDelimiter(raw) => raw,
            Self::Code(fragment) => &fragment.raw,
        }
    }
}

/// Session-local geometry belongs to the document, not the mounted text view.
#[derive(Default)]
struct FlowLayoutCache {
    heights: HashMap<usize, BlockMeasurement>,
    total: f32,
}

#[derive(Clone, Copy)]
struct BlockMeasurement {
    height: f32,
    width: Pixels,
}

impl MarkdownBlocks {
    pub fn push(&self, text: gpui::SharedString) {
        self.push_chunk(MarkdownChunk::Markdown(text));
    }

    pub fn push_fence_delimiter(&self, text: gpui::SharedString) {
        self.push_chunk(MarkdownChunk::FenceDelimiter(text));
    }

    pub fn push_code(&self, fragment: StreamingCodeFragment) {
        self.push_chunk(MarkdownChunk::Code(fragment));
    }

    fn push_chunk(&self, chunk: MarkdownChunk) {
        let mut source = self.0.lock().unwrap();
        assert!(source.complete.is_none(), "completed Markdown is immutable");
        source.bytes += chunk.raw().len();
        source.chunks.push(chunk);
    }

    pub fn finish(&self, text: gpui::SharedString) {
        self.complete_with(text, false);
    }

    pub fn finish_stream(&self, text: gpui::SharedString) {
        self.complete_with(text, true);
    }

    fn complete_with(&self, text: gpui::SharedString, reuse_stream_prefix: bool) {
        let mut source = self.0.lock().unwrap();
        if source.complete.is_none() {
            source.reuse_stream_prefix = reuse_stream_prefix;
            source.complete = Some(text);
        }
    }

    pub fn len(&self) -> usize {
        let source = self.0.lock().unwrap();
        source.complete.as_ref().map_or(source.bytes, |text| text.len())
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub(crate) fn cached_height(&self) -> Pixels {
        let source = self.0.lock().unwrap();
        let Some(layout) = &source.layout else {
            return px(0.);
        };
        let cache = layout.cache.clone();
        drop(source);
        px(cache.lock().unwrap().total)
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub(crate) fn revision(&self) -> (usize, bool) {
        let source = self.0.lock().unwrap();
        (
            source
                .complete
                .as_ref()
                .map_or(source.chunks.len(), |text| text.len()),
            source.complete.is_some(),
        )
    }
    pub fn chunk(&self, index: usize) -> Option<gpui::SharedString> {
        self.0
            .lock()
            .unwrap()
            .chunks
            .get(index)
            .map(|chunk| chunk.raw().clone())
    }

    pub(super) fn parse_chunk(&self, index: usize) -> Option<MarkdownChunk> {
        self.0.lock().unwrap().chunks.get(index).cloned()
    }
    pub(crate) fn complete(&self) -> Option<gpui::SharedString> {
        self.0.lock().unwrap().complete.clone()
    }
    pub(super) fn reusable_prefix(&self) -> Option<(usize, usize)> {
        let source = self.0.lock().unwrap();
        source.reuse_stream_prefix.then_some((source.chunks.len(), source.bytes))
    }

    pub(crate) fn release_chunks(&self) {
        let chunks = {
            let mut source = self.0.lock().unwrap();
            source.reuse_stream_prefix = false;
            std::mem::take(&mut source.chunks)
        };
        drop(chunks);
    }
    pub(crate) fn copy_text(&self, revision: (usize, bool), tail: &str) -> String {
        let source = self.0.lock().unwrap();
        if let Some(complete) = &source.complete {
            return complete.to_string();
        }
        source
            .chunks
            .iter()
            .take(revision.0)
            .map(|chunk| chunk.raw().as_str())
            .chain(std::iter::once(tail))
            .collect()
    }

    #[cfg(test)]
    pub fn text(&self) -> String {
        self.0
            .lock()
            .unwrap()
            .chunks
            .iter()
            .map(|chunk| chunk.raw().as_str())
            .collect()
    }
}

struct Block {
    node: FlowFragment,
    context: Arc<NodeContext>,
}

impl Block {
    fn render(
        &self,
        index: usize,
        after_heading: bool,
        context: &NodeContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let mut block_context = (*self.context).clone();
        block_context.code_block_actions = context.code_block_actions.clone();
        block_context.style.heading_font_size = context.style.heading_font_size.clone();
        self.node
            .render(index, index == 0, after_heading, &block_context, window, cx)
    }
}

/// A Fenwick index supports append, height correction, and viewport lookup
/// without rebuilding a growing prefix of block descriptors or offsets.
#[derive(Default)]
pub(crate) struct Flow {
    blocks: Vec<Arc<Block>>,
    heights: Vec<f32>,
    measured_at: Vec<Option<Pixels>>,
    sums: Vec<f32>,
    retained: Option<Arc<Mutex<FlowLayoutCache>>>,
}

impl Flow {
    pub(crate) fn for_completed_document(
        document: &MarkdownBlocks,
        style: &super::TextViewStyle,
    ) -> Self {
        let mut source = document.0.lock().unwrap();
        let content_size = style.heading_base_font_size;
        let code_line_height = style.code_block.text.line_height;
        // An older mounted flow may still publish measurements while the replacement parses.
        if source.layout.as_ref().is_some_and(|layout| {
            layout.content_size != content_size || layout.code_line_height != code_line_height
        }) {
            source.layout = None;
        }
        let layout = source.layout.get_or_insert_with(|| DocumentLayout {
            content_size,
            code_line_height,
            cache: Default::default(),
        });
        Self {
            retained: Some(layout.cache.clone()),
            ..Self::default()
        }
    }

    // Intrinsic layout can probe several widths. Keep the last heights as
    // estimates and only update them when prepaint knows the actual width.
    fn layout_height(&self) -> Pixels {
        px(self.prefix(self.blocks.len()))
    }

    fn prefix(&self, mut count: usize) -> f32 {
        let mut sum = 0.;
        while count > 0 {
            sum += self.sums[count - 1];
            count &= count - 1;
        }
        sum
    }
    fn push(&mut self, block: Block) {
        let count = self.blocks.len() + 1;
        let start = count & (count - 1);
        let cached = self
            .retained
            .as_ref()
            .and_then(|retained| retained.lock().unwrap().heights.get(&(count - 1)).copied());
        let height = cached.map_or_else(
            || block.node.estimated_height(&block.context.style),
            |measurement| measurement.height,
        );
        let sum = self.prefix(count - 1) - self.prefix(start) + height;
        self.blocks.push(Arc::new(block));
        self.heights.push(height);
        self.measured_at
            .push(cached.map(|measurement| measurement.width));
        self.sums.push(sum);
    }
    fn update(&mut self, index: usize, height: f32, width: Pixels) -> bool {
        let delta = height - self.heights[index];
        let changed = delta.abs() >= 0.5;
        if !changed && self.measured_at[index] == Some(width) {
            return false;
        }
        self.measured_at[index] = Some(width);
        if changed {
            self.heights[index] = height;
            let mut i = index + 1;
            while i <= self.sums.len() {
                self.sums[i - 1] += delta;
                i += i & i.wrapping_neg();
            }
        }
        if let Some(retained) = &self.retained {
            let mut cache = retained.lock().unwrap();
            cache.heights.insert(
                index,
                BlockMeasurement {
                    height: self.heights[index],
                    width,
                },
            );
            cache.total = self.layout_height().as_f32();
        }
        changed
    }
    fn at(&self, y: f32, count: usize) -> usize {
        let mut index = 0;
        let mut sum = 0.;
        let mut bit = count.checked_next_power_of_two().unwrap_or(0);
        while bit > 0 {
            let next = index + bit;
            if next <= count && sum + self.sums[next - 1] <= y {
                sum += self.sums[next - 1];
                index = next;
            }
            bit >>= 1;
        }
        index
    }
    fn parsed_blocks(content: ParsedContent) -> impl Iterator<Item = Block> {
        let context = Arc::new(content.node_cx);
        Arc::unwrap_or_clone(content.root_node).flow_fragments().into_iter().map(move |node| Block {
            node,
            context: context.clone(),
        })
    }

    pub(crate) fn append(&mut self, content: ParsedContent) {
        for block in Self::parsed_blocks(content) {
            self.push(block);
        }
    }

    pub(super) fn append_shared(flow: &Mutex<Self>, content: ParsedContent) {
        let blocks = Self::parsed_blocks(content);
        let mut flow = flow.lock().unwrap();
        for block in blocks {
            flow.push(block);
        }
    }

    pub(super) fn append_code(
        flow: &Mutex<Self>,
        code: StreamingCodeFragment,
        context: Arc<NodeContext>,
        theme: &crate::highlighter::HighlightTheme,
    ) {
        let node = FlowFragment::streamed_code(code, theme);
        flow.lock().unwrap().push(Block { node, context });
    }
}

/// A result may only draw the blocks published with its tail, even if the worker has appended more.
#[derive(Clone)]
pub(crate) struct FlowSnapshot {
    pub(crate) flow: Arc<Mutex<Flow>>,
    pub(crate) count: usize,
    pub(crate) layout_inline: bool,
}

impl FlowSnapshot {
    pub(crate) fn new(flow: &Arc<Mutex<Flow>>, compact_document: bool) -> Self {
        let count = flow.lock().unwrap().blocks.len();
        Self {
            count,
            flow: flow.clone(),
            layout_inline: compact_document && count <= 16,
        }
    }

    pub(crate) fn render_inline(
        &self,
        context: &NodeContext,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui::Div {
        let blocks = self.flow.lock().unwrap().blocks[..self.count].to_vec();
        let mut after_heading = false;
        div()
            .w_full()
            .min_w_0()
            .children(blocks.iter().enumerate().map(|(index, block)| {
                let element = block.render(index, after_heading, context, window, cx);
                after_heading = block.node.is_heading();
                element
            }))
    }

    pub(crate) fn selected_text(&self) -> String {
        self.flow.lock().unwrap().blocks[..self.count]
            .iter()
            .map(|block| block.node.selected_text())
            .collect()
    }
}

pub(crate) struct FlowElement {
    pub(crate) snapshot: FlowSnapshot,
    pub(crate) context: NodeContext,
    pub(crate) list_row: Option<FlowListRow>,
}

#[derive(Clone)]
pub(crate) struct FlowListRow {
    pub(crate) list: crate::scroll::TranscriptListState,
    pub(crate) index: usize,
    pub(crate) preserve_anchor: bool,
}

impl Element for FlowElement {
    type RequestLayoutState = ();
    type PrepaintState = (Vec<AnyElement>, Option<ContentMask<Pixels>>);
    fn id(&self) -> Option<ElementId> {
        Some("markdown-flow".into())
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
        let FlowSnapshot { flow, count, .. } = &self.snapshot;
        if self.list_row.is_some() {
            // Transcript rows have a definite width. Prepaint corrects the
            // reservation if layout at that width changes a block's height.
            let height = px(flow.lock().unwrap().prefix(*count));
            let style = Style {
                size: size(gpui::relative(1.).into(), height.into()),
                ..Style::default()
            };
            return (window.request_layout(style, [], cx), ());
        }
        let (flow, count) = (flow.clone(), *count);
        (
            window.request_measured_layout(Style::default(), move |known, available, _, _| {
                let width = known.width.unwrap_or(match available.width {
                    AvailableSpace::Definite(width) => width,
                    _ => px(640.),
                });
                size(width, px(flow.lock().unwrap().prefix(count)))
            }),
            (),
        )
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let mask = window.content_mask().bounds;
        let top = (mask.top() - bounds.top()).as_f32().max(0.);
        let bottom = (mask.bottom() - bounds.top()).as_f32();
        if bottom <= 0. || mask.top() >= bounds.bottom() {
            return Self::PrepaintState::default();
        }
        let FlowSnapshot { flow, count, .. } = &self.snapshot;
        let (anchor_index, anchor_origin) = {
            let flow = flow.lock().unwrap();
            let index = flow.at(top, *count);
            (index, flow.prefix(index))
        };
        let anchor_offset = top - anchor_origin;
        let anchored = top > 0.
            && self
                .list_row
                .as_ref()
                .is_some_and(|row| row.preserve_anchor);
        let mut index = if anchored {
            anchor_index.saturating_sub(2)
        } else {
            anchor_index
        };
        let mut measured_rows = Vec::new();
        let mut height_delta = 0.;
        let mut correction = 0.;
        while index < *count {
            let (block, prev_is_heading, offset) = {
                let flow = flow.lock().unwrap();
                let block = &flow.blocks[index];
                if index < anchor_index && flow.measured_at[index] == Some(bounds.size.width) {
                    index += 1;
                    continue;
                }
                let prev_is_heading = index > 0 && flow.blocks[index - 1].node.is_heading();
                (block.clone(), prev_is_heading, flow.prefix(index))
            };
            if index > anchor_index && offset > bottom + correction {
                break;
            }
            let mut element = block.render(index, prev_is_heading, &self.context, window, cx);
            let measured = element.layout_as_root(
                Size {
                    width: AvailableSpace::Definite(bounds.size.width),
                    height: AvailableSpace::MaxContent,
                },
                window,
                cx,
            );
            let mut flow = flow.lock().unwrap();
            let previous = flow.heights[index];
            flow.update(index, measured.height.as_f32().max(1.), bounds.size.width);
            let height = flow.heights[index];
            height_delta += height - previous;
            if anchored && index == anchor_index {
                let inset = if anchor_offset < height {
                    anchor_offset
                } else {
                    (height - 0.01).max(0.)
                };
                correction = (offset - anchor_origin) + (inset - anchor_offset);
            }
            if index >= anchor_index {
                measured_rows.push((offset, height, element));
            }
            index += 1;
        }
        if anchored && anchor_index == *count && height_delta != 0. {
            correction = flow.lock().unwrap().prefix(*count) - anchor_origin;
        }
        if height_delta != 0. || correction != 0. {
            if let Some(row) = &self.list_row {
                row.list
                    .record_flow_measurement(row.index, px(height_delta), px(correction));
            } else if height_delta != 0. {
                cx.notify(window.current_view());
            }
        }
        // The list has already placed siblings using this frame's height.
        // Never paint newly measured blocks outside that reservation.
        let height = bounds.size.height.as_f32();
        let bottom = bottom.min(height);
        measured_rows.retain_mut(|(offset, block_height, _)| {
            *offset -= correction;
            *offset < bottom && *offset + *block_height > top
        });
        let spills_above = mask.top() < bounds.top()
            && measured_rows
                .first()
                .is_some_and(|(offset, _, _)| *offset < 0.);
        let spills_below = mask.bottom() > bounds.bottom()
            && measured_rows
                .last()
                .is_some_and(|(offset, block_height, _)| *offset + *block_height > height);
        let clip = (spills_above || spills_below).then_some(ContentMask { bounds });
        let elements = window.with_content_mask(clip, |window| {
            measured_rows
                .into_iter()
                .map(|(offset, _, mut element)| {
                    element.prepaint_at(bounds.origin + point(px(0.), px(offset)), window, cx);
                    element
                })
                .collect()
        });
        (elements, clip)
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        (elements, clip): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_content_mask(*clip, |window| {
            for element in elements {
                element.paint(window, cx);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        highlighter::HighlightTheme,
        text::{TextViewStyle, format::markdown},
    };

    fn parsed(text: &str) -> ParsedContent {
        let mut context = NodeContext::default();
        let root_node = markdown::parse(
            text,
            &TextViewStyle::default(),
            &mut context,
            &HighlightTheme::default_light(),
        )
        .unwrap();
        ParsedContent {
            root_node: Arc::new(root_node),
            node_cx: context,
            flow: None,
            literal_tail: false,
            live_prefix: None,
        }
    }

    #[test]
    fn appended_blocks_keep_identity_and_height_index() {
        let mut flow = Flow::default();
        flow.append(parsed("first **bold** paragraph"));
        let first = flow.blocks[0].clone();
        flow.update(0, 91., px(500.));
        for index in 0..4_000 {
            flow.append(parsed(&format!("paragraph {index}")));
        }
        assert!(Arc::ptr_eq(&first, &flow.blocks[0]));
        assert_eq!(flow.heights[0], 91.);
        assert_eq!(flow.at(90., flow.blocks.len()), 0);
        assert_eq!(flow.at(91., flow.blocks.len()), 1);
        assert_eq!(flow.at(500., 1), 1);
        assert_eq!(flow.prefix(flow.blocks.len()), 91. + 4_000. * 32.);

        let document = MarkdownBlocks::default();
        let style = TextViewStyle::default();
        let mut original = Flow::for_completed_document(&document, &style);
        original.append(parsed("first\n\nsecond\n\nthird"));
        original.update(0, 91., px(500.));
        original.update(1, 12., px(500.));
        drop(original);
        assert_eq!(document.cached_height(), px(135.));

        let mut remounted = Flow::for_completed_document(&document, &style);
        remounted.append(parsed("first\n\nsecond\n\nthird"));
        assert_eq!(remounted.layout_height(), px(135.));
        assert_eq!(remounted.at(95., remounted.blocks.len()), 1);
        assert!(remounted.update(1, 24., px(350.)));
        assert_eq!(remounted.layout_height(), px(147.));
        assert_eq!(
            remounted.measured_at,
            [Some(px(500.)), Some(px(350.)), None]
        );

        let resized = style.code_block(gpui::StyleRefinement::default().line_height(px(32.)));
        let mut replacement = Flow::for_completed_document(&document, &resized);
        replacement.append(parsed("first\n\nsecond\n\nthird"));
        remounted.update(0, 200., px(500.));
        assert_eq!(replacement.measured_at, [None; 3]);
        assert_eq!(document.cached_height(), px(0.));
    }

    #[test]
    fn final_flow_shares_document_references_and_full_copy_source() {
        let document = MarkdownBlocks::default();
        document.push("[link][target] and note[^n]\n\n".into());
        document.push("[target]: https://example.com\n\n[^n]: **footnote**\n".into());
        let canonical = document.text();
        document.finish(canonical.clone().into());
        let mut flow = Flow::default();
        flow.append(parsed(&canonical));
        assert_eq!(document.copy_text(document.revision(), ""), canonical);
        assert!(flow.blocks.len() >= 3);
        for block in &flow.blocks {
            assert_eq!(
                block.context.link_refs.get("target").unwrap().url.as_str(),
                "https://example.com"
            );
        }
    }
}
