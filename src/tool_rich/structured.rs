use super::*;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

mod actions;
mod eval;

const ROWS: usize = 16;
const COLUMNS: usize = 6;
const CELL_BYTES: usize = 128;
const FORM_BYTES: usize = 360;
const MARKDOWN_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum Structured {
    Eval(eval::Report),
    Table {
        headings: Vec<String>,
        rows: Vec<Vec<String>>,
        clipped: bool,
    },
    Form {
        answers: Vec<(String, String)>,
        notes: Vec<(String, String)>,
        timed_out: bool,
    },
}

impl Structured {
    pub(super) fn eval(details: &Value, live: bool) -> Option<Self> {
        eval::Report::read(details, live).map(Self::Eval)
    }

    pub(crate) fn is_live_eval(&self) -> bool {
        matches!(self, Self::Eval(report) if report.live)
    }

    pub(super) fn read(name: &str, details: &Value, output: &str) -> Option<Self> {
        if let Some(actions) = actions::read(name, details) {
            return Some(actions);
        }
        if name == "ask" && details["answers"].is_array() {
            return Self::form(details);
        }
        Self::table(&details["structuredContent"]).or_else(|| Self::markdown(output))
    }

    pub(crate) fn bytes(&self) -> usize {
        fn strings(values: &Vec<String>) -> usize {
            values.capacity() * size_of::<String>()
                + values.iter().map(String::capacity).sum::<usize>()
        }
        size_of::<Self>()
            + match self {
                Self::Eval(report) => report.bytes(),
                Self::Table { headings, rows, .. } => {
                    strings(headings)
                        + rows.capacity() * size_of::<Vec<String>>()
                        + rows.iter().map(strings).sum::<usize>()
                }
                Self::Form { answers, notes, .. } => [answers, notes]
                    .into_iter()
                    .map(|rows| {
                        rows.capacity() * size_of::<(String, String)>()
                            + rows
                                .iter()
                                .map(|(key, value)| key.capacity() + value.capacity())
                                .sum::<usize>()
                    })
                    .sum(),
            }
    }

    fn form(details: &Value) -> Option<Self> {
        let answers: Vec<_> = details["answers"]
            .as_array()?
            .iter()
            .take(ROWS)
            .filter_map(|answer| {
                let label = question(answer)?;
                answer["answer"]
                    .is_string()
                    .then(|| (label, bounded(&answer["answer"], FORM_BYTES)))
            })
            .collect();
        let notes: Vec<_> = details["notes"]
            .as_array()
            .into_iter()
            .flatten()
            .take(ROWS)
            .filter_map(|note| {
                let mut label = question(note)?;
                let option = bounded(&note["option"], CELL_BYTES);
                if !option.is_empty() {
                    label.push_str(" · ");
                    label.push_str(&option);
                }
                if note["unchosen"] == true {
                    label.push_str(" (not selected)");
                }
                note["text"]
                    .is_string()
                    .then(|| (label, bounded(&note["text"], FORM_BYTES)))
            })
            .collect();
        let timed_out = details["timedOut"] == true;
        (!answers.is_empty() || !notes.is_empty() || timed_out).then_some(Self::Form {
            answers,
            notes,
            timed_out,
        })
    }

    fn table(structured: &Value) -> Option<Self> {
        // MCP list returns are commonly wrapped under `result`; named datasets use `rows`.
        let items = structured["rows"]
            .as_array()
            .or_else(|| structured["result"].as_array())?;
        let first = items.first()?;
        let columns = structured["columns"].as_array();
        let (headings, width, rows) = if let Some(columns) = columns.filter(|_| first.is_array()) {
            let labels = columns
                .iter()
                .take(COLUMNS)
                .map(|label| label.as_str().map(|_| bounded(label, CELL_BYTES)))
                .collect::<Option<Vec<_>>>()?;
            let rows = items
                .iter()
                .take(ROWS)
                .map(|item| {
                    let row = item.as_array().filter(|row| row.len() == columns.len())?;
                    row.iter()
                        .take(COLUMNS)
                        .map(cell)
                        .collect::<Option<Vec<_>>>()
                })
                .collect::<Option<Vec<_>>>()?;
            (labels, columns.len(), rows)
        } else {
            let first = first.as_object()?;
            let rows = items
                .iter()
                .take(ROWS)
                .map(|item| {
                    let row = item.as_object().filter(|row| row.len() == first.len())?;
                    first
                        .keys()
                        .take(COLUMNS)
                        .map(|key| cell(row.get(key)?))
                        .collect::<Option<Vec<_>>>()
                })
                .collect::<Option<Vec<_>>>()?;
            let labels = first
                .keys()
                .take(COLUMNS)
                .map(|key| key[..key.floor_char_boundary(CELL_BYTES.min(key.len()))].to_owned())
                .collect::<Vec<_>>();
            (labels, first.len(), rows)
        };
        (!headings.is_empty()).then_some(Self::Table {
            headings,
            rows,
            clipped: width > COLUMNS || items.len() > ROWS,
        })
    }

    fn markdown(text: &str) -> Option<Self> {
        if text.len() > MARKDOWN_BYTES || !text.contains('|') {
            return None;
        }
        let mut events = Parser::new_ext(text, Options::ENABLE_TABLES);
        let width = events.find_map(|event| match event {
            Event::Start(Tag::Table(columns)) => Some(columns.len()),
            _ => None,
        })?;
        let mut headings = Vec::new();
        let mut rows = Vec::new();
        let mut row = Vec::new();
        let mut value = String::new();
        let mut clipped = width > COLUMNS;
        for event in events {
            match event {
                Event::Text(text) | Event::Code(text) if row.len() < COLUMNS => {
                    let remaining = CELL_BYTES - value.len();
                    value.push_str(&text[..text.floor_char_boundary(remaining.min(text.len()))]);
                }
                Event::End(TagEnd::TableCell) if row.len() < COLUMNS => {
                    row.push(std::mem::take(&mut value))
                }
                Event::End(TagEnd::TableHead) => headings = std::mem::take(&mut row),
                Event::End(TagEnd::TableRow) => {
                    if rows.len() == ROWS {
                        clipped = true;
                        break;
                    }
                    rows.push(std::mem::take(&mut row));
                }
                Event::End(TagEnd::Table) => break,
                _ => {}
            }
        }
        (!headings.is_empty() && !rows.is_empty()).then_some(Self::Table {
            headings,
            rows,
            clipped,
        })
    }
}

fn question(row: &Value) -> Option<String> {
    let question = row["question"]
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .map_or(&row["name"], |_| &row["question"]);
    question.is_string().then(|| bounded(question, CELL_BYTES))
}

fn cell(value: &Value) -> Option<String> {
    Some(match value {
        Value::String(_) => bounded(value, CELL_BYTES),
        Value::Null => "—".into(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        _ => return None,
    })
}

pub(super) fn render(
    target: ChatRowTarget,
    index: usize,
    tool: &ChatTool,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Option<Div> {
    let body = tool_activity_branch(tokens)
        .ml(px(8.))
        .pl(px(8.))
        .py(px(4.))
        .flex()
        .flex_col()
        .min_w_0()
        .text_size(px(12.));
    Some(match tool.structured.as_deref()? {
        Structured::Eval(report) => report.render(body, target, index, tool, tokens, host),
        Structured::Table {
            headings,
            rows,
            clipped,
        } => table(body, headings, rows, &[], *clipped, tokens),
        Structured::Form {
            answers,
            notes,
            timed_out,
        } => {
            let fields = |items: &[(String, String)]| {
                items
                    .iter()
                    .map(|(label, value)| {
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .py(px(3.))
                            .child(div().text_color(tokens.text_muted).child(label.clone()))
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_color(tokens.text_primary)
                                    .child(value.clone()),
                            )
                    })
                    .collect::<Vec<_>>()
            };
            body.debug_selector(|| "tool-form-result".into())
                .when(*timed_out, |view| {
                    view.child(div().text_color(tokens.text_muted).child("Form timed out"))
                })
                .children(fields(answers))
                .when(!notes.is_empty(), |view| {
                    view.child(
                        div()
                            .pt(px(4.))
                            .text_color(tokens.text_muted)
                            .child("Notes"),
                    )
                })
                .children(fields(notes))
        }
    })
}

fn table(
    body: Div,
    headings: &[String],
    rows: &[Vec<String>],
    numeric: &[bool],
    clipped: bool,
    tokens: ThemeTokens,
) -> Div {
    let line = |cells: &[String], heading: bool| {
        div()
            .w_full()
            .min_w_0()
            .flex()
            .gap(px(8.))
            .py(px(3.))
            .border_b_1()
            .border_color(tokens.border_subtle)
            .children(cells.iter().enumerate().map(|(index, text)| {
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(numeric.get(index) == Some(&true), |cell| cell.text_right())
                    .text_color(if heading {
                        tokens.text_primary
                    } else {
                        tokens.text_secondary
                    })
                    .child(text.clone())
            }))
    };
    body.debug_selector(|| "tool-result-table".into())
        .child(line(headings, true))
        .children(rows.iter().map(|cells| line(cells, false)))
        .when(clipped, |view| {
            view.child(
                div()
                    .pt(px(4.))
                    .text_color(tokens.text_muted)
                    .child("Preview limited · see raw output"),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn form_results_distinguish_notes_from_submitted_values() {
        let value = json!({"answers":[{"name":"color","question":"Accent?","answer":"Green"}],
            "notes":[{"name":"color","question":"Accent?","option":"Red","unchosen":true,"text":"Too bright"}],
            "timedOut":true});
        match Structured::read("ask", &value, "{}") {
            Some(Structured::Form {
                answers,
                notes,
                timed_out,
            }) => {
                assert_eq!(answers, [("Accent?".into(), "Green".into())]);
                assert_eq!(
                    notes,
                    [("Accent? · Red (not selected)".into(), "Too bright".into())]
                );
                assert!(timed_out);
            }
            other => panic!("expected form result, got {other:?}"),
        }
        assert!(Structured::read("unrelated", &value, "{}").is_none());
    }

    #[test]
    fn structured_rows_align_by_key_and_markdown_links_remain_inert() {
        let structured = json!({"structuredContent":{"rows":[{"status":"ready","item":"A"},{"item":"B","status":null}]}});
        let Some(Structured::Table { headings, rows, .. }) =
            Structured::read("list", &structured, "")
        else {
            panic!("expected a native table");
        };
        let item = headings
            .iter()
            .position(|heading| heading == "item")
            .unwrap();
        let status = headings
            .iter()
            .position(|heading| heading == "status")
            .unwrap();
        assert_eq!((&*rows[0][item], &*rows[0][status]), ("A", "ready"));
        assert_eq!((&*rows[1][item], &*rows[1][status]), ("B", "—"));
        let output =
            "| File | Status |\n| --- | --- |\n| [report](https://example.org/report) | Ready |\n";
        let Some(Structured::Table { rows, .. }) = Structured::markdown(output) else {
            panic!("expected a markdown table");
        };
        assert_eq!(rows[0], ["report", "Ready"]);
    }
}
