use std::sync::{Arc, Mutex, atomic::AtomicBool};

use gpui::SharedString;

#[derive(Clone, Debug)]
pub struct StreamingCode(Arc<Code>);

#[derive(Debug)]
struct Code {
    language: Option<SharedString>,
    wrap: Arc<AtomicBool>,
    body: Mutex<Body>,
}

#[derive(Default, Debug)]
struct Body {
    chunks: Vec<SharedString>,
    tail: Option<SharedString>,
}

#[derive(Clone)]
pub struct StreamingCodeFragment {
    pub(super) code: StreamingCode,
    pub(super) raw: SharedString,
    pub(super) first: bool,
    pub(super) last: bool,
}

impl StreamingCode {
    pub fn new(language: Option<SharedString>) -> Self {
        Self(Arc::new(Code {
            language,
            wrap: Arc::default(),
            body: Mutex::default(),
        }))
    }

    pub fn settle(&self, raw: SharedString, first: bool, last: bool) -> StreamingCodeFragment {
        let mut body = self.0.body.lock().unwrap();
        if !raw.is_empty() {
            body.chunks.push(raw.clone());
        }
        body.tail = last.then(SharedString::default);
        StreamingCodeFragment {
            code: self.clone(),
            raw,
            first,
            last,
        }
    }

    pub fn preview(&self, raw: SharedString, first: bool) -> StreamingCodeFragment {
        self.0.body.lock().unwrap().tail = Some(raw.clone());
        StreamingCodeFragment {
            code: self.clone(),
            raw,
            first,
            last: true,
        }
    }

    pub fn truncate(&self) {
        self.0.body.lock().unwrap().tail = None;
    }

    pub(super) fn language(&self) -> Option<SharedString> {
        self.0.language.clone()
    }

    pub(super) fn wrap(&self) -> Arc<AtomicBool> {
        self.0.wrap.clone()
    }

    pub(super) fn can_copy(&self) -> bool {
        self.0.body.lock().unwrap().tail.is_some()
    }

    pub(super) fn copy(&self) -> Option<String> {
        let body = self.0.body.lock().unwrap();
        let tail = body.tail.as_ref()?;
        let bytes = body.chunks.iter().map(|chunk| chunk.len()).sum::<usize>() + tail.len();
        let mut text = String::with_capacity(bytes);
        for chunk in body.chunks.iter().chain([tail]) {
            push_normalized(&mut text, chunk);
        }
        if text.ends_with('\n') {
            text.pop();
        }
        Some(text)
    }
}

impl StreamingCodeFragment {
    pub(super) fn display_text(&self) -> SharedString {
        let text = without_line_end(&self.raw);
        if text.contains('\r') {
            let mut normalized = String::with_capacity(text.len());
            push_normalized(&mut normalized, text);
            normalized.into()
        } else if text.len() == self.raw.len() {
            self.raw.clone()
        } else {
            text.into()
        }
    }
}

fn push_normalized(out: &mut String, mut text: &str) {
    while let Some(at) = text.find('\r') {
        out.push_str(&text[..at]);
        out.push('\n');
        let rest = &text[at + 1..];
        text = rest.strip_prefix('\n').unwrap_or(rest);
    }
    out.push_str(text);
}

fn without_line_end(text: &str) -> &str {
    text.strip_suffix("\r\n")
        .or_else(|| text.strip_suffix(['\r', '\n']))
        .unwrap_or(text)
}
