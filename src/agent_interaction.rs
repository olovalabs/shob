use serde_json::{Value, json};
use smol::channel::{Receiver, Sender};

mod form;

#[derive(Clone)]
pub(crate) struct Field {
    pub label: String,
    pub kind: Kind,
    pub options: Vec<String>,
    pub required: bool,
    pub custom: bool,
}

#[derive(Clone)]
pub(crate) enum Kind {
    Text,
    Editor(String),
    Single,
    FormText(Box<form::Text>),
    FormChoice(form::Choice),
    Card(String),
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
    pub detail: Option<gpui::SharedString>,
    pub diff: Option<std::sync::Arc<crate::chat_diff::Preview>>,
    pub fields: Vec<Field>,
    pub approval: bool,
    pub allow_session: bool,
    pub reply: Sender<Response>,
    form_data: Option<serde_json::Map<String, Value>>,
}

impl Request {
    pub fn alive(&self) -> bool {
        !self.reply.is_closed()
    }

    pub fn is_form(&self) -> bool {
        self.form_data.is_some()
    }

    pub fn submission(
        &self,
        mut answer: impl FnMut(usize, &Field) -> Result<Value, String>,
    ) -> Result<Response, String> {
        if let Some(hidden) = &self.form_data {
            let mut data = hidden.clone();
            for (index, field) in self.fields.iter().enumerate() {
                let name = match &field.kind {
                    Kind::FormText(text) => &text.name,
                    Kind::FormChoice(choice) => &choice.name,
                    Kind::Card(name) => name,
                    _ => unreachable!("non-form field in a form"),
                };
                let value = answer(index, field)?;
                if !value.is_null() {
                    data.insert(name.clone(), value);
                }
            }
            return Ok(Response::Submit(Value::Object(data)));
        }
        let mut answers = Vec::with_capacity(self.fields.len());
        for (index, field) in self.fields.iter().enumerate() {
            let value = answer(index, field)?;
            answers.push(json!({"field":field.label,"value":value}));
        }
        Ok(Response::Submit(Value::Array(answers)))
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
            detail: detail.map(Into::into),
            diff: None,
            fields,
            approval,
            allow_session: approval,
            reply,
            form_data: None,
        },
        receiver,
    )
}

pub(crate) fn update_requests(
    queue: &mut std::collections::VecDeque<Request>,
    incoming: Vec<Request>,
) -> bool {
    let previous = queue.len();
    queue.retain(Request::alive);
    let changed = previous != queue.len() || !incoming.is_empty();
    queue.extend(incoming);
    changed
}

pub(crate) fn field_value(field: &Field, text: &str, choices: &[usize]) -> Result<Value, String> {
    let answer = match &field.kind {
        Kind::Editor(_) => json!(text),
        Kind::Text if !field.required || !text.trim().is_empty() => json!(text),
        Kind::Single if field.custom && !text.trim().is_empty() => json!(text.trim()),
        Kind::Single => json!(choices.first().and_then(|&index| field.options.get(index))),
        Kind::FormText(input) => input
            .value(text)
            .map_err(|error| format!("{}: {error}", field.label))?,
        Kind::FormChoice(choice) => choice
            .value(choices, field.custom.then_some(text))
            .map_err(|error| format!("{}: {error}", field.label))?,
        Kind::Card(_) => match choices.first() {
            Some(0) => Value::Bool(true),
            Some(1) => Value::Bool(false),
            _ => Value::Null,
        },
        _ => Value::Null,
    };
    if field.required
        && (answer.is_null()
            || (matches!(field.kind, Kind::FormText(_)) && text.trim().is_empty())
            || answer.as_array().is_some_and(Vec::is_empty))
    {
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
