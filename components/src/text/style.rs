use std::{path::Path, sync::Arc};

use gpui::{AnyElement, App, Pixels, Rems, StyleRefinement, Window, px, rems};

use super::MarkdownColors;
use crate::{ActiveTheme as _, highlighter::HighlightTheme};

pub trait FencedBlock: std::fmt::Debug + Send + Sync {
    fn estimated_height(&self) -> f32;
    fn render(&self, style: &TextViewStyle, window: &mut Window, cx: &mut App) -> AnyElement;
}

type FencedBlockParser = fn(&str, &str, &TextViewStyle) -> Option<Arc<dyn FencedBlock>>;
type MediaParser = fn(usize, &str, &str, bool, Option<&str>) -> Arc<dyn FencedBlock>;
type FileIconResolver = fn(&str, &Path) -> Option<&'static str>;

#[derive(Clone)]
pub struct TextViewStyle {
    pub agent_markdown: AgentMarkdown,
    pub agent_context: Option<AgentMarkdownContext>,
    pub file_icon: Option<FileIconResolver>,
    pub colors: Option<MarkdownColors>,

    pub paragraph_gap: Rems,

    pub heading_base_font_size: Pixels,

    pub heading_font_size: Option<Arc<dyn Fn(u8, Pixels) -> Pixels + Send + Sync + 'static>>,
    /// Highlight theme for code blocks. Default: [`HighlightTheme::default_light()`]
    pub highlight_theme: Arc<HighlightTheme>,
    /// The style refinement for code blocks.
    pub code_block: StyleRefinement,
    pub fenced_block: Option<FencedBlockParser>,
    pub media: Option<MediaParser>,
    pub is_dark: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentMarkdownContext {
    pub pane_id: usize,
    pub base: Arc<Path>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentMarkdown {
    #[default]
    Off,
    Assistant,
    User,
}

impl PartialEq for TextViewStyle {
    fn eq(&self, other: &Self) -> bool {
        self.paragraph_gap == other.paragraph_gap
            && self.agent_markdown == other.agent_markdown
            && self.agent_context == other.agent_context
            && match (self.file_icon, other.file_icon) {
                (None, None) => true,
                (Some(left), Some(right)) => std::ptr::fn_addr_eq(left, right),
                _ => false,
            }
            && self.colors == other.colors
            && self.heading_base_font_size == other.heading_base_font_size
            && self.highlight_theme == other.highlight_theme
            && match (self.media, other.media) {
                (None, None) => true,
                (Some(left), Some(right)) => std::ptr::fn_addr_eq(left, right),
                _ => false,
            }
            && match (self.fenced_block, other.fenced_block) {
                (None, None) => true,
                (Some(left), Some(right)) => std::ptr::fn_addr_eq(left, right),
                _ => false,
            }
    }
}

impl Default for TextViewStyle {
    fn default() -> Self {
        Self {
            agent_markdown: AgentMarkdown::Off,
            agent_context: None,
            file_icon: None,
            colors: None,
            paragraph_gap: rems(1.),
            heading_base_font_size: px(14.),
            heading_font_size: None,
            highlight_theme: HighlightTheme::default_light().clone(),
            code_block: StyleRefinement::default(),
            fenced_block: None,
            media: None,
            is_dark: false,
        }
    }
}

impl TextViewStyle {
    pub fn resolved_colors(&self, cx: &App) -> MarkdownColors {
        self.colors.unwrap_or_else(|| {
            let theme = cx.theme();
            MarkdownColors {
                text_base: theme.foreground,
                text_muted: theme.muted_foreground,
                link: theme.link,
                border_base: theme.border,
                border_muted: theme.border.opacity(0.8),
                code_bg: theme.editor_background(),
                code_text: theme.foreground,
                code_header_text: theme.muted_foreground,
                inline_code_bg: theme.foreground.opacity(0.08),
                shell_code_bg: theme.muted,
                table_frame_bg: theme.table_head,
                table_header_text: theme.muted_foreground,
                table_body_bg: theme.table,
                table_body_border: theme.table_row_border,
            }
        })
    }

    pub fn agent_context(mut self, context: Option<&AgentMarkdownContext>) -> Self {
        self.agent_context = context.cloned();
        self
    }

    /// Set paragraph gap, default is 1 rem.
    pub fn paragraph_gap(mut self, gap: Rems) -> Self {
        self.paragraph_gap = gap;
        self
    }

    pub fn heading_font_size<F>(mut self, f: F) -> Self
    where
        F: Fn(u8, Pixels) -> Pixels + Send + Sync + 'static,
    {
        self.heading_font_size = Some(Arc::new(f));
        self
    }

    pub fn code_block(mut self, style: StyleRefinement) -> Self {
        self.code_block = style;
        self
    }
}
