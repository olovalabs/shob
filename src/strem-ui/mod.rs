mod artifact;
mod carousel;
mod mermaid;

use std::sync::Arc;

use gpui_component::text::{FencedBlock, TextViewStyle};

pub(crate) use artifact::INSTRUCTIONS;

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
    style: &TextViewStyle,
) -> Option<Arc<dyn FencedBlock>> {
    match language {
        artifact::LANGUAGE => artifact::parse(language, source),
        carousel::LANGUAGE => carousel::parse(source),
        mermaid::LANGUAGE => mermaid::parse(source, style),
        _ => None,
    }
}
