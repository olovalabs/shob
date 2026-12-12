use crate::canvas_source::CanvasSource;

const CANVAS_SOURCE_LIMIT: usize = 512 * 1024;

fn canvas_mentioned(prompt: &str) -> bool {
    prompt.split_whitespace().next() == Some("@canvas")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CanvasFenceKind {
    Other,
    Html,
    Project,
    Clear,
}

#[derive(Clone, Copy)]
struct CanvasFence {
    start: usize,
    body: usize,
    marker: u8,
    len: usize,
    kind: CanvasFenceKind,
}

impl CanvasFence {
    fn open(line: &str, start: usize) -> Option<Self> {
        let trimmed = line.trim_start_matches(' ');
        if line.len() - trimmed.len() > 3 {
            return None;
        }
        let (marker, len) = fence_open(trimmed)?;
        let kind = match trimmed[len..].trim() {
            "canvas-html" if marker != b'$' => CanvasFenceKind::Html,
            "canvas-project" if marker != b'$' => CanvasFenceKind::Project,
            "canvas-clear" if marker != b'$' => CanvasFenceKind::Clear,
            _ => CanvasFenceKind::Other,
        };
        Some(Self {
            start,
            body: start + line.len(),
            marker,
            len,
            kind,
        })
    }

    fn closes(self, line: &str) -> bool {
        let trimmed = line.trim_start_matches(' ');
        line.len() - trimmed.len() <= 3 && fence_close(trimmed, self.marker, self.len)
    }
}

#[derive(Clone, Default)]
struct CanvasStream {
    scanned: usize,
    line_start: usize,
    fence: Option<CanvasFence>,
    first: Option<usize>,
}

impl CanvasStream {
    fn observe(&mut self, text: &str) {
        if self.first.is_some() {
            return;
        }
        for (relative, _) in text[self.scanned..].match_indices('\n') {
            let end = self.scanned + relative + 1;
            let line = &text[self.line_start..end];
            if let Some(fence) = self.fence {
                if fence.closes(line) {
                    self.fence = None;
                }
            } else if let Some(fence) = CanvasFence::open(line, self.line_start) {
                if fence.kind != CanvasFenceKind::Other {
                    self.first = Some(fence.start);
                    return;
                }
                self.fence = Some(fence);
            }
            self.line_start = end;
        }
        self.scanned = text.len();
    }
}

#[derive(Clone)]
struct CanvasReply {
    markdown: SharedString,
    update: Option<Option<CanvasSource>>,
    has_artifact: bool,
}

impl CanvasReply {
    fn parse(text: &str) -> Option<Self> {
        if !text.contains("canvas-") {
            return None;
        }
        let mut fence: Option<CanvasFence> = None;
        let mut offset = 0;
        let mut kept_from = 0;
        let mut markdown = String::new();
        let mut saw_directive = false;
        let mut has_artifact = false;
        let mut update = None;
        for line in text.split_inclusive('\n') {
            let end = offset + line.len();
            if let Some(open) = fence {
                if open.closes(line) {
                    let raw = &text[open.body..offset];
                    match open.kind {
                        CanvasFenceKind::Html
                            if raw.len() <= CANVAS_SOURCE_LIMIT && !raw.trim().is_empty() =>
                        {
                            update = Some(Some(CanvasSource::Html(Arc::from(raw))));
                        }
                        CanvasFenceKind::Project => {
                            if let Some(source) = CanvasSource::project(raw) {
                                update = Some(Some(source));
                            }
                        }
                        CanvasFenceKind::Clear if raw.trim().is_empty() => {
                            update = Some(None);
                        }
                        _ => {}
                    }
                    if open.kind != CanvasFenceKind::Other {
                        kept_from = end;
                    }
                    fence = None;
                }
            } else if let Some(open) = CanvasFence::open(line, offset) {
                if open.kind != CanvasFenceKind::Other {
                    markdown.push_str(&text[kept_from..open.start]);
                    saw_directive = true;
                    has_artifact |=
                        matches!(open.kind, CanvasFenceKind::Html | CanvasFenceKind::Project);
                }
                fence = Some(open);
            }
            offset = end;
        }
        if !saw_directive {
            return None;
        }
        if fence.is_none_or(|fence| fence.kind == CanvasFenceKind::Other) {
            markdown.push_str(&text[kept_from..]);
        }
        Some(Self {
            markdown: markdown.into(),
            update,
            has_artifact,
        })
    }
}

#[derive(Default)]
struct CanvasState {
    open: bool,
    selected: bool,
    source: Option<CanvasSource>,
    turn_enabled: bool,
    inline: Option<(usize, CanvasSource)>,
}

#[derive(Clone)]
struct InlineCanvasView {
    index: usize,
    source: CanvasSource,
    view: gpui::AnyView,
}

#[cfg(embedded_browser)]
struct LiveCanvas {
    owner: usize,
    source: CanvasSource,
    index: Option<usize>,
    view: Entity<crate::browser_surface::BrowserSurface>,
}

impl CanvasState {
    fn snapshot(&self) -> Option<workspace_state::SavedCanvas> {
        (self.open || self.source.is_some()).then(|| workspace_state::SavedCanvas {
            open: self.open,
            selected: self.selected,
            html: match &self.source {
                Some(CanvasSource::Html(html)) => Some(html.to_string()),
                _ => None,
            },
            folder: match &self.source {
                Some(CanvasSource::Project(name)) => Some(name.to_string()),
                _ => None,
            },
        })
    }

    fn restore(saved: Option<workspace_state::SavedCanvas>) -> Self {
        let saved = saved.unwrap_or_default();
        Self {
            open: saved.open,
            selected: saved.open && saved.selected,
            source: saved
                .folder
                .as_deref()
                .and_then(CanvasSource::project)
                .or_else(|| {
                    saved
                        .html
                        .filter(|html| (1..=CANVAS_SOURCE_LIMIT).contains(&html.len()))
                        .map(|html| CanvasSource::Html(Arc::from(html)))
                }),
            turn_enabled: false,
            inline: None,
        }
    }

    fn apply_turn(&mut self, messages: &[Arc<ChatMessage>]) -> bool {
        if !std::mem::take(&mut self.turn_enabled) {
            return false;
        }
        let Some((index, update)) = messages
            .iter()
            .enumerate()
            .rev()
            .take_while(|(_, message)| message.role != ChatRole::User)
            .find(|(_, message)| message.role == ChatRole::Assistant)
            .and_then(|(index, message)| Some((index, message.canvas_reply()?.update.clone()?)))
        else {
            return false;
        };
        self.inline = update.clone().map(|html| (index, html));
        self.source = update;
        true
    }
}

impl AppState {
    fn canvas_project_root(&self, owner: usize) -> Option<&Path> {
        let &(project, _, _) = self.pane_index.get(&owner)?;
        Some(self.projects.get(project)?.path.as_path())
    }

    fn canvas_focused(&self, _window: &Window, _cx: &App) -> bool {
        #[cfg(embedded_browser)]
        if let Some(live) = &self.live_canvas {
            return live.view.read(_cx).page_focused(_window);
        }
        false
    }

    fn canvas_selected(&self, pane: &TerminalPane) -> bool {
        pane.canvas.open
            && (pane.canvas.selected
                || (!pane.context_tab_open
                    && !pane.subagents_tab_open
                    && !pane.chat.plan_tab_selected
                    && self.selected_tool_panel(pane).is_none()))
    }

    fn select_canvas(pane: &mut TerminalPane, cx: &mut App) {
        let tab = workspace_state::ToolPanelTab::Canvas;
        pane.canvas.open = true;
        pane.canvas.selected = true;
        pane.context_tab_selected = false;
        pane.subagents_tab_selected = false;
        Self::set_plan_tab_selected(pane, false, cx);
        pane.tool_panel_chooser = None;
        pane.tool_panel_hidden = false;
        if !pane.tool_panel_order.contains(&tab) {
            pane.tool_panel_order.push(tab);
        }
        if let Some(position) = pane.tool_panel_order.iter().position(|item| *item == tab) {
            pane.tool_panel_scroll
                .get_or_insert_with(gpui::ScrollHandle::new)
                .scroll_to_item(position);
        }
    }

    fn show_canvas(&mut self, owner: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tabs = self.ordered_tool_panel_tabs(owner);
        if let Some(pane) = self.pane_mut(owner) {
            pane.tool_panel_order = tabs;
            Self::select_canvas(pane, cx);
        }
        self.focus_pane(owner, window, cx);
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn close_canvas(&mut self, owner: usize, window: &mut Window, cx: &mut Context<Self>) {
        let fallback_to_subagents = self.pane_ref(owner).is_some_and(|pane| {
            self.canvas_selected(pane)
                && !pane.context_tab_open
                && self.selected_tool_panel(pane).is_none()
                && pane.subagents_tab_open
        });
        let fallback_to_plan = self.pane_ref(owner).is_some_and(|pane| {
            self.canvas_selected(pane)
                && !pane.context_tab_open
                && !pane.subagents_tab_open
                && self.selected_tool_panel(pane).is_none()
                && pane.chat.plan_tab.is_some()
        });
        if let Some(pane) = self.pane_mut(owner) {
            pane.canvas.open = false;
            pane.canvas.selected = false;
            pane.tool_panel_order
                .retain(|tab| *tab != workspace_state::ToolPanelTab::Canvas);
        }
        if fallback_to_subagents {
            self.show_subagents_tab(owner, window, cx);
        } else if fallback_to_plan {
            self.select_plan_tab(owner, window, cx);
        }
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn set_canvas_artifact(
        &mut self,
        owner: usize,
        index: usize,
        artifact: CanvasSource,
        panel: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_ref(owner) else {
            return;
        };
        let panel_visible = self.tool_panel_is_open(pane) && self.canvas_selected(pane);
        let Some(pane) = self.pane_mut(owner) else {
            return;
        };
        if panel {
            pane.canvas.source = Some(artifact);
            self.show_canvas(owner, window, cx);
        } else if !panel_visible
            && pane
                .canvas
                .inline
                .as_ref()
                .is_some_and(|(current, source)| *current == index && source.same(&artifact))
        {
            pane.canvas.inline = None;
            cx.notify();
        } else {
            pane.canvas.inline = Some((index, artifact));
            if panel_visible {
                pane.tool_panel_hidden = true;
                self.schedule_workspace_save(cx);
            }
            cx.notify();
        }
    }

    fn inline_canvas_view(&self, _owner: usize) -> Option<InlineCanvasView> {
        #[cfg(embedded_browser)]
        if let Some(live) = self
            .live_canvas
            .as_ref()
            .filter(|live| live.owner == _owner)
        {
            return Some(InlineCanvasView {
                index: live.index?,
                source: live.source.clone(),
                view: live.view.clone().into(),
            });
        }
        None
    }

    #[cfg(embedded_browser)]
    fn sync_canvas(&mut self, workspace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let source = (workspace && window.is_visible())
            .then(|| self.active_session())
            .flatten()
            .filter(|session| session.kind == SessionKind::Agent)
            .and_then(|session| self.one_mode_pane(session))
            .filter(|pane| {
                pane.chat.active && pane.diff_preview.is_none() && pane.markdown_preview.is_none()
            })
            .and_then(|pane| {
                if self.tool_panel_is_open(pane)
                    && pane.tool_panel_chooser.is_none()
                    && self.canvas_selected(pane)
                {
                    Some((pane.id, None, pane.canvas.source.clone()?))
                } else {
                    let (index, artifact) = pane.canvas.inline.as_ref()?;
                    let message = pane.chat.messages.get(*index)?;
                    if message.streaming || pane.chat.has_inline_worker() {
                        return None;
                    }
                    let reply = message.canvas_reply()?;
                    if !reply
                        .update
                        .as_ref()?
                        .as_ref()
                        .is_some_and(|source| source.same(artifact))
                    {
                        return None;
                    }
                    Some((pane.id, Some(*index), artifact.clone()))
                }
            });
        if self.live_canvas.as_ref().zip(source.as_ref()).is_some_and(
            |(live, (owner, index, source))| {
                live.owner == *owner && live.index == *index && live.source.same(source)
            },
        ) {
            return;
        }
        let previous_owner = self.live_canvas.as_ref().map(|live| live.owner);
        if let Some(previous) = self.live_canvas.take() {
            previous
                .view
                .update(cx, |view, cx| view.set_mounted(false, window, cx));
        }
        self.live_canvas = source.map(|(owner, index, source)| {
            let preview = crate::browser_engine::CanvasPreview {
                project: matches!(source, CanvasSource::Project(_))
                    .then(|| self.canvas_project_root(owner).map(Path::to_path_buf))
                    .flatten(),
                source: source.clone(),
            };
            let view = cx
                .new(|cx| crate::browser_surface::BrowserSurface::new_canvas(preview, window, cx));
            view.update(cx, |view, cx| view.set_mounted(true, window, cx));
            LiveCanvas {
                owner,
                source,
                index,
                view,
            }
        });
        for owner in previous_owner
            .into_iter()
            .chain(self.live_canvas.as_ref().map(|live| live.owner))
        {
            if let Some(view) = self
                .pane_ref(owner)
                .and_then(|pane| pane.chat.view.borrow().clone())
            {
                view.update(cx, |_, cx| cx.notify());
            }
        }
    }

    fn render_canvas(&self, owner: usize) -> AnyElement {
        let surface = div()
            .id(("tool-panel-canvas", owner))
            .debug_selector(|| "tool-panel-canvas".into())
            .size_full();
        #[cfg(embedded_browser)]
        let surface = surface.children(
            self.live_canvas
                .as_ref()
                .filter(|live| live.owner == owner && live.index.is_none())
                .map(|live| live.view.clone()),
        );
        surface.into_any_element()
    }
}

fn canvas_artifact_button(
    id: &'static str,
    label: &'static str,
    tokens: ThemeTokens,
    activate: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let activate = Rc::new(activate);
    let keyboard = activate.clone();
    div()
        .id(id)
        .debug_selector(move || id.into())
        .tab_index(0)
        .role(gpui::Role::Button)
        .cursor_pointer()
        .border_1()
        .border_color(tokens.chat().border)
        .rounded(px(5.0))
        .px(px(8.0))
        .py(px(3.0))
        .hover(move |style| style.bg(tokens.sidebar_item_hover))
        .focus_visible(move |style| style.border_color(tokens.text_primary))
        .on_click(move |_, window, cx| activate(window, cx))
        .on_key_down(move |event, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                keyboard(window, cx);
            }
        })
        .child(label)
}

fn render_canvas_artifact(
    options: &ChatMessageOptions<'_>,
    pending: bool,
    source: Option<&CanvasSource>,
    host: &UiHost,
    tokens: ThemeTokens,
    measurement: Option<&ChatRowMeasurement<'_>>,
) -> AnyElement {
    let chat = tokens.chat();
    let ChatMessageOptions {
        pane_id,
        index,
        inline_canvas,
        canvas_controls,
        ..
    } = *options;
    let inline = inline_canvas.filter(|inline| {
        inline.index == index && source.is_some_and(|source| inline.source.same(source))
    });
    let mut header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(match source {
            Some(CanvasSource::Project(name)) => SharedString::from(name.to_string()),
            _ => "Canvas artifact".into(),
        });
    if let Some(source) = source {
        let (label, copy) = match source {
            CanvasSource::Html(code) => ("Copy code", code.clone()),
            CanvasSource::Project(_) => (
                "Copy folder path",
                Arc::from(source.project_path().unwrap()),
            ),
        };
        let mut buttons = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(canvas_artifact_button(
                "canvas-artifact-copy",
                label,
                tokens,
                move |_, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.to_string()))
                },
            ));
        if canvas_controls && cfg!(embedded_browser) {
            for (id, label, panel) in [
                (
                    "canvas-artifact-preview",
                    if inline.is_some() {
                        "Hide preview"
                    } else {
                        "Preview"
                    },
                    false,
                ),
                ("canvas-artifact-open", "Open in panel", true),
            ] {
                let artifact = source.clone();
                let activate = host.listener(move |state, _: &(), window, cx| {
                    state.set_canvas_artifact(pane_id, index, artifact.clone(), panel, window, cx);
                });
                buttons = buttons.child(canvas_artifact_button(
                    id,
                    label,
                    tokens,
                    move |window, cx| {
                        activate(&(), window, cx);
                    },
                ));
            }
        }
        header = header.child(buttons);
    }
    let mut preview = div()
        .w_full()
        .h(px(320.))
        .overflow_hidden()
        .rounded(px(8.))
        .border_1()
        .border_color(chat.border)
        .bg(chat.surface);
    if let Some(inline) = inline {
        if let Some(measurement) = measurement {
            measurement.ready.set(false);
        }
        preview = preview
            .debug_selector(|| "canvas-artifact-inline".into())
            .child(inline.view.clone());
    } else {
        let (selector, status, hint) = if pending {
            (
                "canvas-artifact-pending",
                "Creating artifact…",
                "Your artifact will appear here.",
            )
        } else if source.is_none() {
            (
                "canvas-artifact-unavailable",
                "Preview unavailable",
                "No complete Canvas document or valid folder name was received.",
            )
        } else if !cfg!(embedded_browser) || !canvas_controls {
            (
                "canvas-artifact-ready",
                "Artifact ready",
                "This build cannot render Canvas previews.",
            )
        } else {
            (
                "canvas-artifact-ready",
                "Artifact ready",
                "Choose Preview to run it here.",
            )
        };
        preview = preview
            .debug_selector(move || selector.into())
            .flex()
            .flex_col()
            .justify_center()
            .items_center()
            .gap(px(4.))
            .px(px(12.))
            .text_center()
            .child(div().text_color(chat.foreground).child(status))
            .child(div().text_color(chat.muted).child(hint));
        if !pending {
            preview = preview.h(px(88.));
        }
    }
    div()
        .id(("canvas-artifact", index))
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.))
        .text_size(px(12.))
        .child(header)
        .child(preview)
        .into_any_element()
}

#[cfg(test)]
#[test]
fn canvas_updates_are_explicit_turn_scoped_and_persist_source() {
    let reply = Arc::new(ChatMessage::new(
        ChatRole::Assistant,
        "```canvas-html\n<button>Count</button>\n```".into(),
    ));
    assert!(canvas_mentioned(" @canvas please"));
    assert!(!canvas_mentioned("talk about @canvas"));
    assert!(CanvasReply::parse("````text\n```canvas-clear\n```\n````").is_none());
    assert!(
        CanvasReply::parse("```canvas-html\n<p>no closing fence")
            .unwrap()
            .update
            .is_none()
    );
    assert_eq!(
        CanvasReply::parse("~~~canvas-clear\n~~~").unwrap().update,
        Some(None)
    );
    let mut canvas = CanvasState {
        open: true,
        selected: true,
        ..Default::default()
    };
    assert!(!canvas.apply_turn(std::slice::from_ref(&reply)));
    canvas.turn_enabled = true;
    assert!(canvas.apply_turn(std::slice::from_ref(&reply)));
    assert!(!canvas.apply_turn(&[reply]));
    let json = serde_json::to_vec(&canvas.snapshot()).unwrap();
    let restored = CanvasState::restore(serde_json::from_slice(&json).unwrap());
    assert!(restored.open && restored.selected && !restored.turn_enabled);
    assert_eq!(
        restored.source,
        Some(CanvasSource::Html(Arc::from("<button>Count</button>\n")))
    );
    for path in ["../demo", "/tmp/demo", "a/b", r"a\b", "nul", "com1", "a\nb"] {
        let reply = format!("```canvas-project\n{path}\n```");
        assert_eq!(CanvasReply::parse(&reply).unwrap().update, None, "{path:?}");
    }
    let reply = Arc::new(ChatMessage::new(
        ChatRole::Assistant,
        "```canvas-project\nhello-world-a2f9\n```\nCreated the page.".into(),
    ));
    assert_eq!(
        reply.canvas_reply().unwrap().markdown.as_str(),
        "Created the page."
    );
    assert!(!canvas.apply_turn(std::slice::from_ref(&reply)));
    canvas.turn_enabled = true;
    assert!(canvas.apply_turn(&[reply]));
    let saved = serde_json::to_vec(&canvas.snapshot()).unwrap();
    let restored = CanvasState::restore(serde_json::from_slice(&saved).unwrap());
    assert_eq!(restored.source, CanvasSource::project("hello-world-a2f9"));
}

#[cfg(test)]
#[test]
fn canvas_source_stays_hidden_across_fragmented_and_oversized_stream_updates() {
    let mut messages = vec![Arc::new(ChatMessage::new(
        ChatRole::Assistant,
        String::new(),
    ))];
    let body = format!(
        "<script>{}</script>\n",
        " ".repeat(CANVAS_SOURCE_LIMIT - 18)
    );
    assert_eq!(body.len(), CANVAS_SOURCE_LIMIT);
    for chunk in [
        "Intro\n\n  ~~~canvas-",
        "html\n",
        &body,
        "  ~~~\n\nFinished.",
    ] {
        assert!(append_chat_stream_delta(
            &mut messages,
            ChatRole::Assistant,
            chunk,
            false
        ));
        let stream = messages[0].stream.as_ref().unwrap();
        assert!(!stream.tail.contains("<script>"));
        assert!(!stream.plain_tail);
    }
    assert!(messages[0].stream.as_ref().unwrap().canvas.first.is_some());
    finish_chat_streaming(&mut messages);
    let display = messages[0].canvas_reply().unwrap();
    assert_eq!(display.markdown.as_str(), "Intro\n\n\nFinished.");
    assert_eq!(
        display.update,
        Some(Some(CanvasSource::Html(Arc::from(body.as_str()))))
    );

    let oversized = format!("```canvas-html\n {body}```");
    let display = CanvasReply::parse(&oversized).unwrap();
    assert!(display.markdown.is_empty());
    assert!(display.update.is_none());
    let incomplete = CanvasReply::parse(&format!("```canvas-html\n{body}")).unwrap();
    assert!(incomplete.markdown.is_empty() && incomplete.update.is_none());
}
