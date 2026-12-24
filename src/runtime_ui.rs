use crate::agent_bridge::AgentEvent;
use gpui::{
    Div, InteractiveElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div,
    px,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Notice {
    Nit,
    Concern,
    Blocker,
    Rule,
}

impl Notice {
    pub(crate) fn color(self, tokens: crate::ThemeTokens) -> gpui::Hsla {
        match self {
            Self::Blocker => tokens.block_failure,
            Self::Concern | Self::Rule => tokens.block_warning,
            Self::Nit => tokens.link,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Nit => "Advisor · Nit",
            Self::Concern => "Advisor · Concern",
            Self::Blocker => "Advisor · Blocker",
            Self::Rule => "Stream rule triggered",
        }
    }
}

fn excerpt(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit)]
}

pub(crate) fn advisor(message: &Value, events: &mut Vec<AgentEvent>) {
    if message["role"] != "custom"
        || message["customType"] != "advisor"
        || message["display"] == false
    {
        return;
    }
    let start = events.len();
    for entry in message["details"]["notes"]
        .as_array()
        .into_iter()
        .flatten()
        .take(32)
    {
        let Some(note) = entry["note"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let kind = match entry["severity"].as_str() {
            Some("blocker") => Notice::Blocker,
            Some("concern") => Notice::Concern,
            _ => Notice::Nit,
        };
        let note = excerpt(note, 8192);
        let text = match entry["advisor"].as_str().filter(|s| !s.is_empty()) {
            Some(name) => format!("{}: {note}", excerpt(name, 128)),
            None => note.to_owned(),
        };
        events.push(AgentEvent::Notice(kind, text));
    }
    if start == events.len()
        && let Some(text) = message["content"].as_str().filter(|s| !s.is_empty())
    {
        events.push(AgentEvent::Status(excerpt(text, 8192).to_owned()));
    }
}

pub(crate) fn rules(record: &Value, events: &mut Vec<AgentEvent>) {
    for rule in record["rules"].as_array().into_iter().flatten().take(16) {
        let Some(name) = rule["name"].as_str() else {
            continue;
        };
        let mut text = excerpt(name, 256).to_owned();
        if let Some(content) = rule["content"].as_str().filter(|text| !text.is_empty()) {
            text.push('\n');
            text.push_str(excerpt(content, 4096));
        }
        events.push(AgentEvent::Notice(Notice::Rule, text));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    Above,
    Below,
    Status,
}

#[derive(Clone, Debug)]
pub enum Update {
    Widget(Placement, String, String),
    Draft(String),
}

impl Update {
    pub(crate) fn bytes(&self) -> usize {
        match self {
            Self::Widget(_, key, text) => key.capacity() + text.capacity(),
            Self::Draft(text) => text.capacity(),
        }
    }

    pub(crate) fn decode(record: &Value) -> Option<Self> {
        let key = |name: &str| {
            record[name]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 256)
                .map(str::to_owned)
        };
        match record["method"].as_str()? {
            "setStatus" => Some(Self::Widget(
                Placement::Status,
                key("statusKey")?,
                excerpt(record["statusText"].as_str().unwrap_or_default(), 1024).to_owned(),
            )),
            "setWidget" => {
                let placement = if record["widgetPlacement"] == "belowEditor" {
                    Placement::Below
                } else {
                    Placement::Above
                };
                let mut text = String::new();
                for line in record["widgetLines"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(32)
                    .filter_map(Value::as_str)
                {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(excerpt(line, 8192 - text.len()));
                    if text.len() >= 8192 {
                        break;
                    }
                }
                Some(Self::Widget(placement, key("widgetKey")?, text))
            }
            "set_editor_text" => Some(Self::Draft(
                record["text"]
                    .as_str()
                    .filter(|s| s.len() <= 64 * 1024)?
                    .to_owned(),
            )),
            _ => None,
        }
    }
}

// Extension state belongs to the live worker, not the saved conversation.
#[derive(Default)]
pub(crate) struct Extensions {
    items: Vec<(Placement, String, SharedString)>,
    pub(crate) draft: Option<String>,
}

impl Extensions {
    pub(crate) fn finish_turn(&mut self) {
        self.items.retain(|(placement, key, _)| {
            *placement != Placement::Status
                || !matches!(key.as_str(), "shob-working" | "shob-advisor")
        });
    }

    pub(crate) fn apply(&mut self, update: Update) {
        match update {
            Update::Draft(text) => self.draft = (!text.is_empty()).then_some(text),
            Update::Widget(placement, key, text) => {
                let status = placement == Placement::Status;
                let index = self
                    .items
                    .iter()
                    .position(|(p, k, _)| (*p == Placement::Status) == status && *k == key);
                if let Some(i) = index {
                    if text.is_empty() {
                        self.items.remove(i);
                    } else {
                        self.items[i] = (placement, key, text.into());
                    }
                } else if !text.is_empty() && self.items.len() < 16 {
                    self.items.push((placement, key, text.into()));
                }
            }
        }
    }

    pub(crate) fn render(
        &self,
        pane: usize,
        below: bool,
        tokens: &crate::theme::ThemeTokens,
    ) -> Option<Div> {
        let mut lines = self
            .items
            .iter()
            .filter(|(p, _, _)| (*p != Placement::Above) == below)
            .peekable();
        lines.peek()?;
        let id = if below {
            "extension-below"
        } else {
            "extension-above"
        };
        Some(
            div().child(
                div()
                    .id((id, pane))
                    .debug_selector(move || id.into())
                    .max_h(px(92.0))
                    .overflow_y_scroll()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(tokens.text_muted)
                    .children(
                        lines.map(|(_, _, text)| div().whitespace_normal().child(text.clone())),
                    ),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extension_updates_replace_move_and_clear_without_crossing_namespaces() {
        let mut ui = Extensions::default();
        for frame in [
            json!({"method":"setWidget","widgetKey":"task","widgetLines":["old"]}),
            json!({"method":"setStatus","statusKey":"task","statusText":"busy"}),
            json!({"method":"setWidget","widgetKey":"task","widgetPlacement":"belowEditor","widgetLines":["new", "line"]}),
        ] {
            ui.apply(Update::decode(&frame).unwrap());
        }
        assert_eq!(ui.items.len(), 2);
        assert_eq!(ui.items[0].0, Placement::Below);
        assert_eq!(ui.items[0].2.as_str(), "new\nline");
        ui.apply(Update::decode(&json!({"method":"setWidget","widgetKey":"task"})).unwrap());
        assert_eq!(ui.items[0].2.as_str(), "busy");
        ui.apply(Update::decode(&json!({"method":"setStatus","statusKey":"task"})).unwrap());
        assert!(ui.items.is_empty());
    }
}
