use serde_json::{Value, json};
use smol::channel::{Receiver, Sender};

#[derive(Clone)]
pub(crate) struct Field {
    pub label: String,
    pub kind: Kind,
    pub options: Vec<String>,
    pub required: bool,
    pub custom: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Kind {
    Text,
    Editor(String),
    Single,
}

#[derive(Clone)]
pub(crate) enum Response {
    Submit(Value),
    AllowOnce,
    AllowSession,
    Deny,
}

pub(crate) struct Request {
    pub id: u64,
    pub title: String,
    pub detail: Option<String>,
    pub fields: Vec<Field>,
    pub approval: bool,
    pub allow_session: bool,
    pub reply: Sender<Response>,
}

impl Request {
    pub fn alive(&self) -> bool {
        !self.reply.is_closed()
    }
}

pub(crate) fn request(
    title: String,
    detail: Option<String>,
    fields: Vec<Field>,
    approval: bool,
) -> (Request, Receiver<Response>) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let (reply, receiver) = smol::channel::bounded(1);
    (
        Request {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            title,
            detail,
            fields,
            approval,
            allow_session: approval,
            reply,
        },
        receiver,
    )
}

pub(crate) fn field_value(field: &Field, text: &str, choices: &[usize]) -> Result<Value, String> {
    let answer = match &field.kind {
        Kind::Editor(_) => json!(text),
        Kind::Text if !field.required || !text.trim().is_empty() => json!(text),
        Kind::Single if field.custom && !text.trim().is_empty() => json!(text.trim()),
        Kind::Single => json!(choices.first().and_then(|&index| field.options.get(index))),
        _ => Value::Null,
    };
    if answer.is_null() && field.required {
        return Err(format!("Answer {} before submitting.", field.label));
    }
    Ok(answer)
}

#[derive(Default)]
pub(crate) struct Draft {
    pub fields: Vec<FieldDraft>,
    pub error: Option<String>,
}

#[derive(Default)]
pub(crate) struct FieldDraft {
    pub input: Option<gpui::Entity<gpui_component::input::InputState>>,
    pub choices: Vec<usize>,
}
