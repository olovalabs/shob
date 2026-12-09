use gpui::SharedString;
use markdown::ParseOptions;

use crate::{
    highlighter::HighlightTheme,
    text::{
        AgentMarkdown, TextViewStyle,
        node::{Node, NodeContext},
    },
};

pub(crate) fn parse(
    raw: &str,
    style: &TextViewStyle,
    cx: &mut NodeContext,
    highlight_theme: &HighlightTheme,
) -> Result<Node, SharedString> {
    let mut options = ParseOptions::gfm();
    if style.agent_markdown == AgentMarkdown::User {
        options.gfm_strikethrough_single_tilde = false;
        options.constructs.html_flow = false;
        options.constructs.html_text = false;
    } else {
        options.constructs.math_flow = true;
        options.constructs.math_text = true;
    }
    let root = markdown::to_mdast(raw, &options).map_err(|err| SharedString::from(err.to_string()))?;
    if style.agent_markdown == AgentMarkdown::Assistant
        && (raw.contains("<details") || raw.contains("\\[") || raw.contains("$$"))
        && let Some(normalized) = normalize_blocks(raw, &root)
    {
        return super::markdown::parse_with_options(&normalized, style, cx, highlight_theme, &options);
    }
    Ok(super::markdown::from_mdast(root, style, cx, highlight_theme))
}

pub(crate) fn details_opener(line: &str) -> bool {
    matches!(line.trim_end(), "<details>" | "<details open>")
}

fn normalize_blocks(raw: &str, root: &markdown::mdast::Node) -> Option<String> {
    use markdown::mdast::Node;
    const MAX_BLOCK_BYTES: usize = 32 * 1024;
    let mut out = String::new();
    let mut copied = 0;
    for node in root.children()? {
        let Some(position) = node.position() else { continue };
        let start = position.start.offset;
        if start < copied || position.start.column != 1 {
            continue;
        }
        let rest = &raw[start..raw.floor_char_boundary(start.saturating_add(MAX_BLOCK_BYTES))];
        let (replacement, len) = match node {
            Node::Html(_) if rest.lines().next().is_some_and(details_opener) => {
                let Some((block, len)) = normalize_details(rest) else { continue };
                (block, len)
            }
            Node::Paragraph(_) if rest.starts_with("\\[") || rest.starts_with("$$") => {
                let is_tex = rest.starts_with("\\[");
                let source = if is_tex { rest } else { rest.lines().next().unwrap_or_default() };
                let Some((body, after)) = source[2..].split_once(if is_tex { "\\]" } else { "$$" }) else { continue };
                if !after.lines().next().unwrap_or_default().trim().is_empty()
                    || body.trim().is_empty() || body.len() > 2048
                {
                    continue;
                }
                (format!("\n$$\n{}\n$$\n", body.trim()), 4 + body.len())
            }
            _ => continue,
        };
        out.push_str(&raw[copied..start]);
        out.push_str(&replacement);
        copied = start + len;
    }
    if copied == 0 {
        return None;
    }
    out.push_str(&raw[copied..]);
    Some(out)
}

fn normalize_details(rest: &str) -> Option<(String, usize)> {
    let (open, rest_after_open) = rest.split_once('\n')?;
    let (summary, body) = rest_after_open.split_once('\n')?;
    let summary = summary.trim().strip_prefix("<summary>")?.strip_suffix("</summary>")?;
    if summary.len() > 512 || summary.trim().is_empty() {
        return None;
    }
    let mut len = 0;
    let mut fence = None;
    for line in body.split_inclusive('\n') {
        let trimmed = line.trim();
        if let Some((marker, width)) = fence {
            if trimmed.len() >= width && trimmed.bytes().all(|byte| byte == marker) {
                fence = None;
            }
        } else if trimmed == "</details>" {
            let content = &body[..len];
            let longest = content.as_bytes().split(|byte| *byte != b'~').map(<[u8]>::len).max().unwrap_or(0);
            let delimiter = "~".repeat(longest.max(2) + 1);
            let language = if open.trim_end() == "<details open>" { "shob-details-open" } else { "shob-details" };
            return Some((format!("\n{delimiter}{language}\n{summary}\n{content}{delimiter}\n\n"), open.len() + 1 + rest_after_open.len() - body.len() + len + line.len()));
        } else if details_opener(trimmed) {
            return None;
        } else if let Some(marker @ (b'`' | b'~')) = trimmed.bytes().next() {
            let width = trimmed.bytes().take_while(|byte| *byte == marker).count();
            if width >= 3 { fence = Some((marker, width)); }
        }
        len += line.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_messages_preserve_lines_paths_and_literal_html() {
        let style = TextViewStyle {
            agent_markdown: AgentMarkdown::User,
            ..Default::default()
        };
        let mut cx = NodeContext {
            style: style.clone(),
            ..Default::default()
        };
        let root = parse(
            "~/one ~two\n<em>text</em> ~~gone~~",
            &style,
            &mut cx,
            &style.highlight_theme,
        )
        .unwrap();
        let Node::Root { children } = root else {
            panic!("expected root")
        };
        let Node::Paragraph(paragraph) = &children[0] else {
            panic!("expected paragraph")
        };
        let text: String = paragraph
            .children
            .iter()
            .map(|node| node.text.as_str())
            .collect();
        assert_eq!(text, "~/one ~two\n<em>text</em> gone");
        assert!(
            paragraph
                .children
                .iter()
                .any(|node| node.text.as_str() == "gone" && node.marks[0].1.strikethrough)
        );
    }
}
