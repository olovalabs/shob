use crate::chat_diff::{Preview, Row};
use crate::project_diff::DiffLineKind;
use crate::{
    ChatEditPreview, ChatRowTarget, ChatTool, ThemeTokens, UiHost, chat_copy_button, file_icons,
    file_name, file_preview, tool_activity_chevron, tool_activity_icon, tool_edit_stat,
    tool_paint_marker, tool_path_link,
};
use gpui::{
    App, Div, HighlightStyle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    ParentElement, RenderOnce, SharedString, StatefulInteractiveElement, Styled, StyledText,
    Window, div, prelude::FluentBuilder, px, relative, svg,
};
use gpui_component::{ActiveTheme, highlighter::HighlightTheme, scroll::ScrollableElement as _};
use std::{ops::Range, path::Path, sync::Arc};

pub(super) fn link(
    pane_id: usize,
    id: SharedString,
    preview: &Arc<Preview>,
    index: usize,
    full_path: bool,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Div {
    let path = &preview.files[index].path;
    let label = if full_path { path } else { file_name(path) };
    let action = format!("Open diff for {path}");
    div().min_w_0().child(
        tool_path_link(id, action.clone(), host, {
            let preview = preview.clone();
            move |this, window, cx| this.open_chat_edit(pane_id, preview.clone(), index, window, cx)
        })
        .underline()
        .text_color(if full_path {
            tokens.link
        } else {
            tokens.chat().muted
        })
        .hover(move |style| style.text_color(tokens.chat().foreground))
        .focus_visible(move |style| style.text_color(tokens.chat().foreground))
        .tooltip(move |window, cx| {
            gpui_component::tooltip::Tooltip::new(action.clone()).build(window, cx)
        })
        .child(label.to_owned()),
    )
}

pub(super) fn draft_badge(index: usize, tokens: ThemeTokens) -> Div {
    div()
        .debug_selector(move || format!("tool-draft-{index}"))
        .flex_shrink_0()
        .text_size(px(12.0))
        .text_color(tokens.text_muted)
        .child("Draft · generating")
}

pub(super) fn render(
    target: ChatRowTarget,
    index: usize,
    tool: &ChatTool,
    diff: &Arc<Preview>,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Div {
    let ChatRowTarget { pane_id, worker } = target;
    let prefix = target.prefix();
    let running = tool.state == crate::ToolState::Running;
    let draft = tool.drafting;
    let mut card = div()
        .relative()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .rounded(px(9.0))
        .border_1()
        .border_color(tokens.border_subtle)
        .overflow_hidden()
        .when(!draft, |card| {
            card.children(tool_paint_marker(tool.id.as_deref(), false))
        })
        .when(!running, |card| {
            card.children(tool_paint_marker(tool.id.as_deref(), true))
        });
    for (i, file) in diff.files.iter().enumerate() {
        let suffix = if i == 0 {
            String::new()
        } else {
            format!("-{i}")
        };
        let key = format!("{prefix}{pane_id}-{index}{suffix}");
        let link_id = format!("{prefix}tool-file-{pane_id}-{index}{suffix}");
        let copy_id = format!("diff-copy-{key}");
        let mut header = div()
            .id(SharedString::from(format!("diff-header-{key}")))
            .group("diff-header")
            .debug_selector(move || format!("tool-row-{index}{suffix}"))
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(10.0))
            .h(px(35.0))
            .when(i > 0, |row| {
                row.border_t_1().border_color(tokens.border_subtle)
            })
            .bg(tokens.pane_header_bg)
            .text_size(px(13.0))
            .text_color(tokens.text_primary)
            .cursor_pointer()
            .tab_index(0)
            .role(gpui::Role::Button)
            .aria_expanded(true)
            .on_mouse_down(
                MouseButton::Left,
                host.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_chat_message_expanded(pane_id, worker, index, cx);
                }),
            )
            .on_key_down(host.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    this.toggle_chat_message_expanded(pane_id, worker, index, cx);
                }
            }))
            .child(tool_activity_icon(tool.display.activity().icon()).text_color(tokens.link))
            .child(
                div()
                    .flex_shrink_0()
                    .child(format!("{}:", tool.display.view.title)),
            );
        if !file.path.is_empty() {
            header = header
                .child(
                    svg()
                        .path(file_icons::icon_for_path(&file.path))
                        .text_color(tokens.text_secondary)
                        .size(px(15.0))
                        .flex_shrink_0(),
                )
                .child(if draft {
                    div().min_w_0().truncate().child(file.path.clone())
                } else {
                    link(pane_id, link_id.into(), diff, i, true, tokens, host)
                });
        }
        let header = header
            .when(draft, |row| row.child(draft_badge(index, tokens)))
            .when(running && !draft, |row| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .text_color(tokens.text_muted)
                        .child("In progress…"),
                )
            })
            .when_some(file.counts.filter(|_| !running), |row, counts| {
                row.child(tool_edit_stat(counts, tokens))
            })
            .child(div().flex_1())
            .when(!draft, |row| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .id(SharedString::from(format!("diff-actions-{key}")))
                        .opacity(0.0)
                        .group_hover("diff-header", |style| style.opacity(1.0))
                        .in_focus(|style| style.opacity(1.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(chat_copy_button(
                            copy_id.clone().into(),
                            file.patch.clone(),
                            "Copy diff".into(),
                            tokens,
                        ))
                        .debug_selector(move || copy_id.clone()),
                )
            });
        card = card.child(Code {
            header,
            surface: if draft { Surface::Draft } else { Surface::Chat },
            annotate: (!draft && !running && !target.worker).then(|| (pane_id, host.clone())),
            preview: diff.clone(),
            file: i,
            key,
            tokens,
        });
    }
    if diff.truncated {
        card = card.child(
            div()
                .px(px(12.0))
                .py(px(5.0))
                .text_size(px(12.0))
                .text_color(tokens.text_muted)
                .child(if draft {
                    "Draft preview limited"
                } else {
                    "Diff preview truncated"
                }),
        );
    }
    card
}

pub(super) fn approval(preview: &Arc<Preview>, tokens: ThemeTokens) -> Div {
    let mut card = div()
        .debug_selector(|| "agent-request-diff".into())
        .w_full()
        .min_w_0()
        .flex_none()
        .rounded(px(8.0))
        .border_1()
        .border_color(tokens.border_subtle)
        .overflow_hidden();
    for notice in [
        preview
            .truncated
            .then_some("Preview truncated. Check the request before approving."),
        preview
            .replace_all
            .then_some("Includes replace-all. Only one example per operation is shown."),
        preview
            .files
            .iter()
            .any(|file| file.contents_only())
            .then_some("Proposed contents only. Existing file contents may be overwritten."),
    ]
    .into_iter()
    .flatten()
    {
        card = card.child(
            div()
                .px(px(10.0))
                .py(px(4.0))
                .text_color(tokens.text_secondary)
                .child(notice),
        );
    }
    for (i, file) in preview.files.iter().enumerate() {
        let key = format!("approval-{i}");
        let header = div()
            .id(SharedString::from(format!("diff-header-{key}")))
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(4.0))
            .bg(tokens.pane_header_bg)
            .child(div().flex_1().min_w_0().child(if file.path.is_empty() {
                "Proposed changes".to_owned()
            } else {
                file.path.clone()
            }))
            .when_some(
                file.counts.filter(|_| !preview.replace_all),
                |row, counts| row.child(tool_edit_stat(counts, tokens)),
            );
        card = card.child(Code {
            header,
            surface: Surface::Approval,
            annotate: None,
            preview: preview.clone(),
            file: i,
            key,
            tokens,
        });
    }
    card
}

pub(super) fn panel(
    pane_id: usize,
    generation: u64,
    directory: &Path,
    edit: &ChatEditPreview,
    tokens: ThemeTokens,
    host: &UiHost,
) -> impl IntoElement {
    let key = format!("edit-panel-{pane_id}-{generation}");
    let preview = &edit.preview;
    let file = &preview.files[edit.file];
    let path: SharedString = file.path.clone().into();
    let has_path = !path.is_empty();
    let target = has_path
        .then(|| url::Url::from_file_path(directory.join(path.as_str())).ok())
        .flatten();
    let header = div()
        .id(("chat-edit-header", pane_id))
        .flex_none()
        .w_full()
        .min_w_0()
        .h(px(36.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(10.0))
        .bg(tokens.pane_header_bg)
        .text_size(px(13.0))
        .text_color(tokens.text_primary)
        .child(
            svg()
                .path(file_icons::icon_for_path(&path))
                .text_color(tokens.text_secondary)
                .size(px(15.0))
                .flex_shrink_0(),
        )
        .child(
            div()
                .id(("chat-edit-path", pane_id))
                .flex_1()
                .min_w_0()
                .truncate()
                .tooltip({
                    let path = path.clone();
                    move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(path.clone()).build(window, cx)
                    }
                })
                .child(if has_path { path } else { "Edit diff".into() }),
        )
        .when_some(file.counts, |row, counts| {
            row.child(tool_edit_stat(counts, tokens))
        })
        .when_some(target, |row, target| {
            row.child(
                tool_path_link(
                    format!("chat-edit-open-file-{pane_id}").into(),
                    "Open file preview".into(),
                    host,
                    move |this, window, cx| {
                        this.open_local_link(pane_id, target.as_str(), window, cx);
                    },
                )
                .debug_selector(|| "chat-edit-open-file".into())
                .flex_none()
                .rounded(px(4.0))
                .p(px(4.0))
                .text_color(tokens.text_secondary)
                .hover(move |style| style.bg(tokens.card_hover).text_color(tokens.text_primary))
                .focus_visible(move |style| style.bg(tokens.card_hover))
                .tooltip(|window, cx| {
                    gpui_component::tooltip::Tooltip::new("Open file preview").build(window, cx)
                })
                .text_size(px(12.0))
                .child("File"),
            )
        })
        .child(chat_copy_button(
            format!("chat-edit-copy-{pane_id}").into(),
            file.patch.clone(),
            "Copy diff".into(),
            tokens,
        ));
    let status = if preview.applied {
        "Applied edit"
    } else if file.contents_only() {
        "Requested contents · before unavailable"
    } else if preview.replace_all {
        "Requested edit · one match per replace-all operation"
    } else {
        "Requested edit"
    };
    div()
        .id(SharedString::from(key.clone()))
        .debug_selector(|| "chat-edit-preview".into())
        .track_focus(&edit.focus)
        .size_full()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(tokens.pane_header_bg)
        .child(Code {
            header,
            surface: Surface::Panel {
                status,
                truncated: preview.truncated,
            },
            annotate: Some((pane_id, host.clone())),
            preview: preview.clone(),
            file: edit.file,
            key,
            tokens,
        })
}

fn layout_toggle(
    key: &str,
    panel: bool,
    state: gpui::Entity<bool>,
    tokens: ThemeTokens,
    cx: &App,
) -> gpui::Stateful<Div> {
    let id = SharedString::from(format!("diff-mode-{key}"));
    let (title, label) = if *state.read(cx) {
        ("Unified", "Show unified diff")
    } else {
        ("Split", "Show side-by-side diff")
    };
    let toggle = move |cx: &mut App| {
        state.update(cx, |split, cx| {
            *split = !*split;
            cx.notify();
        });
    };
    div()
        .id(id.clone())
        .debug_selector(move || {
            if panel {
                "chat-edit-layout".into()
            } else {
                id.to_string()
            }
        })
        .role(gpui::Role::Button)
        .aria_label(label)
        .tab_index(0)
        .flex_none()
        .cursor_pointer()
        .rounded(px(5.0))
        .px(px(6.0))
        .py(px(2.0))
        .text_size(px(12.0))
        .text_color(tokens.text_secondary)
        .hover(move |style| style.bg(tokens.card_hover).text_color(tokens.text_primary))
        .focus_visible(move |style| style.bg(tokens.card_hover))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_key_down({
            let toggle = toggle.clone();
            move |event, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    toggle(cx);
                }
            }
        })
        .on_a11y_action(gpui::AccessibleAction::Click, {
            let toggle = toggle.clone();
            move |_, _, cx| toggle(cx)
        })
        .on_click(move |_, _, cx| toggle(cx))
        .child(title)
}

// Pair a run of deletions with the following additions, never across context or a hunk gap.
fn split_rows(rows: &[Row]) -> impl Iterator<Item = (Option<usize>, Option<usize>)> {
    use DiffLineKind::{Added, Context, Removed};
    let mut offset = 0;
    rows.chunk_by(|a, b| {
        matches!(
            (a.kind, b.kind),
            (Removed, Removed | Added) | (Added, Added)
        )
    })
    .flat_map(move |block| {
        let start = offset;
        offset += block.len();
        let (left, right) = if block[0].kind == Context {
            (1, 1)
        } else {
            let removed = block.partition_point(|row| row.kind == Removed);
            (removed, block.len() - removed)
        };
        let after = offset - right;
        (0..left.max(right)).map(move |i| {
            (
                (i < left).then_some(start + i),
                (i < right).then_some(after + i),
            )
        })
    })
}

fn gutter(row: &Row, before: bool, markers: bool) -> SharedString {
    if row.gap {
        return "…".into();
    }
    let sign = if markers { row.kind.sign() } else { "" };
    let number = if before { row.old_number } else { row.number };
    match number {
        Some(line) => format!("{sign}{line}").into(),
        None => sign.into(),
    }
}

type Highlights = Vec<Vec<(Range<usize>, HighlightStyle)>>;

struct Syntax {
    preview: Arc<Preview>,
    theme: Arc<HighlightTheme>,
    lines: Highlights,
    _pending: gpui::Task<()>,
}

enum Surface {
    Chat,
    Draft,
    Approval,
    Panel {
        status: &'static str,
        truncated: bool,
    },
}

#[derive(IntoElement)]
struct Code {
    header: gpui::Stateful<Div>,
    surface: Surface,
    annotate: Option<(usize, UiHost)>,
    preview: Arc<Preview>,
    file: usize,
    key: String,
    tokens: ThemeTokens,
}

impl RenderOnce for Code {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            header,
            surface,
            annotate,
            preview,
            file,
            key,
            tokens,
        } = self;
        let mode = window.use_keyed_state(format!("diff-layout-{key}"), cx, |_, _| false);
        let draft = matches!(surface, Surface::Draft);
        let split = !draft && *mode.read(cx);
        let panel = matches!(surface, Surface::Panel { .. });
        let header = header
            .when(!draft, |header| {
                header.child(layout_toggle(&key, panel, mode, tokens, cx))
            })
            .when(matches!(surface, Surface::Chat | Surface::Draft), |row| {
                row.child(tool_activity_chevron(true, tokens))
            });
        let theme = cx.theme().highlight_theme.clone();
        let state = window.use_keyed_state(format!("diff-syntax-{key}"), cx, |_, _| None::<Syntax>);
        if !draft
            && state.read(cx).as_ref().is_none_or(|cache| {
                !Arc::ptr_eq(&preview, &cache.preview) || !Arc::ptr_eq(&theme, &cache.theme)
            })
        {
            state.update(cx, |cache, cx| {
                let source = preview.clone();
                let palette = theme.clone();
                let task = cx
                    .background_executor()
                    .spawn(async move { source.files[file].highlight(&palette) });
                *cache = Some(Syntax {
                    preview: preview.clone(),
                    theme: theme.clone(),
                    lines: Vec::new(),
                    _pending: cx.spawn(async move |entity, cx| {
                        let lines = task.await;
                        let _ = entity.update(cx, |cache, cx| {
                            if let Some(cache) = cache {
                                cache.lines = lines;
                                cx.notify();
                            }
                        });
                    }),
                });
            });
        }
        let syntax = (!draft).then(|| state.read(cx).as_ref()).flatten();
        let rows = &preview.files[file].rows;
        let prefs = crate::appearance::current(cx);
        let line_height = file_preview::code_line_height(prefs.code_size);
        let gutter_width = px(10.0 + f32::from(prefs.code_size) * 4.5);
        let foreground = theme.style.editor_foreground.unwrap_or(tokens.text_primary);
        let column = || {
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .min_w(relative(1.0))
                .py(px(5.0))
        };
        let render_line = |index: Option<usize>, before: bool| {
            let Some(n) = index else {
                return div().h(line_height).flex_none();
            };
            let row = &rows[n];
            let color = match row.kind {
                DiffLineKind::Context => tokens.text_muted,
                _ if prefs.diff_markers => foreground,
                DiffLineKind::Added => tokens.block_success,
                DiffLineKind::Removed => tokens.block_failure,
            };
            let changed = row.kind != DiffLineKind::Context;
            let tinted = changed && !prefs.diff_markers;
            let number = if before { row.old_number } else { row.number };
            let gutter_text = gutter(row, before, prefs.diff_markers);
            let label = if let (Some((pane_id, host)), Some(number)) = (&annotate, number)
                && !row.gap
                && !preview.files[file].path.is_empty()
                && (!before || row.kind == DiffLineKind::Removed)
            {
                let pane_id = *pane_id;
                let preview = preview.clone();
                tool_path_link(
                    format!("annotate-{key}-{n}").into(),
                    format!("Annotate line {number}"),
                    host,
                    move |this, window, cx| {
                        let file = &preview.files[file];
                        let row = &file.rows[n];
                        this.annotate_diff_line(
                            pane_id,
                            &file.path,
                            (row.kind, number),
                            row.text.clone(),
                            window,
                            cx,
                        );
                    },
                )
                .hover(move |s| s.text_color(tokens.link))
                .tooltip(|window, cx| {
                    gpui_component::tooltip::Tooltip::new("Annotate line").build(window, cx)
                })
                .child(gutter_text)
                .into_any_element()
            } else {
                gutter_text.into_any_element()
            };
            let mut line = div()
                .flex()
                .h(line_height)
                .pr(px(14.0))
                .when(tinted, |line| {
                    line.bg(color.opacity(0.09)).text_color(color)
                })
                .child(
                    div()
                        .w(gutter_width)
                        .flex_shrink_0()
                        .text_right()
                        .pr(px(9.0))
                        .mr(px(10.0))
                        .border_r_1()
                        .border_color(if tinted { color } else { tokens.border_subtle })
                        .text_color(color)
                        .child(label),
                );
            if !row.gap {
                line = if let Some(styles) = syntax
                    .and_then(|syntax| syntax.lines.get(n))
                    .filter(|_| !changed)
                {
                    line.child(
                        StyledText::new(row.text.clone()).with_highlights(styles.iter().cloned()),
                    )
                } else {
                    line.child(row.text.clone())
                };
            }
            line
        };
        let mut body = div()
            .id(SharedString::from(format!("diff-code-{key}")))
            .w_full()
            .min_w_0()
            .border_t_1()
            .border_color(tokens.border_subtle)
            .bg(cx.theme().editor_background())
            .map(|body| file_preview::style_code(body, prefs, cx))
            .text_color(foreground)
            .whitespace_nowrap();
        if split {
            let title = |label| {
                column().child(
                    div()
                        .pl(px(10.0))
                        .text_color(tokens.text_muted)
                        .text_size(px(12.0))
                        .child(label),
                )
            };
            let mut left = title(if preview.files[file].contents_only() {
                "Before unavailable"
            } else {
                "Before"
            });
            let mut right = title("After");
            for (before, after) in split_rows(rows) {
                left = left.child(render_line(before, true));
                right = right.child(render_line(after, false));
            }
            let pane = |side: &'static str, column| {
                let id = SharedString::from(format!("diff-{side}-{key}"));
                div()
                    .id(id.clone())
                    .debug_selector(move || {
                        if panel {
                            format!("chat-edit-{side}")
                        } else {
                            id.to_string()
                        }
                    })
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scroll()
                    .child(column)
            };
            body = body
                .flex()
                .child(
                    pane("before", left)
                        .border_r_1()
                        .border_color(tokens.border_subtle),
                )
                .child(pane("after", right));
        } else {
            let start = if draft {
                rows.len().saturating_sub(crate::chat_diff::DRAFT_ROWS)
            } else {
                0
            };
            body = body
                .overflow_x_scroll()
                .child(column().children((start..rows.len()).map(|n| render_line(Some(n), false))));
        }
        let body_key = key.clone();
        let body = body.debug_selector(move || {
            if panel {
                "chat-edit-code".into()
            } else {
                format!("diff-code-{body_key}")
            }
        });
        let root = div().w_full().min_w_0().flex().flex_col().child(header);
        if let Surface::Panel { status, truncated } = surface {
            return root
                .size_full()
                .min_h_0()
                .child(
                    div()
                        .flex_none()
                        .min_w_0()
                        .px(px(10.0))
                        .py(px(4.0))
                        .text_size(px(11.0))
                        .text_color(tokens.text_muted)
                        .child(if truncated {
                            format!("{status} · Partial diff")
                        } else {
                            status.to_owned()
                        }),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{key}-scroll")))
                        .flex_1()
                        .min_h_0()
                        .bg(cx.theme().editor_background())
                        .overflow_y_scrollbar()
                        .child(body.flex_shrink_0()),
                );
        }
        root.flex_none().child(body)
    }
}

#[cfg(test)]
#[test]
fn split_diff_aligns_uneven_replacements_and_resynchronizes_context_and_gaps() {
    let patch = "-4|old\n+4|first\n+5|second\n 5|same\n-6|gone\n\n+10|added";
    let preview = Preview::applied(vec![("f".into(), patch.into())]).unwrap();
    let rows = &preview.files[0].rows;
    assert_eq!((rows[3].old_number, rows[3].number), (Some(5), Some(6)));
    assert_eq!(gutter(&rows[0], true, false), "4");
    assert_eq!(gutter(&rows[0], true, true), "-4");
    assert_eq!(gutter(&rows[1], false, true), "+4");
    assert_eq!(gutter(&rows[3], true, true), "5");
    assert_eq!(gutter(&rows[3], false, true), "6");
    assert_eq!(gutter(&rows[5], false, true), "…");
    assert_eq!(
        split_rows(rows).collect::<Vec<_>>(),
        [
            (Some(0), Some(1)),
            (None, Some(2)),
            (Some(3), Some(3)),
            (Some(4), None),
            (Some(5), Some(5)),
            (None, Some(6)),
        ]
    );
}
