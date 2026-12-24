fn chat_tool_card(
    pane_id: usize,
    worker: bool,
    index: usize,
    tool: &ChatTool,
    tokens: ThemeTokens,
    host: &UiHost,
    on_show_more: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let prefix = if worker { "worker-" } else { "" };
    if tool.expanded && let Some(diff) = tool.visible_diff() {
        let target = ChatRowTarget { pane_id, worker };
        let mut card = chat_diff_card::render(target, index, tool, diff, tokens, host)
            .children(tool_rich::diagnostics(tool, tokens));
        if !tool.output.is_empty() {
            card = card.child(tool_detail_button(
                tool_activity_row(tokens).px(px(12.0)).text_size(px(12.0)).child("Tool output"),
                target, index, None, tool.expanded_output, tokens, host,
            ));
            if tool.expanded_output {
                card = card.child(chat_tool_content(pane_id, prefix, index, tool, tokens, on_show_more));
            }
        }
        return card;
    }
    if chat_batch::is_batch(&tool.name) && chat_batch::known_count(tool).is_some() {
        let mut calls = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(chat_tool_header(pane_id, worker, index, tool, tokens, host));
        if tool.expanded {
            let details = chat_batch::details(
                tool_activity_branch(tokens).ml(px(8.0)).flex().flex_col(),
                pane_id,
                worker,
                index,
                tool,
                tokens,
                host,
            );
            calls = calls.child(details);
        }
        if let Some(marker) = tool_paint_marker(tool.id.as_deref(), false) {
            calls = calls.relative().child(marker);
        }
        return calls;
    }
    if let Some(matches) = tool.file_matches.as_deref().filter(|_| tool.state == ToolState::Completed) {
        let target = ChatRowTarget { pane_id, worker };
        let card = div()
            .w_full()
            .min_w_0()
            .child(tool_file_activity::glob_header(target, index, tool, matches, tokens, host))
            .when(tool.expanded, |card| card.child(tool_file_activity::glob_preview(
                target, index, matches, tool.expanded_calls[tool_file_activity::GLOB_PATHS_DETAIL], tokens, host,
            )));
        return card.relative()
            .children(tool_paint_marker(tool.id.as_deref(), false))
            .children(tool.expanded.then(|| tool_paint_marker(tool.id.as_deref(), true)).flatten());
    }
    if let Some(report) = tool.lsp_report.as_deref() {
        let target = ChatRowTarget { pane_id, worker };
        let mut card = div().w_full().min_w_0().flex().flex_col()
            .child(tool_lsp::header(target, index, tool, report, tokens, host));
        if tool.expanded {
            card = card.child(tool_lsp::preview(
                target, index, report, tool.expanded_calls[tool_lsp::MORE_RESULTS], tokens, host,
            ));
            if !tool.output.trim().is_empty() {
                card = card.child(tool_detail_button(
                    tool_activity_row(tokens).pl(px(22.)).text_size(px(12.)).child("Raw output"),
                    target, index, None, tool.expanded_output, tokens, host,
                ));
                if tool.expanded_output {
                    card = card.child(chat_tool_content(pane_id, prefix, index, tool, tokens, on_show_more));
                }
            }
        }
        return card.relative()
            .children(tool_paint_marker(tool.id.as_deref(), false))
            .children(tool.expanded.then(|| tool_paint_marker(tool.id.as_deref(), true)).flatten());
    }
    let calls = tool.codemode_report.as_ref().map_or(&[][..], |report| report.calls.as_slice());
    let mut card = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .child(chat_tool_header(pane_id, worker, index, tool, tokens, host))
        .children(tool_rich::diagnostics(tool, tokens));
    if calls.len() > 1 && tool.expanded {
        card = card.child(codemode_call_rows(pane_id, worker, index, calls, tool, tokens, host));
    }

    if let Some(marker) = tool_paint_marker(tool.id.as_deref(), false) {
        card = card.relative().child(marker);
    }
    if !tool.expanded && tool.visible_diff().is_some() && tool.state == ToolState::Completed {
        card = card.relative().children(tool_paint_marker(tool.id.as_deref(), true));
    }
    if tool.expanded {
        let target = ChatRowTarget { pane_id, worker };
        let eval = matches!(tool.structured.as_deref(), Some(tool_rich::Structured::Eval(_)));
        let rich = (calls.is_empty() && !eval).then(|| {
            tool_sources::render(target, index, tool, tokens, host)
                .or_else(|| tool_execution::render(target, index, tool, tokens, host))
        }).flatten();
        let structured = tool_rich::structured(target, index, tool, tokens, host);
        let images = tool_rich::images(tool, index, tokens, host);
        if rich.is_some() || structured.is_some() || images.is_some() {
            card = card.children(rich).children(structured).children(images);
            if !tool.output.is_empty() {
                card = card.child(tool_detail_button(
                    tool_activity_row(tokens).pl(px(22.)).text_size(px(12.)).child("Raw output"),
                    target, index, None, tool.expanded_output, tokens, host,
                ));
                if tool.expanded_output {
                    card = card.child(chat_tool_content(pane_id, prefix, index, tool, tokens, on_show_more));
                }
            }
            return card;
        }
        if let [call] = calls
            && let Some(detail) = call.detail()
            && detail != tool.output.as_str()
        {
            card = card.children(codemode_call_detail(pane_id, prefix, index, 0, call, tokens));
        }
        if calls.len() > 1 && !tool.output.is_empty() {
            let row = tool_activity_row(tokens).pl(px(24.0)).child("Combined output");
            card = card.child(tool_detail_button(
                row,
                ChatRowTarget { pane_id, worker },
                index,
                None,
                tool.expanded_output,
                tokens,
                host,
            ));
        }
        if calls.is_empty()
            || matches!(calls, [call] if call.detail().is_none() || !tool.output.is_empty())
            || tool.expanded_output
        {
            card = card.child(chat_tool_content(pane_id, prefix, index, tool, tokens, on_show_more));
        }
    }
    card
}

const THINKING_PREVIEW_BYTES: usize = 2 * 1024;

fn reasoning_line_height(font_size: Pixels) -> f32 {
    (font_size.as_f32() * 1.45).ceil()
}

fn reasoning_preview_height(font_size: Pixels) -> Pixels {
    px(reasoning_line_height(font_size) * 3. + 11.)
}

fn preview_end(text: &str, published: usize) -> usize {
    let end = text.floor_char_boundary(published.min(text.len()));
    let start = text.ceil_char_boundary(end.saturating_sub(THINKING_PREVIEW_BYTES));
    let tail = text[start..end].trim_end();
    if tail.is_empty() { 0 } else { start + tail.len() }
}

fn reasoning_viewport_top(rows: usize, height: f32, line_height: f32) -> f32 {
    (height - 5.0 - line_height * rows as f32).min(6.0)
}

fn reasoning_scroll_distance(previous: &[usize], next: &[usize], height: f32, line_height: f32) -> f32 {
    // A shared source-byte boundary identifies the same visual line before
    // and after wrapping or pruning. Preserve its absolute position; changes
    // to text on the existing last line must not move the entire viewport.
    let old_top = reasoning_viewport_top(previous.len(), height, line_height);
    let new_top = reasoning_viewport_top(next.len(), height, line_height);
    previous.iter().enumerate().rev().find_map(|(old_row, start)| {
        next.iter().position(|other| other == start).map(|new_row| {
            (old_top - new_top + line_height * (old_row as f32 - new_row as f32))
                .max(0.0)
        })
    }).unwrap_or(0.0)
}

#[derive(Default)]
struct ReasoningScroll {
    remaining: f32,
    tick: Option<std::time::Instant>,
}

impl ReasoningScroll {
    fn sample(
        &mut self,
        distance: f32,
        line_height: f32,
        now: std::time::Instant,
        snap: bool,
    ) -> (f32, bool) {
        if let Some(tick) = self.tick.replace(now) {
            let elapsed = now.saturating_duration_since(tick).as_secs_f32();
            self.remaining *= (-elapsed / 0.052).exp();
        }
        // Retarget only for new visual rows, never for incoming bytes. Catch
        // up immediately if a burst would leave more than one row out of view.
        self.remaining = if snap {
            0.0
        } else {
            (self.remaining + distance).min(line_height)
        };
        if self.remaining < 0.18 {
            self.remaining = 0.0;
        }
        (self.remaining, self.remaining > 0.0)
    }
}

struct ReasoningLayout {
    source: SharedString,
    start: usize,
    end: usize,
    size: gpui::Size<Pixels>,
    font: gpui::Font,
    font_size: Pixels,
    color: Hsla,
    lines: Vec<gpui::WrappedLine>,
    starts: Vec<usize>,
    top: f32,
}

impl ReasoningLayout {
    fn shape(
        text: &str,
        range: std::ops::Range<usize>,
        size: gpui::Size<Pixels>,
        font: gpui::Font,
        font_size: Pixels,
        color: Hsla,
        window: &mut Window,
    ) -> Option<Self> {
        let text: SharedString = text[range.clone()].into();
        let run = gpui::TextRun { len: text.len(), font: font.clone(), color, ..Default::default() };
        let width = (size.width - px(20.0)).max(px(1.0));
        let lines = window.text_system()
            .shape_text(text.clone(), font_size, &[run], Some(width), None).ok()?;
        let mut start = range.start;
        let mut starts = Vec::new();
        for line in &lines {
            starts.push(start);
            starts.extend(line.wrap_boundaries().iter().map(|wrap| {
                start + line.runs()[wrap.run_ix].glyphs[wrap.glyph_ix].index
            }));
            start += line.len() + 1; // The newline between logical lines.
        }
        let top = reasoning_viewport_top(starts.len(), f32::from(size.height), reasoning_line_height(font_size));
        Some(Self {
            source: text,
            start: range.start,
            end: range.end,
            size,
            font,
            font_size,
            color,
            lines: lines.into_vec(),
            starts,
            top,
        })
    }
}

#[derive(Default)]
struct ReasoningViewport {
    layout: Option<ReasoningLayout>,
    scroll: ReasoningScroll,
}

impl ReasoningViewport {
    fn update(
        &mut self,
        text: &str,
        published: usize,
        size: gpui::Size<Pixels>,
        color: Hsla,
        window: &mut Window,
        reduced_motion: bool,
    ) -> (f32, bool) {
        let end = preview_end(text, published);
        let style = window.text_style();
        let font = style.font();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = reasoning_line_height(font_size);
        let cached = self.layout.as_ref().filter(|old| {
            old.end <= end
                && old.size == size && old.font == font && old.font_size == font_size && old.color == color
                && text.get(old.start..old.end) == Some(old.source.as_ref())
        });
        let mut distance = 0.0;
        let mut snap = reduced_motion || cached.is_none();
        if cached.is_none_or(|old| old.end != end) {
            let start = cached.map_or(0, |old| old.start);
            let min_start = end.saturating_sub(THINKING_PREVIEW_BYTES);
            let start = if start < min_start {
                // Prune at a known wrapped-line start so pruning doesn't pull
                // the remaining words onto different lines.
                cached.and_then(|old| old.starts.iter().copied()
                    .find(|&start| start >= min_start && text.is_char_boundary(start)))
                    .unwrap_or_else(|| text.ceil_char_boundary(min_start))
            } else {
                start
            };
            let next = ReasoningLayout::shape(text, start..end, size, font, font_size, color, window);
            if let (Some(old), Some(new)) = (cached, next.as_ref()) {
                distance = reasoning_scroll_distance(&old.starts, &new.starts, f32::from(size.height), line_height);
                snap |= new.start >= old.end;
            }
            self.layout = next;
        }
        self.scroll.sample(distance, line_height, std::time::Instant::now(), snap)
    }
}

fn reasoning_edge(surface: Hsla, top: bool, strength: f32) -> Div {
    let veil = div()
        .absolute()
        .left_0()
        .right_0()
        .h(px(if top { 19.0 } else { 12.0 }))
        .bg(gpui::linear_gradient(
            if top { 180.0 } else { 0.0 },
            gpui::linear_color_stop(surface.opacity(strength), 0.0),
            gpui::linear_color_stop(surface.opacity(0.0), 1.0),
        ));
    if top { veil.top_0() } else { veil.bottom_0() }
}

fn live_reasoning_preview(
    id: SharedString,
    index: usize,
    message: &Arc<ChatMessage>,
    published: usize,
    tokens: ThemeTokens,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let end = preview_end(&message.text, published);
    let has_text = end != 0;
    let surface = tokens.card_bg;
    let track = if has_text {
        let state = window.use_keyed_state(id.clone(), cx, |_, _| {
            std::rc::Rc::new(std::cell::RefCell::new(ReasoningViewport::default()))
        }).read(cx).clone();
        let message = Arc::clone(message);
        canvas(
            move |bounds, window, cx| {
                let (offset, moving) = state.borrow_mut().update(
                    &message.text, published, bounds.size, tokens.chat().foreground, window,
                    cx.reduce_motion(),
                );
                if moving {
                    window.request_animation_frame();
                }
                (state, offset)
            },
            |bounds, (state, offset), window, cx| {
                let state = state.borrow();
                let Some(layout) = &state.layout else { return };
                let line_height = px(reasoning_line_height(layout.font_size));
                let mut y = bounds.top() + px(layout.top + offset);
                for line in &layout.lines {
                    let next_y = y + line.size(line_height).height;
                    if next_y > bounds.top() && y < bounds.bottom() {
                        let _ = line.paint(
                            gpui::point(bounds.left() + px(10.0), y), line_height,
                            gpui::TextAlign::Left, None, window, cx,
                        );
                    }
                    y = next_y;
                }
            },
        ).absolute().size_full().into_any_element()
    } else {
        div().absolute().left(px(10.0)).top(px(5.0)).text_size(px(12.0))
            .text_color(tokens.text_muted).child("Receiving reasoning…")
            .into_any_element()
    };
    agent_appearance::content(div(), cx)
        .id(id)
        .debug_selector(move || format!("thinking-live-preview-{index}"))
        .w_full()
        .min_w_0()
        .h(reasoning_preview_height(agent_appearance::content_size(cx)))
        .relative()
        .overflow_hidden()
        .rounded(px(8.0))
        .border_1()
        .border_color(tokens.border_subtle)
        .bg(surface)
        .child(track)
        .when(has_text, |preview| {
            preview
                .child(reasoning_edge(surface, true, 0.8))
                .child(reasoning_edge(surface, false, 0.8))
        })
}

fn chat_thinking_row(
    pane_id: usize,
    worker: bool,
    index: usize,
    message: &Arc<ChatMessage>,
    running: bool,
    host: &UiHost,
    render: ChatRenderContext<'_>,
) -> Div {
    let ChatRenderContext {
        tokens,
        window,
        cx,
        measurement_ready,
        markdown,
    } = render;
    let expanded = message.expanded;
    let running = running && message.streaming;
    let label = if running { "Thinking…" } else { "Thought" };

    let title = div().flex_shrink_0().child(label);
    let prefix = if worker { "worker-" } else { "" };
    let mut header = div()
        .id(SharedString::from(format!(
            "{prefix}thinking-row-{pane_id}-{index}"
        )))
        .w_full()
        .min_w_0()
        .min_h(px(33.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_color(tokens.chat().muted)
        .hover(move |style| style.text_color(tokens.chat().foreground))
        .focus_visible(move |style| style.text_color(tokens.chat().foreground))
        .cursor(CursorStyle::PointingHand)
        .tab_index(0)
        .role(gpui::Role::Button)
        .aria_expanded(expanded)
        .on_mouse_down(MouseButton::Left, host.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.toggle_chat_message_expanded(pane_id, worker, index, cx);
        }))
        .on_key_down(host.listener(move |this, event: &KeyDownEvent, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                this.toggle_chat_message_expanded(pane_id, worker, index, cx);
            }
        }))
        .when(running, |header| header.child(
            div().size(px(6.0)).flex_shrink_0().rounded_full().bg(tokens.model_picker_accent),
        ))
        .child(title);

    if !running && !expanded {
        let heading = message.thought_heading();
        if !heading.text.is_empty() {
            header = header
                .aria_label(format!("{label}: {}", heading.text))
                .child(
                    agent_appearance::content(div(), cx)
                        .debug_selector(move || format!("thinking-heading-{index}"))
                        .min_w_0()
                        .truncate()
                        .child(heading.styled()),
                );
        }
    }

    header = header.child(tool_activity_chevron(expanded, tokens));

    let mut row = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .debug_selector(move || format!("thinking-row-{index}"))
        .child(header);

    if running && !expanded {
        let published = message.stream.as_ref().map_or(message.text.len(), |view| view.shown);
        row = row.child(live_reasoning_preview(
            SharedString::from(format!("{prefix}thinking-preview-{pane_id}-{index}")),
            index,
            message,
            published,
            tokens,
            window,
            cx,
        ));
    }

    if expanded {
        let body_id = SharedString::from(format!("{prefix}thinking-body-{pane_id}-{index}"));
        let stream = message.stream.as_deref().filter(|_| message.streaming);
        let markdown_source = stream.map_or_else(|| message.markdown().into(), ChatMarkdown::from);
        let body = div().w_full().min_w_0().flex().flex_col().gap(px(6.0))
            .child(chat_markdown(
                body_id,
                markdown_source,
                rems(0.4),
                tokens.text_muted,
                ChatRenderContext { tokens, window, cx, measurement_ready, markdown },
            ))
            .when(stream.is_some_and(|view| view.plain_tail), |body| {
                body.child(chat_stream_preview_notice(tokens))
            });
        row = row.child(
            div()
                .w_full()
                .min_w_0()
                .ml(px(12.0))
                .pl(px(12.0))
                .border_l_1()
                .border_color(tokens.border_subtle)
                .py(px(6.0))
                .debug_selector(move || format!("thinking-body-{index}"))
                .child(body),
        );
    }
    row
}

fn turn_tool_index(messages: &[Arc<ChatMessage>], id: &str) -> Option<usize> {
    messages.iter().enumerate().rev()
        .take_while(|(_, message)| message.role != ChatRole::User)
        .find_map(|(index, message)| (message.tool.as_ref()?.id.as_deref() == Some(id)).then_some(index))
}

fn running_chat_tool_index(messages: &[Arc<ChatMessage>], id: Option<&str>, name: &str) -> Option<usize> {
    // An absent ID cannot distinguish concurrent calls with the same name.
    // Associate those events with the oldest matching running call.
    messages
        .iter()
        .rev()
        .take_while(|message| message.role != ChatRole::User)
        .enumerate()
        .filter_map(|(offset, message)| {
            message
                .tool
                .as_ref()
                .filter(|tool| tool.state == ToolState::Running)
                .filter(|tool| match id {
                    Some(id) => tool.id.as_deref() == Some(id),
                    None => tool.id.is_none() && tool.name == name,
                })
                .map(|_| offset)
        })
        .last()
        .map(|offset| messages.len() - 1 - offset)
}

fn created_chat_pull_request(messages: &[Arc<ChatMessage>], event: &agent_bridge::AgentEvent) -> Option<git_hosting::PullRequestKey> {
    let agent_bridge::AgentEvent::ToolEnd { id, name, output, failed: false } = event else { return None; };
    let tail = &output[output.ceil_char_boundary(output.len().saturating_sub(8 * 1024))..];
    if !tail.contains("https://github.com/") { return None; }
    let index = running_chat_tool_index(messages, id.as_deref(), name)?;
    let command = messages[index].tool.as_ref()?.display.shell_command.as_deref()?;
    git_hosting::created_pull_request(command, tail)
}

fn is_shell_status_output(output: &str) -> bool {
    if output.len() > 512 || !output.trim_start().starts_with('{') {
        return false;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(output) else {
        return false;
    };
    value.as_object().is_some_and(|object| object.len() == 1)
        && value["metadata"].as_object().is_some_and(|metadata| {
            metadata.len() == 3
                && matches!(
                    metadata.get("status").and_then(serde_json::Value::as_str),
                    Some("pending" | "in_progress" | "completed" | "failed")
                )
                && metadata.get("truncated").is_some_and(serde_json::Value::is_boolean)
                && metadata.get("exit").is_some_and(|exit| exit.is_null() || exit.is_i64())
        })
}

fn update_chat_tool(
    messages: &mut Vec<Arc<ChatMessage>>,
    id: Option<String>,
    name: String,
    output: String,
    state: ToolState,
    live: bool,
    worker_position: Option<(u32, usize)>,
) {
    let existing = if name == crate::agent_protocol::subagent_tool::NAME && let Some(id) = id.as_deref() {
        let index = turn_tool_index(messages, id);
        if let Some(tool) = index.and_then(|i| messages[i].tool.as_ref()) {
            // Pi ends the launch call before the worker. Its structured report settles the row.
            if tool.state != ToolState::Running
                || (state == ToolState::Completed && !tool.workers.is_empty() && tool.acp_child.is_none())
            {
                return;
            }
        }
        index
    } else {
        running_chat_tool_index(messages, id.as_deref(), &name)
    };
    if existing.is_none() {
        finish_chat_streaming(messages);
    }
    let shell = existing
        .and_then(|index| messages[index].tool.as_ref())
        .map_or_else(|| is_shell_tool(&name), |tool| tool.display.view.title == "Shell");
    // ACP can send a status-only snapshot after streaming real shell output.
    let output = if shell && is_shell_status_output(&output) { String::new() } else { output };
    let workers = if state == ToolState::Completed {
        subagent_chat::legacy(&name, &output)
    } else {
        Vec::new()
    };
    let batch_result = (state != ToolState::Failed && chat_batch::is_batch(&name))
        .then(|| chat_batch::BatchResult::parse(&output).map(Arc::new))
        .flatten();
    let failure_preview = (state == ToolState::Failed && chat_batch::is_batch(&name))
        .then(|| chat_batch::failure_preview(&output))
        .flatten();
    let (full, preview, truncated) = if let Some(preview) = failure_preview {
        (
            SharedString::from(output),
            SharedString::from(preview),
            true,
        )
    } else {
        tool_output_fields(output)
    };
    if let Some(index) = existing {
        let message = Arc::make_mut(&mut messages[index]);
        let tool = message.tool.as_mut().expect("matched a tool message");
        tool.worker_position = worker_position;
        subagent_chat::update_workers(&mut tool.workers, workers);
        if state != ToolState::Running {
            tool.feedback_at = live.then(std::time::Instant::now);
            if state == ToolState::Failed && tool.name == crate::agent_protocol::subagent_tool::NAME {
                tool.workers.iter_mut().for_each(subagent_chat::Worker::mark_interrupted);
            }
        } else if tool.output.is_empty() && !full.is_empty() {
            tool.feedback_at = live.then(std::time::Instant::now);
        }
        if state == ToolState::Completed {
            match tool.display.view.title.as_str() {
                "Webfetch" => tool.web_sources = web_sources(&name, &tool.display.view.subtitle),
                "Web Search" => tool.web_sources = web_sources(&name, &full),
                _ => {}
            }
        }
        // Some backends send a terminal status without repeating the latest output.
        if !full.is_empty() {
            tool.execution = Default::default();
            tool.output = full;
            tool.preview = preview;
            tool.preview_truncated = truncated;
            tool.batch_result = batch_result;
        }
        if state != ToolState::Running {
            if tool.drafting {
                tool.drafting = false;
                tool.display.diff = None;
            }
            if tool.display.activity() == ToolActivity::Shell {
                tool.tests = tool_execution::test_counts(&tool.output);
            }
            // A cancelled eval may end without details. Never leave a running snapshot
            // in place of the terminal result, which arrives after ToolEnd.
            if tool.structured.as_deref().is_some_and(tool_rich::Structured::is_live_eval) {
                tool.structured = None;
            }
            tool.auto_expand(!tool.images.is_empty() || tool.structured.is_some());
        }
        if state != ToolState::Running && let Some(report) = tool.lsp_report.as_deref() {
            tool.lsp_report = report.finish(&tool.output, state == ToolState::Failed).map(Arc::new);
        }
        if state == ToolState::Completed && tool_file_activity::is_glob(&tool.name) {
            tool.file_matches = tool_file_activity::text_matches(&tool.output, &tool.display.view.subtitle)
                .map(Arc::new);
        }
        tool.state = state;
        acp_child::receipt(tool, state);
    } else {
        let file_matches = (state == ToolState::Completed && tool_file_activity::is_glob(&name))
            .then(|| tool_file_activity::text_matches(&full, ""))
            .flatten()
            .map(Arc::new);
        let display = ToolDisplay::new(&name, "");
        let expanded = state == ToolState::Running && batch_result.is_some();
        messages.push(Arc::new(ChatMessage {
            role: ChatRole::Tool,
            notice: None,
            text: String::new(),
            plan_id: None,
            tool: Some(Box::new(ChatTool {
                execution: Default::default(),
                tests: None,
                file_matches,
                lsp_report: None,
                diagnostics: Arc::default(),
                structured: None,
                images: Arc::default(),
                shell: None,
                workers,
                acp_child: None,
                worker_position,
                web_sources: if state == ToolState::Completed {
                    web_sources(&name, &full)
                } else {
                    Vec::new()
                },
                id,
                name,
                output: full,
                preview,
                preview_truncated: truncated,
                batch_result,
                codemode_report: None,
                state,
                feedback_at: live.then(std::time::Instant::now),
                expanded,
                expanded_calls: [false; MAX_CHAT_TOOL_DETAILS],
                expanded_output: false,
                expansion_overridden: false,
                drafting: false,
                display,
                show_full: false,
            })),
            expanded: false,
            streaming: false,
            stream: None,
            markdown: std::sync::OnceLock::new(),
            thought_heading: std::sync::OnceLock::new(),
            literal: std::sync::OnceLock::new(),
            turn: None,
            source_timestamp: None,
            worked_ms: None,
            cost: None,
            worked_report: None,
            worked_end: 0,
            worked_answer: None,
        }));
    }
}

#[derive(Default)]
struct ProviderIcons {
    monochrome: Option<SharedString>,
    color: Option<SharedString>,
}

static PROVIDER_ICONS: std::sync::LazyLock<HashMap<String, ProviderIcons>> =
    std::sync::LazyLock::new(collect_provider_icons);

fn collect_provider_icons() -> HashMap<String, ProviderIcons> {
    let mut icons = HashMap::<String, ProviderIcons>::new();
    for path in assets::AppAssets::iter() {
        let Some((stem, extension)) = path.strip_prefix("icons/provider/").and_then(|p| p.rsplit_once('.')) else {
            continue;
        };
        let entry = icons.entry(stem.to_owned()).or_default();
        match extension {
            "svg" => entry.monochrome = Some(path.into_owned().into()),
            "png" => entry.color = Some(path.into_owned().into()),
            _ => {}
        }
    }
    icons
}

fn load_provider_icons() {
    std::sync::LazyLock::force(&PROVIDER_ICONS);
}

fn provider_icon_stem(id: &str) -> &str {
    match id {
        "opencode" | "opencode-zen" => "opencode",
        "google-antigravity" | "google-gemini-cli" | "google-ai-ultra" => "google",
        "xai-oauth" => "xai",
        "lm-studio" => "lmstudio",
        "ollama" => "ollama-cloud",
        "fireworks" | "firepass" => "fireworks-ai",
        "anthropic-long-lived" => "anthropic",
        "alibaba-token-plan" | "qwen-token-plan" | "qwen-token-plan-cn"
        | "qwen-token-plan-individual" | "qwen-token-plan-individual-cn" => "qwen-portal",
        "coralbricks-subscription" => "coralbricks",
        "devin-cli" | "devin-windsurf" => "devin",
        "llama.cpp" => "llama-cpp",
        "minimax-cn" | "minimax-code" | "minimax-code-cn" => "minimax",
        "muse-code" => "meta",
        "nanogpt" => "nano-gpt",
        "siliconflow-cn" => "siliconflow",
        "singularityapi-tech" => "singularityapi-dev",
        "vercel-ai-gateway" => "vercel",
        "xiaomi-token-plan-ams" | "xiaomi-token-plan-cn" | "xiaomi-token-plan-sgp" => "xiaomi",
        "zhipu-coding-plan" => "zhipuai-coding-plan",
        "novita" => "novita-ai",
        "together" => "togetherai",
        "cloudflare" => "cloudflare-workers-ai",
        "azure-openai" => "azure",
        "bedrock" | "aws-bedrock" | "bedrock-mantle" => "amazon-bedrock",
        "copilot" => "github-copilot",
        "kimi" | "kimi-code" | "kimi-code-global" => "kimi-for-coding",
        "zhipu" => "zhipuai",
        "moonshot" => "moonshotai",
        "openai-codex" | "openai-codex-device" => "openai",
        "gitlab-duo" | "gitlab-duo-agent" => "gitlab",
        other => other,
    }
}

/// Providers added through the OpenAI-compatible API form (or hand-added to
/// `models.yml`) get the OpenAI-compatible logo; the rest get monochrome stems.
fn provider_icon_path(id: &str) -> SharedString {
    provider_icon_path_for(id, agent_auth::is_custom_provider(id))
}

fn provider_icon_path_for(id: &str, custom: bool) -> SharedString {
    if let Some(target) = crate::acp_instances::Target::resolve(id) {
        return target.agent().icon.into();
    }
    if custom {
        return SharedString::from("logos/openai-compatible.svg");
    }
    std::sync::LazyLock::get(&PROVIDER_ICONS)
        .and_then(|icons| icons.get(provider_icon_stem(id)))
        .and_then(|icon| icon.monochrome.clone())
        .unwrap_or_else(|| "icons/provider/synthetic.svg".into())
}

fn integration_icon_path(id: &str, custom: bool) -> SharedString {
    if custom {
        return provider_icon_path_for(id, true);
    }
    let stem = match id {
        "local" => return "icons/monitor.svg".into(),
        "web" => return "icons/globe.svg".into(),
        "antigravity-cli" | "google-antigravity" => "antigravity",
        other => provider_icon_stem(other),
    };
    std::sync::LazyLock::get(&PROVIDER_ICONS)
        .and_then(|icons| icons.get(stem))
        .and_then(|icon| icon.color.as_ref().or(icon.monochrome.as_ref()))
        .cloned()
        .unwrap_or_else(|| provider_icon_path_for(id, false))
}

fn picker_provider_icon(id: &str, custom: bool) -> SharedString {
    if id == "anthropic" && !custom {
        return "icons/provider/claude-agent.svg".into();
    }
    provider_icon_path_for(id, custom)
}

fn acp_effort_label(choice: &crate::acp_session::Model) -> &str {
    if choice.name.eq_ignore_ascii_case(&choice.id) {
        picker_effort_label(&choice.id)
    } else {
        &choice.name
    }
}

fn picker_effort_label(level: &str) -> &str {
    match level {
        "auto" => "Auto",
        "xhigh" => "Extra High",
        "max" => "Max",
        "persistent" => "Persistent",
        level => reasoning_effort_label(level),
    }
}

fn provider_display_name(id: &str) -> String {
    if let Some(target) = crate::acp_instances::Target::resolve(id) {
        let agent = target.agent();
        let suffix = if id == crate::acp_agents::PI_ID { "CLI" } else { "ACP" };
        return format!("{} · {suffix}", agent.name);
    }
    id.to_owned()
}

/// Initial sidebar title before an explicit rename.
fn agent_title_from_prompt(prompt: &str) -> Option<String> {
    let line = prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('/'))?;
    let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    Some(match collapsed.char_indices().nth(64) {
        Some((index, _)) => format!("{}…", &collapsed[..index]),
        None => collapsed,
    })
}

/// The `provider/model` selector both agent backends are launched with.
///
/// Model ids may themselves contain slashes (`commandcode` +
/// `deepseek/deepseek-v4-flash`), so the provider is always prefixed instead of
/// letting the backend guess a provider from the id. Every launch path must use
/// this, otherwise a pane runs a different model than the chip shows.
fn agent_model_selector(model: &agent_auth::AgentModel) -> String {
    format!("{}/{}", model.provider, model.id)
}

/// End the live tail at an agent event boundary without replacing settled blocks.
fn finish_chat_streaming(messages: &mut [Arc<ChatMessage>]) {
    // Only the newest message can be streaming: every other role calls this
    // before pushing, so scanning the whole transcript here is wasted work.
    if let Some(message) = messages.last_mut()
        && message.streaming
    {
        let message = Arc::make_mut(message);
        message.streaming = false;
        if let Some(mut view) = message.stream.take() {
            if !view.plain_tail
                && let Some(fence) = &mut view.fence
            {
                let tail = &message.text[view.settled.len()..];
                if tail.len() <= STREAM_CODE_BATCH_BYTES && fence.advance(tail, &view.settled, true) {
                    view.fence = None;
                }
            }
            let text = SharedString::from(message.text.as_str());
            if view.plain_tail || view.fence.is_some() {
                view.settled.finish(text);
            } else {
                view.settled.finish_stream(text);
            }
            let _ = message.markdown.set(view.settled);
        }
        if message.role == ChatRole::Thinking {
            message.expanded = false;
        }
    }
}

/// Publish only a bounded mutable suffix; complete code lines move into the
/// same virtual flow as settled prose, without going back through Markdown.
fn refresh_stream_view(message: &mut ChatMessage, scan: bool) {
    if message.stream.is_none() {
        let _ = message.markdown.take();
    }
    let artifacts = message.role == ChatRole::Assistant;
    let view = message.stream.get_or_insert_with(|| Box::new(StreamView {
        settled: MarkdownBlocks::default(),
        tail: SharedString::default(),
        plain_tail: false,
        artifact_pending: false,
        fence: None,
        code_tail: None,
        shown: 0,
    }));
    let text = message.text.as_str();
    let mut at = view.settled.len();
    if scan && !view.plain_tail && text.len() - at <= STREAM_CODE_BATCH_BYTES {
        loop {
            if let Some(fence) = view.fence.as_mut() {
                let closed = fence.advance(&text[at..], &view.settled, false);
                at = view.settled.len();
                if !closed {
                    break;
                }
                view.fence = None;
            } else {
                let remaining = &text[at..];
                view.artifact_pending = false;
                if artifacts && let Some((marker, length, body)) = stream_artifact::fence_opener(remaining) {
                    if let Some(end) = stream_artifact::fence_end(remaining, marker, length, body) {
                        view.settled.push(remaining[..end].into());
                        at += end;
                        continue;
                    }
                    view.artifact_pending = true;
                    break;
                }
                let probe = &remaining[..remaining.floor_char_boundary(STREAM_LIVE_BYTES)];
                if artifacts && probe.starts_with("![") {
                    // Publish complete rows without waiting for the gallery's final blank line.
                    let mut lines = probe.split_inclusive('\n');
                    let mut row_end = 0;
                    while let (Some(left), Some(right)) = (lines.next(), lines.next()) {
                        if ![left, right].iter().all(|line| {
                            line.ends_with('\n') && line.starts_with("![")
                                && line.contains("](") && line.trim_end().ends_with(')')
                        }) {
                            break;
                        }
                        row_end += left.len() + right.len();
                    }
                    if row_end > 0 {
                        view.settled.push(probe[..row_end].into());
                        at += row_end;
                        continue;
                    }
                }
                let (prefix, opener) = scan_streaming_markdown(probe, true);
                if let Some((opener_len, fence)) = opener {
                    if prefix > 0 {
                        view.settled.push(remaining[..prefix].into());
                    }
                    view.settled
                        .push_fence_delimiter(remaining[prefix..prefix + opener_len].into());
                    at += prefix + opener_len;
                    view.fence = Some(fence);
                } else {
                    if prefix > 0 {
                        let next_is_artifact = artifacts && stream_artifact::fence_opener(&remaining[prefix..]).is_some();
                        if next_is_artifact || remaining.len() <= STREAM_LIVE_BYTES {
                            view.settled.push(remaining[..prefix].into());
                            at += prefix;
                            if next_is_artifact {
                                continue;
                            }
                        }
                    }
                    break;
                }
            }
        }
    }

    if text.len() - at > STREAM_CODE_BATCH_BYTES {
        view.artifact_pending = false;
    }
    if !view.artifact_pending && text.len() - at > STREAM_LIVE_BYTES {
        view.plain_tail = true;
        if let Some(fence) = view.fence.take() {
            fence.code.truncate();
        }
        at = text.ceil_char_boundary(text.len() - STREAM_LIVE_BYTES);
    }
    let tail = if view.artifact_pending {
        SharedString::default()
    } else {
        SharedString::from(&text[at..])
    };
    view.code_tail = view.fence.as_ref().map(|fence| fence.preview(&tail));
    view.tail = tail;
    view.shown = message.text.len();
}

fn pending_chat_stream(message: &ChatMessage) -> bool {
    message.streaming
        && message.stream.as_ref().is_some_and(|view| view.shown < message.text.len())
}

fn publish_chat_stream(message: &mut Arc<ChatMessage>) -> bool {
    if !pending_chat_stream(message) {
        return false;
    }
    let shown = message.stream.as_ref().unwrap().shown;
    let pending = &message.text.as_bytes()[shown..];
    let scan = pending.len() <= STREAM_CODE_BATCH_BYTES && pending.contains(&b'\n');
    refresh_stream_view(Arc::make_mut(message), scan);
    true
}

fn append_chat_stream_delta(
    messages: &mut [Arc<ChatMessage>],
    role: ChatRole,
    text: &str,
    defer: bool,
) -> bool {
    let Some(last) = messages.last_mut().filter(|message| {
        message.role == role && (!defer || (message.streaming && message.stream.is_some()))
    }) else {
        return false;
    };
    if text.is_empty() && defer {
        return true;
    }
    let last = Arc::make_mut(last);
    last.text.push_str(text);
    if role == ChatRole::Thinking {
        last.thought_heading.take();
    }
    last.streaming = true;
    if !defer {
        refresh_stream_view(last, text.contains('\n'));
    }
    true
}

fn chat_timestamp_ms() -> Option<u64> {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
}

fn finish_worked_turn(messages: &mut [Arc<ChatMessage>], completed_at: Option<u64>) -> Option<usize> {
    let user = messages.iter().rposition(|message| message.role == ChatRole::User)?;
    let first = user + 1;
    if first == messages.len() || messages[first].worked_end != 0
        || messages[first..].iter().any(|message| message.role == ChatRole::Plan)
    {
        return None;
    }
    let elapsed = completed_at.zip(messages[user].source_timestamp).and_then(|(end, start)| end.checked_sub(start));
    let answer = messages[first..].iter().rposition(|message| matches!(message.role, ChatRole::Assistant | ChatRole::Error) && !message.text.is_empty()).map(|index| first + index);
    let end = messages.len();
    let report = tool_rich::turn_report(&messages[user..]);
    let message = Arc::make_mut(&mut messages[first]);
    message.worked_report = report;
    message.worked_ms = elapsed;
    message.worked_end = end;
    message.worked_answer = answer;
    Some(first)
}

fn finish_chat_tools(messages: &mut [Arc<ChatMessage>]) {
    finish_turn_tools(messages, true);
}

fn finish_turn_tools(messages: &mut [Arc<ChatMessage>], settled: bool) {
    for message in messages
        .iter_mut()
        .rev()
        .take_while(|message| message.role != ChatRole::User)
    {
        if settled {
            subagent_chat::interrupt_workers(message, false);
        }
        if message
            .tool
            .as_ref()
            .is_some_and(|tool| tool.state == ToolState::Running)
            && let Some(tool) = Arc::make_mut(message).tool.as_mut()
        {
            tool.state = ToolState::Unknown;
            if tool.structured.as_deref().is_some_and(tool_rich::Structured::is_live_eval) {
                tool.structured = None;
            }
            if tool.drafting {
                tool.drafting = false;
                tool.display.diff = None;
            }
            tool.auto_expand(false);
        }
    }
}

const TASK_LIST_COMPLETION_DELAY: std::time::Duration = std::time::Duration::from_secs(2);

fn is_task_list_event(event: &agent_bridge::AgentEvent) -> bool {
    use agent_bridge::AgentEvent;
    matches!(
        event,
        AgentEvent::ToolStart { name, .. }
            | AgentEvent::ToolUpdate { name, .. }
            | AgentEvent::ToolEnd { name, .. }
            if name == crate::agent_protocol::task_list::NAME
    )
}

fn task_list_update(event: &agent_bridge::AgentEvent) -> Option<crate::agent_protocol::task_list::TaskList> {
    match event {
        agent_bridge::AgentEvent::ToolEnd {
            name,
            output,
            failed: false,
            ..
        } if name == crate::agent_protocol::task_list::NAME => serde_json::from_str(output).ok(),
        _ => None,
    }
}

fn active_task_index(list: &crate::agent_protocol::task_list::TaskList) -> Option<usize> {
    list.tasks
        .iter()
        .position(|task| task.status == crate::agent_protocol::task_list::TaskStatus::InProgress)
}

fn task_list_completed(list: &crate::agent_protocol::task_list::TaskList) -> bool {
    !list.tasks.is_empty()
        && list
            .tasks
            .iter()
            .all(|task| task.status == crate::agent_protocol::task_list::TaskStatus::Completed)
}

fn push_chat_event(messages: &mut Vec<Arc<ChatMessage>>, event: agent_bridge::AgentEvent) {
    let at_ms = chat_timestamp_ms();
    push_chat_event_at(messages, event, at_ms);
}

fn push_chat_event_at(messages: &mut Vec<Arc<ChatMessage>>, event: agent_bridge::AgentEvent, at_ms: Option<u64>) {
    apply_chat_event(messages, event, at_ms, false);
}

fn tool_replaces_placeholder(messages: &[Arc<ChatMessage>], event: &agent_bridge::AgentEvent) -> bool {
    use agent_bridge::AgentEvent;
    matches!(event, AgentEvent::ToolStart { .. } | AgentEvent::ToolDraft { .. })
        && messages.last().is_some_and(|m| m.role == ChatRole::Assistant && m.text.trim() == ".")
}

fn apply_chat_event(
    messages: &mut Vec<Arc<ChatMessage>>,
    event: agent_bridge::AgentEvent,
    at_ms: Option<u64>,
    live: bool,
) {
    if let Some(index) = acp_child::owner(messages, &event) {
        acp_child::route(Arc::make_mut(&mut messages[index]).tool.as_mut().unwrap(), event);
        return;
    }
    // Some models emit a separate "." text block immediately before a tool call.
    if tool_replaces_placeholder(messages, &event) {
        messages.pop();
    }
    let previous = messages.len();
    push_chat_event_inner(messages, event, live);
    for message in &mut messages[previous..] {
        Arc::make_mut(message).source_timestamp = at_ms;
    }
}

fn push_running_tool(
    messages: &mut Vec<Arc<ChatMessage>>,
    id: Option<String>,
    name: String,
    display: ToolDisplay,
    expanded: bool,
    drafting: bool,
    live: bool,
) {
    messages.push(Arc::new(ChatMessage {
        role: ChatRole::Tool,
        notice: None,
        text: String::new(),
        plan_id: None,
        tool: Some(Box::new(ChatTool {
            execution: Default::default(),
            tests: None,
            file_matches: None,
            lsp_report: None,
            diagnostics: Arc::default(),
            structured: None,
            images: Arc::default(),
            shell: None,
            workers: Vec::new(),
            acp_child: None,
            worker_position: None,
            web_sources: Vec::new(),
            id,
            name,
            output: SharedString::from(""),
            preview: SharedString::from(""),
            preview_truncated: false,
            batch_result: None,
            codemode_report: None,
            state: ToolState::Running,
            feedback_at: live.then(std::time::Instant::now),
            expanded,
            expanded_calls: [false; MAX_CHAT_TOOL_DETAILS],
            expanded_output: false,
            expansion_overridden: false,
            drafting,
            display,
            show_full: false,
        })),
        expanded: false,
        streaming: false,
        stream: None,
        markdown: std::sync::OnceLock::new(),
        thought_heading: std::sync::OnceLock::new(),
        literal: std::sync::OnceLock::new(),
        turn: None,
        source_timestamp: None,
        worked_ms: None,
        cost: None,
        worked_report: None,
        worked_end: 0,
        worked_answer: None,
    }));
}

fn push_chat_event_inner(messages: &mut Vec<Arc<ChatMessage>>, event: agent_bridge::AgentEvent, live: bool) {
    if is_task_list_event(&event) {
        return;
    }
    let acp_kind = match &event {
        agent_bridge::AgentEvent::AcpToolStart { kind, .. } => Some(*kind),
        _ => None,
    };
    let (role, text) = match event {
        agent_bridge::AgentEvent::Plan(plan) => {
            finish_chat_streaming(messages);
            let mut message = ChatMessage::new(ChatRole::Plan, plan.markdown);
            message.plan_id = Some(plan.id);
            messages.push(Arc::new(message));
            return;
        }
        agent_bridge::AgentEvent::ToolStart { id, name, input }
        | agent_bridge::AgentEvent::AcpToolStart { id, name, input, .. } => {
            if let Some(id) = id.as_deref() {
                crate::stream_timing::tool_applied(id);
            }
            let mut display = ToolDisplay::new(&name, &input);
            display.acp_kind = acp_kind;
            if let Some(index) = id.as_deref().and_then(|id| turn_tool_index(messages, id))
                && messages[index].tool.as_ref().is_some_and(|tool| {
                    tool.drafting || !tool.workers.is_empty() || name == crate::agent_protocol::subagent_tool::NAME
                })
            {
                let tool = Arc::make_mut(&mut messages[index]).tool.as_mut().unwrap();
                if tool.drafting {
                    tool.drafting = false;
                    tool.feedback_at = live.then(std::time::Instant::now);
                }
                tool.display = display;
                tool.name = name;
                return;
            }
            finish_chat_streaming(messages);
            let expanded = display.diff.is_some() || chat_batch::is_batch(&name) || is_shell_tool(&name);
            let lsp = name.eq_ignore_ascii_case("lsp").then(|| tool_lsp::Report::pending(&input)).flatten();
            let acp_launch = acp_kind.is_some() && id.is_some() && is_agent_tool(&name);
            push_running_tool(messages, id, name, display, expanded, false, live);
            if acp_launch {
                let ordinal = messages.iter().rev().skip(1).take_while(|m| m.role != ChatRole::User)
                    .filter(|m| m.tool.as_ref().is_some_and(|t| t.acp_child.is_some())).count() + 1;
                acp_child::launch(Arc::make_mut(messages.last_mut().unwrap()).tool.as_mut().unwrap(), &input, ordinal);
            }
            if let Some(report) = lsp && let Some(tool) = Arc::make_mut(messages.last_mut().unwrap()).tool.as_mut() {
                tool.lsp_report = Some(Arc::new(report));
            }
            return;
        }
        agent_bridge::AgentEvent::ToolDraft { tool_id, name, draft } => {
            let Some(file) = draft.preview.files.first() else { return };
            if let Some(index) = turn_tool_index(messages, &tool_id) {
                let tool = Arc::make_mut(&mut messages[index]).tool.as_mut().unwrap();
                if tool.drafting && tool.state == ToolState::Running {
                    tool.display.view.subtitle.clone_from(&file.path);
                    tool.display.diff = Some(draft.preview);
                }
            } else {
                finish_chat_streaming(messages);
                let mut display = ToolDisplay::new(&name, "");
                display.view.subtitle.clone_from(&file.path);
                display.diff = Some(draft.preview);
                push_running_tool(messages, Some(tool_id), name, display, true, true, false);
            }
            return;
        }
        agent_bridge::AgentEvent::ToolDraftAbandoned { tool_id } => {
            if let Some(index) = turn_tool_index(messages, &tool_id)
                && let Some(tool) = Arc::make_mut(&mut messages[index]).tool.as_mut()
                && tool.drafting
            {
                tool.drafting = false;
                tool.display.diff = None;
                tool.state = ToolState::Unknown;
            }
            return;
        }
        agent_bridge::AgentEvent::WorkerProgress { tool_id, output, position } => {
            update_chat_tool(messages, Some(tool_id), crate::agent_protocol::subagent_tool::NAME.into(), output,
                ToolState::Running, live, Some(position));
            return;
        }
        agent_bridge::AgentEvent::ToolUpdate { id, name, output } => {
            update_chat_tool(messages, id, name, output, ToolState::Running, live, None);
            return;
        }
        agent_bridge::AgentEvent::ToolEnd {
            id,
            name,
            output,
            failed,
        } => {
            update_chat_tool(
                messages,
                id,
                name,
                output,
                if failed {
                    ToolState::Failed
                } else {
                    ToolState::Completed
                },
                live,
                None,
            );
            return;
        }
        agent_bridge::AgentEvent::LspResult { tool_id, mut report } => {
            if let Some(index) = turn_tool_index(messages, &tool_id)
                && let Some(tool) = Arc::make_mut(&mut messages[index]).tool.as_mut()
            {
                if let Some(previous) = tool.lsp_report.as_deref() {
                    report.inherit_query(previous);
                }
                tool.lsp_report = Some(Arc::new(report));
            }
            return;
        }
        agent_bridge::AgentEvent::FileMatches { tool_id, matches } => {
            if let Some(index) = turn_tool_index(messages, &tool_id)
                && let Some(tool) = Arc::make_mut(&mut messages[index]).tool.as_mut()
            {
                tool.file_matches = Some(Arc::new(matches));
            }
            return;
        }
        agent_bridge::AgentEvent::ToolDetails { tool_id, diagnostics, structured, images } => {
            if let Some(index) = turn_tool_index(messages, &tool_id)
                && let Some(tool) = Arc::make_mut(&mut messages[index]).tool.as_mut()
            {
                if tool.state != ToolState::Running
                    && structured.as_ref().is_some_and(tool_rich::Structured::is_live_eval)
                {
                    return;
                }
                tool.diagnostics = diagnostics.into();
                tool.structured = structured.map(Arc::new);
                if !images.is_empty() {
                    tool.images = images.iter().map(Arc::downgrade).collect();
                }
                if !tool.images.is_empty() || tool.structured.is_some() {
                    tool.auto_expand(true);
                }
            }
            return;
        }
        agent_bridge::AgentEvent::Usage(usage) => {
            tool_rich::record_usage(messages, &usage);
            return;
        }
        agent_bridge::AgentEvent::ToolDiff { tool_id, mut files } => {
            if let Some(index) = turn_tool_index(messages, &tool_id)
                && let Some(tool) = Arc::make_mut(&mut messages[index]).tool.as_mut()
            {
                if let [(path, _)] = files.as_mut_slice()
                    && path.is_empty()
                    && let Some(input_path) = tool.display.activity_detail.as_ref()
                    && !input_path.ends_with('…')
                {
                    path.clone_from(input_path);
                }
                let first_preview = tool.display.diff.is_none();
                if let Some(diff) = chat_diff::Preview::applied(files) {
                    tool.drafting = false;
                    tool.display.diff = Some(Arc::new(diff));
                    if first_preview && tool.state == ToolState::Running {
                        tool.auto_expand(true);
                    }
                }
            }
            return;
        }
        agent_bridge::AgentEvent::Codemode { tool_id, mut report } => {
            if let Some(message) = messages.iter_mut().rev().take_while(|message| message.role != ChatRole::User).find(|message| {
                message.tool.as_ref().is_some_and(|tool| {
                    tool.name == "codemode" && tool.id.as_ref() == Some(&tool_id)
                        && (tool.state == ToolState::Running || report.elapsed_ms.is_some())
                })
            }) && let Some(tool) = Arc::make_mut(message).tool.as_mut() {
                report.calls.truncate(crate::agent_protocol::MAX_CODEMODE_CALLS);
                if tool.state == ToolState::Running && report.calls.len() > 1
                    && tool.codemode_report.as_ref().is_none_or(|previous| previous.calls.len() <= 1)
                {
                    tool.auto_expand(true);
                }
                tool.codemode_report = Some(Arc::new(report));
            }
            return;
        }
        agent_bridge::AgentEvent::Subagents { tool_id, workers } => {
            let index = messages.iter().rposition(|message| {
                message.tool.as_ref().is_some_and(|tool| tool.id.as_ref() == Some(&tool_id))
            }).unwrap_or_else(|| {
                push_chat_event_inner(
                    messages,
                    agent_bridge::AgentEvent::ToolStart {
                        id: Some(tool_id),
                        name: "task".into(),
                        input: String::new(),
                    },
                    live,
                );
                messages.len() - 1
            });
            let tool = Arc::make_mut(&mut messages[index]).tool.as_mut().unwrap();
            subagent_chat::update_workers(&mut tool.workers, workers);
            if tool.name == crate::agent_protocol::subagent_tool::NAME && tool.workers.len() > 1 {
                tool.state = if tool.workers.iter().any(|w| matches!(w.status_label(), "Starting" | "Running")) {
                    ToolState::Running
                } else if tool.workers.iter().all(|w| w.status_label() == "Completed") {
                    ToolState::Completed
                } else {
                    ToolState::Failed
                };
            }
            if tool.name == crate::agent_protocol::subagent_tool::NAME
                && let [worker] = tool.workers.as_mut_slice()
            {
                match worker.status_label() {
                    "Starting" | "Running" if tool.state == ToolState::Completed => {
                        // The launch receipt is not a progress preview.
                        tool.output = SharedString::default();
                        tool.preview = SharedString::default();
                        tool.preview_truncated = false;
                        tool.state = ToolState::Running;
                    }
                    "Starting" | "Running" if tool.state == ToolState::Failed => worker.mark_interrupted(),
                    "Completed" => tool.state = ToolState::Completed,
                    "Failed" | "Cancelled" => tool.state = ToolState::Failed,
                    _ => {}
                }
            }
            return;
        }
        agent_bridge::AgentEvent::WorkerPrompt(text) => (ChatRole::User, text),
        agent_bridge::AgentEvent::WorkerEvent { .. } => return,
        agent_bridge::AgentEvent::Text(text) => (ChatRole::Assistant, text),
        agent_bridge::AgentEvent::Thinking(text) => (ChatRole::Thinking, text),
        agent_bridge::AgentEvent::Status(text) => (ChatRole::Status, text),
        agent_bridge::AgentEvent::Notice(kind, text) => {
            finish_chat_streaming(messages);
            let mut card = ChatMessage::new(ChatRole::Status, text);
            card.notice = Some(kind);
            messages.push(Arc::new(card));
            return;
        }
        agent_bridge::AgentEvent::Extension(_) => return,
        agent_bridge::AgentEvent::Tool(text) => (ChatRole::Tool, text),
        agent_bridge::AgentEvent::CorrectText { previous_bytes, text } => {
            if let Some(last) = messages.last_mut().filter(|m| m.role == ChatRole::Assistant)
                && let Some(start) = last.text.len().checked_sub(previous_bytes)
                && last.text.is_char_boundary(start)
            {
                let message = Arc::make_mut(last);
                message.text.replace_range(start.., &text);
                message.stream = None;
                message.streaming = false;
                message.markdown.take();
                message.literal.take();
            }
            return;
        }
        agent_bridge::AgentEvent::ShellResult { tool_id, outcome } => {
            if let Some(index) = turn_tool_index(messages, &tool_id)
                && let Some(tool) = Arc::make_mut(&mut messages[index]).tool.as_mut()
            {
                tool.shell = Some(outcome);
            }
            return;
        }
        agent_bridge::AgentEvent::Cancelled => {
            if messages.iter().rev().take_while(|m| m.role != ChatRole::User)
                .any(|m| m.role == ChatRole::Status && m.text == STOPPED_TURN_STATUS) {
                return;
            }
            (ChatRole::Status, "Run cancelled".into())
        }
        agent_bridge::AgentEvent::Error(text) => (ChatRole::Error, text),
        // The session title is metadata, not transcript content.
        agent_bridge::AgentEvent::Title(_)
        | agent_bridge::AgentEvent::LiveUsage(_)
        | agent_bridge::AgentEvent::SessionStats(_)
        | agent_bridge::AgentEvent::ContextUpdate(_)
        | agent_bridge::AgentEvent::AcpEffort(_)
        | agent_bridge::AgentEvent::NativePlanState { .. }
        | agent_bridge::AgentEvent::NativePlanError(_)
        | agent_bridge::AgentEvent::NativeWorkerCapabilities
        | agent_bridge::AgentEvent::NativeFollowUp(_)
        | agent_bridge::AgentEvent::Done
        | agent_bridge::AgentEvent::Closed => return,
    };
    if messages.last().is_some_and(|last| last.role != role) {
        finish_chat_streaming(messages);
    }
    if matches!(role, ChatRole::Assistant | ChatRole::Thinking)
        && append_chat_stream_delta(messages, role, &text, false)
    {
        return;
    }
    let mut message = ChatMessage::new(role, text);
    if matches!(role, ChatRole::Assistant | ChatRole::Thinking) {
        message.streaming = true;
        refresh_stream_view(&mut message, true);
    }
    messages.push(Arc::new(message));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AgentDialogPage {
    Auth,
    Models,
}

#[derive(Clone, PartialEq, Eq)]
enum ModelPickerFilter {
    All,
    Favorites,
    Provider(String),
}

type AgentCatalogData = agent_auth::Catalog;

type AcpProbe = (usize, Option<Result<crate::acp_session::Probe, String>>);
type AcpModelNames = std::collections::HashMap<String, std::collections::HashMap<String, String>>;
type AcpEffortProbe = (agent_auth::AgentModel, smol::channel::Receiver<crate::acp_session::Effort>, smol::Task<()>);

fn model_label<'a>(model: &'a agent_auth::AgentModel, acp_names: &'a AcpModelNames) -> &'a str {
    acp_names.get(&model.provider).and_then(|names| names.get(&model.id))
        .map_or_else(|| model.display_id(), String::as_str)
}

#[derive(Default)]
struct AgentCatalog {
    data: AgentCatalogData,
    acp_data: AgentCatalogData,
    acp_cwd: Option<PathBuf>,
    acp_loaded: bool,
    acp_model_names: Rc<AcpModelNames>,
    acp_efforts: HashMap<agent_auth::AgentModel, crate::acp_session::Effort>,
    acp_model_effort: Option<(agent_auth::AgentModel, crate::acp_session::Effort)>,
    acp_effort_failed: Option<agent_auth::AgentModel>,
    acp_effort_pending: Option<AcpEffortProbe>,
    acp_effort_queued: Option<agent_auth::AgentModel>,
    acp_errors: [Option<String>; crate::acp_agents::AGENTS.len()],
    instances: std::sync::Arc<Vec<crate::acp_instances::Instance>>,
    instance_errors: HashMap<String, String>,
    acp_pending: Option<(smol::channel::Receiver<AcpProbe>, smol::Task<()>)>,
    loaded: bool,
    error: Option<String>,
    pending: Option<std::sync::mpsc::Receiver<Result<AgentCatalogData, String>>>,
    invalidated: bool,
    credential_generation: u64,
}

impl AgentCatalog {
    fn provider_name(&self, id: &str) -> String {
        self.data
            .providers
            .iter()
            .chain(&self.acp_data.providers)
            .find(|p| p.id == id)
            .and_then(|p| p.name.clone())
            .unwrap_or_else(|| provider_display_name(id))
    }

    fn refresh(&mut self) {
        if self.pending.is_some() {
            return;
        }
        self.error = None;
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        self.pending = Some(receiver);
        std::thread::spawn(move || {
            load_provider_icons();
            let result = agent_auth::catalog();
            let _ = sender.send(result);
            crate::agent_bridge::signal_wake();
        });
    }

    fn reset_acp_directory(&mut self, cwd: Option<PathBuf>) {
        self.acp_pending = None;
        self.acp_data = AgentCatalogData::default();
        self.acp_model_names = Rc::default();
        self.acp_efforts.clear();
        self.acp_model_effort = None;
        self.acp_effort_failed = None;
        self.acp_effort_pending = None;
        self.acp_effort_queued = None;
        self.acp_errors = Default::default();
        self.instance_errors.clear();
        self.acp_cwd = cwd;
        self.acp_loaded = false;
    }

    fn refresh_acp(
        &mut self,
        enabled: bool,
        cwd: Option<PathBuf>,
        force: bool,
        preferred: Option<&agent_auth::AgentModel>,
    ) {
        let cwd = cwd.filter(|path| enabled && path.is_absolute());
        if !enabled || self.acp_cwd != cwd {
            self.reset_acp_directory(cwd.clone());
        }
        if force {
            self.acp_pending = None;
            self.acp_effort_failed = None;
            self.acp_model_effort = None;
            self.acp_effort_pending = None;
            self.acp_effort_queued = None;
            crate::acp_session::clear_cached_sessions();
        }
        if !enabled || self.acp_pending.is_some() || (!force && self.acp_loaded) {
            return;
        }
        use crate::acp_agents::AGENTS;
        let preferred_provider = preferred.map(|model| model.provider.clone());
        self.instances = crate::acp_instances::list();
        let instances = self.instances.clone();
        let (sender, receiver) = smol::channel::bounded(AGENTS.len() + instances.len());
        let task = smol::spawn(async move {
            let snapshot = instances.clone();
            let paths = smol::unblock(move || {
                crate::acp_agents::discover().into_iter()
                    .chain(snapshot.iter().map(|instance| instance.agent().detect()))
                    .collect::<Vec<_>>()
            }).await;
            let cwd = cwd.as_deref();
            let worker = |offset| {
                let paths = &paths;
                let sender = &sender;
                let instances = &instances;
                let preferred_provider = preferred_provider.as_deref();
                async move {
                    for (index, path) in paths.iter().enumerate().skip(offset).step_by(3) {
                        let agent = AGENTS.get(index).copied().unwrap_or_else(|| instances[index - AGENTS.len()].agent());
                        let result = match path {
                            Some(path) => {
                                let retain = preferred_provider == Some(agent.id);
                                Some(crate::acp_session::probe_with_cache(
                                    &agent,
                                    path.clone(),
                                    cwd,
                                    retain,
                                )
                                .await)
                            }
                            None if agent.launch.is_some() => Some(Err(format!("Executable not found: {}", agent.command))),
                            None => None,
                        };
                        if sender.try_send((index, result)).is_err() {
                            break;
                        }
                        crate::agent_bridge::signal_wake();
                    }
                }
            };
            smol::future::zip(worker(0), smol::future::zip(worker(1), worker(2))).await;
            sender.close();
            crate::agent_bridge::signal_wake();
        });
        self.acp_pending = Some((receiver, task));
    }

    fn probe_acp_effort(&mut self, model: Option<agent_auth::AgentModel>, needs_session: bool) {
        if !needs_session {
            return;
        }
        let Some(model) = model.filter(|model| model.is_acp()) else { return; };
        if model.id.is_empty() && (self.acp_pending.is_some() || self.acp_efforts.contains_key(&model)) {
            return;
        }
        let Some(cwd) = self.acp_cwd.clone() else { return; };
        let Some(target) = crate::acp_instances::Target::resolve(&model.provider) else { return; };
        let agent = target.agent();
        let ready = if agent.id == crate::acp_agents::PI_ID && crate::acp_agents::installed_pi().is_some() {
            self.acp_efforts.contains_key(&model)
                || self.acp_model_effort.as_ref().is_some_and(|(cached, _)| cached == &model)
        } else {
            self.acp_efforts.contains_key(&model)
                && crate::acp_session::cached_session_model(&agent, &cwd).as_deref() == Some(model.id.as_str())
        };
        if ready {
            return;
        }
        if self.acp_effort_pending.as_ref().is_some_and(|(pending, ..)| pending == &model) {
            self.acp_effort_queued = None;
            return;
        }
        // Keep one preparation worker alive across rapid model changes. It
        // reuses the cached ACP session instead of canceling and reconnecting.
        if self.acp_effort_pending.is_some() {
            self.acp_effort_queued = Some(model);
            return;
        }
        let id = model.id.clone();
        let (sender, receiver) = smol::channel::bounded(1);
        let task = smol::spawn(async move {
            if let Ok(effort) = crate::acp_session::prepare_selected(target, &cwd, &id).await {
                let _ = sender.try_send(effort);
            }
            sender.close();
            crate::agent_bridge::signal_wake();
        });
        self.acp_effort_failed = None;
        self.acp_effort_pending = Some((model, receiver, task));
    }

    fn invalidate_acp(&mut self) {
        self.acp_model_effort = None;
        self.acp_efforts.clear();
        self.acp_effort_failed = None;
        self.acp_pending = None;
        self.acp_effort_pending = None;
        self.acp_effort_queued = None;
        self.acp_loaded = false;
        crate::acp_session::clear_cached_sessions();
    }

    fn poll_acp(&mut self) -> bool {
        use smol::channel::TryRecvError;
        let mut changed = false;
        let mut next_effort = None;
        if let Some((model, receiver, task)) = self.acp_effort_pending.take() {
            match receiver.try_recv() {
                Ok(effort) => {
                    self.acp_efforts.insert(model.clone(), effort.clone());
                    self.acp_model_effort = Some((model, effort));
                    next_effort = self.acp_effort_queued.take();
                    changed = true;
                }
                Err(TryRecvError::Closed) => {
                    self.acp_effort_failed = Some(model);
                    next_effort = self.acp_effort_queued.take();
                }
                Err(TryRecvError::Empty) => {
                    self.acp_effort_pending = Some((model, receiver, task));
                }
            }
        }
        if let Some(next) = next_effort {
            self.probe_acp_effort(Some(next), true);
        }
        while let Some((receiver, _)) = &self.acp_pending {
            match receiver.try_recv() {
                Ok((index, result)) => {
                    self.apply_acp_probe(index, result);
                    changed = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Closed) => {
                    self.acp_pending = None;
                    self.acp_loaded = true;
                    changed = true;
                }
            }
        }
        changed
    }

    fn apply_acp_probe(&mut self, index: usize, result: Option<Result<crate::acp_session::Probe, String>>) {
        use crate::acp_agents::AGENTS;
        let agent = AGENTS.get(index).copied().unwrap_or_else(|| self.instances[index - AGENTS.len()].agent());
        self.acp_data.providers.retain(|provider| provider.id != agent.id);
        self.acp_data.models.retain(|model| model.provider != agent.id);
        let names = Rc::make_mut(&mut self.acp_model_names);
        names.remove(agent.id);
        if let Some(error) = self.acp_errors.get_mut(index) {
            *error = None;
        } else {
            self.instance_errors.remove(agent.id);
        }
        self.acp_efforts.retain(|model, _| model.provider != agent.id);
        let probe = match result {
            Some(Ok(probe)) => probe,
            Some(Err(error)) => {
                if let Some(slot) = self.acp_errors.get_mut(index) {
                    *slot = Some(error);
                } else {
                    self.instance_errors.insert(agent.id.to_owned(), error);
                }
                return;
            }
            None => return,
        };
        self.acp_data.providers.push(agent_auth::Provider {
            id: agent.id.into(),
            name: Some(provider_display_name(agent.id)),
            custom: false,
            ready: true,
            source: Some("acp".into()),
        });
        let provider_names = names.entry(agent.id.into()).or_default();
        let as_model = |id| agent_auth::AgentModel { provider: agent.id.into(), id, backend: agent_auth::ModelBackend::Acp };
        if let Some(current) = probe.current {
            self.acp_efforts.insert(as_model(current), probe.effort.clone());
        }
        self.acp_efforts.insert(as_model(String::new()), probe.effort);
        let start = self.acp_data.models.partition_point(|model| model.provider.as_str() < agent.id);
        self.acp_data.models.splice(start..start, probe.models.into_iter().map(|model| {
            provider_names.insert(model.id.clone(), model.name);
            model.id
        }).chain(std::iter::once(String::new())).map(as_model));
    }

    fn invalidate(&mut self) {
        self.credential_generation = self.credential_generation.wrapping_add(1);
        if self.pending.is_some() {
            self.invalidated = true;
        } else {
            self.refresh();
        }
    }

    fn poll(&mut self) -> bool {
        use std::sync::mpsc::TryRecvError;

        let acp_changed = self.poll_acp();
        let Some(receiver) = &self.pending else {
            return acp_changed;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return acp_changed,
            Err(TryRecvError::Disconnected) => Err("Model discovery stopped unexpectedly.".into()),
        };
        self.pending = None;
        if std::mem::take(&mut self.invalidated) {
            self.refresh();
        } else {
            match result {
                Ok(mut data) => {
                    self.error = data.config_warning.then(|| "Skipped invalid models.yml entries.".into());
                    data.publish();
                    self.data = data;
                    self.loaded = true;
                }
                Err(error) => self.error = Some(error),
            }
        }
        true
    }
}

enum ProviderChange {
    Added,
    Updated(String),
    Removed(String),
    Disconnected(String),
}

struct CompatibleCapabilitiesForm {
    edit_provider: Option<String>,
    reasoning: Option<bool>,
    images: Option<bool>,
    enabled: [bool; 7],
    values: [Entity<InputState>; 7],
    format: Entity<InputState>,
}

impl CompatibleCapabilitiesForm {
    fn cycle(current: Option<bool>, editing: bool) -> Option<bool> {
        match (editing, current) {
            (true, None) => Some(true),
            (true, Some(false)) => None,
            (_, Some(true)) => Some(false),
            (_, _) => Some(true),
        }
    }
}

struct AuthModal {
    page: AgentDialogPage,
    temporary_model: bool,
    live_models: Option<(u64, agent_bridge::LiveModels)>,
    live_models_pending: Option<gpui::Task<()>>,
    model_filter: ModelPickerFilter,
    model_scroll: VirtualListScrollHandle,
    // Transient keyboard highlight for this popup, not a saved selection.
    model_cursor: Rc<std::cell::Cell<Option<usize>>>,
    effort_drag: Rc<std::cell::Cell<Option<f32>>>,
    provider_scroll: VirtualListScrollHandle,
    _filter_subscription: gpui::Subscription,
    focus: gpui::FocusHandle,
    custom_provider: Option<[Entity<InputState>; 5]>,
    custom_capabilities: Option<CompatibleCapabilitiesForm>,
    provider_operation: Option<std::sync::mpsc::Receiver<Result<ProviderChange, String>>>,
    filter: Entity<InputState>,
    input: Entity<InputState>,
    login: Option<agent_auth::Login>,
    selected: Option<String>,
    output: String,
    error: Option<String>,
}

impl AuthModal {
    fn filter_models(&mut self, filter: ModelPickerFilter) {
        self.model_filter = filter;
        self.model_cursor.set(None);
        self.effort_drag.set(None);
        self.model_scroll.set_offset(gpui::point(px(0.0), px(0.0)));
    }

    fn change_provider(&mut self, operation: impl FnOnce() -> Result<ProviderChange, String> + Send + 'static) {
        if self.provider_operation.is_some() {
            return;
        }
        self.login = None;
        self.error = None;
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        self.provider_operation = Some(receiver);
        std::thread::spawn(move || {
            let _ = sender.send(operation());
            crate::agent_bridge::signal_wake();
        });
    }
}

type ModelBridge = agent_bridge::AgentBridge;

struct WorkerView {
    accepts_events: bool,
    live_events: bool,
    live_bytes: usize,
    avatar: usize,
    index: usize,
    id: String,
    conversation_key: String,
    in_right_panel: bool,
    messages: Vec<Arc<ChatMessage>>,
    last_saved_reply: Option<usize>,
    preview_position: Option<(u32, usize)>,
    saved_result: Option<String>,
    show_result: bool,
    cancellation: Option<WorkerCancellation>,
    composer: std::cell::OnceCell<(Entity<InputState>, gpui::Subscription, u64)>,
    sending: Option<gpui::Task<()>>,
    delivery: Option<Result<SharedString, SharedString>>,
    _cancel: Option<gpui::Task<()>>,
    expanded: HashSet<usize>,
    full_output: HashSet<usize>,
    toggled_rows: HashSet<ChatRowKey>,
    list_state: TranscriptListState,
    list_key: std::cell::Cell<u64>,
    row_cache: std::rc::Rc<std::cell::RefCell<ChatRowCache>>,
    _load: Option<gpui::Task<()>>,
}

struct ChatListSource<'a> {
    conversation_key: &'a str,
    messages: &'a [Arc<ChatMessage>],
    running: bool,
    list_state: &'a TranscriptListState,
    list_key: &'a std::cell::Cell<u64>,
    row_cache: &'a std::rc::Rc<std::cell::RefCell<ChatRowCache>>,
    toggled_rows: Option<&'a HashSet<ChatRowKey>>,
}

/// Owned worker display data, refreshed only when worker activity changes.
#[derive(Clone)]
struct WorkerRowSnapshot {
    index: usize,
    id: String,
    avatar: usize,
    title: String,
    status: &'static str,
    inline_label: SharedString,
    detail: Option<SharedString>,
    review: Option<Arc<review::Report>>,
}

impl WorkerRowSnapshot {
    fn group_label(rows: &[Self]) -> SharedString {
        let mut parts = Vec::new();
        for status in ["finished", "failed", "was cancelled", "was interrupted", "is idle", "reported"] {
            let count = rows.iter().filter(|row| row.status == status).count();
            if count > 0 {
                let noun = if count == 1 { "agent" } else { "agents" };
                let outcome = status.trim_start_matches("was ").trim_start_matches("is ");
                parts.push(format!("{count} {noun} {outcome}"));
            }
        }
        let mut live = rows.iter().filter(|row| row.is_active());
        if let Some(row) = live.next() {
            let others = live.count();
            if others > 0 {
                parts.push(format!("{} agents working", others + 1));
            } else {
                parts.push(row.inline_label.to_string());
            }
            if let Some(detail) = &row.detail {
                parts.push(if others > 0 { format!("{}: {detail}", row.title) } else { detail.to_string() });
            }
        }
        parts.join(", ").into()
    }

    fn is_active(&self) -> bool {
        matches!(self.status, "is starting" | "is working")
    }

    fn with_progress(mut self, visible: &[Arc<ChatMessage>]) -> Self {
        if let Some(tool) = visible[self.index].tool.as_ref()
            && tool.name == crate::agent_protocol::subagent_tool::NAME
        {
            if self.is_active() {
                self.detail = worker_progress(tool).or(self.detail);
            } else if self.status == "was interrupted" && tool.state == ToolState::Failed {
                self.detail = worker_detail(&tool.preview);
            }
        }
        self
    }
}

const STOPPED_TURN_STATUS: &str = "Stopped by user";

#[derive(Clone, Debug, PartialEq, Eq)]
struct ChatActivity {
    label: SharedString,
    tooltip: SharedString,
    failed: bool,
}

// Only a collapsed group with paint timing enabled needs the individual calls.
enum ToolGroupMembers {
    Count(usize),
    Timed(Arc<[Arc<ChatMessage>]>),
}

impl ToolGroupMembers {
    fn len(&self) -> usize {
        match self {
            Self::Count(count) => *count,
            Self::Timed(messages) => messages.len(),
        }
    }
}

struct ToolGroupSummary {
    icon: gpui_component::IconName,
    label: SharedString,
    running: usize,
}

/// One virtualized transcript unit. Settled history stays measured and is not
/// rebuilt when the active reply grows.
enum ChatRow {
    Worked {
        start: usize,
        elapsed_ms: Option<u64>,
        report: Option<SharedString>,
        outcome: Option<&'static str>,
        open: bool,
        has_details: bool,
        calls: usize,
    },
    Subagents {
        start: usize,
        rows: Vec<WorkerRowSnapshot>,
        label: SharedString,
        open: bool,
    },
    Worker {
        start: usize,
        group: usize,
        position: usize,
    },
    ToolGroup {
        start: usize,
        messages: ToolGroupMembers,
        summary: ToolGroupSummary,
        live: bool,
        open: bool,
    },
    ReadGroup {
        start: usize,
        summary: tool_file_activity::ReadSummary,
        timed: Option<Arc<[Arc<ChatMessage>]>>,
    },
    ReadPath {
        index: usize,
        message: Arc<ChatMessage>,
        last: bool,
    },
    ToolCall {
        index: usize,
        message: Arc<ChatMessage>,
        live: bool,
    },
    Message {
        index: usize,
        message: Arc<ChatMessage>,
        live: bool,
        copy_range: Option<(usize, usize)>,
    },
    // An offscreen live answer must not share ownership of growing raw text.
    DeferredAssistant {
        index: usize,
        preview: String,
    },
    Running(ChatActivity),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ChatRowKey(usize, ChatRowKind);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum ChatRowKind {
    Worked,
    Tools,
    FinishedTools(usize),
    ReadGroup,
    ReadPath,
    ReadGroupClosed,
    Message,
    Subagents,
    Worker(usize),
    Running,
}

impl ChatRowKey {
    // Live folds must not reopen finished calls, even when a new call extends the same group.
    fn tools(start: usize, count: usize, active: bool) -> Self {
        Self(start, if active { ChatRowKind::Tools } else { ChatRowKind::FinishedTools(count) })
    }
}

impl ChatRow {
    fn scroll_key(&self) -> ChatRowKey {
        match self {
            Self::Worked { start, .. } => ChatRowKey(*start, ChatRowKind::Worked),
            Self::Message { index, .. }
            | Self::ToolCall { index, .. }
            | Self::DeferredAssistant { index, .. } => ChatRowKey(*index, ChatRowKind::Message),
            Self::ToolGroup { start, .. } => ChatRowKey(*start, ChatRowKind::Tools),
            Self::ReadGroup { start, .. } => ChatRowKey(*start, ChatRowKind::ReadGroup),
            Self::ReadPath { index, .. } => ChatRowKey(*index, ChatRowKind::ReadPath),
            Self::Subagents { start, .. } => ChatRowKey(*start, ChatRowKind::Subagents),
            Self::Worker { start, position, .. } => ChatRowKey(*start, ChatRowKind::Worker(*position)),
            Self::Running(_) => ChatRowKey(usize::MAX, ChatRowKind::Running),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct ChatRowCheckpoint {
    cursor: usize,
    turn_start: usize,
    last_assistant_row: Option<usize>,
    worked: Option<WorkedRange>,
}

#[derive(Clone, Copy)]
struct WorkedRange { has_workers: bool, start: usize, end: usize, answer: Option<usize>, open: bool }

impl WorkedRange {
    fn visible_when_folded(self, index: usize, message: &ChatMessage) -> bool {
        self.answer == Some(index) || message.role == ChatRole::Plan
            || message.notice.is_some()
            || message.tool.as_ref().is_some_and(|tool| {
                tool.structured.is_some() || tool.images.iter().any(|image| image.strong_count() > 0)
            })
            || (self.has_workers && (message.role == ChatRole::Assistant
                || message.tool.as_ref().is_some_and(|tool| !tool.workers.is_empty())))
    }
}

#[derive(Default)]
struct ChatRowCache {
    conversation: Option<String>,
    rows: Vec<ChatRow>,
    checkpoints: Vec<ChatRowCheckpoint>,
    scroll_rows: Vec<ChatRowKey>,
    minimap: Option<ChatMinimapIndex>,
    scroll_dirty_from: usize,
    state: ChatRowCheckpoint,
    message_count: usize,
    running: bool,
    tail: usize,
    dirty: bool,
    refresh_group_tail: bool,
    workers_dirty: bool,
    workers: Vec<WorkerRowSnapshot>,
    activity: Option<ChatActivity>,
    #[cfg(test)]
    built_rows: usize,
}

impl ChatRowCache {
    fn list_item_count(&self) -> usize {
        self.rows.len()
            - usize::from(
                self.rows.len() > 1 && matches!(self.rows.last(), Some(ChatRow::Running(_))),
            )
    }

    // Only content changed. Detach the last call and activity before Arc::make_mut;
    // keep the header and earlier calls until a structural event rewinds the group.
    fn invalidate_group_tail(&mut self, index: usize) -> bool {
        if !self.running || self.message_count != index + 1 {
            return false;
        }
        if self.dirty {
            return self.refresh_group_tail;
        }
        let row = self.rows.len().saturating_sub(2);
        if !matches!(self.rows.get(row), Some(ChatRow::ToolCall { index: i, live: true, .. }) if *i == index) {
            return false;
        }
        self.rows.truncate(row);
        self.checkpoints.truncate(row);
        self.refresh_group_tail = true;
        self.dirty = true;
        true
    }

    fn invalidate_from(&mut self, index: usize) {
        if self.dirty && index >= self.state.cursor {
            return;
        }
        self.refresh_group_tail = false;
        let mut row = self
            .checkpoints
            .partition_point(|checkpoint| checkpoint.cursor <= index)
            .saturating_sub(1);
        while row > 0 && self.checkpoints[row - 1].cursor == self.checkpoints[row].cursor {
            row -= 1;
        }
        if let Some(checkpoint) = self.checkpoints.get(row).copied() {
            self.state = checkpoint;
            self.scroll_dirty_from = self.scroll_dirty_from.min(row);
            self.rows.truncate(row);
            self.checkpoints.truncate(row);
            if let Some(minimap) = &mut self.minimap {
                minimap.invalidate_from(row);
            }
        }
        self.dirty = true;
    }

    fn invalidate_workers(&mut self) {
        self.workers_dirty = true;
        let first = self
            .workers
            .first()
            .map_or(self.state.cursor, |worker| worker.index);
        self.invalidate_from(first);
    }

    fn release_cached(&mut self) -> Self {
        let conversation = self.conversation.take();
        let scroll_rows = std::mem::take(&mut self.scroll_rows);
        std::mem::replace(
            self,
            Self {
                conversation,
                scroll_rows,
                dirty: true,
                workers_dirty: true,
                ..Default::default()
            },
        )
    }
}

/// Row storage is shared with list callbacks; invalidation drops mutable
/// message handles before the next event, avoiding copy-on-write of live text.
struct ChatSnapshot {
    markdown: Option<gpui_component::text::AgentMarkdownContext>,
    work_started_at: Option<u64>,
    focused_layout: bool,
    pane_id: usize,
    conversation: SharedString,
    rows: std::rc::Rc<std::cell::RefCell<ChatRowCache>>,
    list_state: Option<TranscriptListState>,
    preserve_anchor: bool,
    host: UiHost,
}
