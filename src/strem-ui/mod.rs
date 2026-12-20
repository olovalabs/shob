mod artifact;
mod carousel;
pub(crate) mod media;
mod mermaid;

use std::sync::Arc;

use gpui_component::text::{FencedBlock, TextViewStyle};

const SLIDES: &str =
    "Use a fenced `carousel` block with `<!-- slide -->` on its own line between Markdown slides.";

fn requested_formats(prompt: &str) -> (bool, bool, bool) {
    use std::sync::LazyLock;
    static CHART: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)\b(shob-chart|(?:interactive|stacked)(?: bar)? charts?)\b").unwrap()
    });
    static CAROUSEL: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)\b(carousel|slide deck|markdown slides|multi-slide)\b").unwrap()
    });
    static DIAGRAM: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)\b(mermaid|diagrams?|flow[ -]?charts?)\b").unwrap()
    });
    (
        CHART.is_match(prompt),
        CAROUSEL.is_match(prompt),
        DIAGRAM.is_match(prompt),
    )
}

pub(crate) fn requests_format(prompt: &str) -> bool {
    requested_formats(prompt) != (false, false, false)
}

pub(crate) fn prompt_suffix(prompt: &str, bot: Option<&Arc<str>>) -> Option<Arc<str>> {
    let (chart, slides, diagram) = requested_formats(prompt);
    if !chart && !slides && !diagram && bot.is_none() {
        static MEDIA: std::sync::LazyLock<Arc<str>> =
            std::sync::LazyLock::new(|| media::INSTRUCTIONS.into());
        return Some(MEDIA.clone());
    }
    let mut suffix = String::new();
    for part in [
        bot.map(Arc::as_ref),
        Some(media::INSTRUCTIONS),
        chart.then_some(artifact::INSTRUCTIONS),
        slides.then_some(SLIDES),
        diagram.then_some("For diagrams, use fenced `mermaid` Markdown with `flowchart TD` or `flowchart LR` and simple boxes linked by -->, or a simple sequenceDiagram. Keep flowcharts layered without cycles, skipped layers, subgraphs or styling."),
    ]
    .into_iter()
    .flatten()
    {
        if !suffix.is_empty() {
            suffix.push_str("\n\n");
        }
        suffix.push_str(part);
    }
    Some(suffix.into())
}

pub(crate) fn is_artifact_language(language: &str) -> bool {
    matches!(
        language,
        artifact::LANGUAGE | carousel::LANGUAGE | mermaid::LANGUAGE
    )
}

pub(crate) fn fence_opener(text: &str) -> Option<(u8, usize, usize)> {
    let rest = text.trim_start_matches(' ');
    let indent = text.len() - rest.len();
    if indent > 3 || !(rest.starts_with("```") || rest.starts_with("~~~")) {
        return None;
    }
    let trimmed = rest.split_once('\n')?.0;
    let (marker, length) = crate::fence_open(trimmed)?;
    if is_artifact_language(trimmed[length..].split_ascii_whitespace().next()?) {
        Some((marker, length, indent + trimmed.len() + 1))
    } else {
        None
    }
}

pub(crate) fn fence_end(text: &str, marker: u8, length: usize, body: usize) -> Option<usize> {
    let mut end = body;
    for line in text[body..].split_inclusive('\n') {
        end += line.len();
        let trimmed = line.trim_start_matches(' ');
        if line.ends_with('\n')
            && line.len() - trimmed.len() <= 3
            && crate::fence_close(trimmed, marker, length)
        {
            return Some(end);
        }
    }
    None
}

pub(crate) fn parse(
    language: &str,
    source: &str,
    _style: &TextViewStyle,
) -> Option<Arc<dyn FencedBlock>> {
    match language {
        artifact::LANGUAGE => artifact::parse(language, source),
        carousel::LANGUAGE => carousel::parse(source),
        mermaid::LANGUAGE => mermaid::parse(source),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_hints_are_scoped_to_the_request_and_keep_bot_instructions() {
        let bot: Arc<str> = "Answer product questions.".into();
        for prompt in [
            "Fix the thread pool",
            "Who are you?",
            "Which agent are you?",
        ] {
            let plain = prompt_suffix(prompt, None).unwrap();
            assert!(!plain.contains("carousel") && !plain.contains("shob-chart"));
            assert!(
                prompt_suffix(prompt, Some(&bot))
                    .unwrap()
                    .starts_with(&*bot)
            );
        }
        let diagram = prompt_suffix("Draw an architecture diagram", None).unwrap();
        assert!(diagram.contains("mermaid") && !diagram.contains("shob-chart"));
        let chart = prompt_suffix("Show an interactive bar chart", None).unwrap();
        assert!(chart.contains("shob-chart") && !chart.contains("carousel"));
        let slides = prompt_suffix("Create a slide deck", None).unwrap();
        assert!(slides.contains("carousel") && !slides.contains("shob-chart"));
        let both = prompt_suffix("A carousel with a stacked bar chart", Some(&bot)).unwrap();
        assert!(
            both.starts_with(&*bot) && both.contains("shob-chart") && both.contains("carousel")
        );
    }
}
