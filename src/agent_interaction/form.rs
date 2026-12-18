//! Shob's `form` frame is HTML, not a set of RPC questions. Parse it as inert
//! data: only native fields and plain text leave this module, never URLs to load.
use super::{Field, Kind, Request, Response, request};
use html5ever::{parse_document, tendril::TendrilSink};
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use serde_json::{Map, Value};
use smol::channel::Receiver;
use std::collections::HashMap;

const MAX_HTML: usize = 512 * 1024;
const MAX_FIELDS: usize = 128;
const MAX_OPTIONS: usize = 512;

#[derive(Clone)]
pub(crate) struct Text {
    pub(super) name: String,
    pub input_type: String,
    pub initial: String,
    pub placeholder: String,
    pub rows: usize,
    min: Option<f64>,
    max: Option<f64>,
    min_length: Option<f64>,
    max_length: Option<f64>,
    pattern: Option<String>,
}

impl Text {
    pub(super) fn value(&self, input: &str) -> Result<Value, String> {
        if input.trim().is_empty() {
            return Ok(Value::String(input.into()));
        }
        let numeric = matches!(self.input_type.as_str(), "number" | "range");
        let normalized;
        let mut number = None;
        let text = if numeric {
            let n = input
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .ok_or("Enter a number")?;
            if let Some(min) = self.min
                && n < min
            {
                return Err(format!("Must be at least {min}"));
            }
            if let Some(max) = self.max
                && n > max
            {
                return Err(format!("Must be at most {max}"));
            }
            let value = if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 {
                Value::from(n as i64)
            } else {
                Value::from(n)
            };
            if self.min_length.is_none() && self.max_length.is_none() && self.pattern.is_none() {
                return Ok(value);
            }
            number = Some(value);
            normalized = n.to_string();
            normalized.as_str()
        } else {
            input
        };
        if self.min_length.is_some() || self.max_length.is_some() {
            // Shob measures string lengths in JavaScript UTF-16 code units.
            let length = text.encode_utf16().count() as f64;
            if let Some(min) = self.min_length
                && length < min
            {
                return Err(format!("Needs at least {min} characters"));
            }
            if let Some(max) = self.max_length
                && length > max
            {
                return Err(format!("At most {max} characters"));
            }
        }
        if self.input_type == "email"
            && (text.contains(char::is_whitespace)
                || !text
                    .split_once('@')
                    .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@')))
        {
            return Err("Enter an email address".into());
        }
        if self.input_type == "url" && url::Url::parse(text).is_err() {
            return Err("Enter a full URL".into());
        }
        // Invalid patterns are ignored by Shob. Never run agent-supplied JS.
        if let Some(pattern) = &self.pattern
            && let Ok(regex) = regex::RegexBuilder::new(&format!(r"\A(?:{pattern})\z"))
                .size_limit(256 * 1024)
                .build()
            && !regex.is_match(text)
        {
            return Err(format!(
                "Must match {}",
                &pattern[..pattern.floor_char_boundary(80)]
            ));
        }
        Ok(number.unwrap_or_else(|| Value::String(input.into())))
    }
}

#[derive(Clone)]
struct OptionValue {
    value: String,
    checked: bool,
    disabled: bool,
}

#[derive(Clone)]
pub(crate) struct Choice {
    pub(super) name: String,
    pub multiple: bool,
    select: bool,
    options: Vec<OptionValue>,
}

impl Choice {
    pub fn disabled(&self, index: usize) -> bool {
        self.options[index].disabled
    }

    pub fn initial(&self) -> Vec<usize> {
        let selected = self
            .options
            .iter()
            .enumerate()
            .filter(|(_, option)| option.checked && !option.disabled)
            .map(|(index, _)| index);
        if self.multiple {
            selected.collect()
        } else {
            selected.take(1).collect()
        }
    }

    pub(super) fn value(&self, checked: &[usize], other: Option<&str>) -> Result<Value, String> {
        let other = other.map(str::trim).filter(|text| !text.is_empty());
        if let Some(text) = other
            && self.options.iter().any(|o| o.value == text && o.disabled)
            && !self.options.iter().any(|o| o.value == text && !o.disabled)
        {
            return Err("That option is disabled".into());
        }
        // Even a multi-select returns a scalar if it only has one option.
        let array = self.multiple && self.options.len() > 1;
        if !array && let Some(text) = other {
            return Ok(Value::String(text.into()));
        }
        let mut values = Vec::new();
        for (index, option) in self.options.iter().enumerate() {
            if option.disabled || !checked.contains(&index) {
                continue;
            }
            if !array {
                return Ok(Value::String(option.value.clone()));
            }
            if values
                .iter()
                .any(|v: &Value| v.as_str() == Some(option.value.as_str()))
            {
                return Err("Select each value only once".into());
            }
            values.push(Value::String(option.value.clone()));
        }
        if let Some(text) = other {
            if values.iter().any(|v| v == text) {
                return Err("Select each value only once".into());
            }
            values.push(Value::String(text.into()));
        }
        Ok(if array {
            Value::Array(values)
        } else {
            Value::Null
        })
    }
}

fn tag(node: &Handle) -> &str {
    match &node.data {
        NodeData::Element { name, .. } => &name.local,
        _ => "",
    }
}

fn attr(node: &Handle, key: &str) -> Option<String> {
    let NodeData::Element { attrs, .. } = &node.data else {
        return None;
    };
    attrs
        .borrow()
        .iter()
        .find(|attr| &*attr.name.local == key)
        .map(|attr| attr.value.to_string())
}

fn ignored(node: &Handle) -> bool {
    matches!(
        tag(node),
        "button"
            | "head"
            | "iframe"
            | "link"
            | "meta"
            | "noscript"
            | "script"
            | "style"
            | "template"
            | "title"
            | "svg"
    )
}

fn plain_text(node: &Handle) -> String {
    fn append(node: &Handle, out: &mut String) {
        if ignored(node) || matches!(tag(node), "input" | "select" | "textarea" | "card") {
            return;
        }
        if let NodeData::Text { contents } = &node.data {
            out.push_str(&contents.borrow());
        }
        match tag(node) {
            "br" | "div" | "p" | "li" | "td" | "th" => out.push(' '),
            "img" => out.push_str(&attr(node, "alt").unwrap_or_default()),
            _ => {}
        }
        for child in node.children.borrow().iter() {
            append(child, out);
        }
    }
    let mut out = String::new();
    for child in node.children.borrow().iter() {
        append(child, &mut out);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Default)]
struct Builder {
    fields: Vec<Field>,
    hidden: Map<String, Value>,
    labels: HashMap<String, String>,
    groups: HashMap<(String, bool), usize>,
    pending: String,
    title: Option<String>,
    options: usize,
}

impl Request {
    pub(crate) fn form(html: &str) -> Option<(Self, Receiver<Response>)> {
        if html.len() > MAX_HTML || html.matches('<').count() > 4096 {
            return None;
        }
        let dom = parse_document(RcDom::default(), Default::default()).one(html);
        // Bound recursive walks before inspecting any labels or card contents.
        let mut stack = vec![(dom.document.clone(), 0)];
        let mut form = None;
        while let Some((node, depth)) = stack.pop() {
            if depth > 64 {
                return None;
            }
            if form.is_none() && tag(&node) == "form" {
                form = Some(node.clone());
            }
            for child in node.children.borrow().iter().rev() {
                stack.push((child.clone(), depth + 1));
            }
        }
        let root = form.as_ref().unwrap_or(&dom.document);
        let mut builder = Builder::default();
        builder.labels(root);
        builder.walk(root, None, None)?;
        for field in &mut builder.fields {
            if let Kind::FormChoice(choice) = &field.kind {
                field.custom = !choice.select
                    && field.options.len() > 1
                    && !field.options.iter().any(|label| {
                        let label = label.trim_start();
                        label
                            .get(..5)
                            .is_some_and(|s| s.eq_ignore_ascii_case("other"))
                            && !label[5..]
                                .starts_with(|ch: char| ch.is_ascii_alphanumeric() || ch == '_')
                    });
            }
        }
        let detail = builder.pending.trim();
        if builder.fields.is_empty()
            && detail.is_empty()
            && builder.title.is_none()
            && builder.hidden.is_empty()
        {
            return None;
        }
        let (mut request, reply) = request(
            builder.title.unwrap_or_else(|| "Agent form".into()),
            (!detail.is_empty()).then(|| detail.to_owned()),
            builder.fields,
            false,
        );
        request.form_data = Some(builder.hidden);
        Some((request, reply))
    }
}

impl Builder {
    fn labels(&mut self, node: &Handle) {
        if ignored(node) {
            return;
        }
        if tag(node) == "label"
            && let Some(id) = attr(node, "for").filter(|s| !s.is_empty())
        {
            self.labels.entry(id).or_insert_with(|| plain_text(node));
        }
        for child in node.children.borrow().iter() {
            self.labels(child);
        }
    }

    fn caption(&mut self, label: &str, name: &str) -> String {
        let context = std::mem::take(&mut self.pending);
        let context = context.trim();
        if !context.is_empty() && !label.is_empty() && context != label {
            format!("{context}\n{label}")
        } else if !context.is_empty() {
            context.into()
        } else if !label.is_empty() {
            label.into()
        } else {
            name.replace(['_', '-'], " ")
        }
    }

    fn walk(&mut self, node: &Handle, label: Option<&str>, deck: Option<&Handle>) -> Option<()> {
        if ignored(node) {
            return Some(());
        }
        let tag = tag(node);
        let mut wrapping = label;
        let label_text;
        let mut deck = deck;
        match tag {
            "booldeck" => deck = Some(node),
            "card" if deck.is_some() => {
                let name = attr(node, "name").unwrap_or_default();
                if !name.is_empty() {
                    let side = |key, fallback: &str| {
                        attr(node, key)
                            .filter(|s| !s.trim().is_empty())
                            .or_else(|| attr(deck.unwrap(), key).filter(|s| !s.trim().is_empty()))
                            .unwrap_or_else(|| fallback.to_owned())
                    };
                    let label = self.caption(&plain_text(node), &name);
                    self.fields.push(Field {
                        label,
                        kind: Kind::Card(name),
                        options: vec![side("yes", "Yes"), side("no", "No"), "Skip".into()],
                        required: false,
                        custom: false,
                    });
                }
                return (self.fields.len() <= MAX_FIELDS).then_some(());
            }
            _ if deck.is_some() => {}
            "input" | "textarea" | "select" => {
                self.control(node, wrapping)?;
                return (self.fields.len() <= MAX_FIELDS && self.options <= MAX_OPTIONS)
                    .then_some(());
            }
            "label" => {
                label_text = plain_text(node);
                if label_text.len() > 4096 {
                    return None;
                }
                wrapping = Some(&label_text);
            }
            "h1" | "h2" | "h3" if self.title.is_none() && self.fields.is_empty() => {
                let title = plain_text(node);
                if !title.is_empty() && title.len() <= 160 {
                    self.title = Some(title);
                    wrapping = Some("");
                }
            }
            "img" if label.is_none() => self
                .pending
                .push_str(&attr(node, "alt").unwrap_or_default()),
            "" if label.is_none() => {
                if let NodeData::Text { contents } = &node.data {
                    self.pending.push_str(&contents.borrow());
                }
            }
            _ => {}
        }
        let block = matches!(
            tag,
            "br" | "p" | "div" | "li" | "tr" | "legend" | "pre" | "h1" | "h2" | "h3"
        );
        if block && !self.pending.is_empty() {
            self.pending.push('\n');
        }
        for child in node.children.borrow().iter() {
            self.walk(child, wrapping, deck)?;
        }
        if block && !self.pending.is_empty() {
            self.pending.push('\n');
        }
        Some(())
    }

    fn control(&mut self, node: &Handle, wrapping: Option<&str>) -> Option<()> {
        let Some(name) = attr(node, "name").filter(|s| !s.is_empty()) else {
            return Some(());
        };
        let input_type = if tag(node) == "input" {
            attr(node, "type")
                .unwrap_or_else(|| "text".into())
                .to_ascii_lowercase()
        } else {
            tag(node).into()
        };
        match input_type.as_str() {
            "button" | "reset" | "submit" | "file" | "image" => return Some(()),
            "hidden" => {
                self.hidden
                    .insert(name, Value::String(attr(node, "value").unwrap_or_default()));
                return Some(());
            }
            _ => {}
        }
        let required = attr(node, "required").is_some();
        let label = wrapping
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| self.labels.get(&attr(node, "id")?).cloned())
            .or_else(|| attr(node, "aria-label"))
            .or_else(|| attr(node, "title"))
            .unwrap_or_default();
        if label.len() > 4096 {
            return None;
        }
        if matches!(input_type.as_str(), "checkbox" | "radio") {
            self.options += 1;
            let multiple = input_type == "checkbox";
            let value = attr(node, "value");
            let label = if label.is_empty() {
                value.clone().unwrap_or_else(|| name.clone())
            } else {
                label
            };
            let key = (name.clone(), multiple);
            let index = if let Some(index) = self.groups.get(&key) {
                *index
            } else {
                let index = self.fields.len();
                let label = self.caption("", &name);
                self.groups.insert(key, index);
                self.fields.push(Field {
                    label,
                    kind: Kind::FormChoice(Choice {
                        name,
                        multiple,
                        select: false,
                        options: Vec::new(),
                    }),
                    options: Vec::new(),
                    required,
                    custom: false,
                });
                index
            };
            let field = &mut self.fields[index];
            field.required |= required;
            field.options.push(label);
            let Kind::FormChoice(choice) = &mut field.kind else {
                unreachable!()
            };
            choice.options.push(OptionValue {
                value: value.unwrap_or_else(|| "on".into()),
                checked: attr(node, "checked").is_some(),
                disabled: attr(node, "disabled").is_some(),
            });
            return Some(());
        }
        let label = self.caption(&label, &name);
        let mut options = Vec::new();
        let kind = if tag(node) == "select" {
            let multiple = attr(node, "multiple").is_some();
            let mut values = Vec::new();
            select_options(node, &mut options, &mut values);
            self.options += values.len();
            if !multiple
                && !values.iter().any(|o| o.checked)
                && let Some(first) = values.iter_mut().find(|o| !o.disabled)
            {
                first.checked = true;
            }
            Kind::FormChoice(Choice {
                name,
                multiple,
                select: true,
                options: values,
            })
        } else {
            let number = |key| {
                attr(node, key)?
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
            };
            let multiline = tag(node) == "textarea";
            let initial = if multiline {
                let mut value = String::new();
                for child in node.children.borrow().iter() {
                    if let NodeData::Text { contents } = &child.data {
                        value.push_str(&contents.borrow());
                    }
                }
                value
            } else {
                attr(node, "value").unwrap_or_default()
            };
            Kind::FormText(Box::new(Text {
                name,
                input_type,
                initial,
                placeholder: attr(node, "placeholder")
                    .unwrap_or_default()
                    .replace(['\n', '\r'], " "),
                rows: if multiline {
                    number("rows").unwrap_or(4.0).clamp(1.0, 8.0) as usize
                } else {
                    1
                },
                min: number("min"),
                max: number("max"),
                min_length: number("minlength"),
                max_length: number("maxlength"),
                pattern: attr(node, "pattern").filter(|s| !multiline && !s.is_empty()),
            }))
        };
        self.fields.push(Field {
            label,
            kind,
            options,
            required,
            custom: false,
        });
        Some(())
    }
}

fn select_options(node: &Handle, labels: &mut Vec<String>, values: &mut Vec<OptionValue>) {
    for child in node.children.borrow().iter() {
        if tag(child) == "option" {
            let text = plain_text(child);
            let value = attr(child, "value").unwrap_or_else(|| text.clone());
            labels.push(if text.is_empty() { value.clone() } else { text });
            values.push(OptionValue {
                value,
                checked: attr(child, "selected").is_some(),
                disabled: attr(child, "disabled").is_some(),
            });
        } else if !ignored(child) {
            select_options(child, labels, values);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_interaction::field_value;
    use serde_json::json;

    #[test]
    fn form_defaults_use_names_not_captions_and_ignore_inert_content() {
        let (form, _reply) = Request::form(r#"
            <input name="outside">
            <form action="https://example.invalid/">
              <h2>Choose &amp; edit</h2>
              <script><input name="script"></script>
              <input type="hidden" name="__proto__" value="opaque">
              <input type="hidden" name="enabled" value="no">
              <label><input type="checkbox" name="enabled" value="yes">Enable</label>
              <label for="n">Jobs</label><input id="n" name="workers" type="number" value="4">
              <textarea name="notes">a &amp; b
next</textarea>
              <select name="branch"><option disabled>None<option value="main">Default</select>
              <select multiple name="targets"><option selected>linux<option selected disabled>mac</select>
              <input type="radio" name="arch" value="x64" checked>
              <input type="radio" name="arch" value="arm">
              <input name="file" type="file"><input required>
            </form><form><input name="another"></form>
        "#).unwrap();
        assert_eq!(form.title, "Choose & edit");
        assert_eq!(form.fields[1].label, "Jobs");
        let response = form
            .submission(|_, field| match &field.kind {
                Kind::FormText(text) => field_value(field, &text.initial, &[]),
                Kind::FormChoice(choice) => field_value(field, "", &choice.initial()),
                _ => panic!("unexpected control"),
            })
            .unwrap();
        let Response::Submit(data) = response else {
            panic!()
        };
        assert_eq!(
            data,
            json!({
                "__proto__":"opaque", "enabled":"no", "workers":4, "notes":"a & b\nnext",
                "branch":"main", "targets":["linux"], "arch":"x64"
            })
        );
    }

    #[test]
    fn grouped_choices_validate_options_other_and_card_verdicts() {
        let (form, _reply) = Request::form(
            r#"
            <form>
              <label><input type=checkbox name=features value=a>Alpha</label>
              <label><input type=checkbox name=features value=b required>Beta</label>
              <label><input type=checkbox name=features value=c disabled>Unavailable</label>
              <input type=checkbox name=notify>
              <select name=one multiple><option value=v>Only</option></select>
              <booldeck yes="Keep" no="Remove">
                <card name=legacy>Legacy<input name=ignored></card>
                <card name=new yes="Adopt">New</card>
                <card name=later>Later</card>
              </booldeck>
            </form>
        "#,
        )
        .unwrap();
        let fields = &form.fields;
        assert!(field_value(&fields[0], "", &[2]).is_err());
        assert!(field_value(&fields[0], "c", &[]).is_err());
        assert!(field_value(&fields[0], "a", &[0]).is_err());
        assert_eq!(fields[3].options[0], "Keep");
        assert_eq!(fields[4].options[0], "Adopt");
        let response = form
            .submission(|index, field| match index {
                0 => field_value(field, " custom ", &[1, 0]),
                3 => field_value(field, "", &[1]),
                5 => field_value(field, "", &[2]),
                _ => field_value(field, "", &[0]),
            })
            .unwrap();
        let Response::Submit(data) = response else {
            panic!()
        };
        assert_eq!(
            data,
            json!({
                "features":["a","b","custom"], "notify":"on", "one":"v",
                "legacy":false, "new":true
            })
        );
    }

    #[test]
    fn invalid_form_values_stay_editable_until_corrected() {
        let (form, _reply) = Request::form(
            r#"
            <form>
              <input name=amount type=range min=1 max=5 required>
              <input name=mail type=email>
              <input name=site type=url>
              <input name=slug pattern="[a-z]+" minlength=2 maxlength=4>
              <textarea name=reason required maxlength=2></textarea>
            </form>
        "#,
        )
        .unwrap();
        let answer = |i: usize, text: &str| field_value(&form.fields[i], text, &[]);
        for text in [" ", "NaN", "0", "6"] {
            assert!(answer(0, text).is_err());
        }
        assert_eq!(answer(0, "2.5").unwrap(), json!(2.5));
        assert!(answer(1, "a@b@c").is_err());
        assert!(answer(2, "/relative").is_err());
        assert!(answer(3, "x").is_err());
        assert!(answer(3, "abc1").is_err());
        assert!(answer(3, "abcde").is_err());
        assert_eq!(answer(3, "abc").unwrap(), "abc");
        assert!(answer(4, " ").is_err());
        assert!(answer(4, "𝄞a").is_err());
        assert_eq!(answer(4, "𝄞").unwrap(), "𝄞");
    }

    #[test]
    fn oversized_forms_are_rejected_not_partially_answered() {
        assert!(Request::form(&"<input name=x>".repeat(MAX_FIELDS + 1)).is_none());
        assert!(Request::form(&"<div>".repeat(100)).is_none());
        assert!(Request::form(&"x".repeat(MAX_HTML + 1)).is_none());
    }
}
