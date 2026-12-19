use crate::{
    AppState, ChatMessage, ChatRole, ChatRowKey, ChatRowKind, ChatRowTarget, ChatTool, ThemeTokens,
    ToolState, UiHost, agent_bridge::AgentEvent, file_icons, first_line, tool_activity_chevron,
    tool_activity_icon, tool_activity_row, tool_file_link_target,
};
use gpui::{
    Div, InteractiveElement, KeyDownEvent, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, relative, svg,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{path::Path, sync::Arc};

pub(crate) const PREVIEW_ROWS: usize = 8;
pub(crate) const GLOB_PATHS_DETAIL: usize = 0;
const MAX_FILES: usize = 80;
const MAX_PATH_BYTES: usize = 4096;
const MAX_LEGACY_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FileMatches {
    files: Vec<String>,
    count: usize,
    scope: Option<String>,
    cwd: Option<String>,
    limit: Option<usize>,
    truncated: bool,
    timed_out: bool,
    // Older results may contain only a prefix without the backend's count.
    count_is_lower_bound: bool,
}

impl FileMatches {
    pub(crate) fn retained_bytes(&self) -> usize {
        self.files.capacity() * std::mem::size_of::<String>()
            + self.files.iter().map(String::capacity).sum::<usize>()
            + self.scope.as_ref().map_or(0, String::capacity)
            + self.cwd.as_ref().map_or(0, String::capacity)
    }

    fn structured(value: &Value) -> Option<Self> {
        let count = usize::try_from(value["fileCount"].as_u64()?).ok()?;
        let files = value["files"]
            .as_array()
            .iter()
            .flat_map(|files| files.iter())
            .take(MAX_FILES)
            .filter_map(|file| file.as_str().and_then(bounded_path).map(str::to_owned))
            .collect::<Vec<_>>();
        let scope = value["scopePath"]
            .as_str()
            .map(first_line)
            .filter(|scope| !scope.is_empty())
            .map(|scope| crate::clip_tool_text(scope, 300).0);
        let cwd = value["cwd"]
            .as_str()
            .and_then(bounded_path)
            .filter(|cwd| Path::new(cwd).is_absolute())
            .map(str::to_owned);
        let limit = value["resultLimitReached"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n > 0);
        Some(Self {
            count: count.max(files.len()),
            scope,
            cwd,
            limit,
            truncated: limit.is_some()
                || value["truncated"] == true
                || value["truncation"].is_object(),
            timed_out: value["timedOut"] == true,
            count_is_lower_bound: false,
            files,
        })
    }

    fn count_label(&self) -> String {
        format!(
            "{}{} {}",
            self.count,
            if self.count_is_lower_bound { "+" } else { "" },
            if self.count == 1 && !self.count_is_lower_bound {
                "file"
            } else {
                "files"
            },
        )
    }

    pub(crate) fn summary(&self) -> String {
        let amount = self.count_label();
        self.scope
            .as_ref()
            .map_or_else(|| amount.clone(), |scope| format!("{amount} · in {scope}"))
    }

    pub(crate) fn status(&self) -> Option<&'static str> {
        if self.timed_out {
            Some("Timed out")
        } else {
            self.truncated.then_some("Truncated")
        }
    }

    fn warning(&self) -> Option<String> {
        if self.timed_out {
            Some("Search timed out · Results may be incomplete".into())
        } else if let Some(limit) = self.limit {
            Some(format!("Truncated: limit of {limit} results"))
        } else {
            self.truncated
                .then(|| "Search results were truncated".into())
        }
    }
}

pub(crate) fn is_glob(name: &str) -> bool {
    name.eq_ignore_ascii_case("glob") || name.eq_ignore_ascii_case("find")
}

pub(crate) fn supplement(record: &Value, event: &AgentEvent) -> Option<AgentEvent> {
    let AgentEvent::ToolEnd {
        id: Some(tool_id),
        name,
        failed: false,
        ..
    } = event
    else {
        return None;
    };
    is_glob(name).then_some(())?;
    Some(AgentEvent::FileMatches {
        tool_id: tool_id.clone(),
        matches: FileMatches::structured(&record["result"]["details"])?,
    })
}

fn bounded_path(path: &str) -> Option<&str> {
    (!path.trim().is_empty() && path.len() <= MAX_PATH_BYTES && !path.chars().any(char::is_control))
        .then_some(path)
}

pub(crate) fn text_matches(output: &str, scope: &str) -> Option<FileMatches> {
    let end = output.floor_char_boundary(output.len().min(MAX_LEGACY_BYTES));
    let cropped = end < output.len();
    let text = if cropped {
        &output[..output[..end].rfind('\n')?]
    } else {
        output
    };
    let mut lines = text.lines().peekable();
    let empty = lines.peek().is_some_and(|line| {
        matches!(
            line.trim(),
            "No files found" | "No files found matching pattern" | "No matches found"
        )
    });
    let mut found = 0;
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    let mut truncated = cropped;
    if !empty {
        for line in lines {
            let line = line.trim_end();
            if line.is_empty() {
                // Shob separates notes from the path list with an empty line.
                break;
            }
            if line.starts_with('…') || line.starts_with("[truncated") {
                truncated = true;
                break;
            }
            let name = crate::tool_sources::heading(line, &mut dirs);
            if name.is_some_and(|name| name.ends_with('/')) {
                continue;
            }
            let name = name.unwrap_or(line);
            let name = name.strip_prefix("- ").unwrap_or(name);
            if name.ends_with('/') || bounded_path(name).is_none() {
                continue;
            }
            found += 1;
            if files.len() < MAX_FILES {
                let path = dirs.concat() + name;
                if bounded_path(&path).is_some() {
                    files.push(path);
                }
            }
        }
    }
    if found == 0 && !empty {
        return None;
    }
    Some(FileMatches {
        files,
        count: found,
        scope: (!scope.is_empty()).then(|| scope.to_owned()),
        cwd: None,
        limit: None,
        truncated,
        timed_out: false,
        count_is_lower_bound: truncated,
    })
}

pub(crate) fn compact_read(message: &ChatMessage) -> Option<&ChatTool> {
    let tool = message.tool.as_deref()?;
    (message.role == ChatRole::Tool
        && (tool.name.eq_ignore_ascii_case("read")
            || tool.name.eq_ignore_ascii_case("read_file")
            || matches!(
                tool.display.acp_kind,
                Some(crate::acp_session::ToolKind::Read)
            ))
        && !tool.display.view.subtitle.is_empty()
        && tool.diagnostics.is_empty()
        && tool.images.is_empty()
        && tool.structured.is_none()
        && tool.workers.is_empty())
    .then_some(tool)
}

pub(crate) fn starts_read_group(messages: &[Arc<ChatMessage>], index: usize, end: usize) -> bool {
    index + 1 < end
        && messages
            .get(index..index + 2)
            .is_some_and(|pair| pair.iter().all(|message| compact_read(message).is_some()))
}

fn path_list() -> Div {
    div().min_w_0().ml(px(5.)).pb(px(2.)).flex().flex_col()
}

fn compact_heading(tokens: ThemeTokens) -> Div {
    tool_activity_row(tokens)
        .h(px(28.))
        .gap(px(5.))
        .text_size(px(14.))
}

fn path_row(tokens: ThemeTokens) -> Div {
    div()
        .w_full()
        .min_w_0()
        .h(px(20.))
        .flex()
        .items_center()
        .gap(px(4.))
        .text_size(px(13.))
        .line_height(px(18.))
        .text_color(tokens.chat().muted)
}

fn branch_row(tokens: ThemeTokens, last: bool) -> Div {
    let chat = tokens.chat();
    let line = chat.border.blend(chat.muted.opacity(0.24));
    path_row(tokens).child(
        div()
            .relative()
            .h_full()
            .w(px(11.))
            .flex_none()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(2.))
                    .w(px(1.))
                    .when(last, |spine| spine.h(relative(0.5)))
                    .when(!last, |spine| spine.h_full())
                    .bg(line),
            )
            .child(
                div()
                    .absolute()
                    .top(relative(0.5))
                    .left(px(2.))
                    .w(px(7.))
                    .h(px(1.))
                    .bg(line),
            ),
    )
}

fn path_label(label: &str, linked: bool, tokens: ThemeTokens) -> Div {
    let split = label
        .trim_end_matches(['/', '\\'])
        .rfind(['/', '\\'])
        .map_or(0, |i| i + 1);
    let (parent, name) = label.split_at(split);
    div()
        .min_w_0()
        .flex()
        .items_center()
        .when(!parent.is_empty(), |row| {
            row.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(tokens.chat().muted)
                    .child(parent.to_owned()),
            )
        })
        .child(
            div()
                .min_w_0()
                .truncate()
                .when(!parent.is_empty(), |name| {
                    // Keep the filename visible when its parent path runs out of room.
                    name.flex_shrink(0.05).max_w(relative(1.0))
                })
                .text_color(if linked {
                    tokens.link
                } else {
                    tokens.chat().foreground
                })
                .child(name.to_owned()),
        )
}

fn compact_link(
    link: gpui::Stateful<Div>,
    label: &str,
    tokens: ThemeTokens,
) -> gpui::Stateful<Div> {
    let tip: SharedString = label.into();
    link.rounded(px(2.))
        .hover(move |style| style.bg(tokens.card_hover).underline())
        .focus_visible(move |style| style.bg(tokens.card_hover).underline())
        .tooltip(move |window, cx| {
            gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        })
        .child(path_label(label, true, tokens))
}

fn control(
    row: Div,
    id: SharedString,
    label: SharedString,
    open: bool,
    tokens: ThemeTokens,
    host: &UiHost,
    activate: impl Fn(&mut AppState, &mut gpui::Context<AppState>) + Clone + 'static,
) -> gpui::Stateful<Div> {
    let keyboard = activate.clone();
    row.id(id.clone())
        .debug_selector(move || id.to_string())
        .role(gpui::Role::Button)
        .aria_label(label)
        .aria_expanded(open)
        .tab_index(0)
        .cursor_pointer()
        .hover(move |style| style.text_color(tokens.chat().foreground))
        .focus_visible(move |style| style.text_color(tokens.chat().foreground))
        .on_mouse_down(
            MouseButton::Left,
            host.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                activate(this, cx);
            }),
        )
        .on_key_down(host.listener(move |this, event: &KeyDownEvent, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                keyboard(this, cx);
            }
        }))
}

struct PathRow<'a> {
    label: &'a str,
    local: &'a str,
    folder: bool,
    last: bool,
}

fn list_path(
    target: ChatRowTarget,
    id: SharedString,
    path: PathRow<'_>,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Div {
    let PathRow {
        label,
        local,
        folder,
        last,
    } = path;
    let web = if label.starts_with("https://") || label.starts_with("http://") {
        url::Url::parse(label).ok().filter(|url| {
            url.host_str().is_some() && url.username().is_empty() && url.password().is_none()
        })
    } else {
        None
    };
    let icon = if web.is_some() {
        "icons/globe.svg"
    } else if folder {
        "icons/folder.svg"
    } else {
        file_icons::icon_for_path(local)
    };
    let row = branch_row(tokens, last).child(
        svg()
            .path(icon)
            .size(px(11.))
            .flex_none()
            .text_color(tokens.chat().muted),
    );
    if let Some(web) = web {
        let keyboard_url = web.clone();
        let link = div()
            .id(id.clone())
            .debug_selector(move || id.to_string())
            .min_w_0()
            .cursor_pointer()
            .tab_index(0)
            .role(gpui::Role::Link)
            .aria_label(format!("Open {label}"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| cx.open_url(web.as_str()))
            .on_key_down(move |event, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    cx.open_url(keyboard_url.as_str());
                }
            });
        row.child(compact_link(link, label, tokens))
    } else if folder
        || label.ends_with('…')
        || local.contains("://")
        || bounded_path(local).is_none()
    {
        row.child(path_label(label, false, tokens))
    } else {
        row.child(compact_link(
            tool_file_link_target(target.pane_id, id, local, label, host),
            label,
            tokens,
        ))
    }
}

fn read_status(tool: &ChatTool, index: usize, tokens: ThemeTokens) -> Option<gpui::AnyElement> {
    use gpui::IntoElement;
    let label = move || format!("read-group-status-{index}");
    match tool.state {
        ToolState::Completed => None,
        ToolState::Failed => {
            let excerpt = &tool.preview[..tool
                .preview
                .floor_char_boundary(tool.preview.len().min(256))];
            let reason = crate::clip_tool_text(first_line(excerpt), 160).0;
            let tip: SharedString = if reason.is_empty() {
                "Read failed".into()
            } else {
                format!("Read failed: {reason}").into()
            };
            Some(
                div()
                    .id(SharedString::from(format!("read-error-{index}")))
                    .debug_selector(label)
                    .aria_label("Read failed")
                    .flex_none()
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .child(
                        svg()
                            .path("icons/x.svg")
                            .size(px(10.))
                            .text_color(tokens.block_failure),
                    )
                    .into_any_element(),
            )
        }
        ToolState::Unknown => Some(
            div()
                .debug_selector(label)
                .flex_none()
                .text_size(px(12.))
                .text_color(tokens.block_warning)
                .child("No result")
                .into_any_element(),
        ),
        ToolState::Running => Some(
            div()
                .debug_selector(label)
                .flex_none()
                .text_size(px(12.))
                .child("Reading…")
                .into_any_element(),
        ),
    }
}

pub(crate) struct ReadSummary {
    pub count: usize,
    pub active: usize,
    pub failed: usize,
    pub unfinished: usize,
    pub open: bool,
}

pub(crate) fn read_group(
    target: ChatRowTarget,
    start: usize,
    summary: &ReadSummary,
    timed: Option<&[Arc<ChatMessage>]>,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Div {
    let ReadSummary {
        count,
        active,
        failed,
        unfinished,
        open,
    } = *summary;
    let toggle = move |this: &mut AppState, cx: &mut gpui::Context<AppState>| {
        this.toggle_chat_fold(
            target.pane_id,
            target.worker,
            ChatRowKey(start, ChatRowKind::ReadGroup),
            open,
            cx,
        );
    };
    let mut title = format!("Read ({count})");
    for (amount, state) in [
        (active, "reading"),
        (failed, "failed"),
        (unfinished, "unfinished"),
    ] {
        if amount != 0 {
            title.push_str(&format!(", {amount} {state}"));
        }
    }
    let header = control(
        compact_heading(tokens)
            .child(tool_activity_icon(gpui_component::IconName::BookOpen))
            .child(
                div()
                    .flex_none()
                    .text_color(tokens.chat().foreground)
                    .child("Read"),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .child(format!("({count})")),
            )
            .when(active != 0, |row| {
                row.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .child(format!("· {active} reading")),
                )
            })
            .when(!open && failed != 0, |row| {
                row.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(tokens.block_failure)
                        .debug_selector(move || format!("read-group-failures-{start}"))
                        .child(format!("· {failed} failed")),
                )
            })
            .when(unfinished != 0, |row| {
                row.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(tokens.block_warning)
                        .child(format!("· {unfinished} unfinished")),
                )
            })
            .child(tool_activity_chevron(open, tokens)),
        format!("{}read-group-{start}", target.prefix()).into(),
        title.into(),
        open,
        tokens,
        host,
        toggle,
    );
    div().w_full().min_w_0().relative().child(header).children(
        timed.into_iter().flatten().filter_map(|message| {
            crate::tool_paint_marker(message.tool.as_ref()?.id.as_deref(), false)
        }),
    )
}

pub(crate) fn read_path(
    target: ChatRowTarget,
    index: usize,
    message: &ChatMessage,
    last: bool,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Div {
    let Some(tool) = compact_read(message) else {
        return div();
    };
    let label = &tool.display.view.subtitle;
    let (local, _, _) = crate::tool_sources::read_target(label, &Value::Null);
    let path = PathRow {
        label,
        local,
        folder: local.ends_with('/') || tool.preview.starts_with(".\n  - "),
        last,
    };
    let id = format!(
        "{}read-group-file-{}-{index}",
        target.prefix(),
        target.pane_id
    )
    .into();
    div()
        .min_w_0()
        .ml(px(5.))
        .relative()
        .child(list_path(target, id, path, tokens, host).children(read_status(tool, index, tokens)))
        .children(crate::tool_paint_marker(tool.id.as_deref(), false))
}

pub(crate) fn glob_header(
    target: ChatRowTarget,
    index: usize,
    tool: &ChatTool,
    matches: &FileMatches,
    tokens: ThemeTokens,
    host: &UiHost,
) -> gpui::Stateful<Div> {
    let pattern = tool.display.view.query.clone();
    let status = matches.status();
    let summary = matches.summary();
    let mut tip = match &pattern {
        Some(pattern) => format!("Glob {pattern} · {summary}"),
        None => format!("Glob · {summary}"),
    };
    if let Some(warning) = matches.warning() {
        tip.push_str(" · ");
        tip.push_str(&warning);
    }
    let tip: SharedString = tip.into();
    control(
        compact_heading(tokens)
            .child(tool_activity_icon(gpui_component::IconName::Search))
            .child(
                div()
                    .flex_none()
                    .text_color(tokens.chat().foreground)
                    .child("Glob"),
            )
            .when_some(pattern, |row, pattern| {
                row.child(div().min_w_0().truncate().child(pattern))
            })
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .debug_selector(move || format!("glob-count-{index}"))
                    .child(format!("· {}", matches.count_label())),
            )
            .when_some(matches.scope.clone(), |row, scope| {
                row.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .max_w(relative(0.35))
                        .text_size(px(12.))
                        .child(format!("in {scope}")),
                )
            })
            .when_some(status, |row, status| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(tokens.block_warning)
                        .debug_selector(move || format!("glob-status-{index}"))
                        .child(format!("· {status}")),
                )
            })
            .child(tool_activity_chevron(tool.expanded, tokens)),
        format!("{}tool-row-{}-{index}", target.prefix(), target.pane_id).into(),
        tip.clone(),
        tool.expanded,
        tokens,
        host,
        move |this, cx| this.toggle_chat_message_expanded(target.pane_id, target.worker, index, cx),
    )
    .debug_selector(move || format!("tool-row-{index}"))
    .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
}

pub(crate) fn glob_preview(
    target: ChatRowTarget,
    index: usize,
    matches: &FileMatches,
    show_all: bool,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Div {
    let mut list = path_list().debug_selector(move || format!("glob-preview-{index}"));
    let shown = if show_all {
        matches.files.len()
    } else {
        PREVIEW_ROWS.min(matches.files.len())
    };
    let remaining = matches.count.saturating_sub(shown);
    for (offset, label) in matches.files[..shown].iter().enumerate() {
        let local = matches.cwd.as_deref().map(|cwd| Path::new(cwd).join(label));
        let local = local
            .as_ref()
            .and_then(|path| path.to_str())
            .unwrap_or(label);
        let id = format!(
            "{}glob-file-{}-{index}-{offset}",
            target.prefix(),
            target.pane_id
        )
        .into();
        list = list.child(list_path(
            target,
            id,
            PathRow {
                label,
                local,
                folder: label.ends_with('/'),
                last: remaining == 0 && offset + 1 == shown,
            },
            tokens,
            host,
        ));
    }
    if matches.files.len() > shown {
        let more = format!(
            "… {remaining} more {}",
            if remaining == 1 { "file" } else { "files" }
        );
        list = list.child(control(
            branch_row(tokens, true).child(div().text_size(px(12.)).child(more.clone())),
            format!("{}glob-more-{index}", target.prefix()).into(),
            more.into(),
            false,
            tokens,
            host,
            move |this, cx| {
                this.toggle_chat_tool_detail(
                    target.pane_id,
                    target.worker,
                    index,
                    Some(GLOB_PATHS_DETAIL),
                    cx,
                )
            },
        ));
    } else if remaining != 0 {
        list = list.child(
            branch_row(tokens, true)
                .text_size(px(12.))
                .child(format!("… {remaining} more not shown here")),
        );
    }
    if show_all && matches.files.len() > PREVIEW_ROWS {
        list = list.child(control(
            path_row(tokens)
                .pl(px(15.))
                .text_size(px(12.))
                .child("Show fewer files"),
            format!("{}glob-less-{index}", target.prefix()).into(),
            "Show fewer files".into(),
            true,
            tokens,
            host,
            move |this, cx| {
                this.toggle_chat_tool_detail(
                    target.pane_id,
                    target.worker,
                    index,
                    Some(GLOB_PATHS_DETAIL),
                    cx,
                )
            },
        ));
    }
    if let Some(warning) = matches.warning() {
        list = list.child(
            path_row(tokens)
                .pl(px(15.))
                .text_size(px(12.))
                .text_color(tokens.block_warning)
                .debug_selector(move || format!("glob-warning-{index}"))
                .child(warning),
        );
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn structured_glob_preserves_backend_count_scope_and_limit() {
        let parsed = FileMatches::structured(&json!({
            "files": ["src/a.rs", "src/b b.rs", "bad\nname"],
            "scopePath": "src", "cwd": "/work", "fileCount": 25, "resultLimitReached": 25,
        }))
        .unwrap();
        assert_eq!(parsed.files, ["src/a.rs", "src/b b.rs"]);
        assert_eq!(parsed.summary(), "25 files · in src");
        assert_eq!(
            parsed.warning().as_deref(),
            Some("Truncated: limit of 25 results")
        );
        assert_eq!(parsed.cwd.as_deref(), Some("/work"));
    }

    #[test]
    fn legacy_glob_keeps_folded_paths_and_distinguishes_no_matches() {
        let matches = text_matches(
            "# src/\na.rs\n## app/\nb b.rs\n# Cargo.toml\n\n[debug]",
            ".",
        )
        .unwrap();
        assert_eq!(matches.files, ["src/a.rs", "src/app/b b.rs", "Cargo.toml"]);
        assert_eq!(matches.summary(), "3 files · in .");
        let empty = text_matches("No files found matching pattern\n\nNote:", "").unwrap();
        assert_eq!(empty.summary(), "0 files");
        let truncated = text_matches("a.rs\n… more", "").unwrap();
        assert_eq!(truncated.status(), Some("Truncated"));
        assert_eq!(truncated.summary(), "1+ files");
    }
}
