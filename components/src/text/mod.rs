mod flow;
mod format;
mod inline;
mod node;
mod style;
mod stream_code;
mod text_view;
mod utils;

pub use flow::MarkdownBlocks;
use gpui::App;
pub use node::MarkdownColors;
pub use stream_code::{StreamingCode, StreamingCodeFragment};
pub use style::AgentMarkdown;
pub use style::*;
pub use text_view::*;

pub(crate) fn init(cx: &mut App) {
    text_view::init(cx);
}

/// Optional host handler for links in rendered text.
pub struct TextLinkHandler(pub std::rc::Rc<dyn Fn(&str, &mut gpui::Window, &mut gpui::App) -> bool>);
impl gpui::Global for TextLinkHandler {}

type AgentLinkCallback = dyn Fn(usize, &str, bool, &mut gpui::Window, &mut gpui::App) -> bool;

pub struct AgentMarkdownLinkHandler(pub std::rc::Rc<AgentLinkCallback>);
impl gpui::Global for AgentMarkdownLinkHandler {}

fn open_link(
    target: &str,
    pane: Option<usize>,
    image: bool,
    window: &mut gpui::Window,
    cx: &mut App,
) {
    if let Some(pane) = pane {
        let handler = cx
            .try_global::<AgentMarkdownLinkHandler>()
            .map(|handler| handler.0.clone());
        if handler.is_some_and(|handler| handler(pane, target, image, window, cx)) {
            return;
        }
        if url::Url::parse(target)
            .is_ok_and(|url| matches!(url.scheme(), "http" | "https" | "mailto"))
        {
            cx.open_url(target);
        }
        return;
    }
    let handler = cx
        .try_global::<TextLinkHandler>()
        .map(|handler| handler.0.clone());
    if !handler.is_some_and(|handler| handler(target, window, cx)) {
        cx.open_url(target);
    }
}
