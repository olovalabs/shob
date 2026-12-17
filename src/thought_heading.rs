//! Render the compact chat title from the thought text already shown in chat.
//! This is a read-only projection, not a change to the provider's summary.

use gpui::{FontStyle, FontWeight, HighlightStyle, SharedString, StyledText};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::ops::Range;

const MAX_SOURCE_BYTES: usize = 4096;
const MAX_CHARS: usize = 80;

#[derive(Default)]
pub(crate) struct ThoughtHeading {
    pub(crate) text: SharedString,
    emphasis: Vec<(Range<usize>, HighlightStyle)>,
    code: Vec<Range<usize>>,
}

impl ThoughtHeading {
    pub(crate) fn parse(source: &str) -> Self {
        let end = source.floor_char_boundary(source.len().min(MAX_SOURCE_BYTES));
        let mut heading = Self::default();
        let mut line = String::new();
        let mut bold = 0usize;
        let mut italic = 0usize;
        let mut in_code_block = false;
        // Work with parsed Markdown, rather than removing punctuation. Escapes,
        // literal stars, code, and human-readable link labels keep their meaning.
        for event in Parser::new(&source[..end]) {
            let (fragment, code) = match event {
                Event::Start(Tag::Strong) => {
                    bold += 1;
                    continue;
                }
                Event::End(TagEnd::Strong) => {
                    bold -= 1;
                    continue;
                }
                Event::Start(Tag::Emphasis) => {
                    italic += 1;
                    continue;
                }
                Event::End(TagEnd::Emphasis) => {
                    italic -= 1;
                    continue;
                }
                Event::Start(Tag::CodeBlock(_)) => {
                    in_code_block = true;
                    continue;
                }
                Event::End(TagEnd::CodeBlock) => {
                    in_code_block = false;
                    continue;
                }
                Event::Text(text) if !in_code_block => (text, false),
                Event::Code(text) => (text, true),
                Event::SoftBreak
                | Event::HardBreak
                | Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item)
                    if !line.is_empty() =>
                {
                    break;
                }
                // Comments (including provider summary sentinels), HTML, and
                // fences aren't prose headings. Links never become buttons here.
                _ => continue,
            };
            let fragment = if line.is_empty() {
                fragment.trim_start()
            } else {
                &fragment
            };
            if fragment.is_empty() {
                continue;
            }
            let start = line.len();
            line.push_str(fragment);
            let range = start..line.len();
            if bold != 0 || italic != 0 || code {
                heading.emphasis.push((
                    range.clone(),
                    HighlightStyle {
                        font_weight: (bold != 0).then_some(FontWeight::SEMIBOLD),
                        font_style: (italic != 0).then_some(FontStyle::Italic),
                        ..Default::default()
                    },
                ));
            }
            if code {
                heading.code.push(range);
            }
        }
        let line = line.trim_end();
        let clip = line.char_indices().nth(MAX_CHARS).map(|(at, _)| at);
        let keep = clip.unwrap_or(line.len());
        heading.emphasis.retain_mut(|(range, _)| {
            range.end = range.end.min(keep);
            range.start < range.end
        });
        heading.code.retain_mut(|range| {
            range.end = range.end.min(keep);
            range.start < range.end
        });
        heading.text = if clip.is_some() {
            format!("{}…", &line[..keep]).into()
        } else {
            line.into()
        };
        heading
    }

    pub(crate) fn styled(&self) -> StyledText {
        StyledText::new(self.text.clone())
            .with_highlights(self.emphasis.iter().cloned())
            .with_font_family_overrides(
                self.code
                    .iter()
                    .cloned()
                    .map(|range| (range, crate::MONO_FONT.into())),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thought_heading_formats_emphasis_and_chooses_visible_prose() {
        let heading =
            ThoughtHeading::parse("\n<!-- -->\n\n### **Read *current* route files**\nBody.");
        assert_eq!(heading.text.as_str(), "Read current route files");
        assert!(
            heading
                .emphasis
                .iter()
                .all(|(_, style)| style.font_weight == Some(FontWeight::SEMIBOLD))
        );
        assert!(heading.emphasis.iter().any(|(range, style)| {
            &heading.text[range.clone()] == "current" && style.font_style == Some(FontStyle::Italic)
        }));

        let heading = ThoughtHeading::parse(
            "```rs\nlet body = 1;\n```\n\n**Building work/FAQ pages**\n\nMore",
        );
        assert_eq!(heading.text.as_str(), "Building work/FAQ pages");
        assert!(
            ThoughtHeading::parse("<!-- -->\n\n```\nnot a title\n```")
                .text
                .is_empty()
        );
    }

    #[test]
    fn thought_heading_preserves_literal_code_and_ignores_link_targets() {
        let heading = ThoughtHeading::parse(
            r"Inspect \*literal\*, `**` and [FAQ](https://example.org/private).",
        );
        assert_eq!(heading.text.as_str(), "Inspect *literal*, ** and FAQ.");
        assert_eq!(&heading.text[heading.code[0].clone()], "**");
        assert!(
            heading
                .emphasis
                .iter()
                .all(|(_, style)| *style == HighlightStyle::default())
        );
        assert_eq!(
            ThoughtHeading::parse("2 * 3, foo_bar").text.as_str(),
            "2 * 3, foo_bar"
        );
    }

    #[test]
    fn thought_heading_clips_after_markdown_and_keeps_valid_style_ranges() {
        let text = format!("**{}**\nSkipped", "界".repeat(110));
        let heading = ThoughtHeading::parse(&text);
        assert_eq!(
            heading.text.as_str(),
            format!("{}…", "界".repeat(MAX_CHARS))
        );
        assert_eq!(heading.emphasis[0].0, 0.."界".len() * MAX_CHARS);
        assert!(
            ThoughtHeading::parse(&format!(
                "<!-- {} -->\n**Past budget**",
                "x".repeat(MAX_SOURCE_BYTES)
            ))
            .text
            .is_empty()
        );
    }
}
