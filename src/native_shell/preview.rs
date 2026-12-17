use super::{Action, color, dispatch, workspace};
use crate::{AppState, TerminalPane};
use gpui::{AnyElement, App, Context, Hsla, Window};
use gpui_component::ActiveTheme as _;
use nsh_core::prelude::*;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Snapshot {
    id: usize,
    generation: u64,
    kind: Kind,
    background: Hsla,
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Files,
    Markdown(SharedString, Hsla),
    File,
    Diff {
        totals: Option<Result<(usize, usize, usize), ()>>,
        primary: Hsla,
        secondary: Hsla,
        added: Hsla,
        removed: Hsla,
        hover: Hsla,
    },
}

impl Snapshot {
    pub(super) fn new(state: &AppState, pane: &TerminalPane, cx: &App) -> Option<Self> {
        let tokens = state.tokens(cx);
        let kind = if pane.files_active {
            Kind::Files
        } else if let Some(diff) = &pane.diff_preview {
            if diff.file_view.is_some() || diff.chat_edit.is_some() {
                Kind::File
            } else {
                Kind::Diff {
                    totals: diff.result.as_ref().map(|result| {
                        result
                            .as_ref()
                            .map(|data| (data.files.len(), diff.line_totals.0, diff.line_totals.1))
                            .map_err(|_| ())
                    }),
                    primary: tokens.text_primary,
                    secondary: tokens.text_secondary,
                    added: tokens.block_success,
                    removed: tokens.block_failure,
                    hover: tokens.card_hover,
                }
            }
        } else {
            Kind::Markdown(
                pane.markdown_preview.as_ref()?.1.clone(),
                tokens.text_primary,
            )
        };
        Some(Self {
            id: pane.id,
            generation: pane.preview_generation,
            kind,
            background: cx.theme().editor_background(),
        })
    }
}

pub(super) fn view(snapshot: Snapshot) -> impl IntoElement {
    use nsh_core::prelude::view;
    let Snapshot {
        id,
        generation,
        kind,
        background,
    } = snapshot;
    let root = view()
        .size_full()
        .min_w(px(0.))
        .min_h(px(0.))
        .overflow_hidden();
    let root = match kind {
        Kind::Files => root.flex_row().bg(color(background)).child(
            view()
                .w(px(260.))
                .min_w(px(180.))
                .max_w(relative(0.45))
                .h_full()
                .flex_shrink_0()
                .child(workspace::files_sidebar(id)),
        ),
        Kind::Markdown(html, foreground) => {
            return root.bg(color(background)).child(
                scroll()
                    .size_full()
                    .key(format!("markdown-{id}-{generation}"))
                    .on_press_down(move || dispatch(Action::FocusPreview(id, generation)))
                    .child(
                        view()
                            .w_full()
                            .px(px(28.))
                            .py(px(20.))
                            .text_color(color(foreground))
                            .child(
                                nsh_base::text_view()
                                    .html(html)
                                    .selectable(true)
                                    .links(nsh_base::text_view::TextViewLinks::Open),
                            ),
                    ),
            );
        }
        Kind::File => root.bg(color(background)),
        Kind::Diff {
            totals,
            primary,
            secondary,
            added,
            removed,
            hover,
        } => {
            let label = match totals {
                Some(Ok((count, _, _))) => format!("{count} files changed"),
                Some(Err(())) => "Could not load changes".into(),
                None => "Loading project changes…".into(),
            };
            root.flex_col().child(
                view()
                    .w_full()
                    .flex_shrink_0()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .px(px(16.))
                    .py(px(10.))
                    .child(
                        text(label)
                            .text_size(px(12.))
                            .text_color(color(primary))
                            .truncate(),
                    )
                    .child(totals.and_then(Result::ok).map(|(_, plus, minus)| {
                        view()
                            .flex_row()
                            .gap(px(6.))
                            .flex_shrink_0()
                            .child(
                                text(format!("+{plus}"))
                                    .text_size(px(11.))
                                    .text_color(color(added)),
                            )
                            .child(
                                text(format!("-{minus}"))
                                    .text_size(px(11.))
                                    .text_color(color(removed)),
                            )
                    }))
                    .child(view().flex_1())
                    .child(
                        view()
                            .flex_shrink_0()
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(4.))
                            .role(nsh_core::AccessibilityRole::Button)
                            .label("Refresh project changes")
                            .focusable(true)
                            .hover(|s| s.bg(color(hover)))
                            .on_press(move || dispatch(Action::RefreshDiff(id, generation)))
                            .child(
                                text("Refresh")
                                    .text_size(px(11.))
                                    .text_color(color(secondary)),
                            ),
                    ),
            )
        }
    };
    root.child(
        view()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .child(workspace::preview_body(id)),
    )
}

fn focus_area(id: usize, cx: &Context<AppState>) -> gpui::Div {
    use gpui::{InteractiveElement, Styled};
    gpui::div().size_full().capture_any_mouse_down(cx.listener(
        move |state, event: &gpui::MouseDownEvent, window, cx| {
            if event.button == gpui::MouseButton::Left {
                state.focus_pane(id, window, cx);
                cx.notify();
            }
        },
    ))
}

pub(super) fn render_files_sidebar(
    _: &AppState,
    pane: &TerminalPane,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    use gpui::{IntoElement, ParentElement};
    let Some((surface, _)) = pane.files_surface.as_ref().filter(|_| pane.files_active) else {
        return gpui::Empty.into_any_element();
    };
    focus_area(pane.id, cx)
        .child(crate::files_surface::FilesSurface::tree_view(
            surface, window, cx,
        ))
        .into_any_element()
}

pub(crate) fn render_body(
    state: &AppState,
    pane: &TerminalPane,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    #[cfg(test)]
    use gpui::{InteractiveElement, Styled, div, px};
    use gpui::{IntoElement, ParentElement};
    #[cfg(test)]
    use gpui_component::{scroll::ScrollableElement as _, text::TextView};
    let id = pane.id;
    let child = match &pane.diff_preview {
        _ if pane.files_active => pane
            .files_surface
            .as_ref()
            .map(|(surface, _)| surface.clone().into_any_element()),
        Some(diff) => Some(state.render_project_diff(id, diff, window, cx)),
        #[cfg(not(test))]
        None => None,
        #[cfg(test)]
        None => pane.markdown_preview.as_ref().map(|(_, html)| {
            let body = div()
                .id(("markdown-preview", id))
                .size_full()
                .overflow_y_scrollbar()
                .text_color(state.tokens(cx).text_primary);
            let body = body
                .bg(cx.theme().editor_background())
                .px(px(28.))
                .py(px(20.));
            body.child(TextView::html(
                format!("markdown-preview-body-{id}"),
                html.to_string(),
                window,
                cx,
            ))
            .into_any_element()
        }),
    };
    focus_area(id, cx).children(child).into_any_element()
}
