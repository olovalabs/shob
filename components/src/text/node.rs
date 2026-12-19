use std::{
    collections::HashMap,
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use gpui::{
    AnyElement, App, DefiniteLength, Div, Element, ElementId, FontStyle, FontWeight,
    HighlightStyle, Hsla, InteractiveElement as _, IntoElement, ListState, ObjectFit,
    ParentElement, ScrollHandle, SharedString, SharedUri, StatefulInteractiveElement, Styled, StyledImage as _,
    Window, div, img, prelude::FluentBuilder as _, px, relative,
};
use markdown::mdast;
use ropey::Rope;

use crate::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt, h_flex,
    button::{Button, ButtonVariants},
    highlighter::{HighlightTheme, SyntaxHighlighter},
    scroll::ScrollableElement as _,
    text::{
        CodeBlockActionsFn,
        inline::{Inline, InlineState},
    },
    tooltip::Tooltip,
    v_flex,
};

use super::{StreamingCode, StreamingCodeFragment, TextViewStyle, utils::list_item_prefix};

#[path = "node_flow.rs"]
mod flow_fragments;
pub(crate) use flow_fragments::FlowFragment;

fn is_shell_language(lang: Option<&str>) -> bool {
    let Some(lang) = lang else {
        return false;
    };
    matches!(
        lang.to_ascii_lowercase().as_str(),
        "bash" | "sh" | "shell" | "zsh" | "fish" | "console" | "terminal"
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkdownColors {
    pub text_base: Hsla,
    pub text_muted: Hsla,
    pub link: Hsla,
    pub border_base: Hsla,
    pub border_muted: Hsla,
    pub code_bg: Hsla,
    pub code_text: Hsla,
    pub code_header_text: Hsla,
    pub inline_code_bg: Hsla,
    pub shell_code_bg: Hsla,
    pub table_frame_bg: Hsla,
    pub table_header_text: Hsla,
    pub table_body_bg: Hsla,
    pub table_body_border: Hsla,
}

fn table_column_fractions(lengths: &[usize]) -> Vec<f32> {
    let largest = lengths.iter().copied().max().unwrap_or(5).clamp(5, 150);
    let minimum = (largest / 3).max(5);
    let total: usize = lengths
        .iter()
        .map(|length| (*length).clamp(minimum, 150))
        .sum();
    lengths
        .iter()
        .map(|length| (*length).clamp(minimum, 150) as f32 / total as f32)
        .collect()
}

#[cfg(test)]
mod table_width_tests {
    use super::table_column_fractions;

    #[test]
    fn columns_fit_available_width_even_with_long_cells() {
        let widths = table_column_fractions(&[5, 25, 300]);
        assert!((widths.iter().sum::<f32>() - 1.0).abs() < 0.0001);
        assert!(widths.iter().all(|width| *width > 0.0 && *width < 1.0));
        assert!(widths[0] >= widths[2] / 3.0);
        assert!(table_column_fractions(&[]).is_empty());
    }
}

#[allow(unused)]
#[derive(Debug, Default, Clone, PartialEq)]
pub struct LinkMark {
    pub url: SharedString,
    pub(crate) icon: Option<(&'static str, Hsla)>,

    pub identifier: Option<SharedString>,
    pub title: Option<SharedString>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct TextMark {
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub link: Option<LinkMark>,
}

impl TextMark {
    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    pub fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    pub fn strikethrough(mut self) -> Self {
        self.strikethrough = true;
        self
    }

    pub fn code(mut self) -> Self {
        self.code = true;
        self
    }

    pub fn link(mut self, link: impl Into<LinkMark>) -> Self {
        self.link = Some(link.into());
        self
    }
}

#[derive(Debug, Default, Copy, Clone, PartialEq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl From<Span> for ElementId {
    fn from(value: Span) -> Self {
        ElementId::Name(format!("md-{}:{}", value.start, value.end).into())
    }
}

#[allow(unused)]
#[derive(Debug, Default, Clone)]
pub struct ImageNode {
    pub url: SharedUri,
    pub(crate) local_path: Option<Arc<std::path::Path>>,
    pub(crate) media: Option<Arc<dyn super::FencedBlock>>,
    pub link: Option<LinkMark>,
    pub title: Option<SharedString>,
    pub alt: Option<SharedString>,
    pub width: Option<DefiniteLength>,
    pub height: Option<DefiniteLength>,
}

impl ImageNode {
    pub fn title(&self) -> String {
        self.title
            .clone()
            .unwrap_or_else(|| self.alt.clone().unwrap_or_default())
            .to_string()
    }
}

impl PartialEq for ImageNode {
    fn eq(&self, other: &Self) -> bool {
        self.url == other.url
            && self.local_path == other.local_path
            && self.link == other.link
            && self.title == other.title
            && self.alt == other.alt
            && self.width == other.width
            && self.height == other.height
    }
}

#[derive(Default, Clone, Debug)]
pub(crate) struct InlineNode {
    pub(crate) text: SharedString,
    pub(crate) image: Option<ImageNode>,

    pub(crate) marks: Vec<(Range<usize>, TextMark)>,

    state: Arc<Mutex<InlineState>>,
}

impl PartialEq for InlineNode {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text && self.image == other.image && self.marks == other.marks
    }
}

impl InlineNode {
    pub(crate) fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            image: None,
            marks: vec![],
            state: Arc::new(Mutex::new(InlineState::default())),
        }
    }

    pub(crate) fn image(image: ImageNode) -> Self {
        let mut this = Self::new("");
        this.image = Some(image);
        this
    }

    pub(crate) fn marks(mut self, marks: Vec<(Range<usize>, TextMark)>) -> Self {
        self.marks = marks;
        self
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Paragraph {
    pub(super) span: Option<Span>,
    pub(super) children: Vec<InlineNode>,

    pub(super) link_refs: HashMap<SharedString, SharedString>,

    pub(crate) state: Arc<Mutex<InlineState>>,
}

impl PartialEq for Paragraph {
    fn eq(&self, other: &Self) -> bool {
        self.span == other.span
            && self.children == other.children
            && self.link_refs == other.link_refs
    }
}

impl Paragraph {
    pub(crate) fn new(text: String) -> Self {
        Self {
            span: None,
            children: vec![InlineNode::new(&text)],
            link_refs: HashMap::new(),
            state: Arc::new(Mutex::new(InlineState::default())),
        }
    }

    pub(super) fn selected_text(&self) -> String {
        let mut text = String::new();

        for c in self.children.iter() {
            let state = c.state.lock().unwrap();
            if let Some(selection) = &state.selection {
                let part_text = state.text.clone();
                text.push_str(&part_text[selection.start..selection.end]);
            }
        }

        let state = self.state.lock().unwrap();
        if let Some(selection) = &state.selection {
            let all_text = state.text.clone();
            text.push_str(&all_text[selection.start..selection.end]);
        }

        text
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Table {
    pub children: Vec<TableRow>,
    pub column_aligns: Vec<ColumnumnAlign>,
    pub column_fractions: Option<Vec<f32>>,
    pub flow_edges: Option<(bool, bool)>,
    pub scroll_group: usize,
}

impl Default for Table {
    fn default() -> Self {
        static NEXT_GROUP: AtomicUsize = AtomicUsize::new(0);
        Self {
            children: Vec::new(),
            column_aligns: Vec::new(),
            column_fractions: None,
            flow_edges: None,
            scroll_group: NEXT_GROUP.fetch_add(1, Ordering::Relaxed),
        }
    }
}

impl Table {
    pub(crate) fn column_align(&self, index: usize) -> ColumnumnAlign {
        self.column_aligns.get(index).copied().unwrap_or_default()
    }
}

#[derive(Debug, Default, Copy, Clone, PartialEq)]
pub(crate) enum ColumnumnAlign {
    #[default]
    Left,
    Center,
    Right,
}

impl From<mdast::AlignKind> for ColumnumnAlign {
    fn from(value: mdast::AlignKind) -> Self {
        match value {
            mdast::AlignKind::None => ColumnumnAlign::Left,
            mdast::AlignKind::Left => ColumnumnAlign::Left,
            mdast::AlignKind::Center => ColumnumnAlign::Center,
            mdast::AlignKind::Right => ColumnumnAlign::Right,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct TableRow {
    pub children: Vec<TableCell>,
    pub header: bool,
    pub continues_in_next_fragment: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct TableCell {
    pub children: Paragraph,
    pub width: Option<DefiniteLength>,
}

impl Paragraph {
    pub(crate) fn take(&mut self) -> Paragraph {
        std::mem::replace(
            self,
            Paragraph {
                span: None,
                children: vec![],
                link_refs: Default::default(),
                state: Arc::new(Mutex::new(InlineState::default())),
            },
        )
    }

    pub(crate) fn is_image(&self) -> bool {
        false
    }

    pub(crate) fn set_span(&mut self, span: Span) {
        self.span = Some(span);
    }

    pub(crate) fn push_str(&mut self, text: &str) {
        self.children.push(
            InlineNode::new(text.to_string()).marks(vec![(0..text.len(), TextMark::default())]),
        );
    }

    pub(crate) fn push(&mut self, text: InlineNode) {
        self.children.push(text);
    }

    pub(crate) fn push_image(&mut self, image: ImageNode) {
        self.children.push(InlineNode::image(image));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.children.is_empty()
            || self
                .children
                .iter()
                .all(|node| node.text.is_empty() && node.image.is_none())
    }

    pub(crate) fn text_len(&self) -> usize {
        self.children
            .iter()
            .map(|node| node.text.len())
            .sum::<usize>()
    }

    pub(crate) fn merge(&mut self, other: Self) {
        self.children.extend(other.children);
    }
}

const CODE_LINE_HEIGHT: gpui::Pixels = px(20.0);
const CODE_HEADER_HEIGHT: gpui::Pixels = px(48.0);

fn code_action(
    id: &'static str,
    label: &'static str,
    icon: Icon,
    color: Hsla,
    action: impl Fn(&mut App) + Clone + 'static,
) -> impl IntoElement {
    let keyboard = action.clone();
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .tab_index(0)
        .cursor_pointer()
        .size(px(30.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .text_color(color)
        .hover(move |style| style.bg(color.opacity(0.1)))
        .focus_visible(move |style| style.bg(color.opacity(0.15)))
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .on_click(move |_, _, cx| action(cx))
        .on_key_down(move |event, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                keyboard(cx);
            }
        })
        .child(icon.size(px(16.)))
}

#[derive(Debug, Clone)]
pub struct CodeBlock {
    lang: Option<SharedString>,
    styles: Vec<(Range<usize>, HighlightStyle)>,
    state: Arc<Mutex<InlineState>>,
    copy_source: Option<CodeCopy>,
    wrap: Option<Arc<AtomicBool>>,
    flow_edges: Option<(bool, bool)>,
    fenced_block: Option<Arc<dyn super::FencedBlock>>,
}

#[derive(Debug, Clone)]
enum CodeCopy {
    Full(SharedString),
    Live(StreamingCode),
}

impl CodeCopy {
    fn text(&self) -> Option<String> {
        match self {
            Self::Full(text) => Some(text.to_string()),
            Self::Live(code) => code.copy(),
        }
    }
}

impl PartialEq for CodeBlock {
    fn eq(&self, other: &Self) -> bool {
        self.lang == other.lang
            && self.styles == other.styles
            && match (&self.fenced_block, &other.fenced_block) {
                (None, None) => true,
                (Some(left), Some(right)) => Arc::ptr_eq(left, right),
                _ => false,
            }
    }
}

impl CodeBlock {
    pub fn lang(&self) -> Option<SharedString> {
        self.lang.clone()
    }

    pub fn code(&self) -> SharedString {
        match &self.copy_source {
            Some(CodeCopy::Full(text)) => text.clone(),
            Some(CodeCopy::Live(code)) => code.copy().map(Into::into).unwrap_or_default(),
            None => self.state.lock().unwrap().text.clone(),
        }
    }

    pub(crate) fn new(
        code: SharedString,
        lang: Option<SharedString>,
        style: &TextViewStyle,
        highlight_theme: &HighlightTheme,
    ) -> Self {
        let fenced_block = style
            .fenced_block
            .zip(lang.as_deref())
            .and_then(|(parse, lang)| parse(lang, &code, style));
        let mut styles = vec![];
        if fenced_block.is_none() && let Some(lang) = &lang {
            let mut highlighter = SyntaxHighlighter::new(&lang);
            highlighter.update(None, &Rope::from_str(code.as_str()));
            styles = highlighter.styles(&(0..code.len()), highlight_theme);
        };

        let state = Arc::new(Mutex::new(InlineState::default()));
        state.lock().unwrap().set_text(code);

        Self {
            lang,
            styles,
            state,
            copy_source: None,
            wrap: (style.agent_markdown != super::AgentMarkdown::Off)
                .then(Arc::<AtomicBool>::default),
            flow_edges: None,
            fenced_block,
        }
    }

    pub(super) fn streamed(
        fragment: StreamingCodeFragment,
        highlight_theme: Option<&HighlightTheme>,
    ) -> Self {
        let display = fragment.display_text();
        let lang = fragment.code.language();
        let mut styles = Vec::new();
        if fragment.first && fragment.last
            && let (Some(lang), Some(theme)) = (&lang, highlight_theme)
        {
            let mut highlighter = SyntaxHighlighter::new(lang);
            highlighter.update(None, &Rope::from_str(&display));
            styles = highlighter.styles(&(0..display.len()), theme);
        }
        let mut state = InlineState::default();
        state.set_text(display);
        Self {
            lang,
            styles,
            state: Arc::new(Mutex::new(state)),
            wrap: Some(fragment.code.wrap()),
            copy_source: Some(CodeCopy::Live(fragment.code)),
            flow_edges: Some((fragment.first, fragment.last)),
            fenced_block: None,
        }
    }

    pub(super) fn selected_text(&self) -> String {
        let mut text = String::new();
        let state = self.state.lock().unwrap();
        if let Some(selection) = &state.selection {
            let part_text = state.text.clone();
            text.push_str(&part_text[selection.start..selection.end]);
        }
        text
    }

    fn render(
        &self,
        options: &NodeRenderOptions,
        node_cx: &NodeContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let style = &node_cx.style;
        if let Some(block) = &self.fenced_block {
            return div()
                .w_full()
                .min_w_0()
                .my(px(4.0))
                .id(("fenced-block", options.ix))
                .child(block.render(style, window, cx))
                .into_any_element();
        }
        let colors = node_cx.style.resolved_colors(cx);
        let is_shell = style.agent_markdown == super::AgentMarkdown::Off
            && is_shell_language(self.lang.as_deref());
        let (code_bg, border_color, text_color, code_styles) = if is_shell {
            (
                colors.shell_code_bg,
                colors.border_muted,
                colors.text_base,
                Vec::new(),
            )
        } else {
            (
                colors.code_bg,
                colors.border_base,
                colors.code_text,
                self.styles.clone(),
            )
        };
        let wrap = self
            .wrap
            .as_ref()
            .is_some_and(|wrap| wrap.load(Ordering::Relaxed));
        let is_first_fragment = self.flow_edges.is_none_or(|(first, _)| first);
        let is_last_fragment = self.flow_edges.is_none_or(|(_, last)| last);
        let view = window.current_view();
        let header_ink = colors.code_header_text;
        let header = self
            .wrap
            .as_ref()
            .filter(|_| is_first_fragment)
            .map(|state| {
                let state = state.clone();
                let copy = self.copy_source.clone().unwrap_or_else(|| {
                    CodeCopy::Full(self.state.lock().unwrap().text.clone())
                });
                let can_copy = !matches!(&copy, CodeCopy::Live(code) if !code.can_copy());
                let language = match &self.lang {
                    Some(lang) if !matches!(lang.as_str(), "" | "text" | "txt" | "plaintext" | "plain") => lang.clone(),
                    _ => "Plain text".into(),
                };
                h_flex()
                    .w_full()
                    .min_w_0()
                    .h(CODE_HEADER_HEIGHT)
                    .pl(px(20.))
                    .pr(px(12.))
                    .gap(px(6.))
                    .font_family(cx.theme().font_family.clone())
                    .text_size(px(13.))
                    .text_color(header_ink)
                    .border_b(px(0.5))
                    .border_color(colors.table_body_border)
                    .child(Icon::default().path("icons/code-brackets.svg").size(px(18.)))
                    .child(div().flex_1().min_w_0().truncate().child(language))
                    .child(
                        div()
                            .debug_selector(move || {
                                if wrap {
                                    "chat-code-unwrap".into()
                                } else {
                                    "chat-code-wrap".into()
                                }
                            })
                            .child(
                                code_action(
                                    "code-wrap",
                                    if wrap { "Unwrap lines" } else { "Wrap lines" },
                                    Icon::default().path("icons/wrap-lines.svg"),
                                    if wrap { colors.link } else { header_ink },
                                    move |cx| {
                                        state.fetch_xor(true, Ordering::Relaxed);
                                        cx.notify(view);
                                    },
                                ),
                            ),
                    )
                    .when(can_copy, |header| {
                        header.child(
                            div().debug_selector(|| "chat-code-copy".into()).child(
                                code_action("code-copy", "Copy code", Icon::default().path("icons/chat-copy.svg"), header_ink, move |cx| {
                                    if let Some(text) = copy.text() {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                                    }
                                }),
                            ),
                        )
                    })
            });

        div()
            .w_full()
            .min_w_0()
            .when(
                is_first_fragment
                    && !options.is_first
                    && !options.after_heading
                    && !options.in_list,
                |this| this.pt(px(if self.wrap.is_some() { 8. } else { 12. })),
            )
            .when(
                is_last_fragment && !options.is_last && !options.in_list,
                |this| this.pb(px(12.)),
            )
            .child(
                div()
                    .id(("codeblock", options.ix))
                    .w_full()
                    .min_w_0()
                    .when(self.wrap.is_none(), |block| {
                        block.p(px(12.)).overflow_x_scroll().restrict_scroll_to_axis()
                    })
                    .rounded(px(if self.wrap.is_some() { 20. } else { 6. }))
                    .border(px(0.5))
                    .border_color(border_color)
                    .bg(code_bg)
                    .text_color(text_color)
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(if self.wrap.is_some() { 12. } else { 13. }))
                    .line_height(CODE_LINE_HEIGHT)
                    .relative()
                    .refine_style(&style.code_block)
                    .when(
                        self.flow_edges.is_some_and(|(first, _)| !first),
                        |mut this| {
                            this.style().padding.top = Some(px(0.).into());
                            this.style().border_widths.top = Some(px(0.).into());
                            this.style().corner_radii.top_left = Some(px(0.).into());
                            this.style().corner_radii.top_right = Some(px(0.).into());
                            this
                        },
                    )
                    .when(
                        self.flow_edges.is_some_and(|(_, last)| !last),
                        |mut this| {
                            this.style().padding.bottom = Some(px(0.).into());
                            this.style().border_widths.bottom = Some(px(0.).into());
                            this.style().corner_radii.bottom_left = Some(px(0.).into());
                            this.style().corner_radii.bottom_right = Some(px(0.).into());
                            this
                        },
                    )
                    .when_some(
                        node_cx
                            .code_block_actions
                            .clone()
                            .filter(|_| is_first_fragment && self.wrap.is_none()),
                        |this, actions| {
                            this.child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .mb(px(8.))
                                    .child(actions(&self, window, cx)),
                            )
                        },
                    )
                    .children(header)
                    .child(
                        div()
                            .id("code-body")
                            .w_full()
                            .min_w_0()
                            .when(self.wrap.is_some(), |body| {
                                body.px(px(20.))
                                    .when(is_last_fragment, |body| body.pb(px(12.)))
                                    .when(!wrap, |body| body.overflow_x_scroll().restrict_scroll_to_axis())
                            })
                            .when(!wrap, |body| body.whitespace_nowrap())
                            .child(Inline::new("code", self.state.clone(), vec![], code_styles)),
                    ),
            )
            .into_any_element()
    }
}

#[derive(Default, Clone)]
pub(crate) struct NodeContext {
    pub(crate) link_refs: Arc<HashMap<SharedString, LinkMark>>,
    pub(crate) style: TextViewStyle,
    pub(crate) code_block_actions: Option<Arc<CodeBlockActionsFn>>,
    pub(crate) inside_details: bool,
    pub(crate) next_media: usize,
}

impl NodeContext {
    pub(super) fn add_ref(&mut self, identifier: SharedString, link: LinkMark) {
        Arc::make_mut(&mut self.link_refs)
            .entry(identifier)
            .or_insert(link);
    }
}

impl PartialEq for NodeContext {
    fn eq(&self, other: &Self) -> bool {
        self.link_refs == other.link_refs && self.style == other.style
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AlertKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl AlertKind {
    pub(crate) fn from_marker(marker: &str) -> Option<Self> {
        match marker.to_ascii_uppercase().as_str() {
            "[!NOTE]" => Some(Self::Note),
            "[!TIP]" => Some(Self::Tip),
            "[!IMPORTANT]" => Some(Self::Important),
            "[!WARNING]" => Some(Self::Warning),
            "[!CAUTION]" => Some(Self::Caution),
            _ => None,
        }
    }

    fn appearance(self, cx: &App) -> (&'static str, Hsla, IconName) {
        let theme = cx.theme();
        match self {
            Self::Note => ("Note", theme.info, IconName::Info),
            Self::Tip => ("Tip", theme.success, IconName::Info),
            Self::Important => ("Important", theme.primary, IconName::Info),
            Self::Warning => ("Warning", theme.warning, IconName::TriangleAlert),
            Self::Caution => ("Caution", theme.danger, IconName::TriangleAlert),
        }
    }

    fn heading(self, cx: &App) -> Div {
        let (label, color, icon) = self.appearance(cx);
        h_flex()
            .debug_selector(|| "chat-markdown-alert".into())
            .gap(px(6.))
            .pb(px(4.))
            .text_color(color)
            .font_weight(FontWeight::SEMIBOLD)
            .child(Icon::new(icon).size(px(15.)))
            .child(label)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Node {
    Root {
        children: Vec<Node>,
    },
    Paragraph(Paragraph),
    Heading {
        level: u8,
        children: Paragraph,
    },
    Blockquote {
        children: Vec<Node>,
        alert: Option<AlertKind>,
    },
    List {
        children: Vec<Node>,
        ordered: bool,
        start: usize,
    },
    ListItem {
        children: Vec<Node>,
        spread: bool,

        checked: Option<bool>,
    },
    CodeBlock(CodeBlock),
    Details {
        id: usize,
        title: SharedString,
        body: Box<Node>,
        open: bool,
    },
    Math {
        source: SharedString,
        formula: super::format::agent_math::Formula,
    },
    Table(Table),
    Break {
        html: bool,
    },
    Divider,

    Definition {
        identifier: SharedString,
        url: SharedString,
        title: Option<SharedString>,
    },
    Unknown,
}

impl Node {
    pub(super) fn is_list_item(&self) -> bool {
        matches!(self, Self::ListItem { .. })
    }

    pub(super) fn is_break(&self) -> bool {
        matches!(self, Self::Break { .. })
    }

    pub(super) fn compact(self) -> Node {
        match self {
            Self::Root { mut children } if children.len() == 1 => children.remove(0).compact(),
            _ => self,
        }
    }

    pub(super) fn selected_text(&self) -> String {
        let mut text = String::new();
        match self {
            Node::Root { children } => {
                let mut block_text = String::new();
                for c in children.iter() {
                    block_text.push_str(&c.selected_text());
                }
                if !block_text.is_empty() {
                    text.push_str(&block_text);
                    text.push('\n');
                }
            }
            Node::Paragraph(paragraph) => {
                let mut block_text = String::new();
                block_text.push_str(&paragraph.selected_text());
                if !block_text.is_empty() {
                    text.push_str(&block_text);
                    text.push('\n');
                }
            }
            Node::Heading { children, .. } => {
                let mut block_text = String::new();
                block_text.push_str(&children.selected_text());
                if !block_text.is_empty() {
                    text.push_str(&block_text);
                    text.push('\n');
                }
            }
            Node::List { children, .. } => {
                for c in children.iter() {
                    text.push_str(&c.selected_text());
                }
            }
            Node::ListItem { children, .. } => {
                for c in children.iter() {
                    text.push_str(&c.selected_text());
                }
            }
            Node::Blockquote { children, .. } => {
                let mut block_text = String::new();
                for c in children.iter() {
                    block_text.push_str(&c.selected_text());
                }

                if !block_text.is_empty() {
                    text.push_str(&block_text);
                    text.push('\n');
                }
            }
            Node::Table(table) => {
                let mut block_text = String::new();
                for row in table.children.iter() {
                    let mut row_texts = vec![];
                    for cell in row.children.iter() {
                        row_texts.push(cell.children.selected_text());
                    }
                    if !row_texts.is_empty() {
                        block_text.push_str(&row_texts.join(" "));
                        block_text.push('\n');
                    }
                }

                if !block_text.is_empty() {
                    text.push_str(&block_text);
                    text.push('\n');
                }
            }
            Node::CodeBlock(code_block) => {
                let block_text = code_block.selected_text();
                if !block_text.is_empty() {
                    text.push_str(&block_text);
                    text.push('\n');
                }
            }
            Node::Details { body, .. } => text.push_str(&body.selected_text()),
            Node::Definition { .. }
            | Node::Break { .. }
            | Node::Divider
            | Node::Math { .. }
            | Node::Unknown => {}
        }

        text
    }
}

pub(crate) fn local_markdown_target(target: &str, base: &std::path::Path) -> Option<url::Url> {
    if target.is_empty() || target.starts_with('#') {
        return None;
    }
    if let Ok(url) = url::Url::parse(target) {
        if url.scheme() == "file" {
            return Some(url);
        }
        if !std::path::Path::new(target).is_absolute() {
            return None;
        }
        return url::Url::from_file_path(target).ok();
    }
    let url = url::Url::from_directory_path(base)
        .ok()?
        .join(target)
        .ok()?;
    (url.scheme() == "file").then_some(url)
}

impl Paragraph {
    fn single_plain_text(&self) -> Option<&SharedString> {
        let [node] = self.children.as_slice() else {
            return None;
        };
        if node.text.is_empty() || node.image.is_some() {
            return None;
        }
        // The Markdown parser records an explicit default mark for ordinary prose.
        // A single full-range default mark produces exactly one inherited text run.
        match node.marks.as_slice() {
            [] => Some(&node.text),
            [(range, mark)] if *range == (0..node.text.len()) && *mark == TextMark::default() => {
                Some(&node.text)
            }
            _ => None,
        }
    }

    fn render(&self, node_cx: &NodeContext, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut container = div().id(self.span.unwrap_or_default());
        let children = &self.children;
        let agent_context = node_cx.style.agent_context.as_ref();
        let agent_pane = agent_context.map(|context| context.pane_id);
        if let Some(text) = self.single_plain_text() {
            self.state.lock().unwrap().set_text(text.clone());
            // The rich loop appends this final inline after visiting its one child.
            return container.child(
                Inline::new(1, self.state.clone(), Vec::new(), Vec::new()).agent_pane(agent_pane),
            );
        }
        let colors = node_cx.style.resolved_colors(cx);

        let mut child_nodes: Vec<AnyElement> = vec![];

        let mut text = String::new();
        let mut highlights: Vec<(Range<usize>, HighlightStyle)> = vec![];
        let mut links: Vec<(Range<usize>, LinkMark)> = vec![];
        let mut code_ranges = Vec::new();
        let agent = node_cx.style.agent_markdown != super::AgentMarkdown::Off;
        let mut offset = 0;

        let mut ix = 0;
        for inline_node in children {
            let text_len = inline_node.text.len();
            text.push_str(&inline_node.text);

            if let Some(image) = &inline_node.image {
                if text.len() > 0 {
                    inline_node
                        .state
                        .lock()
                        .unwrap()
                        .set_text(std::mem::take(&mut text).into());
                    child_nodes.push(
                        Inline::new(
                            ix,
                            inline_node.state.clone(),
                            std::mem::take(&mut links),
                            gpui::combine_highlights(std::mem::take(&mut highlights), []).collect(),
                        )
                        .agent_pane(agent_pane)
                        .code_ranges(
                            std::mem::take(&mut code_ranges),
                            colors.inline_code_bg,
                        )
                        .into_any_element(),
                    );
                }
                if let Some(media) = &image.media {
                    child_nodes.push(media.render(&node_cx.style, window, cx));
                    offset = 0;
                    ix += 1;
                    continue;
                }
                let target = image
                    .link
                    .as_ref()
                    .map(|link| {
                        link.identifier
                            .as_ref()
                            .and_then(|id| node_cx.link_refs.get(id))
                            .unwrap_or(link)
                            .url
                            .clone()
                    })
                    .or_else(|| agent_context.map(|_| SharedString::from(image.url.to_string())));
                let preview_image = image.link.is_none();
                let source = image.local_path.clone().map_or_else(
                    || gpui::ImageSource::from(image.url.clone()),
                    gpui::ImageSource::from,
                );
                let title = image.title();
                child_nodes.push(
                    img(source)
                        .id(ix)
                        .object_fit(ObjectFit::Contain)
                        .max_w(relative(1.))
                        .when(agent_context.is_some(), |image| image.max_h(px(480.)))
                        .when_some(image.width, |this, width| this.w(width))
                        .when_some(target, |this, target| {
                            this.cursor_pointer()
                                .tooltip(move |window, cx| {
                                    Tooltip::new(title.clone()).build(window, cx)
                                })
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    super::open_link(
                                        &target,
                                        agent_pane,
                                        preview_image,
                                        window,
                                        cx,
                                    );
                                })
                        })
                        .into_any_element(),
                );

                text.clear();
                links.clear();
                highlights.clear();
                code_ranges.clear();
                offset = 0;
            } else {
                let mut node_highlights = vec![];
                for (range, style) in &inline_node.marks {
                    let inner_range = (offset + range.start)..(offset + range.end);

                    let mut highlight = HighlightStyle::default();
                    if style.bold {
                        highlight.font_weight = Some(FontWeight::BOLD);
                    }
                    if style.italic {
                        highlight.font_style = Some(FontStyle::Italic);
                    }
                    if style.strikethrough {
                        highlight.strikethrough = Some(gpui::StrikethroughStyle {
                            thickness: gpui::px(1.),
                            ..Default::default()
                        });
                    }
                    if style.code {
                        code_ranges.push(inner_range.clone());
                        if style.link.is_none() {
                            highlight.color = Some(colors.text_base);
                        }
                        let code = &node_cx.style.code_block.text;
                        if !style.bold {
                            highlight.font_weight = Some(if agent {
                                code.font_weight.unwrap_or(FontWeight::MEDIUM)
                            } else {
                                FontWeight::MEDIUM
                            });
                        }
                        if agent && !style.italic {
                            highlight.font_style = code.font_style;
                        }
                    }

                    if let Some(mut link_mark) = style.link.clone() {
                        highlight.color = Some(colors.link);
                        highlight.underline = None;

                        if let Some(identifier) = link_mark.identifier.as_ref() {
                            if let Some(mark) = node_cx.link_refs.get(identifier) {
                                link_mark = mark.clone();
                            }
                        }

                        if let Some((previous, link)) = links.last_mut()
                            && previous.end == inner_range.start
                            && *link == link_mark
                        {
                            previous.end = inner_range.end;
                        } else {
                            links.push((inner_range.clone(), link_mark));
                        }
                    }

                    node_highlights.push((inner_range, highlight));
                }

                highlights.extend(node_highlights);
                offset += text_len;
            }
            ix += 1;
        }

        if text.len() > 0 {
            // GPUI shapes all runs on a line at one size. Mixed runs keep the paragraph size.
            if agent && child_nodes.is_empty()
                && matches!(code_ranges.as_slice(), [range] if range.start == 0 && range.end == text.len())
            {
                container = container.refine_style(&node_cx.style.code_block);
            }
            self.state.lock().unwrap().set_text(text.into());
            child_nodes.push(
                Inline::new(
                    ix,
                    self.state.clone(),
                    links,
                    gpui::combine_highlights(highlights, []).collect(),
                )
                .agent_pane(agent_pane)
                .code_ranges(code_ranges, colors.inline_code_bg)
                .into_any_element(),
            );
        }

        if self.is_gallery() {
            let mut cells = child_nodes.into_iter();
            let mut grid = container.flex().flex_col().gap(px(8.));
            while let Some(cell) = cells.next() {
                grid = grid.child(
                    div()
                        .w_full()
                        .flex()
                        .gap(px(8.))
                        .child(cell)
                        .children(cells.next()),
                );
            }
            grid
        } else {
            container.children(child_nodes)
        }
    }

    fn is_gallery(&self) -> bool {
        !self.children.is_empty()
            && self
                .children
                .iter()
                .all(|c| c.image.as_ref().is_some_and(|i| i.media.is_some()))
    }
}

#[cfg(test)]
mod paragraph_render_tests {
    use super::*;
    use crate::text::format::markdown;

    #[test]
    fn only_single_plain_paragraphs_skip_highlight_preparation() {
        let parse = |source| {
            let style = TextViewStyle::default();
            let mut cx = NodeContext::default();
            let Node::Root { mut children } =
                markdown::parse(source, &style, &mut cx, &style.highlight_theme).unwrap()
            else {
                panic!("expected a Markdown document");
            };
            let Node::Paragraph(paragraph) = children.remove(0) else {
                panic!("expected a Markdown paragraph");
            };
            paragraph
        };

        let text = "Plain prose: বাংলা";
        assert_eq!(parse(text).single_plain_text().unwrap().as_str(), text);
        assert_eq!(
            Paragraph::new(text.into())
                .single_plain_text()
                .unwrap()
                .as_str(),
            text
        );
        for rich in [
            "**bold**",
            "*italic*",
            "~~strike~~",
            "`code`",
            "[link](https://example.com)",
            "![image](image.png)",
            "plain **and bold**",
        ] {
            assert!(parse(rich).single_plain_text().is_none(), "{rich}");
        }
        assert!(Paragraph::default().single_plain_text().is_none());
        assert!(Paragraph::new(String::new()).single_plain_text().is_none());
    }
}

#[derive(Default, Clone, Copy)]
struct NodeRenderOptions {
    /// Index of this block among its siblings; used to keep element IDs unique.
    ix: usize,
    in_list: bool,
    ordered: bool,
    depth: usize,
    is_first: bool,
    is_last: bool,
    after_heading: bool,
}

impl NodeRenderOptions {
    fn is_last(mut self, is_last: bool) -> Self {
        self.is_last = is_last;
        self
    }
}

impl Paragraph {
    fn to_markdown(&self) -> String {
        let mut text = self
            .children
            .iter()
            .map(|text_node| {
                let mut text = text_node.text.to_string();
                for (range, style) in &text_node.marks {
                    if style.bold {
                        text = format!("**{}**", &text_node.text[range.clone()]);
                    }
                    if style.italic {
                        text = format!("*{}*", &text_node.text[range.clone()]);
                    }
                    if style.strikethrough {
                        text = format!("~~{}~~", &text_node.text[range.clone()]);
                    }
                    if style.code {
                        text = format!("`{}`", &text_node.text[range.clone()]);
                    }
                    if let Some(link) = &style.link {
                        text = format!("[{}]({})", &text_node.text[range.clone()], link.url);
                    }
                }

                if let Some(image) = &text_node.image {
                    let alt = image.alt.clone().unwrap_or_default();
                    let title = image
                        .title
                        .clone()
                        .map_or(String::new(), |t| format!(" \"{}\"", t));
                    text.push_str(&format!("![{}]({}{})", alt, image.url, title))
                }

                text
            })
            .collect::<Vec<_>>()
            .join("");

        text.push_str("\n\n");
        text
    }
}

impl Node {
    #[allow(dead_code)]
    pub(crate) fn to_markdown(&self) -> String {
        match self {
            Node::Root { children } => children
                .iter()
                .map(|child| child.to_markdown())
                .collect::<Vec<_>>()
                .join("\n\n"),
            Node::Paragraph(paragraph) => paragraph.to_markdown(),
            Node::Heading { level, children } => {
                let hashes = "#".repeat(*level as usize);
                format!("{} {}", hashes, children.to_markdown())
            }
            Node::Blockquote { children, .. } => {
                let content = children
                    .iter()
                    .map(|child| child.to_markdown())
                    .collect::<Vec<_>>()
                    .join("\n\n");

                content
                    .lines()
                    .map(|line| format!("> {}", line))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            Node::List {
                children,
                ordered,
                start,
            } => children
                .iter()
                .enumerate()
                .map(|(i, child)| {
                    let prefix = if *ordered {
                        format!("{}. ", i + start)
                    } else {
                        "- ".to_string()
                    };
                    format!("{}{}", prefix, child.to_markdown())
                })
                .collect::<Vec<_>>()
                .join("\n"),
            Node::ListItem {
                children, checked, ..
            } => {
                let checkbox = if let Some(checked) = checked {
                    if *checked { "[x] " } else { "[ ] " }
                } else {
                    ""
                };
                format!(
                    "{}{}",
                    checkbox,
                    children
                        .iter()
                        .map(|child| child.to_markdown())
                        .collect::<Vec<_>>()
                        .join("\n")
                )
            }
            Node::CodeBlock(code_block) => {
                format!(
                    "```{}\n{}\n```",
                    code_block.lang.clone().unwrap_or_default(),
                    code_block.code()
                )
            }
            Node::Table(table) => {
                let header = table
                    .children
                    .first()
                    .map(|row| {
                        row.children
                            .iter()
                            .map(|cell| cell.children.to_markdown())
                            .collect::<Vec<_>>()
                            .join(" | ")
                    })
                    .unwrap_or_default();
                let alignments = table
                    .column_aligns
                    .iter()
                    .map(|align| {
                        match align {
                            ColumnumnAlign::Left => ":--",
                            ColumnumnAlign::Center => ":-:",
                            ColumnumnAlign::Right => "--:",
                        }
                        .to_string()
                    })
                    .collect::<Vec<_>>()
                    .join(" | ");
                let rows = table
                    .children
                    .iter()
                    .skip(1)
                    .map(|row| {
                        row.children
                            .iter()
                            .map(|cell| cell.children.to_markdown())
                            .collect::<Vec<_>>()
                            .join(" | ")
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                format!("{}\n{}\n{}", header, alignments, rows)
            }
            Node::Break { html } => {
                if *html {
                    "<br>".to_string()
                } else {
                    "\n".to_string()
                }
            }
            Node::Divider => "---".to_string(),
            Node::Details { title, body, open, .. } => {
                let flag = if *open { " open" } else { "" };
                format!("<details{flag}>\n<summary>{title}</summary>\n\n{}\n</details>", body.to_markdown())
            }
            Node::Math { source, .. } => format!("$$\n{source}\n$$"),
            Node::Definition {
                identifier,
                url,
                title,
            } => {
                if let Some(title) = title {
                    format!("[{}]: {} \"{}\"", identifier, url, title)
                } else {
                    format!("[{}]: {}", identifier, url)
                }
            }
            Node::Unknown => "".to_string(),
        }
        .trim()
        .to_string()
    }
}

impl Node {
    fn list_marker_width(index: usize, ordered: bool, checked: Option<bool>, style: &TextViewStyle) -> gpui::Pixels {
        let agent = style.agent_markdown != super::AgentMarkdown::Off;
        let scale = if agent { style.heading_base_font_size.as_f32() / 14. } else { 1. };
        px(if checked.is_some() {
            21.
        } else if ordered {
            let indent = if agent { 20. } else { 16. };
            (indent + 8. * (index.checked_ilog10().unwrap_or(0) + 1) as f32) * scale
        } else {
            17. * scale
        })
    }

    fn render_list_item_row(
        content: AnyElement,
        ix: usize,
        options: NodeRenderOptions,
        checked: Option<bool>,
        node_cx: &NodeContext,
        cx: &mut App,
    ) -> Div {
        let colors = node_cx.style.resolved_colors(cx);
        let prefix = list_item_prefix(ix, options.ordered, options.depth);
        let agent = node_cx.style.agent_markdown != super::AgentMarkdown::Off;
        let width = Self::list_marker_width(ix, options.ordered, checked, &node_cx.style);
        h_flex()
            .w_full()
            .flex_1()
            .min_w_0()
            .relative()
            .items_start()
            .content_start()
            .child(div().w(width).flex_shrink_0().text_color(colors.text_muted).child(
                if let Some(checked) = checked {
                    div().debug_selector(move || format!("markdown-task-{checked}"))
                        .flex().mt(if agent {
                            node_cx.style.heading_base_font_size * (23. / 28.) - px(7.)
                        } else { px(5.) }).size(px(14.)).items_center().justify_center()
                        .rounded(px(3.)).border_1().border_color(cx.theme().primary)
                        .text_color(cx.theme().primary_foreground)
                        .when(checked, |this| this.bg(cx.theme().primary)
                            .child(Icon::new(IconName::Check).size_2()))
                } else {
                    div().debug_selector(move || if options.ordered { format!("markdown-list-{ix}") } else { "markdown-list-bullet".into() })
                        .when(agent, |marker| marker.text_color(colors.text_base))
                        .when(agent && options.ordered, |marker| marker.pr(px(5.)).text_right().font_weight(FontWeight::BOLD))
                        .whitespace_nowrap().child(prefix)
                }
            ))
            .child(div().flex_1().min_w_0().overflow_hidden().child(content))
    }

    fn render_list_item(
        item: &Node,
        ix: usize,
        options: NodeRenderOptions,
        node_cx: &NodeContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        match item {
            Node::ListItem {
                children,
                spread,
                checked,
            } => {
                let body = v_flex().w_full().min_w_0().gap(px(if *spread { 8. } else { 2. }))
                    .children(children.iter().enumerate().map(|(child_ix, child)| child.render_block(
                        NodeRenderOptions {
                            ix: child_ix,
                            depth: options.depth + 1,
                            is_first: child_ix == 0,
                            is_last: true,
                            in_list: true,
                            ..options
                        },
                        node_cx,
                        window,
                        cx,
                    )));
                Self::render_list_item_row(body.into_any_element(), ix, options, *checked, node_cx, cx)
                    .id(("li", options.ix))
                    .into_any_element()
            },
            _ => div().into_any_element(),
        }
    }

    fn render_table(
        item: &Node,
        options: &NodeRenderOptions,
        node_cx: &NodeContext,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        const MIN_COLUMN: f32 = 96.0;
        match item {
            Node::Table(table) => {
                let computed;
                let column_fractions = if let Some(fractions) = table.column_fractions.as_deref() {
                    fractions
                } else {
                    let mut lengths = Vec::new();
                    for row in &table.children {
                        for (index, cell) in row.children.iter().enumerate() {
                            if lengths.len() <= index {
                                lengths.push(5);
                            }
                            lengths[index] = lengths[index].max(cell.children.text_len());
                        }
                    }
                    computed = table_column_fractions(&lengths);
                    &computed
                };
                let agent = node_cx.style.agent_markdown != super::AgentMarkdown::Off;
                let compact_columns = column_fractions.len() <= 5;
                let column_min = |index| {
                    if compact_columns && table.column_align(index) == ColumnumnAlign::Right {
                        px(90.)
                    } else {
                        px(MIN_COLUMN)
                    }
                };
                let min_table_width = (0..column_fractions.len()).map(column_min).sum::<gpui::Pixels>() + px(1.);
                let colors = node_cx.style.resolved_colors(cx);
                let is_first_fragment = table.flow_edges.is_none_or(|(first, _)| first);
                let is_last_fragment = table.flow_edges.is_none_or(|(_, last)| last);
                let render_row_cells = |row_ix: usize,
                                        row: &TableRow,
                                        is_body_last: bool,
                                        is_header: bool,
                                        window: &mut Window,
                                        cx: &mut App| {
                    div()
                        .id(("row", row_ix))
                        .w_full()
                        .min_w_0()
                        .when(!row.continues_in_next_fragment && (is_header || !is_body_last || !is_last_fragment), |this| {
                            this.border_b(px(0.5)).border_color(colors.table_body_border)
                        })
                        .flex()
                        .flex_row()
                        .when(!agent, |row| row.text_size(px(13.)).line_height(px(16.)).font_weight(FontWeight::NORMAL))
                        .when(is_header, |this| {
                            this.text_color(colors.table_header_text)
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(!is_header, |this| this.text_color(colors.text_base))
                        .children({
                            let mut cells = Vec::with_capacity(column_fractions.len());
                            for (ix, weight) in column_fractions.iter().copied().enumerate() {
                                let align = table.column_align(ix);

                                cells.push(
                                    div()
                                        .id(("cell", ix))
                                        .debug_selector(move || if is_header {
                                            format!("markdown-table-header-{ix}")
                                        } else {
                                            format!("markdown-table-column-{ix}")
                                        })
                                        .flex()
                                        .flex_col()
                                        .min_w(column_min(ix))
                                        .flex_basis(column_min(ix))
                                        .flex_grow(weight)
                                        .flex_shrink_0()
                                        .overflow_hidden()
                                        .whitespace_normal()
                                        .when(align == ColumnumnAlign::Center, |this| this.text_center())
                                        .when(align == ColumnumnAlign::Right, |this| this.text_right())
                                        .px(px(if compact_columns { 9. } else { 12. }))
                                        .py(px(if compact_columns || is_header { 8. } else { 10. }))
                                        .children(row.children.get(ix).map(|cell| cell.children.render(node_cx, window, cx))),
                                )
                            }
                            cells
                        })
                };

                let header_rows: Vec<(usize, &TableRow)> = table
                    .children
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.header)
                    .collect();
                let body_rows: Vec<(usize, &TableRow)> = table
                    .children
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| !row.header)
                    .collect();

                // Every virtualized row of this table shares one horizontal offset.
                let scroll = window.use_keyed_state(("markdown-table", table.scroll_group), cx, |_, _| ScrollHandle::new());
                let scroll = scroll.read(cx).clone();
                let view = window.current_view();
                let content = div()
                    .id("table")
                    .w_full()
                    .min_w(min_table_width)
                    .flex_shrink_0()
                    .bg(colors.table_frame_bg)
                    .border(px(0.5))
                    .border_color(colors.border_muted)
                    .rounded(px(6.))
                    .when(!is_first_fragment, |mut this| {
                        this.style().border_widths.top = Some(px(0.).into());
                        this.style().corner_radii.top_left = Some(px(0.).into());
                        this.style().corner_radii.top_right = Some(px(0.).into());
                        this
                    })
                    .when(!is_last_fragment, |mut this| {
                        this.style().border_widths.bottom = Some(px(0.).into());
                        this.style().corner_radii.bottom_left = Some(px(0.).into());
                        this.style().corner_radii.bottom_right = Some(px(0.).into());
                        this
                    })
                    .children(header_rows.into_iter().map(|(row_ix, row)| {
                        render_row_cells(row_ix, row, false, true, window, cx)
                    }))
                    .when(!body_rows.is_empty(), |this| {
                        let body_len = body_rows.len();
                        this.child(
                            div().w_full().min_w_0().bg(colors.table_body_bg).children(
                                body_rows.into_iter().enumerate().map(|(body_ix, (row_ix, row))| {
                                    render_row_cells(row_ix, row, body_ix + 1 == body_len, false, window, cx)
                                }),
                            ),
                        )
                    });
                div()
                    .min_w_0()
                    .when(
                        is_first_fragment && !options.is_first && !options.after_heading && !options.in_list,
                        |this| this.pt(px(16.)),
                    )
                    .when(is_last_fragment && !options.is_last && !options.in_list, |this| this.pb(px(16.)))
                    .w_full()
                    .child(
                        div().relative().w_full().min_w_0()
                            .child(
                                div().id("table-scroll")
                                    .debug_selector(|| "markdown-table-scroll".into())
                                    .w_full().min_w_0()
                                    .overflow_x_scroll()
                                    .restrict_scroll_to_axis()
                                    .track_scroll(&scroll)
                                    .on_scroll({
                                        let scroll = scroll.clone();
                                        move |event, window, cx| {
                                            if !event.modifiers.shift {
                                                return;
                                            }
                                            let delta = event.delta.pixel_delta(window.line_height());
                                            let max = scroll.max_offset().x;
                                            if delta.x == px(0.) && delta.y != px(0.) && max > px(0.) {
                                                let mut offset = scroll.offset();
                                                offset.x = (offset.x + delta.y).clamp(-max, px(0.));
                                                scroll.set_offset(offset);
                                                cx.stop_propagation();
                                                cx.notify(view);
                                            }
                                        }
                                    })
                                    .child(content),
                            )
                            .when(is_last_fragment, |this| this.horizontal_scrollbar(&scroll)),
                    )
                    .into_any_element()
            }
            _ => div().into_any_element(),
        }
    }

    pub(super) fn render_root(
        &self,
        list_state: Option<ListState>,
        node_cx: &NodeContext,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let options = NodeRenderOptions {
            is_first: true,
            is_last: true,
            ..Default::default()
        };

        let Some(list_state) = list_state else {
            return self
                .render_block(options, node_cx, window, cx)
                .into_any_element();
        };

        let children = match self {
            Node::Root { children } => children,
            _ => return div().into_any_element(),
        };

        let children = children.clone();
        let node_cx = node_cx.clone();

        if list_state.item_count() != children.len() {
            list_state.reset(children.len());
        }

        gpui::list(list_state, move |ix, window, cx| {
            let is_last = ix + 1 == children.len();
            let after_heading = ix > 0 && matches!(children[ix - 1], Node::Heading { .. });
            children[ix]
                .render_block(
                    NodeRenderOptions {
                        ix,
                        is_first: ix == 0,
                        is_last,
                        after_heading,
                        ..options
                    },
                    &node_cx,
                    window,
                    cx,
                )
                .into_any_element()
        })
        .size_full()
        .into_any()
    }

    fn render_block(
        &self,
        options: NodeRenderOptions,
        node_cx: &NodeContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let colors = node_cx.style.resolved_colors(cx);
        let mb = if options.in_list || options.is_last {
            px(0.)
        } else if node_cx.style.agent_markdown != super::AgentMarkdown::Off {
            node_cx.style.paragraph_gap.to_pixels(window.rem_size())
        } else {
            px(12.)
        };

        match self {
            Node::Root { children } => div()
                .id("div")
                .children(children.iter().enumerate().map(move |(ix, node)| {
                    let after_heading = ix > 0 && matches!(children[ix - 1], Node::Heading { .. });
                    node.render_block(
                        NodeRenderOptions {
                            ix,
                            is_first: ix == 0,
                            is_last: ix + 1 == children.len(),
                            after_heading,
                            ..options
                        },
                        node_cx,
                        window,
                        cx,
                    )
                }))
                .into_any_element(),
            Node::Paragraph(paragraph) => div()
                .id(("p", options.ix))
                .w_full()
                .min_w_0()
                .line_height(relative(if node_cx.style.agent_markdown == super::AgentMarkdown::Off { 1.6 } else { 23. / 14. }))
                .pb(mb)
                .child(paragraph.render(node_cx, window, cx))
                .into_any_element(),
            Node::Heading { level, children } => {
                let (default_size, font_weight, top_margin, bottom_margin, is_muted) = match level {
                    1 => (px(17.), FontWeight::SEMIBOLD, px(24.), px(8.), false),
                    2 => (px(15.), FontWeight::SEMIBOLD, px(24.), px(8.), false),
                    3 => (px(14.), FontWeight::BOLD, px(20.), px(8.), false),
                    4 | 5 | 6 => (px(14.), FontWeight::SEMIBOLD, px(20.), px(8.), false),
                    _ => (px(14.), FontWeight::NORMAL, px(20.), px(8.), false),
                };

                let text_size = if let Some(f) = node_cx.style.heading_font_size.as_ref() {
                    (f)(*level, node_cx.style.heading_base_font_size)
                } else {
                    default_size
                };

                div()
                    .id(SharedString::from(format!("h{}-{}", level, options.ix)))
                    .w_full()
                    .min_w_0()
                    .when(!options.is_first && !options.in_list, |this| {
                        this.pt(if node_cx.style.agent_markdown == super::AgentMarkdown::Off {
                            top_margin
                        } else {
                            top_margin - px(6.)
                        })
                    })
                    .when(!options.is_last, |this| this.pb(bottom_margin))
                    .whitespace_normal()
                    .text_size(text_size)
                    .line_height(relative(1.5))
                    .when(
                        node_cx.style.agent_markdown == super::AgentMarkdown::Off || window.text_style().font_weight < font_weight,
                        |heading| heading.font_weight(font_weight),
                    )
                    .text_color(if is_muted {
                        colors.text_muted
                    } else {
                        colors.text_base
                    })
                    .child(children.render(node_cx, window, cx))
                    .into_any_element()
            }
            Node::Blockquote { children, alert } => div()
                .w_full()
                .when(
                    !options.is_first && !options.after_heading && !options.in_list,
                    |this| this.pt(px(16.)),
                )
                .when(!options.is_last && !options.in_list, |this| {
                    this.pb(px(16.))
                })
                .child(
                    div()
                        .id(("blockquote", options.ix))
                        .w_full()
                        .text_color(if alert.is_some() {
                            colors.text_base
                        } else {
                            colors.text_muted
                        })
                        .border_l(px(if alert.is_some() { 3. } else { 2. }))
                        .border_color(
                            alert.map_or(colors.border_muted, |kind| kind.appearance(cx).1),
                        )
                        .pl(px(10.))
                        .children(alert.map(|kind| kind.heading(cx)))
                        .children({
                            let children_len = children.len();
                            children.into_iter().enumerate().map(move |(index, c)| {
                                let is_last = index == children_len - 1;
                                let after_heading = index > 0
                                    && matches!(children[index - 1], Node::Heading { .. });
                                c.render_block(
                                    NodeRenderOptions {
                                        ix: index,
                                        is_first: index == 0,
                                        after_heading,
                                        ..options.is_last(is_last)
                                    },
                                    node_cx,
                                    window,
                                    cx,
                                )
                            })
                        }),
                )
                .into_any_element(),
            Node::List {
                children,
                ordered,
                start,
            } => v_flex()
                .id((if *ordered { "ol" } else { "ul" }, options.ix))
                .w_full()
                .min_w_0()
                .gap(px(8.))
                .when(
                    options.depth == 0
                        && !options.is_first
                        && !options.after_heading
                        && !options.in_list,
                    |this| this.pt(px(8.)),
                )
                .when(
                    options.depth == 0 && !options.is_last && !options.in_list,
                    |this| this.pb(px(12.)),
                )
                .children({
                    let mut items = Vec::with_capacity(children.len());
                    let mut item_index = *start;
                    for (child_ix, item) in children.into_iter().enumerate() {
                        let is_item = item.is_list_item();

                        items.push(Self::render_list_item(
                            item,
                            item_index,
                            NodeRenderOptions {
                                ix: child_ix,
                                ordered: *ordered,
                                ..options
                            },
                            node_cx,
                            window,
                            cx,
                        ));

                        if is_item {
                            item_index += 1;
                        }
                    }
                    items
                })
                .into_any_element(),
            Node::CodeBlock(code_block) => code_block.render(&options, node_cx, window, cx),
            Node::Details { id, title, body, open } => {
                let state = window.use_keyed_state(("markdown-details", *id), cx, |_, _| *open);
                let expanded = *state.read(cx);
                div()
                    .id(("markdown-details", *id))
                    .w_full()
                    .min_w_0()
                    .my(px(4.))
                    .border_1()
                    .border_color(colors.border_base)
                    .rounded(px(6.))
                    .p(px(4.))
                    .child(div().debug_selector(|| "chat-details-summary".into()).child(
                        Button::new(("details-summary", *id)).small().ghost()
                            .icon(if expanded { IconName::ChevronDown } else { IconName::ChevronRight })
                            .label(title.clone())
                            .on_click(move |_, _, cx| state.update(cx, |expanded, cx| {
                                *expanded = !*expanded;
                                cx.notify();
                            })),
                    ))
                    .when(expanded, |el| el.child(div()
                        .debug_selector(|| "chat-details-body".into())
                        .w_full().px(px(8.)).py(px(4.))
                        .child(body.render_root(None, node_cx, window, cx))))
                    .into_any_element()
            }
            Node::Math { formula, .. } => div()
                .id(("markdown-math", options.ix))
                .debug_selector(|| "chat-markdown-math".into())
                .w_full()
                .min_w_0()
                .overflow_x_scroll()
                .restrict_scroll_to_axis()
                .py(px(9.))
                .child(
                    h_flex()
                        .justify_center()
                        .min_w_full()
                        .child(formula.render(if node_cx.style.agent_markdown == super::AgentMarkdown::Off {
                            16.
                        } else {
                            node_cx.style.heading_base_font_size.as_f32()
                        }, cx)),
                )
                .into_any_element(),
            Node::Table { .. } => {
                Self::render_table(self, &options, node_cx, window, cx).into_any_element()
            }
            Node::Divider => div()
                .id(("divider", options.ix))
                .w_full()
                .h(px(32.))
                .into_any_element(),
            Node::Break { .. } => div().id(("break", options.ix)).into_any_element(),
            Node::Unknown | Node::Definition { .. } => div().into_any_element(),
            _ => {
                if cfg!(debug_assertions) {
                    tracing::warn!("unknown implementation: {:?}", self);
                }

                div().into_any_element()
            }
        }
    }
}
