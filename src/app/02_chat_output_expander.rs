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
            "Show full output ({} KiB hidden)",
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

fn chat_tool_output_block(
    id: SharedString,
    text: SharedString,
    full: SharedString,
    state: ToolState,
    shell: bool,
    tokens: ThemeTokens,
) -> Div {
    div()
        .group("chat-tool-result")
        .w_full()
        .min_w_0()
        .flex()
        .items_start()
        .gap(px(8.0))
        .when(shell, |output| {
            output
                .rounded(px(6.0))
                .border_1()
                .border_color(tokens.chat().border)
                .bg(tokens.chat().surface)
                .px(px(12.0))
                .py(px(8.0))
        })
        .when(!shell, |output| {
            output
                .border_l_1()
                .border_color(if state == ToolState::Failed {
                    tokens.block_failure.opacity(0.5)
                } else {
                    tokens.chat().border
                })
                .pl(px(12.0))
                .py(px(4.0))
        })
        .whitespace_normal()
        .font_family(MONO_FONT)
        .text_size(px(12.0))
        .line_height(relative(1.5))
        .text_color(if state == ToolState::Failed {
            tokens.block_failure
        } else {
            tokens.text_secondary
        })
        .child(div().flex_1().min_w_0().child(ToolPlainText {
            id: format!("{id}-text").into(),
            text,
        }))
        .child(
            div()
                .id(SharedString::from(format!("{id}-actions")))
                .flex_shrink_0()
                .opacity(0.0)
                .group_hover("chat-tool-result", |style| style.opacity(1.0))
                .in_focus(|style| style.opacity(1.0))
                .child(chat_copy_button(
                    format!("{id}-copy").into(),
                    full,
                    "Copy output".into(),
                    tokens,
                )),
        )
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

fn tool_input_change_counts(
    name: &str,
    title: &str,
    input: Option<&serde_json::Value>,
    input_bytes: usize,
) -> Option<(usize, usize)> {
    if input_bytes > TOOL_OUTPUT_PREVIEW_BYTES || !matches!(title, "Edit" | "Patch") {
        return None;
    }
    let diff = tool_content_body(name, input)?;
    if diff.len() > TOOL_OUTPUT_PREVIEW_BYTES {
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

fn codemode_call_rows(
    pane_id: usize,
    worker: bool,
    index: usize,
    calls: &[crate::agent_protocol::CodemodeCall],
    tool: &ChatTool,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Div {
    let prefix = if worker { "worker-" } else { "" };
    tool_activity_branch(tokens).ml(px(8.0)).flex().flex_col()
        .children(calls.iter().enumerate().map(|(child, call)| {
            let title = tool_title(&call.name);
            let activity = ToolActivity::from_title(&title);
            let target = call.target.as_deref().unwrap_or_default();
            let file = tool_activity_file(pane_id, || format!("{prefix}tool-file-{pane_id}-{index}-{child}").into(), &title, target, tokens, host);
            let action = codemode_call_label(call, &title);
            let label = tool_activity_label(action, call.query.as_deref(), target);
            let row = tool_activity_row(tokens)
                .cursor(CursorStyle::Arrow)
                .child(tool_activity_icon(activity.icon()))
                .child(tool_activity_title(action, &label, file.is_some()))
                .children(file)
                .children(codemode_call_status(call, tokens));
            let mut step = div().min_w_0();
            if call.detail().is_some() {
                let expanded = tool.expanded_calls.get(child).copied().unwrap_or(false);
                step = step.child(codemode_detail_button(
                    row,
                    ChatRowTarget { pane_id, worker },
                    index,
                    Some(child),
                    expanded,
                    tokens,
                    host,
                ));
                if expanded {
                    step = step.children(codemode_call_detail(pane_id, prefix, index, child, call, tokens));
                }
            } else {
                step = step.child(row);
            }
            step
        }))
}

fn codemode_detail_button(
    row: Div,
    target: ChatRowTarget,
    index: usize,
    child: Option<usize>,
    expanded: bool,
    tokens: ThemeTokens,
    host: &UiHost,
) -> impl IntoElement {
    let prefix = target.prefix();
    let pane_id = target.pane_id;
    let worker = target.worker;
    let selector = child.map_or_else(|| format!("script-output-{index}"), |child| format!("tool-detail-{index}-{child}"));
    row.id(SharedString::from(format!("{prefix}{pane_id}-{selector}")))
        .debug_selector(move || selector.clone())
        .cursor_pointer()
        .tab_index(0)
        .role(gpui::Role::Button)
        .aria_expanded(expanded)
        .on_mouse_down(MouseButton::Left, host.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.toggle_chat_tool_detail(pane_id, worker, index, child, cx);
        }))
        .on_key_down(host.listener(move |this, event: &KeyDownEvent, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                this.toggle_chat_tool_detail(pane_id, worker, index, child, cx);
            }
        }))
        .when(child.is_none() || expanded, |row| row.child(tool_activity_chevron(expanded, tokens)))
}

fn codemode_call_detail(pane_id: usize, prefix: &str, index: usize, child: usize, call: &crate::agent_protocol::CodemodeCall, tokens: ThemeTokens) -> Option<Div> {
    let text = SharedString::from(call.detail()?.to_owned());
    let state = if call.state == crate::agent_protocol::CodemodeCallState::Failed { ToolState::Failed } else { ToolState::Completed };
    Some(div().pl(px(24.0)).pb(px(6.0)).min_w_0()
        .debug_selector(move || format!("tool-detail-output-{index}-{child}"))
        .child(chat_tool_output_block(format!("{prefix}tool-detail-output-{pane_id}-{index}-{child}").into(), text.clone(), text, state, is_shell_tool(&call.name), tokens)))
}

fn codemode_call_label<'a>(call: &crate::agent_protocol::CodemodeCall, title: &'a str) -> &'a str {
    let running = call.state == crate::agent_protocol::CodemodeCallState::Running;
    let activity = ToolActivity::from_title(title);
    if matches!(call.state, crate::agent_protocol::CodemodeCallState::Failed | crate::agent_protocol::CodemodeCallState::Cancelled)
        || activity == ToolActivity::Other
    {
        return tool_display_title(title);
    }
    activity.action(running, call.query.is_some())
}

fn codemode_call_status(call: &crate::agent_protocol::CodemodeCall, tokens: ThemeTokens) -> Option<Div> {
    use crate::agent_protocol::CodemodeCallState;
    let (status, color) = match call.state {
        CodemodeCallState::Failed => ("Failed", tokens.block_failure),
        CodemodeCallState::Cancelled => ("Cancelled", tokens.chat().muted),
        _ => return None,
    };
    Some(div().flex_shrink_0().text_color(color).child(status))
}

fn chat_tool_content(
    pane_id: usize,
    prefix: &str,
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

    if tool.output.is_empty() {
        let (notice, color) = match tool.state {
            ToolState::Running => ("Waiting for output…", tokens.text_muted),
            ToolState::Completed => ("No output", tokens.text_muted),
            ToolState::Failed => ("Tool execution failed.", tokens.block_failure),
            ToolState::Unknown => ("Execution ended without a result.", tokens.text_muted),
        };
        return body.child(div().text_size(px(12.0)).text_color(color).child(notice));
    }

    let display = if tool.show_full { tool.output.clone() } else { tool.preview.clone() };
    body.debug_selector(move || format!("tool-output-{index}"))
        .child(chat_tool_output_block(
            format!("{prefix}tool-output-{pane_id}-{index}").into(),
            display,
            tool.output.clone(),
            tool.state,
            is_shell_tool(&tool.name),
            tokens,
        ))
        .when(tool.preview_truncated, |body| {
            body.child(chat_output_expander(
                format!("{prefix}tool-body-more-{pane_id}-{index}").into(),
                tool.output.len().saturating_sub(tool.preview.len()),
                tool.show_full,
                tokens,
                on_show_more,
            ))
        })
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
        let surface = self.tokens.window_bg.blend(self.tokens.pane_bg);
        let dark_surface = crate::theme::luminance(surface) <= 0.179;
        if let Some(Ok(favicon)) = window.use_asset::<ProjectFaviconAsset>(&root, cx) {
            return frame
                .when(favicon.needs_backdrop(dark_surface), |frame| {
                    frame
                        .bg(self
                            .tokens
                            .pane_bg
                            .blend(crate::theme::on_color(surface).opacity(0.85)))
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
            l: if dark_surface { 0.74 } else { 0.30 },
            a: 1.0,
        };
        if self.grayscale {
            accent.s = 0.0;
        }
        let background = surface.blend(accent.opacity(0.19));
        frame
            .flex()
            .items_center()
            .justify_center()
            .bg(background)
            .text_size(self.size * 0.49)
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(crate::theme::readable(accent, background))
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
    Delete,
    Move,
    Plan,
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
            "Todos" | "Update_steps" | "Update_plan" => Self::Plan,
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
            Self::Search | Self::WebSearch => IconName::Search,
            Self::Fetch | Self::Browse => IconName::Globe,
            Self::Shell => IconName::SquareTerminal,
            Self::Edit => IconName::Replace,
            Self::Write => IconName::File,
            Self::Delete => IconName::Delete,
            Self::Move => IconName::ArrowRight,
            Self::Plan => IconName::Check,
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
            Self::Delete => ("Deleting", "Deleted"),
            Self::Move => ("Moving", "Moved"),
            Self::Plan => ("Planning", "Updated"),
            Self::Agent => ("Delegating", "Delegated"),
            Self::Batch | Self::Other => ("Running", "Ran"),
        }
    }

    fn action(self, running: bool, has_query: bool) -> &'static str {
        match (self, running, has_query) {
            (Self::Search, false, true) => "Searched for",
            (Self::Search, true, true) => "Searching for",
            (Self::WebSearch, false, true) => "Searched the web for",
            (Self::WebSearch, true, true) => "Searching the web for",
            _ if running => self.verbs().0,
            _ => self.verbs().1,
        }
    }

    fn summary(self, count: usize) -> String {
        let unit = match self {
            Self::Read | Self::Edit | Self::Write | Self::Delete | Self::Move => "file",
            Self::Plan => "plan",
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

fn tool_display_title(title: &str) -> &str {
    if title == "rg" { "Grep" } else { title }
}

fn tool_activity_title(action: &str, label: &SharedString, linked: bool) -> Div {
    let text = if linked { SharedString::from(action.to_owned()) } else { label.clone() };
    div().min_w_0().truncate().child(text)
}

fn tool_activity_label(action: &str, query: Option<&str>, target: &str) -> SharedString {
    let mut label = action.to_owned();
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
    label.into()
}

fn tool_activity_sentence(tool: &ChatTool) -> SharedString {
    let view = &tool.display.view;
    let activity = tool.display.activity();
    let action = activity.action(tool.state == ToolState::Running, view.query.is_some());
    let named = activity == ToolActivity::Other || tool.display.acp_kind.is_some();
    let title = named.then(|| format!("{action} {}", view.title));
    tool_activity_label(title.as_deref().unwrap_or(action), view.query.as_deref(), &view.subtitle)
}

fn tool_activity_file(
    pane_id: usize,
    id: impl FnOnce() -> SharedString,
    title: &str,
    target: &str,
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
    let id = id();
    let path = PathBuf::from(target);
    let key_path = path.clone();
    Some(div().min_w_0().child(
        div()
            .id(id.clone())
            .debug_selector(move || id.to_string())
            .tab_index(0)
            .role(gpui::Role::Link)
            .aria_label(format!("Open {target}"))
            .min_w_0()
            .truncate()
            .underline()
            .text_color(tokens.chat().muted)
            .hover(move |style| style.text_color(tokens.chat().foreground))
            .focus_visible(move |style| style.text_color(tokens.chat().foreground))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(host.listener(move |this, _, window, cx| {
                open_tool_activity_file(this, pane_id, &path, window, cx);
            }))
            .on_key_down(host.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    open_tool_activity_file(this, pane_id, &key_path, window, cx);
                }
            }))
            .child(file_name(target).to_owned()),
    ))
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
    summarize_tool_kinds(titles.into_iter().map(ToolActivity::from_title))
}

fn summarize_tool_kinds(activities: impl Iterator<Item = ToolActivity>) -> (gpui_component::IconName, String) {
    use gpui_component::IconName;
    let mut kinds = Vec::<(ToolActivity, usize)>::new();
    for kind in activities {
        if let Some((_, count)) = kinds.iter_mut().find(|(existing, _)| *existing == kind) {
            *count += 1;
        } else {
            kinds.push((kind, 1));
        }
    }
    if kinds.iter().all(|(kind, _)| matches!(kind, ToolActivity::Read | ToolActivity::Search | ToolActivity::WebSearch)) {
        let has = |kind| kinds.iter().any(|(found, _)| *found == kind);
        let read = has(ToolActivity::Read);
        let search = has(ToolActivity::Search);
        let web = has(ToolActivity::WebSearch);
        let label = match (read, search, web) {
            (true, _, true) => "Read files, searched the web",
            (true, true, false) => "Read and searched files",
            (true, false, false) => "Read files",
            (false, true, true) => "Searched files and the web",
            (false, false, true) => "Searched the web",
            (false, true, false) => "Searched files",
            (false, false, false) => "Reasoning",
        };
        let icon = if web || search { IconName::Search } else if read { IconName::BookOpen } else { IconName::Asterisk };
        return (icon, label.into());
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
        _ => IconName::Settings2,
    };
    (icon, label)
}

fn tool_activity_branch(tokens: ThemeTokens) -> Div {
    div().min_w_0().border_l_1().border_color(tokens.chat().border).pl(px(15.0))
}

fn tool_activity_row(tokens: ThemeTokens) -> Div {
    div()
        .w_full()
        .min_w_0()
        .h(px(33.0))
        .flex()
        .overflow_hidden()
        .items_center()
        .gap(px(6.0))
        .text_size(agent_appearance::FONT_SIZE)
        .text_color(tokens.chat().muted)
        .cursor_pointer()
}

fn tool_activity_icon(icon: gpui_component::IconName) -> Div {
    use gpui_component::{Icon, IconName};
    let icon = match icon {
        IconName::Search => Icon::default().path("icons/chat-search.svg"),
        IconName::BookOpen => Icon::default().path("icons/chat-read.svg"),
        IconName::Replace => Icon::default().path("icons/pencil.svg"),
        IconName::File => Icon::default().path("icons/file-plus.svg"),
        IconName::Check => Icon::default().path("icons/list-checks.svg"),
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
        .text_color(tokens.chat().muted)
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

fn chat_tool_failure(tool: &ChatTool) -> String {
    if let Some(shell) = tool.shell {
        if shell.cancelled { return "Cancelled".into(); }
        if shell.timed_out { return "Timed out".into(); }
        if let Some(code) = shell.exit_code { return format!("Failed · exit {code}"); }
    }
    tool_failure_label(&tool.display.view.title, &tool.output)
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

#[derive(IntoElement)]
struct ToolTitleFeedback {
    title: Div,
    started: std::time::Instant,
    foreground: gpui::Hsla,
    accent: gpui::Hsla,
}

impl gpui::RenderOnce for ToolTitleFeedback {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let elapsed = self.started.elapsed();
        if cx.reduce_motion() || elapsed >= TOOL_FEEDBACK_DURATION {
            return self.title;
        }
        let remaining = 1.0 - elapsed.as_secs_f32() / TOOL_FEEDBACK_DURATION.as_secs_f32();
        window.request_animation_frame();
        self.title
            .text_color(self.foreground.blend(self.accent.opacity(remaining * remaining)))
    }
}

fn chat_tool_header(
    pane_id: usize,
    worker: bool,
    index: usize,
    tool: &ChatTool,
    tokens: ThemeTokens,
    host: &UiHost,
) -> impl IntoElement {
    let prefix = if worker { "worker-" } else { "" };
    let view = &tool.display.view;
    let running = tool.state == ToolState::Running;
    let failed = tool.state == ToolState::Failed;
    let match_count = (tool.state == ToolState::Completed)
        .then(|| grep_text_match_count(&tool.name, &tool.output))
        .flatten();
    let calls = tool.codemode_report.as_ref().map_or(&[][..], |report| report.calls.as_slice());
    let single = if let [call] = calls { Some(call) } else { None };
    let call_title = single.map(|call| tool_title(&call.name));
    let activity = call_title.as_deref().map_or_else(|| tool.display.activity(), ToolActivity::from_title);
    let summary = (calls.len() > 1).then(|| {
        let mut completed = calls.iter().filter(|call| call.state == crate::agent_protocol::CodemodeCallState::Completed)
            .map(|call| ToolActivity::from_title(&tool_title(&call.name))).peekable();
        if completed.peek().is_some() {
            summarize_tool_kinds(completed)
        } else {
            (ToolActivity::Other.icon(), "Tool activity".into())
        }
    });
    let expanded = tool.expanded;
    let query = single.and_then(|call| call.query.as_deref()).or(view.query.as_deref());
    let (icon, label) = if let Some((icon, label)) = &summary {
        (icon.clone(), label.as_str())
    } else if let Some((call, title)) = single.zip(call_title.as_deref()) {
        (activity.icon(), codemode_call_label(call, title))
    } else if matches!(activity, ToolActivity::Batch | ToolActivity::Other | ToolActivity::Agent)
        || tool.display.acp_kind.is_some() || failed || tool.state == ToolState::Unknown
    {
        (activity.icon(), tool_display_title(&view.title))
    } else {
        (activity.icon(), activity.action(running, query.is_some()))
    };
    let failed_calls = calls.iter().filter(|call| call.state == crate::agent_protocol::CodemodeCallState::Failed).count();
    let batch_summary = (activity == ToolActivity::Batch).then(|| chat_batch::counts(tool));
    let (label, target) = match batch_summary.as_deref() {
        Some(summary) if !summary.is_empty() && !running => (summary, ""),
        Some(_) if running => ("Running tools", ""),
        _ => (label, single.and_then(|call| call.target.as_deref()).unwrap_or(&view.subtitle)),
    };
    let file = tool_activity_file(pane_id, || format!("{prefix}tool-file-{pane_id}-{index}").into(),
        call_title.as_deref().unwrap_or(&view.title), target, tokens, host);
    let tip = tool_activity_label(label, query, target);
    let title = tool_activity_title(label, &tip, file.is_some())
        .debug_selector(move || format!("tool-label-{index}"));
    let title = match tool
        .feedback_at
        .filter(|start| start.elapsed() < TOOL_FEEDBACK_DURATION)
    {
        Some(started) => ToolTitleFeedback {
            title,
            started,
            foreground: tokens.chat().muted,
            accent: match tool.state {
                ToolState::Completed => tokens.block_success,
                ToolState::Failed => tokens.block_failure,
                _ => tokens.ring,
            },
        }
        .into_any_element(),
        None => title.into_any_element(),
    };
    let row = tool_activity_row(tokens)
        .id(SharedString::from(format!("{prefix}tool-row-{pane_id}-{index}")))
        .debug_selector(move || format!("tool-row-{index}"))
        .tab_index(0)
        .role(gpui::Role::Button)
        .aria_expanded(expanded)
        .hover(move |style| style.text_color(tokens.chat().foreground))
        .focus_visible(move |style| style.text_color(tokens.chat().foreground))
        .tooltip(move |window, cx| {
            gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        })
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
        .child(tool_activity_icon(icon).when(failed || failed_calls > 0, |icon| icon.text_color(tokens.block_failure)))
        .child(title)
        .children(file)
        .children(single.and_then(|call| codemode_call_status(call, tokens)))
        .when(running && (tool.display.acp_kind.is_some() || activity == ToolActivity::Other), |row| {
            row.child(div().flex_shrink_0().child("Running…"))
        })
        .when_some(tool.display.change_counts.filter(|_| tool.state == ToolState::Completed), |row, counts| {
            row.child(tool_edit_stat(counts, tokens))
        })
        .when(calls.len() > 1 && failed_calls > 0, |row| row.child(div().flex_shrink_0().text_color(tokens.block_failure)
            .child(format!("· {failed_calls} failed"))))
        .when(failed && failed_calls == 0, |row| row.child(div().flex_shrink_0().text_color(tokens.block_failure)
            .child(format!("· {}", chat_tool_failure(tool)))))
        .when_some(tool.shell.and_then(|shell| shell.duration_ms), |row, ms| {
            let duration = if ms < 1000 { format!("{ms}ms") } else { format!("{:.1}s", ms as f64 / 1000.0) };
            row.child(div().flex_shrink_0().child(format!("· {duration}")))
        })
        .when(tool.shell.is_some_and(|shell| shell.truncated), |row| {
            row.child(div().flex_shrink_0().child("· Output truncated"))
        })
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
        .when(expanded || summary.is_some() || batch_summary.is_some(), |row| {
            row.child(tool_activity_chevron(expanded, tokens))
        });

    row.into_any_element()
}
