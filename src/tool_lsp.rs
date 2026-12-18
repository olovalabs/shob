use crate::{
    ChatRowTarget, ChatTool, MONO_FONT, ThemeTokens, ToolState, UiHost, agent_bridge::AgentEvent,
    clip_tool_text, file_icons, tool_activity_chevron, tool_activity_icon, tool_activity_row,
    tool_detail_button, tool_path_link,
};
use gpui::{
    Div, InteractiveElement, MouseButton, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, div, prelude::FluentBuilder, px, relative, svg,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
    sync::{Arc, OnceLock},
};

const RETAIN: usize = 64;
const SHOW: usize = 8;
pub(crate) const MORE_RESULTS: usize = 0;

type Coordinate = (String, u32, u32);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    action: String,
    target: Option<String>,
    server: Option<String>,
    summary: Option<String>,
    failed: bool,
    count: Option<usize>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    scope_line: Option<u32>,
    #[serde(default)]
    file_count: Option<usize>,
    #[serde(default)]
    notice: Option<String>,
    #[serde(default)]
    backend_truncated: bool,
    rows: Vec<Row>,
    #[serde(skip)]
    grouped_rows: OnceLock<Arc<[FileGroup]>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Row {
    path: String,
    #[serde(default)]
    display_path: Option<String>,
    line: u32,
    column: u32,
    note: Option<String>,
    severity: Option<Severity>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    symbol_name: Option<String>,
    #[serde(default)]
    symbol_kind: Option<u8>,
    #[serde(default)]
    container: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

impl Severity {
    fn label(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Warning => "Warning",
            Self::Info => "Info",
            Self::Hint => "Hint",
        }
    }
}

fn action_title(action: &str) -> &'static str {
    match action {
        "definition" => "Definition",
        "type_definition" => "Type definition",
        "implementation" => "Implementation",
        "references" => "References",
        "symbols" => "Symbols",
        "hover" => "Hover",
        "diagnostics" => "Diagnostics",
        "status" => "Status",
        "capabilities" => "Capabilities",
        "rename" => "Rename",
        "rename_file" => "Rename file",
        "code_actions" => "Code actions",
        "reload" => "Reload",
        "request" => "Request",
        _ => "Result",
    }
}

fn action_noun(action: &str, count: usize) -> &'static str {
    match (action, count == 1) {
        ("references", true) => "reference",
        ("references", false) => "references",
        ("definition", true) => "definition",
        ("definition", false) => "definitions",
        ("type_definition", true) => "type definition",
        ("type_definition", false) => "type definitions",
        ("implementation", true) => "implementation",
        ("implementation", false) => "implementations",
        ("symbols", true) => "symbol",
        ("symbols", false) => "symbols",
        ("diagnostics", true) => "diagnostic",
        ("diagnostics", false) => "diagnostics",
        (_, true) => "result",
        (_, false) => "results",
    }
}
fn is_search(action: &str) -> bool {
    matches!(
        action,
        "definition" | "type_definition" | "implementation" | "references" | "symbols"
    )
}
fn kind_label(kind: u8) -> Option<&'static str> {
    const NAMES: [&str; 26] = [
        "File",
        "Module",
        "Namespace",
        "Package",
        "Class",
        "Method",
        "Property",
        "Field",
        "Constructor",
        "Enum",
        "Interface",
        "Function",
        "Variable",
        "Constant",
        "String",
        "Number",
        "Boolean",
        "Array",
        "Object",
        "Key",
        "Null",
        "Enum member",
        "Struct",
        "Event",
        "Operator",
        "Type parameter",
    ];
    kind.checked_sub(1)
        .and_then(|kind| NAMES.get(usize::from(kind)).copied())
}

fn brief(text: &str, max: usize) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let compact = text
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(max)
        .collect::<String>();
    (!compact.is_empty()).then_some(compact)
}

/// Accept local filesystem paths only. Never open HTTP, custom protocols, parent traversal,
/// newline-bearing or opaque paths suggested by the language server. Absolute file URIs may
/// legitimately point into external source dependencies (e.g. the Rust standard library).
fn local_path(path: &str) -> Option<String> {
    if path.is_empty() || path.len() > 4096 || path.chars().any(char::is_control) {
        return None;
    }
    let path = if path.starts_with("file:") {
        let url = url::Url::parse(path).ok()?;
        if url.query().is_some()
            || url.fragment().is_some()
            || url
                .host_str()
                .is_some_and(|host| !host.eq_ignore_ascii_case("localhost"))
        {
            return None;
        }
        url.to_file_path().ok()?
    } else {
        if path.contains("://") || (path.contains(':') && !Path::new(path).is_absolute()) {
            return None;
        }
        PathBuf::from(path)
    };
    if path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    let text = path.to_str()?;
    if text.chars().any(char::is_control) {
        return None;
    }
    Some(text.into())
}

fn position(value: &Value) -> Option<u32> {
    let n = u32::try_from(value.as_u64()?).ok()?;
    (n > 0).then_some(n)
}

fn typed_row(value: &Value) -> Option<Row> {
    let severity = match value["severity"].as_u64() {
        Some(1) => Some(Severity::Error),
        Some(2) => Some(Severity::Warning),
        Some(3) => Some(Severity::Info),
        Some(4) => Some(Severity::Hint),
        _ => None,
    };
    Some(Row {
        path: local_path(value["uri"].as_str().or_else(|| value["path"].as_str())?)?,
        display_path: value["displayPath"]
            .as_str()
            .and_then(local_path)
            .filter(|p| Path::new(p).is_relative()),
        line: position(&value["line"])?,
        column: position(&value["column"]).unwrap_or(1),
        note: value["message"]
            .as_str()
            .or_else(|| value["detail"].as_str())
            .and_then(|note| brief(note, 240)),
        severity,
        source: value["source"]
            .as_str()
            .and_then(|line| source_preview(line)),
        symbol_name: value["name"].as_str().and_then(|name| brief(name, 180)),
        symbol_kind: value["kind"].as_u64().and_then(|n| u8::try_from(n).ok()),
        container: value["container"]
            .as_str()
            .and_then(|name| brief(name, 180)),
    })
}

/// Older Shob responses print location rows as `path:line:column`.
/// Extract only a coordinate at a whole row boundary, never incidental filenames in prose.
fn location_row(text: &str) -> Option<Row> {
    let text = text.strip_prefix("  ")?;
    if text.starts_with(char::is_whitespace) {
        return None;
    }
    let (path_line, column) = text.trim_end().rsplit_once(':')?;
    let (path, line) = path_line.rsplit_once(':')?;
    let (line, column) = (line.parse::<u32>().ok()?, column.parse::<u32>().ok()?);
    if line == 0 || column == 0 {
        return None;
    }
    Some(Row {
        path: local_path(path)?,
        display_path: None,
        line,
        column,
        note: None,
        severity: None,
        source: None,
        symbol_name: None,
        symbol_kind: None,
        container: None,
    })
}

fn source_preview(text: &str) -> Option<String> {
    let text = &text[..text.floor_char_boundary(text.len().min(1024))];
    brief(&text.replace('\t', "    "), 240)
}

/// Match Shob's exact location + indented context format. Nearby context is not a hit.
/// This augments typed rows without rereading source (which may have changed since the search).
fn text_locations(output: &str) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut last = None;
    for line in output.lines().take(768) {
        if let Some(row) = location_row(line) {
            if rows.len() == RETAIN {
                break;
            }
            rows.push(row);
            last = Some(rows.len() - 1);
        } else if let Some(context) = line.strip_prefix("    ") {
            if let Some(index) = last
                && let Some((number, snippet)) = context.split_once(':')
                && number.parse::<u32>().ok() == Some(rows[index].line)
            {
                rows[index].source = source_preview(snippet);
            }
        } else {
            last = None;
        }
    }
    rows
}

fn coords(row: &Row, path: &str) -> Coordinate {
    (path.to_owned(), row.line, row.column)
}

#[derive(Debug)]
struct FileGroup {
    rows: Vec<usize>,
}

fn group_rows(rows: &[Row]) -> Vec<FileGroup> {
    let mut files = Vec::<FileGroup>::new();
    let mut places = HashMap::new();
    for (row_index, row) in rows.iter().enumerate() {
        let group_index = *places.entry(row.path.as_str()).or_insert_with(|| {
            let index = files.len();
            files.push(FileGroup { rows: Vec::new() });
            index
        });
        files[group_index].rows.push(row_index);
    }
    files
}

impl Report {
    pub(crate) fn retained_bytes(&self) -> usize {
        self.action.capacity()
            + self.target.as_ref().map_or(0, String::capacity)
            + self.server.as_ref().map_or(0, String::capacity)
            + self.summary.as_ref().map_or(0, String::capacity)
            + self.scope.as_ref().map_or(0, String::capacity)
            + self.notice.as_ref().map_or(0, String::capacity)
            + self.rows.capacity() * std::mem::size_of::<Row>()
            + self
                .rows
                .iter()
                .map(|row| {
                    row.path.capacity()
                        + row.display_path.as_ref().map_or(0, String::capacity)
                        + row.note.as_ref().map_or(0, String::capacity)
                        + row.source.as_ref().map_or(0, String::capacity)
                        + row.symbol_name.as_ref().map_or(0, String::capacity)
                        + row.container.as_ref().map_or(0, String::capacity)
                })
                .sum::<usize>()
    }

    fn decode(details: &Value, output: &str, failed: bool) -> Option<Self> {
        let action = brief(details["action"].as_str()?, 32)?;
        let typed = details["locations"].as_array();
        let mut rows = typed
            .into_iter()
            .flatten()
            .take(RETAIN)
            .filter_map(typed_row)
            .collect::<Vec<_>>();
        let end = output.floor_char_boundary(output.len().min(48_000));
        // The trailing line may have been cut short. It is not an authoritative source excerpt.
        let output = if end < output.len() {
            &output[..output[..end].rfind('\n').unwrap_or(end)]
        } else {
            &output[..end]
        };
        let failed = failed || details["success"] == false;
        let request = &details["request"];
        let scope = request["file"].as_str().and_then(|text| brief(text, 240));
        let summary = if action == "status" && !failed {
            let body = output
                .lines()
                .filter_map(|line| brief(line, 180))
                .take(9)
                .collect::<Vec<_>>()
                .join("\n");
            (!body.is_empty()).then_some(body)
        } else {
            output.lines().find_map(|line| brief(line, 300))
        };
        if is_search(&action) && action != "symbols" {
            let old = text_locations(output);
            if typed.is_none() {
                rows = old;
            } else {
                let mut snippets = old
                    .into_iter()
                    .filter_map(|row| Some((coords(&row, &row.path), row.source?)))
                    .collect::<HashMap<_, _>>();
                for row in &mut rows {
                    let source = row
                        .display_path
                        .as_deref()
                        .and_then(|path| snippets.remove(&coords(row, path)))
                        .or_else(|| snippets.remove(&coords(row, &row.path)));
                    if row.source.is_none() {
                        row.source = source;
                    }
                }
            }
        }
        if action == "symbols"
            && typed.is_none()
            && let Some(path) = request["file"].as_str().and_then(local_path)
        {
            rows = output
                .lines()
                .take(384)
                .filter_map(|line| {
                    let (name, coordinate) = line.trim().rsplit_once(" @ line ")?;
                    let (number, container) = coordinate.split_once(" (in ").map_or(
                        (coordinate, None),
                        |(number, container)| {
                            (
                                number,
                                container
                                    .strip_suffix(')')
                                    .and_then(|text| brief(text, 180)),
                            )
                        },
                    );
                    let line = number.parse::<u32>().ok()?;
                    if line == 0 {
                        return None;
                    }
                    Some(Row {
                        path: path.clone(),
                        display_path: None,
                        line,
                        column: 1,
                        note: None,
                        severity: None,
                        source: None,
                        symbol_name: brief(name, 160),
                        symbol_kind: None,
                        container,
                    })
                })
                .take(RETAIN)
                .collect();
        }
        if action == "symbols" && typed.is_none() && rows.is_empty() {
            rows = output
                .lines()
                .take(384)
                .filter_map(|line| {
                    let (label, coordinate) = line.strip_prefix("  ")?.rsplit_once(" @ ")?;
                    let mut row = location_row(&format!("  {coordinate}"))?;
                    row.symbol_name = brief(label, 180);
                    Some(row)
                })
                .take(RETAIN)
                .collect();
        }
        let backend_truncated = output
            .lines()
            .take(768)
            .any(|line| line.starts_with("[…") && line.ends_with(" symbols elided…]"));
        let count = details["locationCount"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .or_else(|| {
                output.lines().take(5).find_map(|line| {
                    line.strip_prefix("Found ")?
                        .split_whitespace()
                        .next()?
                        .parse::<usize>()
                        .ok()
                })
            })
            .or_else(|| {
                let empty = !failed
                    && is_search(&action)
                    && output.lines().take(5).any(|line| {
                        let line = line.trim();
                        line.starts_with("No ")
                            && (line.trim_end_matches('.').ends_with(" found")
                                || line.starts_with("No symbols matching "))
                    });
                empty.then_some(0)
            })
            .or_else(|| (!rows.is_empty()).then_some(rows.len()));
        let file_count = details["fileCount"]
            .as_u64()
            .and_then(|value| usize::try_from(value).ok());
        let notice = output.lines().take(768).find_map(|line| {
            let line = line.trim();
            if line.contains("still indexing")
                || line.contains("results may be incomplete")
                || line.contains("no diagnostics report yet")
                || line.contains("unverified:")
                || line.contains("these results may describe")
                || line == "Server failures:"
            {
                let line = if line == "Server failures:" {
                    "Some language servers did not return results."
                } else {
                    line.strip_prefix("note: ").unwrap_or(line)
                };
                brief(line, 260)
            } else {
                None
            }
        });

        Some(Self {
            action,
            target: ["symbol", "query"]
                .into_iter()
                .find_map(|key| request[key].as_str().and_then(|s| brief(s, 180))),
            server: details["serverName"].as_str().and_then(|s| brief(s, 150)),
            scope,
            scope_line: position(&request["line"]),
            summary,
            failed,
            count: count.map(|n| n.max(rows.len())),
            file_count,
            notice,
            backend_truncated,
            rows,
            grouped_rows: OnceLock::new(),
        })
    }
}

impl Report {
    /// Result rows never change after decode. Share the projection across header,
    /// preview, scroll and animation frames rather than grouping on every paint.
    fn groups(&self) -> &[FileGroup] {
        self.grouped_rows
            .get_or_init(|| group_rows(&self.rows).into())
    }

    pub(crate) fn pending(input: &str) -> Option<Self> {
        if input.len() > 16_384 {
            return None;
        }
        let args: Value = serde_json::from_str(input).ok()?;
        Self::decode(
            &serde_json::json!({"action": args["action"], "request": args}),
            "",
            false,
        )
    }

    pub(crate) fn finish(&self, output: &str, failed: bool) -> Option<Self> {
        Self::decode(
            &serde_json::json!({"action": self.action, "request": {
                "file": self.scope, "line": self.scope_line, "symbol": self.target,
            }}),
            output,
            failed,
        )
    }

    pub(crate) fn inherit_query(&mut self, previous: &Self) {
        self.target = self.target.take().or_else(|| previous.target.clone());
        self.scope = self.scope.take().or_else(|| previous.scope.clone());
        self.scope_line = self.scope_line.or(previous.scope_line);
    }

    fn scope_label(&self) -> Option<String> {
        if matches!(self.scope.as_deref(), Some("*"))
            || (self.action == "symbols" && self.scope.is_none())
        {
            return Some("Workspace".into());
        }
        self.scope.as_ref().map(|path| {
            self.scope_line
                .map_or_else(|| path.clone(), |line| format!("{path}:{line}"))
        })
    }

    fn count_label(&self) -> Option<String> {
        if self.failed {
            return None;
        }
        let count = self.count?;
        if count == 0 && self.notice.is_some() {
            return None;
        }
        let noun = action_noun(&self.action, count);
        let count_label = format!("{count} {noun}");
        let files = self
            .file_count
            .or_else(|| (count == self.rows.len()).then(|| self.groups().len()));
        if is_search(&self.action)
            && let Some(files) = files.filter(|n| *n > 1)
        {
            Some(format!("{count_label} · {files} files"))
        } else {
            Some(count_label)
        }
    }
}

pub(crate) fn supplement(record: &Value, event: &AgentEvent) -> Option<AgentEvent> {
    let AgentEvent::ToolEnd {
        id: Some(tool_id),
        name,
        failed,
        output,
    } = event
    else {
        return None;
    };
    if !name.eq_ignore_ascii_case("lsp") {
        return None;
    }
    Some(AgentEvent::LspResult {
        tool_id: tool_id.clone(),
        report: Report::decode(&record["result"]["details"], output, *failed)?,
    })
}

pub(crate) fn header(
    target: ChatRowTarget,
    index: usize,
    tool: &ChatTool,
    report: &Report,
    tokens: ThemeTokens,
    host: &UiHost,
) -> gpui::Stateful<Div> {
    let title = format!("LSP · {}", action_title(&report.action));
    let count = report.count_label();
    let scope = report.scope_label();
    let status = if report.failed {
        Some(("Failed", tokens.block_warning))
    } else if report.notice.is_some() {
        Some(("Partial", tokens.block_warning))
    } else {
        match tool.state {
            ToolState::Running => Some(("Running", tokens.chat().muted)),
            ToolState::Unknown => Some(("Interrupted", tokens.chat().muted)),
            _ => None,
        }
    };
    let tooltip: SharedString = [
        Some(title.clone()),
        report.target.clone(),
        scope.clone(),
        count.clone(),
        status.map(|(status, _)| status.to_owned()),
        report.server.clone(),
        report.summary.clone().filter(|_| report.failed),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
    .into();
    let listener = std::sync::Arc::new(host.listener(move |app, _: &(), _, cx| {
        app.toggle_chat_message_expanded(target.pane_id, target.worker, index, cx);
    }));
    tool_activity_row(tokens)
        .gap(px(6.))
        .text_size(px(13.))
        .id(SharedString::from(format!(
            "{}tool-row-{}-{index}",
            target.prefix(),
            target.pane_id
        )))
        .debug_selector(move || format!("lsp-tool-{index}"))
        .tab_index(0)
        .role(gpui::Role::Button)
        .aria_label(tooltip.clone())
        .aria_expanded(tool.expanded)
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click({
            let listener = listener.clone();
            move |_, window, cx| listener(&(), window, cx)
        })
        .on_key_down({
            let listener = listener.clone();
            move |event: &gpui::KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    listener(&(), window, cx);
                }
            }
        })
        .on_a11y_action(gpui::AccessibleAction::Click, move |_, window, cx| {
            listener(&(), window, cx)
        })
        .tooltip(move |window, cx| {
            gpui_component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
        })
        .child(tool_activity_icon(gpui_component::IconName::Search))
        .child(
            div()
                .flex_none()
                .text_color(tokens.chat().foreground)
                .child(title),
        )
        .when_some(report.target.clone(), |row, text| {
            row.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(tokens.chat().foreground)
                    .child(text),
            )
        })
        .when_some(scope, |row, scope| {
            row.child(
                div()
                    .min_w_0()
                    .truncate()
                    .max_w(relative(0.33))
                    .text_size(px(12.))
                    .child(scope),
            )
        })
        .when_some(count, |row, text| {
            row.child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .child(format!("· {text}")),
            )
        })
        .when_some(status, |row, (text, color)| {
            row.child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(color)
                    .child(format!("· {text}")),
            )
        })
        .child(tool_activity_chevron(tool.expanded, tokens))
}

fn file_link(
    target: ChatRowTarget,
    id: SharedString,
    row: &Row,
    label: &str,
    tokens: ThemeTokens,
    host: &UiHost,
) -> gpui::Stateful<Div> {
    let path = PathBuf::from(&row.path);
    let line = row.line;
    let column = row.column;
    let location = format!("{}:{}:{}", row.path, line, column);
    tool_path_link(
        id,
        format!("Open {location}"),
        host,
        move |app, window, cx| {
            if let Some(pane) = app.pane_ref(target.pane_id) {
                let absolute = app.agent_working_directory_ref(pane).join(&path);
                app.open_file_at(target.pane_id, absolute, Some((line, column)), window, cx);
            }
        },
    )
    .text_color(tokens.link)
    .underline()
    .child(clip_tool_text(label, 220).0)
    .tooltip(move |window, cx| {
        gpui_component::tooltip::Tooltip::new(location.clone()).build(window, cx)
    })
}

fn hit_row(
    target: ChatRowTarget,
    index: usize,
    number: usize,
    row: &Row,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Div {
    let label = row.symbol_name.as_deref().map_or_else(
        || format!("{}:{}", row.line, row.column),
        |name| format!("{}:{}  {name}", row.line, row.column),
    );
    let mut hit = div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(7.))
        .py(px(1.5))
        .child(file_link(
            target,
            format!("lsp-location-{index}-{number}").into(),
            row,
            &label,
            tokens,
            host,
        ));
    if let Some(kind) = row.symbol_kind.and_then(kind_label) {
        hit = hit.child(div().flex_none().text_size(px(11.)).child(kind));
    }
    if let Some(container) = &row.container {
        hit = hit.child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(11.5))
                .child(container.clone()),
        );
    }
    if let Some(severity) = row.severity {
        hit = hit.child(
            div()
                .flex_none()
                .text_size(px(11.))
                .text_color(match severity {
                    Severity::Error | Severity::Warning => tokens.block_warning,
                    _ => tokens.chat().muted,
                })
                .child(severity.label()),
        );
    }
    if let Some(text) = &row.source {
        hit = hit.child(
            div()
                .min_w_0()
                .truncate()
                .font_family(MONO_FONT)
                .text_size(px(12.))
                .text_color(tokens.chat().foreground)
                .child(text.clone()),
        );
    } else if let Some(note) = &row.note {
        hit = hit.child(div().min_w_0().truncate().child(note.clone()));
    }
    hit
}

pub(crate) fn preview(
    target: ChatRowTarget,
    index: usize,
    report: &Report,
    show_all: bool,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Div {
    let mut preview = div()
        .min_w_0()
        .w_full()
        .pl(px(19.))
        .text_size(px(12.5))
        .text_color(tokens.chat().muted)
        .debug_selector(move || format!("lsp-results-{index}"));
    if let Some(server) = &report.server {
        preview = preview.child(div().truncate().text_size(px(11.5)).child(server.clone()));
    }
    if let Some(summary) = &report.summary {
        // With real search hits, the summary is the compact count above and the file tree below.
        // Empty, failure and diagnostic states still use the worker's explanation.
        if !is_search(&report.action) || report.rows.is_empty() || report.failed {
            preview = preview.children(summary.lines().enumerate().map(|(offset, line)| {
                let line = line.to_owned();
                div()
                    .id(SharedString::from(format!(
                        "{}lsp-summary-{index}-{offset}",
                        target.prefix()
                    )))
                    .min_w_0()
                    .truncate()
                    .when(report.failed, |row| row.text_color(tokens.block_warning))
                    .child(line.clone())
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(line.clone()).build(window, cx)
                    })
            }));
        }
    }
    let limit = if show_all {
        report.rows.len()
    } else {
        SHOW.min(report.rows.len())
    };
    let mut shown = 0;
    for (group_index, group) in report.groups().iter().enumerate() {
        if shown == limit {
            break;
        }
        let first = &report.rows[group.rows[0]];
        let label = first.display_path.as_deref().unwrap_or(&first.path);
        let group_count = group.rows.len();
        let file_header = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(6.))
            .min_h(px(22.))
            .debug_selector(move || format!("lsp-file-group-{index}-{group_index}"))
            .child(
                svg()
                    .path(file_icons::icon_for_path(&first.path))
                    .size(px(12.))
                    .flex_none()
                    .text_color(tokens.chat().muted),
            )
            .child(file_link(
                target,
                format!("lsp-file-{index}-{group_index}").into(),
                first,
                label,
                tokens,
                host,
            ))
            .child(
                div()
                    .text_size(px(11.))
                    .flex_none()
                    .child(group_count.to_string()),
            );
        let mut hits = div()
            .ml(px(6.))
            .pl(px(10.))
            .min_w_0()
            .border_l_1()
            .border_color(tokens.chat().border);
        for number in group.rows.iter().copied().take(limit - shown) {
            hits = hits.child(hit_row(
                target,
                index,
                number,
                &report.rows[number],
                tokens,
                host,
            ));
            shown += 1;
        }
        preview = preview.child(div().min_w_0().mt(px(3.)).child(file_header).child(hits));
    }
    if report.rows.len() > SHOW {
        let title = if show_all {
            "Show fewer results".into()
        } else {
            format!(
                "Show {} more {}",
                report.rows.len() - shown,
                action_noun(&report.action, report.rows.len() - shown)
            )
        };
        preview = preview.child(tool_detail_button(
            tool_activity_row(tokens)
                .h(px(26.))
                .pl(px(3.))
                .text_size(px(12.))
                .child(title),
            target,
            index,
            Some(MORE_RESULTS),
            show_all,
            tokens,
            host,
        ));
    }
    let total = report.count.unwrap_or(report.rows.len());
    if total > report.rows.len() && (show_all || report.rows.len() <= SHOW) {
        preview = preview.child(div().pl(px(3.)).text_size(px(11.5)).child(format!(
            "{} of {total} {} shown{}",
            report.rows.len(),
            action_noun(&report.action, total),
            if report.backend_truncated {
                " · Shob limited this result"
            } else {
                " here; see raw output"
            },
        )));
    }
    if let Some(notice) = report
        .notice
        .as_ref()
        .filter(|notice| report.summary.as_ref() != Some(notice))
    {
        preview = preview.child(
            div()
                .min_w_0()
                .truncate()
                .text_color(tokens.block_warning)
                .child(notice.clone()),
        );
    }
    preview
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn search_groups_in_first_seen_order_and_uses_only_exact_source_context() {
        let details = json!({"action":"references", "locationCount":4,"fileCount":2,
        "request":{"file":"src/main.c","symbol":"square","line":5},
        "locations":[
            {"uri":"file:///tmp/project/src/main.c","displayPath":"src/main.c","line":5,"column":7},
            {"uri":"file:///tmp/project/tests/test.c","displayPath":"tests/test.c","line":3,"column":3},
            {"uri":"file:///tmp/project/src/main.c","displayPath":"src/main.c","line":8,"column":6},
            {"uri":"file:///tmp/project/tests/test.c","displayPath":"tests/test.c","line":7,"column":3}
        ]});
        let output = "square at line 5:\nFound 4 reference(s):\n  src/main.c:5:7\n    4: nearby\n    5: square(4);\n    6: another nearby\n  tests/test.c:3:3\n    2: Not a hit\n  src/main.c:8:6\n    8: square(8);\n  tests/test.c:7:3\nnote: clangd is still indexing; results may be incomplete";
        let report = Report::decode(&details, output, false).unwrap();
        assert_eq!(
            report.count_label().as_deref(),
            Some("4 references · 2 files")
        );
        assert_eq!(report.scope_label().as_deref(), Some("src/main.c:5"));
        let files = report.groups();
        let labels = files
            .iter()
            .map(|file| report.rows[file.rows[0]].display_path.as_deref().unwrap());
        assert_eq!(labels.collect::<Vec<_>>(), ["src/main.c", "tests/test.c"]);
        assert_eq!(files[0].rows, [0, 2]);
        assert_eq!(
            report.rows[files[0].rows[0]].source.as_deref(),
            Some("square(4);")
        );
        assert_eq!(report.rows[files[1].rows[0]].source, None);
        assert!(report.notice.as_deref().unwrap().contains("still indexing"));
    }

    #[test]
    fn bounded_rows_preserve_the_real_total_when_results_are_cut() {
        let locations = (1..=100)
            .map(|line| json!({"path":"src/lib.c","line":line,"column":1}))
            .collect::<Vec<_>>();
        let report = Report::decode(
            &json!({"action":"references","locationCount":100,"fileCount":1,"locations":locations}),
            "Found 100 reference(s):",
            false,
        )
        .unwrap();
        assert_eq!(report.rows.len(), RETAIN);
        assert_eq!(report.count_label().as_deref(), Some("100 references"));
        let groups = report.groups();
        assert_eq!(groups[0].rows.len(), RETAIN);
        assert!(std::ptr::eq(groups, report.groups()));
        assert!(std::ptr::eq(groups, report.clone().groups()));
        let encoded = serde_json::to_value(&report).unwrap();
        assert!(encoded.get("grouped_rows").is_none());
        let replayed: Report = serde_json::from_value(encoded).unwrap();
        assert!(replayed.grouped_rows.get().is_none());
        assert_eq!(replayed.groups()[0].rows, groups[0].rows);
    }

    #[test]
    fn uses_typed_symbol_kind_container_and_column_and_marks_empty_only_when_confirmed() {
        let pending = Report::pending(
            r#"{"action":"symbols","file":"src/main.c","query":"render","line":1}"#,
        )
        .unwrap();
        let structured = json!({"action":"symbols","success":true,"locationCount":1,"locations":[
            {"uri":"file:///tmp/src/main.c","displayPath":"src/main.c","line":15,"column":9,
                "name":"render","kind":6,"container":"Widget","detail":"(context: Ctx)"}
        ]});
        let mut report = Report::decode(
            &structured,
            "Symbols in src/main.c:\n  opaque syntax",
            false,
        )
        .unwrap();
        report.inherit_query(&pending);
        assert_eq!(report.scope_label().as_deref(), Some("src/main.c:1"));
        assert_eq!((report.rows[0].line, report.rows[0].column), (15, 9));
        assert_eq!(
            report.rows[0].symbol_kind.and_then(kind_label),
            Some("Method")
        );
        assert_eq!(report.rows[0].container.as_deref(), Some("Widget"));
        assert_eq!(report.rows[0].symbol_name.as_deref(), Some("render"));
        let empty = pending
            .finish(r#"No symbols matching "missing" in src/main.c"#, false)
            .unwrap();
        assert_eq!(empty.count_label().as_deref(), Some("0 symbols"));
        let previous = Report::decode(
            &json!({"action":"symbols","request":{"file":"*","query":"square"}}),
            "Found 100 symbol(s) matching \"square\":\n  ƒ square @ src/lib.c:8:4\n[…99 symbols elided…]",
            false,
        ).unwrap();
        assert_eq!(previous.scope_label().as_deref(), Some("Workspace"));
        assert_eq!((previous.rows[0].line, previous.rows[0].column), (8, 4));
        assert!(previous.backend_truncated);
        let failed = pending.finish("Server did not start", true).unwrap();
        assert!(failed.failed && failed.count_label().is_none());
        let partial = Report::decode(
            &json!({"action":"diagnostics", "locationCount":0}),
            "src/main.c: no diagnostics report yet",
            false,
        )
        .unwrap();
        assert!(partial.count_label().is_none() && partial.notice.is_some());
    }

    #[test]
    fn keeps_typed_locations_and_bounds_untrusted_results() {
        let details = json!({"action":"references", "serverName":"clangd", "locationCount":90,
            "locations":[{"uri":"file:///tmp/some%20folder/main.c","line":12,"column":7},
                {"uri":"https://example.test/work.rs","line":1},
                {"uri":"file://other.example.test/etc/passwd","line":1},
                {"path":"../../secret.rs","line":2}]});
        let report = Report::decode(&details, "Found 90 references:", false).unwrap();
        assert_eq!(report.count, Some(90));
        assert_eq!(report.rows.len(), 1);
        assert_eq!(report.rows[0].path, "/tmp/some folder/main.c");
        assert_eq!((report.rows[0].line, report.rows[0].column), (12, 7));
    }

    #[test]
    fn older_locations_parse_only_actual_rows_and_symbols_keep_positions() {
        let report = Report::decode(
            &json!({"action":"definition"}),
            "Found 1 definition(s):\n  src/lib.rs:4:2\n    source:8:1\nSee overview.md:3:3\n",
            false,
        )
        .unwrap();
        assert_eq!(report.rows.len(), 1);
        assert_eq!(report.rows[0].path, "src/lib.rs");
        let report = Report::decode(
            &json!({"action":"symbols","request":{"file":"src/lib.rs"}}),
            "Symbols in src/lib.rs:\n◇ compute @ line 17\n",
            false,
        )
        .unwrap();
        assert_eq!((report.rows[0].line, report.rows[0].column), (17, 1));
        let report = Report::decode(
            &json!({"action":"diagnostics","success":false}),
            "No diagnostics report yet",
            false,
        )
        .unwrap();
        assert!(report.failed);
    }
}
