use theme::{PaletteScheme, ThemePreference, ThemeTokens};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ActiveView {
    #[default]
    Workspace,
    Settings,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SettingsSection {
    #[default]
    Appearance,
    Wallpapers,
    WallpaperOptions,
    Colors,
    Sidebar,
    Restore,
    Archive,
    Storage,
    Browser,
    Skills,
    Acp,
    Updates,
    Shortcuts,
    Voice,
}

use assets::{CombinedAssets, MONO_FONT, load_embedded_fonts, sync_component_fonts};
use status::{SessionStatus, StatusInput};
pub const APP_ICON_PNG: &[u8] = include_bytes!("../../assets/icons/shob.png");
const COMPACT_WINDOW_WIDTH: Pixels = px(768.0);
pub const SIDEBAR_WIDTH: Pixels = px(256.0);
pub const SIDEBAR_MIN_WIDTH: Pixels = px(208.0);
const SIDEBAR_MAIN_MIN_WIDTH: Pixels = px(640.0);
const SIDEBAR_RESIZE_HANDLE_WIDTH: Pixels = px(8.0);
const CONVERSATION_SPLIT_HANDLE_WIDTH: Pixels = px(8.0);
const CONVERSATION_SPLIT_CHAT_MIN_WIDTH: Pixels = px(280.0);
const CONVERSATION_SPLIT_SURFACE_MIN_WIDTH: Pixels = px(180.0);
const SIDEBAR_CHROME_HEIGHT: Pixels = px(52.0);
const SIDEBAR_THREAD_CARD_HEIGHT: Pixels = px(78.0);
const SIDEBAR_THREAD_SLIM_HEIGHT: Pixels = px(36.0);
const SIDEBAR_ACTIVE_INITIAL_COUNT: usize = 5;
const SIDEBAR_SETTLED_INITIAL_COUNT: usize = 10;
const SIDEBAR_SETTLED_PAGE_COUNT: usize = 25;
const SIDEBAR_SNOOZE_MS: u64 = 24 * 60 * 60 * 1000;

/// A compact chevron wave, based on the Drive loader in the supplied design.
fn sidebar_loader(phase: f32, color: Hsla) -> Div {
    let mut grid = div().size(px(16.0)).flex().flex_col().gap(px(1.5));
    for row_index in 0i32..3 {
        let mut row = div().flex().gap(px(1.5));
        for column in 0i32..3 {
            let delay = (column + (row_index - 1).abs()) as f32 * 90.0 / 650.0;
            let cycle = (phase - delay).rem_euclid(1.0);
            let pulse = (std::f32::consts::PI * cycle).sin().powi(4);
            let opacity = 0.15 + 0.85 * pulse;
            row = row.child(
                div()
                    .size(px(4.0))
                    .rounded(px(1.0))
                    .bg(color)
                    .opacity(opacity),
            );
        }
        grid = grid.child(row);
    }
    grid
}

struct AgentActivityLoader(Hsla);

impl Render for AgentActivityLoader {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        use gpui::{Animation, AnimationExt};

        let color = self.0;
        sidebar_loader(0.0, color).with_animation(
            "agent-loader-wave",
            Animation::new(std::time::Duration::from_millis(650))
                .repeat_synced()
                .with_max_fps(15.0),
            move |_, phase| sidebar_loader(phase, color),
        )
    }
}

fn animated_agent_loader(
    id: impl Into<ElementId>,
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let loader = window.use_keyed_state(id, cx, |_, _| AgentActivityLoader(color));
    if loader.read(cx).0 != color {
        loader.update(cx, |loader, cx| {
            loader.0 = color;
            cx.notify();
        });
    }
    // Animation ticks invalidate the loader view, not its surrounding chat or drawer.
    loader.cached(StyleRefinement::default().size(px(16.0)).flex_shrink_0())
}

#[cfg(unix)]
static STATUS_BUS: std::sync::LazyLock<Option<status_bus::BusIdentity>> =
    std::sync::LazyLock::new(|| status_bus::start().ok());
#[cfg(unix)]
static LAST_STATUS_SNAPSHOT_MS: AtomicU64 = AtomicU64::new(0);

#[cfg(unix)]
fn status_snapshot_due() -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let previous = LAST_STATUS_SNAPSHOT_MS.load(Ordering::Relaxed);
    now.saturating_sub(previous) >= 1000
        && LAST_STATUS_SNAPSHOT_MS
            .compare_exchange(previous, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
}

/// Access to the owning app entity from a render closure that only receives a
/// plain `&mut App` (for example a virtualized list item).
#[derive(Clone)]
pub(crate) struct UiHost {
    app: gpui::WeakEntity<AppState>,
}

impl UiHost {
    pub(crate) fn new(app: gpui::WeakEntity<AppState>) -> Self {
        Self { app }
    }

    pub(crate) fn listener<E: ?Sized + 'static>(
        &self,
        handler: impl Fn(&mut AppState, &E, &mut Window, &mut gpui::Context<AppState>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let app = self.app.clone();
        move |event, window, cx| {
            let _ = app.update(cx, |this, cx| handler(this, event, window, cx));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum ChatRole {
    User,
    Assistant,
    Thinking,
    Status,
    Tool,
    Error,
    Plan,
}

#[derive(Clone)]
struct ChatMessage {
    role: ChatRole,
    notice: Option<runtime_ui::Notice>,
    text: String,
    // Most history rows have neither a tool nor a live stream.
    tool: Option<Box<ChatTool>>,
    plan_id: Option<String>,
    expanded: bool,
    /// Settled blocks retain their render cache as the unfinished tail changes.
    streaming: bool,
    /// The unfinished suffix is published when visible, or caught up before a destination redraw.
    stream: Option<Box<StreamView>>,
    /// Shared, immutable completed document (also used by replayed messages).
    markdown: std::sync::OnceLock<MarkdownBlocks>,
    thought_heading: std::sync::OnceLock<Arc<thought_heading::ThoughtHeading>>,
    literal: std::sync::OnceLock<SharedString>,
    /// Metadata-only turn identity for opt-in paint timings.
    turn: Option<(u64, std::time::Instant)>,
    source_timestamp: Option<u64>,
    worked_ms: Option<u64>,
    cost: Option<f64>,
    worked_report: Option<SharedString>,
    worked_end: usize,
    worked_answer: Option<usize>,
}

#[derive(Clone)]
struct StreamView {
    settled: MarkdownBlocks,
    tail: SharedString,
    plain_tail: bool,
    artifact_pending: bool,
    fence: Option<StreamFence>,
    code_tail: Option<StreamingCodeFragment>,
    shown: usize,
}

const STREAM_LIVE_BYTES: usize = 8 * 1024;
const STREAM_CODE_BATCH_BYTES: usize = 32 * 1024;
const STREAM_CODE_CHUNK_BYTES: usize = 1024;
const STREAM_CODE_CHUNK_LINES: usize = 16;

#[derive(Clone)]
struct StreamFence {
    marker: u8,
    length: usize,
    code: StreamingCode,
    first: bool,
}

impl StreamFence {
    fn open(line: &str, marker: u8, length: usize) -> Option<Self> {
        if marker == b'$' || !line.ends_with('\n') {
            return None;
        }
        let language = line[length..]
            .split_ascii_whitespace()
            .next()
            .unwrap_or_default();
        if stream_artifact::is_artifact_language(language)
            || !language
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_+.#-".contains(&b))
        {
            return None;
        }
        Some(Self {
            marker,
            length,
            code: StreamingCode::new((!language.is_empty()).then(|| language.into())),
            first: true,
        })
    }

    /// Keep the final content line mutable so closing the fence does not add
    /// an empty row or require revisiting the last settled fragment.
    fn advance(&mut self, text: &str, blocks: &MarkdownBlocks, at_end: bool) -> bool {
        let mut end = 0;
        let mut chunk = 0;
        let mut lines = 0;
        for line in text.split_inclusive('\n') {
            if !at_end && !line.ends_with('\n') {
                break;
            }
            let start = end;
            end += line.len();
            let trimmed = line.trim_start_matches(' ');
            if self.closes(line, trimmed) {
                self.settle(&text[chunk..start], true, blocks);
                blocks.push_fence_delimiter(line.into());
                return true;
            }
            if start > chunk
                && (lines == STREAM_CODE_CHUNK_LINES
                    || start - chunk >= STREAM_CODE_CHUNK_BYTES
                    || end - chunk > STREAM_LIVE_BYTES)
            {
                self.settle(&text[chunk..start], false, blocks);
                chunk = start;
                lines = 0;
            }
            if line.len() > STREAM_LIVE_BYTES {
                break;
            }
            lines += 1;
        }
        false
    }

    fn closes(&self, line: &str, trimmed: &str) -> bool {
        line.len() - trimmed.len() <= 3 && fence_close(trimmed, self.marker, self.length)
    }

    fn preview(&self, raw: &SharedString) -> StreamingCodeFragment {
        let start = raw.rfind('\n').map_or(0, |at| at + 1);
        let last = &raw[start..];
        let body = if self.closes(last, last.trim_start_matches(' ')) {
            raw[..start].into()
        } else {
            raw.clone()
        };
        self.code.preview(body, self.first)
    }

    fn settle(&mut self, text: &str, last: bool, blocks: &MarkdownBlocks) {
        blocks.push_code(self.code.settle(text.into(), self.first, last));
        self.first = false;
    }
}

const MAX_CHAT_TOOL_DETAILS: usize = if crate::agent_protocol::MAX_BATCH_CALLS > crate::agent_protocol::MAX_CODEMODE_CALLS {
    crate::agent_protocol::MAX_BATCH_CALLS
} else {
    crate::agent_protocol::MAX_CODEMODE_CALLS
};

impl ChatTool {
    fn auto_expand(&mut self, expanded: bool) {
        if !self.expansion_overridden {
            self.expanded = expanded;
        }
    }

    fn visible_diff(&self) -> Option<&Arc<chat_diff::Preview>> {
        match self.state {
            ToolState::Running | ToolState::Completed => self.display.diff.as_ref(),
            ToolState::Failed | ToolState::Unknown => None,
        }
    }

    fn is_worker_tool(&self) -> bool {
        !self.workers.is_empty() || is_agent_tool(&self.name) || self.name.eq_ignore_ascii_case("wait")
    }

    fn groups_with_activity(&self) -> bool {
        !self.is_worker_tool() && !self.drafting && self.name != "codemode" && !chat_batch::is_batch(&self.name)
            && self.images.is_empty() && self.structured.is_none() && self.diagnostics.is_empty()
            && !tool_file_activity::is_glob(&self.name) && self.lsp_report.is_none()
    }
}

#[derive(Clone)]
struct ChatTool {
    execution: tool_execution::Cache,
    tests: Option<(usize, usize, usize)>,
    file_matches: Option<Arc<tool_file_activity::FileMatches>>,
    lsp_report: Option<Arc<tool_lsp::Report>>,
    diagnostics: Arc<[tool_rich::Diagnostics]>,
    structured: Option<Arc<tool_rich::Structured>>,
    images: Arc<[std::sync::Weak<String>]>,
    shell: Option<agent_bridge::ShellOutcome>,
    workers: Vec<subagent_chat::Worker>,
    acp_child: Option<Box<acp_child::Child>>,
    worker_position: Option<(u32, usize)>,
    web_sources: Vec<String>,
    id: Option<String>,
    name: String,
    /// Shared so a frame can hand it to a card or a copy closure without
    /// copying a potentially megabyte-sized tool result.
    output: SharedString,
    /// Bounded view of `output`, computed when the output arrives. Rendering
    /// never scans or copies the full result unless the reader expands it.
    preview: SharedString,
    preview_truncated: bool,
    batch_result: Option<Arc<chat_batch::BatchResult>>,
    codemode_report: Option<Arc<crate::agent_protocol::CodemodeReport>>,
    state: ToolState,
    feedback_at: Option<std::time::Instant>,
    expanded_calls: [bool; MAX_CHAT_TOOL_DETAILS],
    expanded_output: bool,
    expanded: bool,
    expansion_overridden: bool,
    drafting: bool,
    /// Argument and output derivatives computed once when the tool starts.
    /// Rendering must not re-parse JSON or re-serialize arguments per frame.
    display: ToolDisplay,
    /// Oversized output is shown as a bounded preview until the reader expands
    /// it. Copy actions always use the complete received output.
    show_full: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum ToolState {
    Running,
    Completed,
    Failed,
    Unknown,
}
impl ChatMessage {
    fn set_user_expanded(&mut self, opened: bool) {
        if let Some(tool) = &mut self.tool {
            if tool_file_activity::is_glob(&tool.name) || agent_bridge::is_diff_tool(&tool.name) {
                tool.expansion_overridden = true;
            }
            tool.expanded = opened;
        } else {
            self.expanded = opened;
        }
    }

    fn toggle_user_expanded(&mut self) -> bool {
        let opened = !self.tool.as_ref().map_or(self.expanded, |tool| tool.expanded);
        self.set_user_expanded(opened);
        opened
    }

    fn new(role: ChatRole, text: String) -> Self {
        let text = if role == ChatRole::Error {
            agent_appearance::provider_error_message(&text).unwrap_or(text)
        } else {
            text
        };
        Self {
            role,
            notice: None,
            text,
            tool: None,
            plan_id: None,
            expanded: !matches!(role, ChatRole::Thinking | ChatRole::User),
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
        }
    }

    fn thought_heading(&self) -> Arc<thought_heading::ThoughtHeading> {
        let parse = || Arc::new(thought_heading::ThoughtHeading::parse(&self.text));
        if self.streaming {
            parse()
        } else {
            self.thought_heading.get_or_init(parse).clone()
        }
    }

    fn markdown(&self) -> MarkdownBlocks {
        self.markdown
            .get_or_init(|| {
                let document = MarkdownBlocks::default();
                document.finish(SharedString::from(self.text.as_str()));
                document
            })
            .clone()
    }
}

fn fence_open(line: &str) -> Option<(u8, usize)> {
    let line = line.trim_end_matches(['\r', '\n']);
    let marker = *line.as_bytes().first()?;
    if !matches!(marker, b'`' | b'~' | b'$') {
        return None;
    }
    let len = line.bytes().take_while(|b| *b == marker).count();
    if marker == b'$' {
        return (len >= 2 && line[len..].trim().is_empty()).then_some((marker, len));
    }
    if len < 3 {
        return None;
    }
    if marker == b'`' && line[len..].contains('`') {
        return None;
    }
    Some((marker, len))
}

fn fence_close(line: &str, marker: u8, len: usize) -> bool {
    let line = line.trim_end_matches([' ', '\t', '\r', '\n']);
    let count = line.bytes().take_while(|b| *b == marker).count();
    count >= len && count == line.len()
}

fn list_marker_len(line: &str) -> Option<usize> {
    let bytes = line.trim_end_matches(['\r', '\n']).as_bytes();
    let separator = |at| matches!(bytes.get(at), Some(b' ' | b'\t'));
    match bytes.first()? {
        b'-' | b'*' | b'+' if separator(1) => Some(1),
        b'0'..=b'9' => {
            let mut digits = 0;
            while bytes.get(digits).is_some_and(u8::is_ascii_digit) {
                digits += 1;
            }
            if (1..=9).contains(&digits)
                && matches!(bytes.get(digits), Some(b'.') | Some(b')'))
                && separator(digits + 1)
            {
                Some(digits + 1)
            } else {
                None
            }
        }
        _ => None,
    }
}

#[cfg(test)]
fn split_streaming_markdown(text: &str) -> (&str, &str) {
    let (at, _) = scan_streaming_markdown(text, false);
    (&text[..at], &text[at..])
}

/// Lists and multiline HTML can retain context across a blank line. Leave
/// those in the generic tail instead of detaching a nested fence.
fn scan_streaming_markdown(text: &str, stream_code: bool) -> (usize, Option<(usize, StreamFence)>) {
    let mut fence: Option<(u8, usize)> = None;
    let mut boundary: Option<usize> = None;
    let mut last_blank: Option<usize> = None;
    let mut offset = 0usize;
    let mut html_line = false;
    let mut list = false;
    let mut list_blank = None;
    let mut block_end = None;

    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();

        let trimmed = line.trim_start_matches(' ');
        let indent = line.len() - trimmed.len();
        let blank = line.ends_with('\n') && line.trim_matches([' ', '\t', '\r', '\n']).is_empty();

        if let Some((marker, len)) = fence {
            if line.ends_with('\n') && indent <= 3 && fence_close(trimmed, marker, len) {
                fence = None;
                boundary = Some(offset);
                last_blank = None;
            }
            continue;
        }

        if let Some(end) = block_end {
            if trimmed.trim_end() == end && line.ends_with('\n') {
                block_end = None;
                boundary = Some(offset);
                last_blank = None;
            }
            continue;
        }

        if list {
            if blank {
                list_blank.get_or_insert(start);
                continue;
            }
            if indent > 0 || line.starts_with('\t') || list_marker_len(trimmed).is_some() {
                list_blank = None;
                continue;
            }
            let Some(blank_at) = list_blank.filter(|_| line.ends_with('\n')) else { continue };
            list = false;
            list_blank = None;
            last_blank = Some(blank_at);
            boundary = last_blank;
        }

        if indent == 0 && let Some(end) = match trimmed.trim_end() {
            "<details>" | "<details open>" => Some("</details>"),
            "\\[" => Some("\\]"),
            _ => None,
        } {
            block_end = Some(end);
            continue;
        }

        if indent <= 3
            && let Some(opened) = fence_open(trimmed)
        {
            if stream_code && !html_line && indent == 0
                && let Some(code) = StreamFence::open(line, opened.0, opened.1)
            {
                return (start, Some((line.len(), code)));
            }
            boundary = last_blank.or(boundary);
            fence = Some(opened);
            continue;
        }

        if blank {
            html_line = false;
            last_blank = Some(start);
            boundary = Some(start);
            continue;
        }

        if indent <= 3 {
            if list_marker_len(trimmed).is_some() {
                list = true;
                continue;
            }
            if trimmed.starts_with('<') {
                html_line = true;
                if ["<pre", "<script", "<style", "<textarea", "<!", "<?"]
                    .iter()
                    .any(|prefix| {
                        trimmed.get(..prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(prefix))
                    })
                {
                    break;
                }
            }
        }
        boundary = last_blank.or(boundary);
    }

    let at = boundary.unwrap_or(0);
    let suffix = &text[at..];
    (text.len() - suffix.trim_start_matches(['\r', '\n']).len(), None)
}

/// Unicode-safe clipping: never slices through a multi-byte character.
fn clip_tool_text(text: &str, limit: usize) -> (String, bool) {
    let mut chars = text.chars();
    let mut shown: String = chars.by_ref().take(limit).collect();
    let truncated = chars.next().is_some();
    if truncated {
        shown.push('…');
    }
    (shown, truncated)
}

enum ChatMarkdown {
    Text(SharedString),
    Blocks(MarkdownBlocks),
    Stream {
        blocks: MarkdownBlocks,
        tail: SharedString,
        literal: bool,
        code_tail: Option<StreamingCodeFragment>,
    },
}

impl From<SharedString> for ChatMarkdown {
    fn from(text: SharedString) -> Self {
        Self::Text(text)
    }
}
impl From<String> for ChatMarkdown {
    fn from(text: String) -> Self {
        Self::Text(text.into())
    }
}
impl From<MarkdownBlocks> for ChatMarkdown {
    fn from(blocks: MarkdownBlocks) -> Self {
        Self::Blocks(blocks)
    }
}
impl From<&StreamView> for ChatMarkdown {
    fn from(view: &StreamView) -> Self {
        Self::Stream {
            blocks: view.settled.clone(),
            tail: view.tail.clone(),
            literal: view.plain_tail,
            code_tail: view.code_tail.clone(),
        }
    }
}

struct ChatRenderContext<'a> {
    tokens: ThemeTokens,
    window: &'a mut Window,
    cx: &'a mut App,
    measurement_ready: Option<&'a ChatRowMeasurement<'a>>,
    markdown: Option<&'a gpui_component::text::AgentMarkdownContext>,
}

struct ChatRowMeasurement<'a> {
    ready: std::cell::Cell<bool>,
    list_row: Option<(&'a TranscriptListState, usize, bool)>,
}

#[derive(Clone, Copy)]
pub(crate) struct ChatRowTarget {
    pub pane_id: usize,
    pub worker: bool,
}

impl ChatRowTarget {
    pub fn prefix(self) -> &'static str {
        if self.worker { "worker-" } else { "" }
    }
}

struct ChatMessageOptions<'a> {
    native: bool,
    latest_prompt: bool,
    pane_id: usize,
    conversation: &'a str,
    index: usize,
    running: bool,
    copy_range: Option<(usize, usize)>,
}

fn chat_markdown(
    id: SharedString,
    text: impl Into<ChatMarkdown>,
    paragraph_gap: Rems,
    color: Hsla,
    render: ChatRenderContext<'_>,
) -> TextView {
    chat_markdown_view(id, text, paragraph_gap, color, render, false)
}

fn chat_markdown_view(
    id: SharedString,
    text: impl Into<ChatMarkdown>,
    paragraph_gap: Rems,
    color: Hsla,
    render: ChatRenderContext<'_>,
    artifacts: bool,
) -> TextView {
    let ChatRenderContext {
        tokens,
        window,
        cx,
        measurement_ready,
        markdown,
    } = render;
    let mut style = tokens.chat().markdown(false, cx)
        .paragraph_gap(paragraph_gap)
        .agent_context(markdown);
    if artifacts {
        style.fenced_block = Some(stream_artifact::parse);
        style.media = Some(stream_artifact::media::parse);
    }
    let view = match text.into() {
        ChatMarkdown::Text(text) => TextView::markdown(id, text, window, cx),
        ChatMarkdown::Blocks(blocks) => TextView::markdown_blocks(id, blocks, window, cx),
        ChatMarkdown::Stream {
            blocks,
            tail,
            literal,
            code_tail,
        } => {
            TextView::streaming_markdown(id, blocks, tail, literal, code_tail, window, cx)
        }
    }
    .style(style)
    .w_full()
    .text_color(color);
    chat_message_view(view, measurement_ready, cx)
}

fn chat_message_view(
    view: TextView,
    measurement_ready: Option<&ChatRowMeasurement<'_>>,
    cx: &App,
) -> TextView {
    let mut view = agent_appearance::content(view, cx).selectable(true);
    if let Some(row) = measurement_ready {
        row.ready.set(row.ready.get() && view.is_measurement_ready());
        if let Some((list, index, preserve_anchor)) = row.list_row {
            view = view.anchor_to_list_row(list, index, preserve_anchor);
        }
    }
    view
}

fn chat_stream_preview_notice(tokens: ThemeTokens) -> Div {
    div()
        .debug_selector(|| "stream-live-preview".to_string())
        .text_size(px(11.0))
        .text_color(tokens.text_muted)
        .child("Earlier live content is temporarily hidden. Full formatting returns when this message completes.")
}

fn chat_stream_copy(
    host: &UiHost,
    pane_id: usize,
    index: usize,
    tokens: ThemeTokens,
) -> impl IntoElement {
    div()
        .id(SharedString::from(format!(
            "chat-copy-live-{pane_id}-{index}"
        )))
        .debug_selector(|| "stream-copy-full-message".to_string())
        .text_size(px(11.0))
        .text_color(tokens.text_muted)
        .cursor(CursorStyle::PointingHand)
        .on_click(host.listener(move |this, _, _, cx| {
            if let Some(message) = this
                .pane_ref(pane_id)
                .and_then(|pane| pane.chat.visible_messages().get(index))
            {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(message.text.clone()));
            }
        }))
        .child("Copy full message")
}

/// Capitalize the first character of a tool or agent name.
fn title_case(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn is_agent_tool(name: &str) -> bool {
    ["task", "subagent", "agent", "delegate", "delegate_task", "spawn_agent", "spawn_subagent"]
        .iter()
        .any(|candidate| name.eq_ignore_ascii_case(candidate))
}

fn is_shell_tool(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "shell"
            | "bash"
            | "powershell"
            | "run"
            | "run_command"
            | "exec"
            | "execute"
            | "terminal"
            | "command"
    )
}

fn tool_title(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "read" | "read_file" => "Read".into(),
        "list" | "ls" | "list_dir" => "List".into(),
        "find" | "glob" => "Glob".into(),
        "grep" | "rg" => "rg".into(),
        "ast_grep" | "search" => "Search".into(),
        "ast_edit" => "AST edit".into(),
        "debug" => "Debugger".into(),
        "webfetch" | "web_fetch" | "fetch" => "Webfetch".into(),
        "websearch" | "web_search" | "search_web" => "Web Search".into(),
        "shell" | "bash" | "powershell" | "run" | "run_command" | "exec" | "execute"
        | "terminal" | "command" => "Shell".into(),
        "edit" | "multiedit" | "multi_edit" | "str_replace" | "str_replace_editor" | "apply_patch" => "Edit".into(),
        "write" | "write_file" | "create_file" => "Write".into(),
        "patch" => "Patch".into(),
        "task" | "subagent" | "agent" | "delegate" | "delegate_task" | "spawn_agent"
        | "spawn_subagent" => "Agent".into(),
        "question" | "ask" | "questions" => "Questions".into(),
        "skill" => "Skill".into(),
        "todowrite" | "todo_write" | "todos" => "Todos".into(),
        "browser" | "preview_browser" => "Browser".into(),
        "batch" => "Batch".into(),
        "codemode" => "Tools".into(),
        _ => title_case(name),
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("").trim()
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

#[derive(Clone)]
struct ToolView {
    title: String,
    subtitle: String,
    query: Option<SharedString>,
}

/// Parsed, render-ready tool fields. Built once per tool call so a stream of
/// renders does not re-parse the same JSON arguments or output.
#[derive(Clone)]
struct ToolDisplay {
    view: ToolView,
    acp_kind: Option<crate::acp_session::ToolKind>,
    batch_calls: chat_batch::BatchCalls,
    activity_detail: Option<String>,
    shell_command: Option<SharedString>,
    input: SharedString,
    diff: Option<Arc<chat_diff::Preview>>,
}

impl ToolDisplay {
    fn new(name: &str, input: &str) -> Self {
        let parsed = serde_json::from_str::<serde_json::Value>(input.trim()).ok();
        let mut view = tool_view(name, input, parsed.as_ref());
        let diff = if input.len() <= 2 * chat_diff::MAX_BYTES
            && ToolActivity::from_title(&view.title).writes_files()
        {
            match parsed.as_ref() {
                Some(args) => chat_diff::Preview::input(name, args),
                None if ["*** Begin Patch", "diff --git ", "--- ", "@@"]
                    .iter().any(|prefix| input.trim_start().starts_with(prefix)) => {
                    chat_diff::Preview::input(name, &serde_json::Value::String(input.into()))
                }
                None => None,
            }.map(Arc::new)
        } else {
            None
        };
        let shell_command = is_shell_tool(name)
            .then(|| shell_command(input, parsed.as_ref()))
            .filter(|command| !command.is_empty())
            .map(SharedString::from);
        if view.subtitle.is_empty()
            && let Some(command) = shell_command.as_deref()
        {
            let end = command.floor_char_boundary(command.len().min(512));
            view.subtitle = clip_tool_text(first_line(&command[..end]), 80).0;
        }
        Self {
            view,
            acp_kind: None,
            batch_calls: if chat_batch::is_batch(name) {
                chat_batch::calls(parsed.as_ref(), input.len())
            } else {
                chat_batch::BatchCalls::default()
            },
            activity_detail: parsed.as_ref().and_then(|value| {
                ["path", "file_path", "filePath"]
                    .into_iter()
                    .find_map(|key| value.get(key).and_then(|value| value.as_str()))
                    .filter(|path| !path.is_empty())
                    .map(|path| clip_tool_text(first_line(path), 300).0)
            }),
            shell_command,
            input: input.into(),
            diff,
        }
    }

    fn activity(&self) -> ToolActivity {
        use crate::acp_session::ToolKind;
        match self.acp_kind {
            Some(ToolKind::Read) => ToolActivity::Read,
            Some(ToolKind::Edit) => ToolActivity::Edit,
            Some(ToolKind::Delete) => ToolActivity::Delete,
            Some(ToolKind::Move) => ToolActivity::Move,
            Some(ToolKind::Search) => ToolActivity::Search,
            Some(ToolKind::Execute) => ToolActivity::Shell,
            Some(ToolKind::Think) => ToolActivity::Plan,
            Some(ToolKind::Fetch) => ToolActivity::Fetch,
            Some(ToolKind::SwitchMode) => ToolActivity::Other,
            None => ToolActivity::from_title(&self.view.title),
        }
    }
}

/// Parse the compact tool summary.
fn tool_view(name: &str, _input: &str, parsed: Option<&serde_json::Value>) -> ToolView {
    let object = parsed.and_then(|value| value.as_object());
    let field = |key: &str| {
        object
            .and_then(|map| map.get(key))
            .and_then(|value| value.as_str())
    };
    let clip = |text: &str, limit: usize| clip_tool_text(text, limit).0;

    let lower = name.to_ascii_lowercase();
    let mut title = tool_title(name);
    let mut subtitle = String::new();
    let mut query = None;

    if is_agent_tool(name) {
        if let Some(agent) = field("agent")
            .or_else(|| field("role"))
            .or_else(|| field("subagent_type"))
            .or_else(|| field("subagentType"))
            .or_else(|| field("type"))
        {
            title = format!("{} Agent", title_case(agent));
        }
        subtitle = field("description")
            .or_else(|| field("task"))
            .or_else(|| field("prompt"))
            .map(|value| clip(first_line(value), 80))
            .unwrap_or_default();
    } else if is_shell_tool(name) {
        subtitle = field("description")
            .or_else(|| field("title"))
            .or_else(|| {
                parsed
                    .and_then(|value| value.get("metadata"))
                    .and_then(|metadata| metadata.get("title"))
                    .and_then(serde_json::Value::as_str)
            })
            .filter(|text| !text.trim().is_empty())
            .map(first_line)
            .map(str::to_owned)
            .unwrap_or_default();
    } else {
        match lower.as_str() {
            "read" | "read_file" => {
                if let Some(path) = field("path")
                    .or_else(|| field("file_path"))
                    .or_else(|| field("filePath"))
                {
                    subtitle = path.to_owned();
                }
            }
            "list" | "ls" | "list_dir" => {
                subtitle = field("path").unwrap_or(".").to_string();
            }
            "find" | "glob" | "grep" | "ast_grep" | "search" | "rg" => {
                subtitle = field("path").unwrap_or_default().to_owned();
                query = field("pattern")
                    .or_else(|| field("query"))
                    .or_else(|| tool_file_activity::is_glob(name).then(|| field("path")).flatten())
                    .map(first_line)
                    .filter(|pattern| !pattern.is_empty())
                    .map(|pattern| SharedString::from(clip(pattern, if tool_file_activity::is_glob(name) { 512 } else { 120 })));
            }
            "browser" | "preview_browser" => {
                if let Some(args) = parsed {
                    subtitle = tool_rich::browser_action(args);
                }
            }
            "webfetch" | "web_fetch" | "fetch" => {
                subtitle = field("url").unwrap_or_default().to_string();
            }
            "websearch" | "web_search" | "search_web" => {
                query = field("query")
                    .map(first_line)
                    .filter(|query| !query.is_empty())
                    .map(|query| SharedString::from(clip(query, 300)));
            }
            "edit" | "str_replace" | "str_replace_editor" | "apply_patch" | "write"
            | "write_file" | "create_file" | "patch" => {
                if let Some(path) = field("path")
                    .or_else(|| field("file_path"))
                    .or_else(|| field("filePath"))
                {
                    subtitle = path.to_owned();
                }
            }
            "skill" => {
                subtitle = field("name").unwrap_or_default().to_owned();
            }
            _ => {}
        }
    }

    ToolView {
        title,
        subtitle: clip(first_line(&subtitle), 300),
        query,
    }
}

fn chat_copy_button(
    id: SharedString,
    text: SharedString,
    tip: SharedString,
    tokens: ThemeTokens,
) -> impl IntoElement {
    let keyboard_text = text.clone();
    div()
        .id(id)
        .tab_index(0)
        .role(gpui::Role::Button)
        .aria_label(tip.clone())
        .size(px(22.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .cursor(CursorStyle::PointingHand)
        .text_color(tokens.text_muted)
        .hover(move |style| {
            style
                .bg(tokens.sidebar_item_hover)
                .text_color(tokens.text_primary)
        })
        .tooltip(move |window, cx| {
            gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        })
        .on_key_down(move |event, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(keyboard_text.to_string()));
            }
        })
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_string()));
        })
        .child(
            svg()
                .path("icons/copy.svg")
                .size(px(12.0))
                .text_color(tokens.text_muted),
        )
}

const TOOL_OUTPUT_PREVIEW_BYTES: usize = 16 * 1024;
const TOOL_OUTPUT_PREVIEW_LINES: usize = 400;

/// Byte length of the bounded view of oversized tool output, and whether
/// content was omitted. Computed when output changes, never during a render.
fn output_preview_len(text: &str) -> (usize, bool) {
    if text.len() <= TOOL_OUTPUT_PREVIEW_BYTES
        && text.bytes().filter(|byte| *byte == b'\n').count() <= TOOL_OUTPUT_PREVIEW_LINES
    {
        return (text.len(), false);
    }
    let mut end = text.len().min(TOOL_OUTPUT_PREVIEW_BYTES);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut lines = 0;
    let mut line_end = 0;
    for (index, byte) in text.as_bytes().iter().enumerate().take(end) {
        if *byte == b'\n' {
            lines += 1;
            if lines >= TOOL_OUTPUT_PREVIEW_LINES {
                line_end = index + 1;
                break;
            }
        }
    }
    if line_end > 0 && line_end < end {
        end = line_end;
    }
    (end, true)
}

/// Full and bounded shared views of one tool result, built when it arrives.
fn tool_output_fields(output: String) -> (SharedString, SharedString, bool) {
    let (end, truncated) = output_preview_len(&output);
    let full = SharedString::from(output);
    let preview = if truncated {
        SharedString::from(&full[..end])
    } else {
        full.clone()
    };
    (full, preview, truncated)
}

#[cfg(test)]
mod compact_tool_tests {
    #[test]
    fn tool_labels_use_targets_instead_of_raw_arguments() {
        use super::ToolDisplay;

        let read = ToolDisplay::new(
            "read",
            r#"{"path":"src/deep/main.rs","offset":10,"limit":5}"#,
        );
        assert_eq!(read.view.subtitle, "src/deep/main.rs");
        assert!(read.view.query.is_none());
        assert!(read.input.contains("offset"));

        let custom = ToolDisplay::new("custom", r#"{"query":"private","payload":{"nested":"value"}}"#);
        assert!(custom.view.subtitle.is_empty());

        let shell = ToolDisplay::new("bash", r#"{"command":"echo hello"}"#);
        assert_eq!(shell.view.subtitle, "echo hello");
        assert_eq!(shell.shell_command.as_deref(), Some("echo hello"));
    }
}
