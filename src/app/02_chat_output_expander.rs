fn chat_output_expander(
    id: SharedString,
    hidden_bytes: usize,
    show_full: bool,
    tokens: ThemeTokens,
    on_toggle: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label = if show_full {
        "Show less".to_string()
    } else {
        format!(
            "Show full details ({} KiB hidden)",
            hidden_bytes.div_ceil(1024).max(1)
        )
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .px(px(12.0))
        .py(px(5.0))
        .cursor(CursorStyle::PointingHand)
        .text_size(px(11.0))
        .text_color(tokens.text_secondary)
        .hover(move |style| style.text_color(tokens.text_primary))
        .on_mouse_down(MouseButton::Left, on_toggle)
        .child(label)
}

#[derive(IntoElement)]
struct ToolPlainText {
    id: SharedString,
    text: SharedString,
}

const TOOL_PAGE_BYTES: usize = 8 * 1024;
const TOOL_PAGE_LINES: usize = 64;

fn tool_page_end(text: &str, start: usize) -> usize {
    let end = text.floor_char_boundary(start.saturating_add(TOOL_PAGE_BYTES).min(text.len()));
    text[start..end]
        .match_indices('\n')
        .nth(TOOL_PAGE_LINES - 1)
        .map_or(end, |(offset, _)| start + offset + 1)
}

fn tool_previous_page(text: &str, start: usize) -> usize {
    let end = text.ceil_char_boundary(start.saturating_sub(TOOL_PAGE_BYTES));
    text[end..start]
        .rmatch_indices('\n')
        .nth(TOOL_PAGE_LINES)
        .map_or(end, |(offset, _)| end + offset + 1)
}

impl gpui::RenderOnce for ToolPlainText {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let first_end = tool_page_end(&self.text, 0);
        let output = div().w_full().min_w_0();
        if first_end == self.text.len() {
            return output.child(
                TextView::plain(self.id, self.text, window, cx)
                    .selectable(true)
                    .w_full(),
            );
        }

        let page = window.use_keyed_state(
            SharedString::from(format!("{}-page", self.id)),
            cx,
            |_, _| 0usize,
        );
        let start = *page.read(cx);
        let start = if start < self.text.len() {
            self.text.floor_char_boundary(start)
        } else {
            0
        };
        let end = tool_page_end(&self.text, start);
        let change_page = |id: &'static str, label: &'static str, target| {
            let page = page.clone();
            div().debug_selector(move || id.into()).child(
                Button::new(id).small().ghost().label(label).on_click(move |_, _, cx| {
                    page.update(cx, |start, cx| {
                        *start = target;
                        cx.notify();
                    });
                }),
            )
        };
        output
            .child(
                TextView::plain(self.id, SharedString::from(&self.text[start..end]), window, cx)
                    .selectable(true)
                    .w_full(),
            )
            .child(
                div().flex().gap(px(6.0)).items_center().pt(px(4.0))
                    .when(start > 0, |controls| controls.child(change_page(
                        "chat-tool-output-previous", "Previous output", tool_previous_page(&self.text, start),
                    )))
                    .when(end < self.text.len(), |controls| controls.child(change_page(
                        "chat-tool-output-next", "Next output", end,
                    ))),
            )
    }
}

fn chat_console_section(
    copy_id: SharedString,
    display: SharedString,
    copy_text: SharedString,
    command: bool,
    tokens: ThemeTokens,
) -> Div {
    let tip: SharedString = if command {
        "Copy command".into()
    } else {
        "Copy output".into()
    };
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_start()
        .gap(px(6.0))
        .px(px(12.0))
        .py(px(8.0))
        .whitespace_normal()
        .font_family(MONO_FONT)
        .text_size(px(12.0))
        .line_height(relative(1.5))
        .text_color(if command {
            tokens.text_primary
        } else {
            tokens.text_secondary
        })
        .when(command, |row| row.child(div().flex_shrink_0().text_color(tokens.chat().muted).child("$")))
        .child(div().flex_1().min_w_0().child(ToolPlainText {
            id: format!("{copy_id}-text").into(),
            text: display,
        }))
        .child(chat_copy_button(copy_id, copy_text, tip, tokens))
}

#[derive(Clone)]
struct ToolOutputView {
    full: SharedString,
    preview: SharedString,
    truncated: bool,
    show_full: bool,
}

fn chat_console_output(
    pane_id: usize,
    index: usize,
    command: ToolOutputView,
    output: ToolOutputView,
    tokens: ThemeTokens,
    on_show_more: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let has_command = !command.full.is_empty();
    let hidden = command.full.len().saturating_sub(command.preview.len())
        + output.full.len().saturating_sub(output.preview.len());
    let mut scroll = div().w_full().min_w_0();
    if has_command {
        scroll = scroll.child(chat_console_section(
            SharedString::from(format!("copy-tool-cmd-{pane_id}-{index}")),
            if command.show_full {
                command.full.clone()
            } else {
                command.preview.clone()
            },
            command.full,
            true,
            tokens,
        ));
    }
    if !output.full.is_empty() {
        scroll = scroll.child(
            div()
                .w_full()
                .min_w_0()
                .child(chat_console_section(
                    SharedString::from(format!("copy-tool-output-{pane_id}-{index}")),
                    if output.show_full {
                        output.full.clone()
                    } else {
                        output.preview.clone()
                    },
                    output.full,
                    false,
                    tokens,
                )),
        );
    }
    div()
        .w_full()
        .min_w_0()
        .rounded(px(8.0))
        .border_1()
        .border_color(tokens.chat().border)
        .bg(tokens.chat().foreground.opacity(0.025))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(scroll)
        .when(command.truncated || output.truncated, |card| {
            card.child(chat_output_expander(
                SharedString::from(format!("tool-output-more-{pane_id}-{index}")),
                hidden,
                output.show_full,
                tokens,
                on_show_more,
            ))
        })
}

fn chat_tool_output_block(
    id: SharedString,
    text: SharedString,
    is_error: bool,
    tokens: ThemeTokens,
) -> Div {
    div()
        .w_full()
        .min_w_0()
        .rounded(px(8.0))
        .border_1()
        .border_color(tokens.chat().border)
        .bg(tokens.chat().foreground.opacity(0.025))
        .px(px(12.0))
        .py(px(8.0))
        .whitespace_normal()
        .font_family(MONO_FONT)
        .text_size(px(12.0))
        .line_height(relative(1.5))
        .text_color(if is_error {
            tokens.block_failure
        } else {
            tokens.text_secondary
        })
        .child(ToolPlainText {
            id: format!("{id}-text").into(),
            text,
        })
}

fn shell_command(input: &str, parsed: Option<&serde_json::Value>) -> String {
    parsed
        .and_then(|value| {
            ["command", "cmd"]
                .into_iter()
                .find_map(|key| value.get(key).and_then(serde_json::Value::as_str))
                .or_else(|| {
                    value
                        .get("metadata")
                        .and_then(|metadata| metadata.get("command"))
                        .and_then(serde_json::Value::as_str)
                })
                .map(str::to_owned)
        })
        .unwrap_or_else(|| {
            if parsed.is_some() || input.trim_start().starts_with('{') {
                String::new()
            } else {
                input.trim().to_owned()
            }
        })
}

fn tool_content_body(name: &str, parsed: Option<&serde_json::Value>) -> Option<String> {
    if name == "codemode" {
        return parsed?.get("code")?.as_str().map(str::to_owned);
    }
    let lower = name.to_ascii_lowercase();
    if !matches!(
        lower.as_str(),
        "write"
            | "write_file"
            | "create_file"
            | "edit"
            | "str_replace"
            | "str_replace_editor"
            | "patch"
            | "apply_patch"
    ) {
        return None;
    }
    let object = parsed?.as_object()?;
    let field = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| object.get(*key).and_then(serde_json::Value::as_str))
    };
    if let Some(content) = field(&["patch", "patchText", "patch_text", "diff"]) {
        return Some(content.to_owned());
    }
    if matches!(lower.as_str(), "write" | "write_file" | "create_file") {
        return field(&["content", "text"]).map(str::to_owned);
    }
    let mut diff = String::new();
    let decoded = object
        .get("edits")
        .and_then(serde_json::Value::as_str)
        .and_then(|edits| serde_json::from_str::<serde_json::Value>(edits).ok());
    if let Some(edits) = decoded
        .as_ref()
        .or_else(|| object.get("edits"))
        .and_then(serde_json::Value::as_array)
    {
        for edit in edits {
            append_tool_edit(&mut diff, edit);
        }
    } else {
        append_tool_edit(&mut diff, parsed?);
    }
    if diff.is_empty() {
        field(&["content", "newString", "new_string", "newText", "new_text"]).map(str::to_owned)
    } else {
        Some(diff)
    }
}

fn append_tool_edit(diff: &mut String, edit: &serde_json::Value) {
    let field = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| edit.get(*key).and_then(serde_json::Value::as_str))
    };
    let old = field(&["oldString", "old_string", "oldText", "old_text"]);
    let new = field(&["newString", "new_string", "newText", "new_text"]);
    let (Some(old), Some(new)) = (old, new) else {
        return;
    };
    diff.push_str("@@\n");
    for (prefix, text) in [('-', old), ('+', new)] {
        for line in text.split_inclusive('\n') {
            diff.push(prefix);
            diff.push_str(line);
            if !line.ends_with('\n') {
                diff.push('\n');
            }
        }
    }
}

fn tool_edit_counts(name: &str, diff: &str) -> Option<(usize, usize)> {
    if diff.len() > TOOL_OUTPUT_PREVIEW_BYTES
        || !matches!(tool_title(name).as_str(), "Edit" | "Patch")
    {
        return None;
    }
    let mut counts = (0, 0);
    let mut in_hunk = false;
    for line in diff.lines() {
        if line.starts_with("@@") {
            in_hunk = true;
        } else if line.starts_with("diff ") || line.starts_with("*** ") {
            in_hunk = false;
        } else if in_hunk {
            match line.as_bytes().first() {
                Some(b'+') => counts.0 += 1,
                Some(b'-') => counts.1 += 1,
                _ => {}
            }
        }
    }
    (counts != (0, 0)).then_some(counts)
}

fn style_auth_input(input: Input, tokens: ThemeTokens, focused: bool) -> Input {
    input
        .appearance(false)
        .bordered(false)
        .border_1()
        .rounded(px(6.0))
        .bg(tokens.pane_bg)
        .border_color(if focused {
            tokens.ring
        } else {
            tokens.card_border
        })
        .text_color(tokens.text_primary)
}

fn tool_paint_marker(id: Option<&str>, output: bool) -> Option<impl IntoElement> {
    let id = id
        .filter(|id| crate::stream_timing::tool_paint_due(id, output))?
        .to_owned();
    Some(
        canvas(
            |_, _, _| (),
            move |_, _, _, _| {
                if output {
                    crate::stream_timing::tool_output_painted(&id);
                } else {
                    crate::stream_timing::tool_card_painted(&id);
                }
            },
        )
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size(px(1.0)),
    )
}

fn shell_output_preview(tool: &ChatTool, tokens: ThemeTokens) -> Option<Div> {
    tool.display.shell_command.as_ref()?;
    // Bound both the scan and the text handed to GPUI, even for a single huge line.
    let preview: String = tool
        .output
        .chars()
        .take(256)
        .skip_while(|ch| ch.is_whitespace())
        .take_while(|ch| !matches!(*ch, '\r' | '\n'))
        .filter(|ch| !ch.is_control())
        .take(120)
        .collect();
    if preview.is_empty() {
        return None;
    }
    let mut line = div()
        .debug_selector(|| "shell-output-preview".into())
        .min_w_0()
        .truncate()
        .font_family(MONO_FONT)
        .text_color(tokens.text_muted)
        .child(preview);
    if let Some(marker) = tool_paint_marker(tool.id.as_deref(), true) {
        line = line.relative().child(marker);
    }
    Some(line)
}

fn codemode_call_rows(report: &embedded::CodemodeReport, expanded: bool, state: ToolState, tokens: ThemeTokens) -> Option<Div> {
    use embedded::CodemodeCallState;
    if report.calls.is_empty() {
        return None;
    }
    let hidden = if expanded { 0 } else { report.calls.len().saturating_sub(3) };
    Some(div()
        .debug_selector(|| "codemode-calls".into())
        .w_full().min_w_0().pl(px(22.0)).pb(px(4.0))
        .flex().flex_col().gap(px(2.0))
        .text_size(px(12.0)).text_color(tokens.text_muted)
        .when(hidden > 0, |list| list.child(format!("{hidden} earlier {}", if hidden == 1 { "call" } else { "calls" })))
        .children(report.calls.iter().skip(hidden).map(|call| {
            let (status, color) = match call.state {
                CodemodeCallState::Running if state == ToolState::Running => ("Running", tokens.text_secondary),
                CodemodeCallState::Completed => ("Done", tokens.block_success),
                CodemodeCallState::Failed => ("Failed", tokens.block_failure),
                CodemodeCallState::Cancelled | CodemodeCallState::Running => ("Cancelled", tokens.text_muted),
            };
            div().flex().items_center().gap(px(8.0)).min_w_0()
                .child(div().min_w_0().truncate().font_family(MONO_FONT).text_color(tokens.text_secondary).child(call.name.clone()))
                .child(div().flex_shrink_0().text_color(color).child(status))
                .children(call.elapsed_ms.map(|ms| div().flex_shrink_0().child(codemode_time(ms))))
        })))
}

fn codemode_time(ms: u64) -> String {
    if ms < 1000 { format!("{ms} ms") } else { format!("{:.1} s", ms as f64 / 1000.0) }
}

fn chat_tool_content(
    pane_id: usize,
    index: usize,
    tool: &ChatTool,
    tokens: ThemeTokens,
    on_show_more: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let mut body = div()
        .w_full()
        .min_w_0()
        .pl(px(22.0))
        .pt(px(4.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(8.0));
    if !tool.output.is_empty()
        && let Some(marker) = tool_paint_marker(tool.id.as_deref(), true)
    {
        body = body.relative().child(marker);
    }

    if let Some(command) = tool.display.shell_command.as_ref() {
        body = body
            .child(chat_console_output(
                pane_id,
                index,
                ToolOutputView {
                    full: command.clone(),
                    preview: tool
                        .display
                        .shell_preview
                        .clone()
                        .unwrap_or_else(|| command.clone()),
                    truncated: tool.display.shell_truncated,
                    show_full: tool.show_full,
                },
                ToolOutputView {
                    full: tool.output.clone(),
                    preview: tool.preview.clone(),
                    truncated: tool.preview_truncated,
                    show_full: tool.show_full,
                },
                tokens,
                on_show_more,
            ))
            .when_some(shell_exit_code(&tool.output), |body, code| {
                body.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(tokens.text_muted)
                        .child(format!("Exit code {code}")),
                )
            });
    } else {
        let section_header = |label: &'static str, suffix: &'static str, text: SharedString| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(11.0))
                .text_color(tokens.text_muted)
                .child(label)
                .child(chat_copy_button(
                    format!("copy-tool-{suffix}-{pane_id}-{index}").into(),
                    text,
                    format!("Copy {}", label.to_ascii_lowercase()).into(),
                    tokens,
                ))
        };
        if tool.display.show_raw_input && !tool.display.input.is_empty() {
            let input = if tool.show_full {
                tool.display.input.clone()
            } else {
                tool.display.input_preview.clone()
            };
            body = body
                .child(section_header(
                    "Arguments",
                    "input",
                    tool.display.input.clone(),
                ))
                .child(chat_tool_output_block(
                    format!("tool-input-{pane_id}-{index}").into(),
                    input,
                    false,
                    tokens,
                ));
        }
        if let Some(content) = tool.display.content_body.as_ref() {
            let display = if tool.show_full {
                content.clone()
            } else {
                tool.display
                    .content_preview
                    .clone()
                    .unwrap_or_else(|| content.clone())
            };
            body = body
                .child(section_header(
                    match tool.display.view.title.as_str() {
                        "Write" => "Content",
                        "Codemode" => "Script",
                        _ => "Changes",
                    },
                    "content",
                    content.clone(),
                ))
                .child(chat_tool_output_block(
                    format!("tool-content-{pane_id}-{index}").into(),
                    display,
                    false,
                    tokens,
                ));
        }
        if !tool.output.trim().is_empty() {
            let display = if tool.show_full {
                tool.output.clone()
            } else {
                tool.preview.clone()
            };
            body = body.child(section_header("Output", "output", tool.output.clone()));
            body = body.child(chat_tool_output_block(
                format!("tool-output-{pane_id}-{index}").into(),
                display,
                tool.state == ToolState::Failed,
                tokens,
            ));
        }
        if (tool.display.show_raw_input && tool.display.input_truncated)
            || tool.display.content_truncated
            || tool.preview_truncated
        {
            let hidden = if tool.display.show_raw_input {
                tool.display
                    .input
                    .len()
                    .saturating_sub(tool.display.input_preview.len())
            } else {
                0
            } + tool.display.content_body.as_ref().map_or(0, |content| {
                content.len().saturating_sub(
                    tool.display
                        .content_preview
                        .as_ref()
                        .map_or(0, |preview| preview.len()),
                )
            }) + tool.output.len().saturating_sub(tool.preview.len());
            body = body.child(chat_output_expander(
                SharedString::from(format!("tool-body-more-{pane_id}-{index}")),
                hidden,
                tool.show_full,
                tokens,
                on_show_more,
            ));
        }
    }
    let notice = match tool.state {
        ToolState::Failed if tool.output.is_empty() => Some("Tool execution failed."),
        ToolState::Unknown if tool.output.is_empty() => Some("Execution ended without a result."),
        _ => None,
    };
    if let Some(notice) = notice {
        body = body.child(
            div()
                .text_size(px(12.0))
                .text_color(if tool.state == ToolState::Failed {
                    tokens.block_failure
                } else {
                    tokens.text_muted
                })
                .child(notice),
        );
    }
    body
}

enum FaviconAsset {}

impl gpui::Asset for FaviconAsset {
    type Source = String;
    type Output = Result<Arc<gpui::RenderImage>, gpui::ImageCacheError>;

    fn load(source: String, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        static SLOTS: std::sync::LazyLock<(
            smol::channel::Sender<()>,
            smol::channel::Receiver<()>,
        )> = std::sync::LazyLock::new(|| {
            let (sender, receiver) = smol::channel::bounded(4);
            for _ in 0..4 {
                let _ = sender.try_send(());
            }
            (sender, receiver)
        });
        let renderer = cx.svg_renderer();
        async move {
            let _ = SLOTS.1.recv().await;
            let result = smol::unblock(move || -> anyhow::Result<Arc<gpui::RenderImage>> {
                use std::io::Read as _;
                static CLIENT: std::sync::LazyLock<
                    Result<reqwest::blocking::Client, reqwest::Error>,
                > = std::sync::LazyLock::new(|| {
                    reqwest::blocking::Client::builder()
                        .timeout(std::time::Duration::from_secs(5))
                        .build()
                });
                let client = CLIENT
                    .as_ref()
                    .map_err(|error| anyhow::anyhow!("{error}"))?;
                let response = client
                    .get("https://www.google.com/s2/favicons")
                    .query(&[("domain", source.as_str()), ("sz", "32")])
                    .send()?
                    .error_for_status()?;
                let mut bytes = Vec::new();
                response.take(64 * 1024 + 1).read_to_end(&mut bytes)?;
                anyhow::ensure!(bytes.len() <= 64 * 1024, "favicon too large");
                gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes).to_image_data(renderer)
            })
            .await;
            let _ = SLOTS.0.try_send(());
            result.map_err(Into::into)
        }
    }
}

enum ProjectFaviconAsset {}

#[derive(Clone)]
struct LoadedProjectFavicon {
    image: Arc<gpui::RenderImage>,
    tone: ProjectFaviconTone,
}

#[derive(Clone, Copy)]
enum ProjectFaviconTone {
    Dark,
    Light,
    Mixed,
}

impl LoadedProjectFavicon {
    fn from_image(image: Arc<gpui::RenderImage>) -> Option<Self> {
        let mut opacity = 0usize;
        let mut dark = 0;
        let mut light = 0;
        let (pixels, _) = image.as_bytes(0)?.as_chunks::<4>();
        for &[b, g, r, a] in pixels {
            let alpha = usize::from(a);
            let brightness = (54 * u16::from(r) + 183 * u16::from(g) + 19 * u16::from(b)) / 256;
            opacity += alpha;
            if brightness <= 62 {
                dark += alpha;
            } else if brightness >= 193 {
                light += alpha;
            }
        }
        if opacity == 0 {
            return None;
        }
        let tone = if dark * 4 >= opacity * 3 {
            ProjectFaviconTone::Dark
        } else if light * 4 >= opacity * 3 {
            ProjectFaviconTone::Light
        } else {
            ProjectFaviconTone::Mixed
        };
        Some(Self { image, tone })
    }

    fn needs_backdrop(&self, dark_theme: bool) -> bool {
        matches!(
            (self.tone, dark_theme),
            (ProjectFaviconTone::Dark, true) | (ProjectFaviconTone::Light, false)
        )
    }
}

impl gpui::Asset for ProjectFaviconAsset {
    type Source = PathBuf;
    type Output = Result<LoadedProjectFavicon, gpui::ImageCacheError>;

    fn load(root: PathBuf, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        static SLOTS: std::sync::LazyLock<(
            smol::channel::Sender<()>,
            smol::channel::Receiver<()>,
        )> = std::sync::LazyLock::new(|| {
            let (sender, receiver) = smol::channel::bounded(4);
            for _ in 0..4 {
                let _ = sender.try_send(());
            }
            (sender, receiver)
        });
        let renderer = cx.svg_renderer();
        async move {
            let _ = SLOTS.1.recv().await;
            let result = smol::unblock(move || load_project_favicon(&root, &renderer)).await;
            let _ = SLOTS.0.try_send(());
            result.map_err(Into::into)
        }
    }
}

fn load_project_favicon(
    root: &Path,
    renderer: &gpui::SvgRenderer,
) -> anyhow::Result<LoadedProjectFavicon> {
    use std::io::Read as _;
    const MAX_BYTES: u64 = 1024 * 1024;
    const MAX_RASTER_SIDE: u32 = 2048;
    const ICON_PIXELS: u32 = 64;
    const CANDIDATES: &[&str] = &[
        "favicon.svg",
        "favicon.ico",
        "favicon.png",
        "favicon.webp",
        "public/favicon.svg",
        "public/favicon.ico",
        "public/favicon.png",
        "public/favicon.webp",
        "public/favicon/favicon.svg",
        "public/favicon/favicon.png",
        "public/favicon/favicon-96x96.webp",
        "app/favicon.ico",
        "app/icon.svg",
        "app/icon.png",
        "src/app/favicon.ico",
        "src/app/icon.svg",
        "src/app/icon.png",
        "static/favicon.svg",
        "static/favicon.ico",
        "static/favicon.png",
        "assets/favicon.svg",
        "assets/favicon.ico",
        "assets/favicon.png",
        "assets/favicon.webp",
        "assets/icon.svg",
        "assets/icon.png",
        "assets/logo.svg",
        "assets/logo.png",
        "assets/logo.webp",
        "web/favicon.png",
        "apps/web/public/favicon/favicon.svg",
        "apps/web/public/favicon.svg",
        "apps/web/public/favicon.ico",
        "apps/web/public/favicon.png",
        "apps/web/src/app/favicon.ico",
    ];
    for candidate in CANDIDATES {
        let path = root.join(candidate);
        if !path
            .metadata()
            .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_BYTES)
        {
            continue;
        }
        let Ok(file) = std::fs::File::open(&path) else {
            continue;
        };
        let mut bytes = Vec::new();
        if file.take(MAX_BYTES + 1).read_to_end(&mut bytes).is_err()
            || bytes.len() as u64 > MAX_BYTES
        {
            continue;
        }
        if candidate.ends_with(".svg") {
            let side = gpui::DevicePixels(ICON_PIXELS as i32);
            if let Ok(svg) = renderer.parse_svg(&normalize_favicon_svg_colors(&bytes))
                && let Ok(image) =
                    renderer.render_parsed(&svg, gpui::SvgSize::Size(size(side, side)))
                && let Some(favicon) = LoadedProjectFavicon::from_image(image)
            {
                return Ok(favicon);
            }
            continue;
        }
        let Ok(mut reader) =
            image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()
        else {
            continue;
        };
        if !matches!(
            reader.format(),
            Some(image::ImageFormat::Png | image::ImageFormat::Ico | image::ImageFormat::WebP)
        ) {
            continue;
        }
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_RASTER_SIDE);
        limits.max_image_height = Some(MAX_RASTER_SIDE);
        limits.max_alloc = Some(32 * 1024 * 1024);
        reader.limits(limits);
        let Ok(image) = reader.decode() else {
            continue;
        };
        let mut pixels = if image.width().max(image.height()) > ICON_PIXELS {
            image.thumbnail(ICON_PIXELS, ICON_PIXELS).into_rgba8()
        } else {
            image.into_rgba8()
        };
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let image = Arc::new(gpui::RenderImage::new([image::Frame::new(pixels)]));
        if let Some(favicon) = LoadedProjectFavicon::from_image(image) {
            return Ok(favicon);
        }
    }
    anyhow::bail!("no project favicon")
}

fn normalize_favicon_svg_colors(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    use std::borrow::Cow;

    static DISPLAY_P3: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)\bcolor\(\s*display-p3\s+([^()]*)\)").unwrap()
    });
    let Ok(svg) = std::str::from_utf8(bytes) else {
        return Cow::Borrowed(bytes);
    };
    match DISPLAY_P3.replace_all(svg, |captures: &regex::Captures<'_>| {
        display_p3_hex(&captures[1]).unwrap_or_else(|| captures[0].to_owned())
    }) {
        Cow::Borrowed(svg) => Cow::Borrowed(svg.as_bytes()),
        Cow::Owned(svg) => Cow::Owned(svg.into_bytes()),
    }
}

fn display_p3_hex(value: &str) -> Option<String> {
    fn component(value: &str) -> Option<f64> {
        let value = value.trim();
        let number = match value.strip_suffix('%') {
            Some(percent) => f64::from(percent.parse::<f32>().ok()?) / 100.0,
            None => f64::from(value.parse::<f32>().ok()?),
        };
        number.is_finite().then_some(number)
    }
    fn linear(value: f64) -> f64 {
        if value.abs() <= 0.04045 {
            value / 12.92
        } else {
            ((value.abs() + 0.055) / 1.055).powf(2.4).copysign(value)
        }
    }
    fn encoded(value: f64) -> u8 {
        let value = value.clamp(0.0, 1.0);
        let value = if value <= 0.0031308 {
            12.92 * value
        } else {
            1.055 * value.powf(1.0 / 2.4) - 0.055
        };
        (value * 255.0).round() as u8
    }

    let (channels, alpha) = match value.split_once('/') {
        Some((channels, alpha)) => (channels, component(alpha)?),
        None => (value, 1.0),
    };
    let mut channels = channels.split_ascii_whitespace();
    let r = linear(component(channels.next()?)?);
    let g = linear(component(channels.next()?)?);
    let b = linear(component(channels.next()?)?);
    if channels.next().is_some() {
        return None;
    }

    // Linear Display P3 to linear sRGB, composed from CSS Color 4's D65 matrices.
    let red = encoded(1.224_940_18 * r - 0.224_940_18 * g);
    let green = encoded(-0.042_056_95 * r + 1.042_056_95 * g);
    let blue = encoded(-0.019_637_55 * r - 0.078_636_05 * g + 1.098_273_60 * b);
    let alpha = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(format!("#{red:02x}{green:02x}{blue:02x}{alpha:02x}"))
}

#[derive(IntoElement)]
struct ProjectFavicon {
    root: Option<PathBuf>,
    initials: SharedString,
    tokens: ThemeTokens,
    size: Pixels,
    grayscale: bool,
}

impl gpui::RenderOnce for ProjectFavicon {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use std::hash::{DefaultHasher, Hash as _, Hasher as _};

        let frame = div()
            .size(self.size)
            .flex_none()
            .rounded(self.size * 0.24)
            .overflow_hidden();
        let Some(root) = self.root else {
            return frame.child(no_project_icon(self.size, self.tokens.text_secondary));
        };
        if let Some(Ok(favicon)) = window.use_asset::<ProjectFaviconAsset>(&root, cx) {
            return frame
                .when(favicon.needs_backdrop(self.tokens.is_dark), |frame| {
                    frame
                        .bg(self
                            .tokens
                            .pane_bg
                            .blend(self.tokens.text_primary.opacity(0.85)))
                        .p(self.size * 0.1)
                })
                .child(
                    img(favicon.image)
                        .grayscale(self.grayscale)
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                );
        }

        let mut hasher = DefaultHasher::new();
        root.hash(&mut hasher);
        let mut accent = Hsla {
            h: (hasher.finish() % 360) as f32 / 360.0,
            s: 0.72,
            l: if self.tokens.is_dark { 0.74 } else { 0.30 },
            a: 1.0,
        };
        if self.grayscale {
            accent.s = 0.0;
        }
        frame
            .flex()
            .items_center()
            .justify_center()
            .bg(self.tokens.pane_bg.blend(accent.opacity(0.19)))
            .text_size(self.size * 0.49)
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(accent)
            .child(self.initials)
    }
}

fn no_project_icon(size: Pixels, color: Hsla) -> impl IntoElement {
    svg()
        .path("icons/square-dashed.svg")
        .size(size)
        .flex_none()
        .text_color(color)
}

fn project_favicon(project: &Project, tokens: ThemeTokens, size: Pixels) -> ProjectFavicon {
    if project.projectless {
        return ProjectFavicon {
            root: None,
            initials: SharedString::default(),
            tokens,
            size,
            grayscale: false,
        };
    }
    let mut initials: String = project
        .name
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .take(2)
        .flat_map(char::to_uppercase)
        .take(2)
        .collect();
    if initials.is_empty() {
        initials.push('?');
    }
    ProjectFavicon {
        root: Some(project.path.clone()),
        initials: SharedString::from(initials),
        tokens,
        size,
        grayscale: false,
    }
}

fn web_sources(name: &str, output: &str) -> Vec<String> {
    if !matches!(
        name.to_ascii_lowercase().as_str(),
        "websearch" | "web_search" | "search_web" | "webfetch" | "web_fetch" | "fetch"
    ) {
        return Vec::new();
    }
    let mut sources = Vec::new();
    // Keep work and retained data bounded even when a tool returns a large page.
    let end = output.floor_char_boundary(output.len().min(128 * 1024));
    for part in output[..end].split(|c: char| {
        c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '(' | ')' | '[' | ']' | ',')
    }) {
        let Some(start) = part.find("https://").or_else(|| part.find("http://")) else {
            continue;
        };
        let candidate = part[start..].trim_end_matches(['.', ';']);
        if let Ok(url) = url::Url::parse(candidate)
            && let Some(host) = url.host_str()
        {
            let host = host.trim_start_matches("www.");
            if !sources.iter().any(|source| source == host) {
                sources.push(host.to_owned());
                if sources.len() == 100 {
                    break;
                }
            }
        }
    }
    sources
}

fn grep_count_label(count: u64) -> String {
    format!("{count} {}", if count == 1 { "match" } else { "matches" })
}

fn is_grep_tool(name: &str) -> bool {
    name.eq_ignore_ascii_case("grep") || name.eq_ignore_ascii_case("rg")
}

fn grep_text_match_count(name: &str, output: &str) -> Option<u64> {
    // Standalone results carry text only; don't count rows (they may include
    // context or represent only a page). The native empty-result notice is exact.
    (is_grep_tool(name) && output == "No matches found").then_some(0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolActivity {
    Read,
    List,
    Search,
    WebSearch,
    Fetch,
    Browse,
    Shell,
    Edit,
    Write,
    Agent,
    Batch,
    Other,
}

impl ToolActivity {
    fn writes_files(self) -> bool {
        matches!(self, Self::Edit | Self::Write)
    }

    fn from_title(title: &str) -> Self {
        match title {
            "Read" => Self::Read,
            "List" => Self::List,
            "rg" | "Search" | "Glob" => Self::Search,
            "Web Search" => Self::WebSearch,
            "Webfetch" => Self::Fetch,
            "Browser" => Self::Browse,
            "Shell" => Self::Shell,
            "Edit" | "Patch" => Self::Edit,
            "Write" => Self::Write,
            "Batch" => Self::Batch,
            title if title == "Agent" || title.ends_with(" Agent") => Self::Agent,
            _ => Self::Other,
        }
    }

    fn icon(self) -> gpui_component::IconName {
        use gpui_component::IconName;
        match self {
            Self::Read => IconName::BookOpen,
            Self::List => IconName::FolderClosed,
            Self::Search => IconName::Search,
            Self::WebSearch | Self::Fetch | Self::Browse => IconName::Globe,
            Self::Shell => IconName::SquareTerminal,
            Self::Edit | Self::Write => IconName::Replace,
            Self::Agent => IconName::Bot,
            Self::Batch => IconName::GalleryVerticalEnd,
            Self::Other => IconName::Settings2,
        }
    }

    fn verbs(self) -> (&'static str, &'static str) {
        match self {
            Self::Read => ("Reading", "Read"),
            Self::List => ("Listing", "Listed"),
            Self::Search => ("Searching", "Searched"),
            Self::WebSearch => ("Searching the web", "Searched the web"),
            Self::Fetch => ("Fetching", "Fetched"),
            Self::Browse => ("Browsing", "Browsed"),
            Self::Shell => ("Running", "Ran"),
            Self::Edit => ("Editing", "Edited"),
            Self::Write => ("Writing", "Wrote"),
            Self::Agent => ("Delegating", "Delegated"),
            Self::Batch | Self::Other => ("Running", "Ran"),
        }
    }

    fn summary(self, count: usize) -> String {
        let unit = match self {
            Self::Read | Self::Edit | Self::Write => "file",
            Self::List => "directory",
            Self::Search | Self::WebSearch | Self::Browse => "time",
            Self::Fetch => "page",
            Self::Shell => "command",
            Self::Agent => "task",
            Self::Batch | Self::Other => "tool call",
        };
        let (_, verb) = self.verbs();
        match (unit, count) {
            ("time", 1) => format!("{verb} once"),
            ("time", 2) => format!("{verb} twice"),
            (_, 1) => format!("{verb} 1 {unit}"),
            ("directory", _) => format!("{verb} {count} directories"),
            _ => format!("{verb} {count} {unit}s"),
        }
    }
}

fn tool_activity_label(title: &str, target: &str, query: Option<&str>, running: bool) -> String {
    let activity = ToolActivity::from_title(title);
    let (present, past) = activity.verbs();
    let mut label = if running { present } else { past }.to_owned();
    if activity == ToolActivity::Other {
        label.push(' ');
        label.push_str(title);
    }
    if let Some(query) = query {
        label.push(' ');
        label.push_str(query);
        if !target.is_empty() {
            label.push_str(" in");
        }
    }
    if !target.is_empty() {
        label.push(' ');
        label.push_str(target);
    }
    label
}

fn tool_activity_sentence(tool: &ChatTool, show_query: bool) -> String {
    let view = &tool.display.view;
    let command;
    let target = if let Some(shell) = &tool.display.shell_command {
        command = clip_tool_text(shell, 300).0;
        first_line(&command)
    } else {
        &view.subtitle
    };
    tool_activity_label(
        &view.title,
        target,
        view.query.as_deref().filter(|_| show_query),
        tool.state == ToolState::Running,
    )
}

fn tool_activity_file(
    pane_id: usize,
    id: SharedString,
    title: &str,
    target: &str,
    running: bool,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Option<Div> {
    let activity = ToolActivity::from_title(title);
    if !matches!(
        activity,
        ToolActivity::Read | ToolActivity::Edit | ToolActivity::Write
    ) || target.is_empty()
        || target.ends_with('…')
    {
        return None;
    }
    let path = PathBuf::from(target);
    let key_path = path.clone();
    let (present, past) = activity.verbs();
    Some(
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(
                div()
                    .flex_shrink_0()
                    .child(if running { present } else { past }),
            )
            .child(
                div()
                    .id(id.clone())
                    .debug_selector(move || id.to_string())
                    .tab_index(0)
                    .role(gpui::Role::Link)
                    .aria_label(format!("Open {target}"))
                    .min_w_0()
                    .truncate()
                    .underline()
                    .hover(move |style| style.text_color(tokens.chat().foreground))
                    .focus_visible(move |style| style.text_color(tokens.chat().foreground))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(host.listener(move |this, _, window, cx| {
                        open_tool_activity_file(this, pane_id, &path, window, cx);
                    }))
                    .on_key_down(
                        host.listener(move |this, event: &KeyDownEvent, window, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                open_tool_activity_file(this, pane_id, &key_path, window, cx);
                            }
                        }),
                    )
                    .child(target.to_owned()),
            ),
    )
}

fn open_tool_activity_file(
    app: &mut AppState,
    pane_id: usize,
    path: &Path,
    window: &mut Window,
    cx: &mut Context<AppState>,
) {
    if let Some(pane) = app.pane_ref(pane_id) {
        let path = app.agent_working_directory_ref(pane).join(path);
        if let Ok(url) = url::Url::from_file_path(&path) {
            app.open_local_link(pane_id, url.as_str(), window, cx);
        }
    }
}

fn tool_edit_stat(counts: (usize, usize), tokens: ThemeTokens) -> Div {
    div()
        .debug_selector(|| "tool-edit-stat".into())
        .flex()
        .items_center()
        .gap(px(4.0))
        .flex_shrink_0()
        .child(
            div()
                .text_color(tokens.block_success)
                .child(format!("+{}", counts.0)),
        )
        .child(
            div()
                .text_color(tokens.block_failure)
                .child(format!("-{}", counts.1)),
        )
}

fn summarize_tool_activity<'a>(
    titles: impl IntoIterator<Item = &'a str>,
) -> (gpui_component::IconName, String) {
    use gpui_component::IconName;
    let mut kinds = Vec::<(ToolActivity, usize)>::new();
    for title in titles {
        let kind = ToolActivity::from_title(title);
        if let Some((_, count)) = kinds.iter_mut().find(|(existing, _)| *existing == kind) {
            *count += 1;
        } else {
            kinds.push((kind, 1));
        }
    }
    let mut label = String::new();
    for (kind, count) in kinds.iter().copied() {
        let part = kind.summary(count);
        if label.is_empty() {
            label = part;
        } else {
            label.push_str(", ");
            label.push_str(&part.to_ascii_lowercase());
        }
    }
    let icon = match kinds.as_slice() {
        [(kind, _)] => kind.icon(),
        [] => IconName::Asterisk,
        _ => IconName::Settings2,
    };
    if label.is_empty() {
        label.push_str("Reasoning");
    }
    (icon, label)
}

fn tool_activity_row(tokens: ThemeTokens) -> Div {
    div()
        .w_full()
        .min_w_0()
        .h(px(24.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(13.0))
        .text_color(tokens.text_secondary)
        .cursor_pointer()
}

fn tool_activity_icon(icon: gpui_component::IconName) -> Div {
    use gpui_component::{Icon, IconName};
    let icon = match icon {
        IconName::BookOpen => Icon::default().path("ui_icons/file-text.svg"),
        IconName::Replace => Icon::default().path("icons/pencil.svg"),
        _ => Icon::new(icon),
    };
    div().size(px(16.0)).flex_shrink_0().flex().items_center().justify_center()
        .child(icon.size(px(14.0)))
}

fn tool_activity_chevron(open: bool, tokens: ThemeTokens) -> impl IntoElement {
    svg()
        .path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" })
        .size(px(12.0))
        .flex_shrink_0()
        .text_color(tokens.chat().muted.opacity(0.7))
}

fn shell_exit_code(output: &str) -> Option<i32> {
    let mut start = output.len().saturating_sub(128);
    while !output.is_char_boundary(start) {
        start += 1;
    }
    let last = output[start..].lines().last()?.trim();
    last.strip_prefix("Command exited with code ")
        .or_else(|| last.strip_prefix("PowerShell exited with code "))?
        .parse()
        .ok()
}

fn tool_failure_label(title: &str, output: &str) -> String {
    if title == "Shell"
        && let Some(code) = shell_exit_code(output)
    {
        return format!("Failed · exit {code}");
    }
    "Failed".into()
}

const TOOL_FEEDBACK_DURATION: std::time::Duration = std::time::Duration::from_millis(160);

fn tool_feedback_motion(tool: &ChatTool, tokens: ThemeTokens, cx: &App) -> Option<impl IntoElement> {
    let start = tool.feedback_at?;
    if cx.reduce_motion() || start.elapsed() >= TOOL_FEEDBACK_DURATION {
        return None;
    }
    let color = match tool.state {
        ToolState::Completed => tokens.block_success,
        ToolState::Failed => tokens.block_failure,
        _ => tokens.chat().foreground,
    };
    Some(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let elapsed = start.elapsed();
                if elapsed < TOOL_FEEDBACK_DURATION {
                    let remaining = 1.0 - elapsed.as_secs_f32() / TOOL_FEEDBACK_DURATION.as_secs_f32();
                    window.paint_quad(gpui::fill(bounds, color.opacity(0.12 * remaining * remaining)));
                    window.request_animation_frame();
                }
            },
        )
        .absolute()
        .inset_0(),
    )
}

fn chat_tool_header(
    pane_id: usize,
    index: usize,
    tool: &ChatTool,
    tokens: ThemeTokens,
    host: &UiHost,
    cx: &App,
) -> impl IntoElement {
    let view = &tool.display.view;
    let running = tool.state == ToolState::Running;
    let failed = tool.state == ToolState::Failed;
    let match_count = (tool.state == ToolState::Completed)
        .then(|| grep_text_match_count(&tool.name, &tool.output))
        .flatten();
    let activity = ToolActivity::from_title(&view.title);
    let label = if activity == ToolActivity::Batch {
        let counts = chat_batch::counts(tool);
        if counts.is_empty() { "Batch".into() } else { counts.to_string() }
    } else if tool.name == "codemode" {
        "Codemode".into()
    } else {
        tool_activity_sentence(tool, match_count.is_none())
    };
    let tip = label.clone();
    let row = tool_activity_row(tokens)
        .id(SharedString::from(format!("tool-row-{pane_id}-{index}")))
        .debug_selector(move || format!("tool-row-{index}"))
        .tab_index(0)
        .role(gpui::Role::Button)
        .when_some(tool_feedback_motion(tool, tokens, cx), |row, feedback| {
            row.relative().child(feedback)
        })
        .hover(move |style| style.text_color(tokens.chat().foreground))
        .focus_visible(move |style| style.text_color(tokens.chat().foreground))
        .tooltip(move |window, cx| {
            gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        })
        .on_mouse_down(
            MouseButton::Left,
            host.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_chat_message_expanded(pane_id, index, cx);
            }),
        )
        .on_key_down(host.listener(move |this, event: &KeyDownEvent, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                this.toggle_chat_message_expanded(pane_id, index, cx);
            }
        }))
        .child(tool_activity_icon(activity.icon()))
        .child(if let Some(command) = &tool.display.shell_command {
            let (present, past) = activity.verbs();
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(
                    div()
                        .flex_shrink_0()
                        .child(if running { present } else { past }),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .px(px(4.0))
                        .rounded(px(4.0))
                        .bg(tokens.chat().inline_code)
                        .text_color(tokens.chat().foreground)
                        .font_family(MONO_FONT)
                        .text_size(px(12.0))
                        .child(
                            clip_tool_text(
                                first_line(
                                    &command
                                        [..command.floor_char_boundary(command.len().min(1200))],
                                ),
                                300,
                            )
                            .0,
                        ),
                )
        } else {
            tool_activity_file(
                pane_id,
                format!("tool-file-{pane_id}-{index}").into(),
                &view.title,
                &view.subtitle,
                running,
                tokens,
                host,
            )
            .unwrap_or_else(|| div().min_w_0().truncate().child(label))
        })
        .when_some(tool.codemode_report.as_ref(), |row, report| {
            let count = report.calls.len();
            row.child(div().flex_shrink_0().child(format!("· {count} {}", if count == 1 { "call" } else { "calls" })))
                .when_some(report.elapsed_ms, |row, ms| row.child(div().flex_shrink_0().child(codemode_time(ms))))
        })
        .when_some(tool.display.change_counts.filter(|_| tool.state == ToolState::Completed), |row, counts| {
            row.child(tool_edit_stat(counts, tokens))
        })
        .when(failed, |row| row.child(div().flex_shrink_0().text_color(tokens.block_failure)
            .child(format!("· {}", tool_failure_label(&view.title, &tool.output)))))
        .when(tool.state == ToolState::Unknown, |row| {
            row.child(div().flex_shrink_0().child("· No result"))
        })
        .when_some(
            tool.batch_result.as_ref().filter(|result| result.failed_count() > usize::from(failed)),
            |row, result| row.child(div().flex_shrink_0().text_color(tokens.block_failure)
                .child(format!("· {} failed", result.failed_count()))),
        )
        .when_some(
            tool.batch_result.as_ref().filter(|result| result.skipped_count() > 0),
            |row, result| row.child(div().flex_shrink_0().child(format!("· {} not run", result.skipped_count()))),
        )
        .when_some(match_count, |row, count| {
            row.child(div().flex_shrink_0().child(format!("· {}", grep_count_label(count))))
        })
        .when_some(running.then(|| chat_batch::running_count(tool)).flatten(), |row, count| {
            row.child(div().flex_shrink_0().child(format!("· {count} running")))
        })
        .when(!tool.web_sources.is_empty(), |row| {
            let mut avatars = div().flex().items_center().flex_shrink_0();
            for (index, source) in tool.web_sources.iter().take(3).enumerate() {
                let initial = source
                    .chars()
                    .next()
                    .unwrap_or('?')
                    .to_ascii_uppercase()
                    .to_string();
                let host = source.clone();
                let fallback_initial = initial.clone();
                let fallback = move || {
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.0))
                        .text_color(tokens.text_primary)
                        .child(fallback_initial.clone())
                        .into_any_element()
                };
                let loading = fallback.clone();
                avatars = avatars.child(
                    div()
                        .when(index > 0, |avatar| avatar.ml(px(-4.0)))
                        .size(px(16.0))
                        .rounded_full()
                        .border_1()
                        .border_color(tokens.border_subtle)
                        .bg(tokens.sidebar_item_hover)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.0))
                        .text_color(tokens.text_primary)
                        .overflow_hidden()
                        .child(
                            img(move |window: &mut Window, cx: &mut App| {
                                window.use_asset::<FaviconAsset>(&host, cx)
                            })
                            .size_full()
                            .with_loading(loading)
                            .with_fallback(fallback),
                        ),
                );
            }
            row.child(avatars)
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(tokens.text_muted)
                        .child(format!(
                            "{} {}",
                            tool.web_sources.len(),
                            if tool.web_sources.len() == 1 {
                                "site"
                            } else {
                                "sites"
                            }
                        )),
                )
        })
        .child(tool_activity_chevron(tool.expanded, tokens));

    row.into_any_element()
}
