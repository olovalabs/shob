use super::*;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::fmt;

const MAX_MARKDOWN_BYTES: usize = 256 * 1024;

struct Escaped<'a>(&'a str);

impl fmt::Display for Escaped<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut start = 0;
        for (offset, byte) in self.0.bytes().enumerate() {
            let entity = match byte {
                b'&' => "&amp;",
                b'<' => "&lt;",
                b'>' => "&gt;",
                b'\"' => "&quot;",
                b'\'' => "&#39;",
                _ => continue,
            };
            f.write_str(&self.0[start..offset])?;
            f.write_str(entity)?;
            start = offset + 1;
        }
        f.write_str(&self.0[start..])
    }
}

fn prose(writer: &mut impl Write, text: &str) -> io::Result<()> {
    if text.len() > MAX_MARKDOWN_BYTES {
        return write!(writer, "<pre>{}</pre>", Escaped(text));
    }
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    // Keep destinations readable, but never put a transcript URL in an attribute.
    let mut links = Vec::new();
    let events = Parser::new_ext(text, options).filter_map(|event| match event {
        Event::Html(html) | Event::InlineHtml(html) => Some(Event::Text(html)),
        Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
            links.push(dest_url);
            None
        }
        Event::End(TagEnd::Link | TagEnd::Image) => links.pop().map(Event::Code),
        event => Some(event),
    });
    pulldown_cmark::html::write_html_io(writer, events)
}

fn tool_details(writer: &mut impl Write, tool: RawTool<'_>) -> io::Result<()> {
    let state = match tool.state {
        ToolState::Running => "Running",
        ToolState::Completed => "Completed",
        ToolState::Failed => "Failed",
        ToolState::Unknown => "Unknown",
    };
    write!(
        writer,
        "<details><summary><strong>{}</strong> · {state}</summary>",
        Escaped(tool.name)
    )?;
    if let Some(id) = tool.id {
        write!(writer, "<small>Call {}</small>", Escaped(id))?;
    }
    for (label, text) in [("Input", tool.input), ("Output", tool.output)] {
        if !text.is_empty() {
            write!(writer, "<h4>{label}</h4><pre>{}</pre>", Escaped(text))?;
        }
    }
    if !tool.web_sources.is_empty() {
        writer.write_all(b"<h4>Sources</h4><ul>")?;
        for url in tool.web_sources {
            write!(writer, "<li>{}</li>", Escaped(url))?;
        }
        writer.write_all(b"</ul>")?;
    }
    writer.write_all(b"</details>")
}

pub(super) fn write_report(
    writer: &mut impl Write,
    info: &ExportInfo<'_>,
    messages: &[Arc<ChatMessage>],
) -> io::Result<()> {
    let title = Escaped(info.title);
    write!(
        writer,
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title} · Shob</title><style>{}</style></head><body><main id="top">
<header><div class="brand">Shob / Conversation</div><h1>{title}</h1><div class="meta">{}</div>"#,
        include_str!("report.css"),
        timestamp(info.created_at)
    )?;
    if let Some(response) = info.latest_response.and_then(|u| u.response.as_deref()) {
        write!(
            writer,
            "<div class=\"meta\">Last response · {} / {}</div>",
            Escaped(&response.provider),
            Escaped(&response.model)
        )?;
    }
    let cost = if let Some(snapshot) = info.context_snapshot {
        snapshot.cost.as_ref().map_or_else(
            || MISSING.into(),
            |c| format!("{:.4} {}", c.amount, c.currency),
        )
    } else {
        analytics::price(info.totals.and_then(|u| u.cost))
    };
    writer.write_all(b"<dl>")?;
    for (label, value) in [
        ("Messages", number(Some(messages.len()))),
        ("Input", number(info.totals.map(|u| u.input))),
        ("Output", number(info.totals.map(|u| u.output))),
        ("Cache read", number(info.totals.map(|u| u.cache_read))),
        ("Cache write", number(info.totals.map(|u| u.cache_write))),
        ("Session cost", cost),
    ] {
        write!(
            writer,
            "<div><dt>{label}</dt><dd>{}</dd></div>",
            Escaped(&value)
        )?;
    }
    writer.write_all(b"</dl></header>")?;
    for (index, message) in messages.iter().enumerate() {
        let raw = raw_message(index, message);
        let n = raw.index;
        let role = raw.role;
        write!(
            writer,
            r##"<article id="m{n}" class="{role}"><div class="meta"><a href="#m{n}">#{n}</a><b>{role}</b><span>{}</span></div>"##,
            timestamp(raw.created_at)
        )?;
        match message.role {
            ChatRole::Assistant | ChatRole::Plan => prose(writer, raw.text)?,
            ChatRole::Thinking => {
                writer.write_all(b"<details><summary>Reasoning</summary>")?;
                prose(writer, raw.text)?;
                writer.write_all(b"</details>")?;
            }
            _ if !raw.text.is_empty() => {
                write!(writer, "<div class=\"plain\">{}</div>", Escaped(raw.text))?
            }
            _ => {}
        }
        if let Some(tool) = raw.tool {
            tool_details(writer, tool)?;
        }
        writer.write_all(b"</article>\n")?;
    }
    write!(
        writer,
        r##"<footer><a href="#top">Back to top</a> · Session {}</footer></main></body></html>"##,
        Escaped(info.id)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_bridge::AgentEvent;

    #[test]
    fn report_is_inert_even_with_html_markdown_and_untrusted_tool_data() {
        let attack = "</title><script>alert('x')</script> & \"quote\"";
        let mut messages = vec![
            Arc::new(ChatMessage::new(ChatRole::User, attack.into())),
            Arc::new(ChatMessage::new(
                ChatRole::Assistant,
                format!(
                    "**Strong**\n\n{attack}\n\n[x](javascript:boom) ![y](https://tracker.invalid/pixel)"
                ),
            )),
        ];
        push_chat_event_at(
            &mut messages,
            AgentEvent::ToolStart {
                name: attack.into(),
                input: attack.into(),
                id: Some("call".into()),
            },
            None,
        );
        push_chat_event_at(
            &mut messages,
            AgentEvent::ToolEnd {
                name: attack.into(),
                output: format!("{}<iframe>tail", "long".repeat(MAX_PREVIEW_BYTES)),
                id: Some("call".into()),
                failed: false,
            },
            None,
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.html");
        write_export(
            &path,
            ExportFormat::Html,
            ExportInfo {
                id: attack,
                title: attack,
                created_at: None,
                latest_response: None,
                context_snapshot: None,
                last_activity: None,
                totals: None,
            },
            &messages,
        )
        .unwrap();
        let report = std::fs::read_to_string(path).unwrap();
        for dangerous in [
            "<script",
            "<img",
            "<iframe",
            "href=\"javascript:",
            "src=\"https:",
        ] {
            assert!(!report.contains(dangerous), "unsafe fragment: {dangerous}");
        }
        assert!(report.contains("&lt;/title&gt;&lt;script&gt;"));
        assert!(report.contains("&lt;iframe&gt;tail"));
        assert!(report.contains("<strong>Strong</strong>"));
        assert!(report.contains("https://tracker.invalid/pixel"));
    }
}
