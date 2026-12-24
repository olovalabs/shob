use super::*;
use std::fmt::Write as _;

const CELLS: usize = 4;
const EVENTS: usize = 12;
const VIEWS: usize = 6;
const OUTPUT_BYTES: usize = 8192;
const JSON_ROWS: usize = 32;

// Snapshots are cumulative. Project the wire format once, before it enters the
// transcript; never retain the original argument, event or JSON objects.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Report {
    pub(super) live: bool,
    rows: Vec<Row>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
enum Row {
    Cell {
        label: String,
        code: String,
        failed: bool,
    },
    Phase(String),
    Log(String),
    Call {
        label: String,
        detail: String,
        failed: bool,
    },
    Text(String),
    Table {
        headings: Vec<String>,
        numeric: Vec<bool>,
        rows: Vec<Vec<String>>,
        clipped: bool,
    },
    Json {
        depth: usize,
        label: String,
        branch: bool,
    },
    Markdown {
        text: String,
        spans: Vec<Span>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Span {
    range: std::ops::Range<usize>,
    bold: bool,
    italic: bool,
    code: bool,
}

fn clip(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.into();
    }
    format!("{}…", &text[..text.floor_char_boundary(limit)])
}

fn field(value: &Value, key: &str) -> String {
    clip(value[key].as_str().unwrap_or_default(), 240)
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

impl Report {
    pub(super) fn bytes(&self) -> usize {
        fn strings(items: &Vec<String>) -> usize {
            items.capacity() * size_of::<String>()
                + items.iter().map(String::capacity).sum::<usize>()
        }
        self.rows.capacity() * size_of::<Row>()
            + self
                .rows
                .iter()
                .map(|row| match row {
                    Row::Cell { label, code, .. } => label.capacity() + code.capacity(),
                    Row::Phase(text)
                    | Row::Log(text)
                    | Row::Text(text)
                    | Row::Json { label: text, .. } => text.capacity(),
                    Row::Call { label, detail, .. } => label.capacity() + detail.capacity(),
                    Row::Table {
                        headings,
                        numeric,
                        rows,
                        ..
                    } => {
                        strings(headings)
                            + numeric.capacity()
                            + rows.capacity() * size_of::<Vec<String>>()
                            + rows.iter().map(strings).sum::<usize>()
                    }
                    Row::Markdown { text, spans } => {
                        text.capacity() + spans.capacity() * size_of::<Span>()
                    }
                })
                .sum::<usize>()
    }

    pub(super) fn read(details: &Value, live: bool) -> Option<Self> {
        let mut rows = Vec::new();
        if let Some(notice) = details["notice"].as_str() {
            rows.push(Row::Log(clip(notice, 480)));
        }
        if let Some(job) = details["async"]["jobId"].as_str() {
            rows.push(Row::Phase(format!(
                "Background job {} · {}",
                clip(job, 128),
                field(&details["async"], "state")
            )));
        }
        let cells = list(&details["cells"]);
        let mut views_left = VIEWS;
        let mut json_left = JSON_ROWS;
        for (position, cell) in cells.iter().take(CELLS).enumerate() {
            let Some(status) = cell["status"].as_str() else {
                continue;
            };
            let number = cell["index"]
                .as_u64()
                .unwrap_or(position as u64)
                .saturating_add(1);
            let language = match cell["language"]
                .as_str()
                .or_else(|| details["language"].as_str())
            {
                Some("python" | "py") => "Python",
                Some("js") => "JavaScript",
                _ => "Eval",
            };
            let mut label = format!("{language} · Cell {number}");
            if let Some(title) = cell["title"].as_str().filter(|s| !s.is_empty()) {
                let _ = write!(label, " · {}", clip(title, 160));
            }
            let _ = write!(label, " · {}", clip(status, 24));
            if let Some(duration) = cell["durationMs"].as_u64() {
                let _ = write!(label, " · {duration} ms");
            }
            if let Some(code) = cell["exitCode"].as_i64() {
                let _ = write!(label, " · exit {code}");
            }
            rows.push(Row::Cell {
                label,
                code: clip(cell["code"].as_str().unwrap_or_default(), OUTPUT_BYTES),
                failed: status == "error",
            });
            events(&mut rows, cell);
            let output = cell["output"].as_str().unwrap_or_default();
            if live && list(&cell["views"]).is_empty() {
                let start = tool_previous_page(output, output.len());
                if start > 0 {
                    rows.push(Row::Log("… earlier output".into()));
                }
                if !output[start..].trim().is_empty() {
                    rows.push(Row::Text(output[start..].into()));
                }
            } else {
                printed(
                    &mut rows,
                    output,
                    list(&cell["views"]),
                    &mut views_left,
                    &mut json_left,
                );
            }
        }
        if cells.len() > CELLS {
            rows.push(Row::Log(format!("… {} more cells", cells.len() - CELLS)));
        }
        // Older transcripts sometimes duplicated all events at the call level.
        if !cells
            .iter()
            .take(CELLS)
            .any(|cell| !list(&cell["statusEvents"]).is_empty())
        {
            events(&mut rows, details);
        }
        (!rows.is_empty()).then_some(Self { live, rows })
    }
}

fn events(rows: &mut Vec<Row>, source: &Value) {
    let events = list(&source["statusEvents"]);
    let start = events.len().saturating_sub(EVENTS);
    let omitted = source["statusEventsElided"]
        .as_u64()
        .unwrap_or_default()
        .saturating_add(start as u64);
    if omitted > 0 {
        rows.push(Row::Log(format!("… {omitted} earlier events")));
    }
    for event in &events[start..] {
        let Some(op) = event["op"].as_str() else {
            continue;
        };
        let get = |key: &str| field(event, key);
        let mut label = match op {
            "phase" => {
                rows.push(Row::Phase(get("title")));
                continue;
            }
            "log" => {
                rows.push(Row::Log(get("message")));
                continue;
            }
            "workpool" => format!("Pool {} · {}", get("pool"), get("action")),
            "run" => format!("Shell · {}", get("cmd")),
            "grep" | "glob" => format!("{op} · {}", get("pattern")),
            "agent" => format!(
                "Agent {} · {} · {}",
                get("id"),
                get("status"),
                get("taskPreview")
            ),
            "judge_batch" => format!("Judge · {}", get("intent")),
            "mcp_progress" => format!("{} · {}", get("tool"), get("message")),
            _ => clip(op, 64),
        };
        if let Some(path) = event["path"].as_str() {
            let _ = write!(label, " · {}", clip(path, 240));
        }
        if let Some(count) = event["count"].as_u64() {
            let what = match event["action"].as_str() {
                Some("create") => "concurrency",
                Some("push") => "queued",
                Some("close") => "dropped",
                _ => "items",
            };
            let _ = write!(label, " · {what} {count}");
        } else if let Some(chars) = event["chars"].as_u64() {
            let _ = write!(label, " · {chars} chars");
        }
        let done = if op == "mcp_progress" {
            &event["progress"]
        } else {
            &event["done"]
        };
        if done.is_number() {
            let _ = write!(label, " · {done}");
            if let Value::Number(total) = &event["total"] {
                let _ = write!(label, "/{total}");
            }
        }
        if let Some(failed) = event["failed"].as_u64().filter(|&n| n > 0) {
            let _ = write!(label, " · {failed} failed");
        }
        let exit = event["code"].as_i64();
        if let Some(code) = exit {
            let _ = write!(label, " · exit {code}");
        }
        let failed = event["hasError"] == true
            || event["error"].is_string()
            || exit.is_some_and(|code| code != 0)
            || event["status"] == "failed";
        // Only project the display fields; in particular never expose env.value.
        let mut detail = ["error", "output", "preview", "detail"]
            .into_iter()
            .find_map(|key| event[key].as_str().filter(|v| !v.is_empty()))
            .map(|s| clip(s, 512))
            .unwrap_or_default();
        if detail.is_empty() && op == "glob" {
            for path in list(&event["matches"])
                .iter()
                .take(8)
                .filter_map(Value::as_str)
            {
                let _ = writeln!(detail, "{}", clip(path, CELL_BYTES));
            }
        }
        rows.push(Row::Call {
            label,
            detail,
            failed,
        });
    }
}

// Views replace exact spans, in print order. A clipped or invalid view must
// neither eat unmatched stdout nor move the cursor past a later valid view.
fn printed(
    rows: &mut Vec<Row>,
    output: &str,
    views: &[Value],
    views_left: &mut usize,
    json_left: &mut usize,
) {
    let end = output.floor_char_boundary(output.len().min(OUTPUT_BYTES));
    let mut rest = &output[..end];
    for entry in views.iter().take(32) {
        if *views_left == 0 {
            break;
        }
        let Some(text) = entry["text"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= rest.len())
        else {
            continue;
        };
        let Some((before, after)) = rest.split_once(text) else {
            continue;
        };
        let view = &entry["view"];
        let kind = view["kind"].as_str();
        let row = match kind {
            Some("table") => frame(view),
            Some("markdown") => view["text"].as_str().and_then(markdown),
            Some("json") if view.get("value").is_some() && *json_left > 0 => None,
            _ => continue,
        };
        if row.is_none() && kind != Some("json") {
            continue;
        }
        if !before.trim().is_empty() {
            rows.push(Row::Text(before.into()));
        }
        if let Some(row) = row {
            rows.push(row);
        } else {
            json_tree(rows, "", &view["value"], 0, json_left);
        }
        *views_left -= 1;
        rest = after;
    }
    if !rest.trim().is_empty() {
        rows.push(Row::Text(rest.into()));
    }
    if end < output.len() {
        rows.push(Row::Log("Preview limited · see raw output".into()));
    }
}

fn frame(view: &Value) -> Option<Row> {
    let columns = view["columns"].as_array()?;
    let values = view["rows"].as_array()?;
    if columns.is_empty() {
        return None;
    }
    let mut clipped = columns.len() > COLUMNS || values.len() > ROWS;
    let mut read = |v: &Value| {
        let text = v.as_str()?;
        clipped |= text.len() > CELL_BYTES;
        Some(clip(text, CELL_BYTES))
    };
    let headings = columns
        .iter()
        .take(COLUMNS)
        .map(|column| read(&column["head"]))
        .collect::<Option<_>>()?;
    let numeric = columns
        .iter()
        .take(COLUMNS)
        .map(|column| column["numeric"] == true)
        .collect();
    let rows = values
        .iter()
        .take(ROWS)
        .map(|row| {
            let cells = row
                .as_array()
                .filter(|cells| cells.len() == columns.len())?;
            cells
                .iter()
                .take(COLUMNS)
                .map(&mut read)
                .collect::<Option<Vec<_>>>()
        })
        .collect::<Option<_>>()?;
    Some(Row::Table {
        headings,
        numeric,
        rows,
        clipped,
    })
}

fn json_tree(rows: &mut Vec<Row>, key: &str, value: &Value, depth: usize, remaining: &mut usize) {
    *remaining -= 1;
    let mut label = if depth == 0 {
        String::new()
    } else {
        format!("{}: ", clip(key, CELL_BYTES))
    };
    let count = match value {
        Value::Object(map) => {
            let _ = write!(
                label,
                "{{{} {}}}",
                map.len(),
                if map.len() == 1 { "key" } else { "keys" }
            );
            map.len()
        }
        Value::Array(items) => {
            let _ = write!(
                label,
                "[{} {}]",
                items.len(),
                if items.len() == 1 { "item" } else { "items" }
            );
            items.len()
        }
        Value::String(text) => {
            let _ = write!(label, "{:?}", clip(text, 240));
            0
        }
        _ => {
            let _ = write!(label, "{value}");
            0
        }
    };
    let branch = count > 0 && depth < 5 && *remaining > 0;
    if count > 0 && !branch {
        label.push_str(" …");
    }
    rows.push(Row::Json {
        depth,
        label,
        branch,
    });
    if !branch {
        return;
    }
    let mut shown = 0;
    let mut child = |key: &str, value: &Value| {
        json_tree(rows, key, value, depth + 1, remaining);
        shown += 1;
        *remaining > 0
    };
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                if !child(key, item) {
                    break;
                }
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                if !child(&index.to_string(), item) {
                    break;
                }
            }
        }
        _ => unreachable!(),
    }
    if shown < count {
        rows.push(Row::Json {
            depth: depth + 1,
            label: format!("… {} more", count - shown),
            branch: false,
        });
    }
}

// Eval representations are untrusted. Style inline content without activating
// links, loading remote images or passing through embedded HTML.
fn markdown(source: &str) -> Option<Row> {
    if source.len() > MARKDOWN_BYTES {
        return None;
    }
    let mut text = String::new();
    let mut spans = Vec::new();
    let (mut bold, mut italic, mut code) = (0usize, 0usize, false);
    for event in Parser::new(source) {
        let inline = matches!(event, Event::Code(_));
        match event {
            Event::Start(Tag::Heading { .. } | Tag::Strong) => bold += 1,
            Event::End(TagEnd::Heading(_)) => {
                bold -= 1;
                text.push('\n');
            }
            Event::End(TagEnd::Strong) => bold -= 1,
            Event::Start(Tag::Emphasis) => italic += 1,
            Event::End(TagEnd::Emphasis) => italic -= 1,
            Event::Start(Tag::CodeBlock(_)) => code = true,
            Event::End(TagEnd::CodeBlock) => code = false,
            Event::Start(Tag::Item) => text.push_str("• "),
            Event::SoftBreak | Event::HardBreak | Event::End(TagEnd::Paragraph | TagEnd::Item) => {
                text.push('\n')
            }
            Event::Text(part) | Event::Code(part) => {
                let start = text.len();
                text.push_str(&part);
                if bold > 0 || italic > 0 || code || inline {
                    if spans.len() == 256 {
                        return None;
                    }
                    spans.push(Span {
                        range: start..text.len(),
                        bold: bold > 0,
                        italic: italic > 0,
                        code: code || inline,
                    });
                }
            }
            _ => {}
        }
    }
    (!text.trim().is_empty()).then_some(Row::Markdown { text, spans })
}

impl Report {
    pub(super) fn render(
        &self,
        mut body: Div,
        target: ChatRowTarget,
        index: usize,
        tool: &ChatTool,
        tokens: ThemeTokens,
        host: &UiHost,
    ) -> Div {
        body = body
            .debug_selector(|| "tool-eval".into())
            .gap(px(3.))
            .text_color(tokens.text_secondary);
        let mut slot = 0;
        let mut folded = None;
        for (position, row) in self.rows.iter().enumerate() {
            let line = div().min_w_0().w_full().whitespace_normal();
            match row {
                Row::Cell {
                    label,
                    code: detail,
                    failed,
                }
                | Row::Call {
                    label,
                    detail,
                    failed,
                } => {
                    let cell = matches!(row, Row::Cell { .. });
                    let color = if *failed {
                        tokens.block_failure
                    } else if cell {
                        tokens.text_primary
                    } else {
                        tokens.text_secondary
                    };
                    let line = line
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .text_color(color)
                        .when(cell, |v| {
                            v.font_weight(gpui::FontWeight::SEMIBOLD)
                                .debug_selector(|| "eval-cell".into())
                        })
                        .when(!cell, |v| {
                            v.pl(px(10.)).debug_selector(|| "eval-call".into())
                        });
                    if detail.is_empty() || slot >= tool.expanded_calls.len() {
                        body = body.child(line.child(label.clone()));
                        continue;
                    }
                    let open = tool.expanded_calls[slot];
                    let line = line
                        .when(!open, |v| v.child(tool_activity_chevron(false, tokens)))
                        .child(div().min_w_0().child(label.clone()));
                    body = body.child(tool_detail_button(
                        line,
                        target,
                        index,
                        Some(slot),
                        open,
                        tokens,
                        host,
                    ));
                    if open {
                        let text = SharedString::from(detail.clone());
                        let id =
                            format!("{}eval-{}-{index}-{slot}", target.prefix(), target.pane_id);
                        let state = if *failed && !cell {
                            ToolState::Failed
                        } else {
                            ToolState::Completed
                        };
                        body = body.child(chat_tool_output_block(
                            id.into(),
                            text.clone(),
                            text,
                            state,
                            false,
                            tokens,
                        ));
                    }
                    slot += 1;
                }
                Row::Phase(title) => {
                    body = body.child(
                        line.debug_selector(|| "eval-phase".into())
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(tokens.link)
                            .child(title.clone()),
                    )
                }
                Row::Log(message) => {
                    body = body.child(
                        line.debug_selector(|| "eval-log".into())
                            .text_color(tokens.text_muted)
                            .child(message.clone()),
                    )
                }
                Row::Text(text) => {
                    body = body.child(
                        line.child(ToolPlainText {
                            id: format!(
                                "{}eval-text-{}-{index}-{position}",
                                target.prefix(),
                                target.pane_id
                            )
                            .into(),
                            text: text.clone().into(),
                        }),
                    )
                }
                Row::Table {
                    headings,
                    rows,
                    numeric,
                    clipped,
                } => {
                    body = body.child(table(
                        line.flex().flex_col(),
                        headings,
                        rows,
                        numeric,
                        *clipped,
                        tokens,
                    ));
                }
                Row::Json {
                    depth,
                    label,
                    branch,
                } => {
                    let button = *branch && slot < tool.expanded_calls.len();
                    let child = slot;
                    if button {
                        slot += 1;
                    }
                    if folded.is_some_and(|parent| *depth > parent) {
                        continue;
                    }
                    folded = None;
                    let line = line
                        .debug_selector(|| "eval-json".into())
                        .pl(px(*depth as f32 * 12.))
                        .font_family(MONO_FONT);
                    if button {
                        let open = !tool.expanded_calls[child];
                        if !open {
                            folded = Some(*depth);
                        }
                        let line = line
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .text_color(tokens.link)
                            .when(!open, |v| v.child(tool_activity_chevron(false, tokens)))
                            .child(label.clone());
                        body = body.child(tool_detail_button(
                            line,
                            target,
                            index,
                            Some(child),
                            open,
                            tokens,
                            host,
                        ));
                    } else {
                        body = body.child(line.child(label.clone()));
                    }
                }
                Row::Markdown { text, spans } => {
                    let styled =
                        StyledText::new(text.clone()).with_highlights(spans.iter().map(|span| {
                            (
                                span.range.clone(),
                                gpui::HighlightStyle {
                                    color: span.code.then_some(tokens.link),
                                    font_weight: span.bold.then_some(gpui::FontWeight::BOLD),
                                    font_style: span.italic.then_some(gpui::FontStyle::Italic),
                                    ..Default::default()
                                },
                            )
                        }));
                    body = body.child(line.debug_selector(|| "eval-markdown".into()).child(styled));
                }
            }
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn eval_live_snapshots_replace_each_other_and_cannot_reopen_a_failed_cell() {
        let mut messages = Vec::new();
        let id = Some("cell".to_owned());
        push_chat_event(
            &mut messages,
            AgentEvent::ToolStart {
                id: id.clone(),
                name: "eval".into(),
                input: "{}".into(),
            },
        );
        let update = AgentEvent::ToolUpdate {
            id: id.clone(),
            name: "eval".into(),
            output: String::new(),
        };
        let record = json!({"partialResult":{"details":{"cells":[{
            "status":"running", "language":"python", "index":0, "code":"phase('Scan')",
            "statusEvents":[{"op":"phase","title":"Scan"}, {"op":"log","message":"starting"},
                {"op":"workpool","pool":"p","action":"push","count":4},
                {"op":"run","cmd":"exit 2","code":2,"output":"oops"}]
        }]}}});
        for _ in 0..2 {
            push_chat_event(&mut messages, supplements(&record, &update).unwrap());
        }
        let tool = messages[0].tool.as_ref().unwrap();
        assert!(tool.expanded);
        let Some(Structured::Eval(report)) = tool.structured.as_deref() else {
            panic!()
        };
        assert!(report.live);
        assert!(matches!(&report.rows[..], [
            Row::Cell { .. }, Row::Phase(phase), Row::Log(log), Row::Call { label, .. },
            Row::Call { failed: true, detail, .. },
        ] if phase == "Scan" && log == "starting" && label.contains("queued 4") && detail == "oops"));
        push_chat_event(
            &mut messages,
            AgentEvent::ToolEnd {
                id,
                name: "eval".into(),
                output: "aborted".into(),
                failed: true,
            },
        );
        push_chat_event(&mut messages, supplements(&record, &update).unwrap());
        let tool = messages[0].tool.as_ref().unwrap();
        assert!(tool.structured.is_none());
        assert_eq!(tool.output.as_str(), "aborted");
    }

    #[test]
    fn eval_replaces_repeated_prints_in_order_and_preserves_unmatched_stdout() {
        let details = json!({"cells":[{"index":0,"status":"complete","durationMs":42,
        "language":"js","output":"first X middle X last M tail","views":[
            {"text":"gone","view":{"kind":"json","value":"discarded"}},
            {"text":"X","view":{"kind":"table","columns":[{"head":"N","numeric":true}],"rows":[["42"]]}},
            {"text":"X","view":{"kind":"json","value":{"key":false}}},
            {"text":"M","view":{"kind":"markdown","text":"**Good** [report](https://invalid.test)"}}
        ]}]});
        let report = Report::read(&details, false).unwrap();
        assert!(matches!(&report.rows[..], [
            Row::Cell { label, .. }, Row::Text(first), Row::Table { numeric, rows, .. },
            Row::Text(middle), Row::Json { branch: true, .. }, Row::Json { label: key, .. },
            Row::Text(last), Row::Markdown { text, spans }, Row::Text(tail),
        ] if label.contains("42 ms") && first == "first " && numeric == &[true]
            && rows[0][0] == "42" && middle == " middle " && key == "key: false"
            && last == " last " && text.trim() == "Good report" && spans[0].bold && tail == " tail"));
    }

    #[test]
    fn eval_handles_background_handoff_elision_and_malformed_views() {
        let details = json!({"async":{"state":"running","jobId":"job"},
        "statusEventsElided":7,"statusEvents":[{"op":"log","message":"old format"}],
        "cells":[{"status":"running","output":"plain","views":[
            {"text":"plain","view":{"kind":"table","columns":[{"head":"x"}],"rows":[[]]}}
        ]}]});
        let view = Structured::eval(&details, false).unwrap();
        assert!(!view.is_live_eval());
        let Structured::Eval(report) = view else {
            panic!()
        };
        assert!(matches!(&report.rows[..], [
            Row::Phase(job), Row::Cell { .. }, Row::Text(output), Row::Log(omitted), Row::Log(message),
        ] if job.contains("job · running") && output == "plain"
            && omitted.contains("7 earlier") && message == "old format"));
    }
}
