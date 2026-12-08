use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use agent::tool_program::{self, ToolProgram};
use agent::{
    AgentError, AgentTool, AgentToolResult, TextContentOrImage, ToolExecutionMode,
    ToolResultPartial,
};
use ai::types::{ConstrainedSamplingConfig, GrammarFormat, ImageContent, Schema, Tool};
use async_trait::async_trait;
use base64::Engine;
use futures::stream::{FuturesUnordered, StreamExt};
use rquickjs::{CatchResultExt, Context, Ctx, Error, Exception, Function, Promise, Runtime, Value};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

pub const NAME: &str = "codemode";
const CODE_BYTES: usize = 32 * 1024;
const ARG_BYTES: usize = 64 * 1024;
const OUTPUT_BYTES: usize = 32 * 1024;
const IMAGE_BYTES: usize = 1024 * 1024;
const CATALOG_BYTES: usize = 1024 * 1024;
pub const MAX_CALLS: usize = 32;
const MAX_OUTPUT_ITEMS: usize = 128;
const TIMEOUT: Duration = Duration::from_secs(120);
static WORKERS: Semaphore = Semaphore::const_new(2);
const SOURCE_GRAMMAR: &str = r#"start: options_source | plain_source
options_source: OPTIONS_LINE NEWLINE SOURCE
plain_source: SOURCE
OPTIONS_LINE: /[ \t]*\/\/ @options:[^\r\n]*/
NEWLINE: /\r?\n/
SOURCE: /[\s\S]+/"#;
static SCHEMA: LazyLock<Tool> = LazyLock::new(|| {
    Tool {
    name: NAME.into(),
    description: "Call workspace tools through an async JavaScript body in a sandbox. Group independent calls with Promise.all and await dependent calls in the same script where possible; return a compact summary. For example, await tools.read({path: 'README.md'}), then return or text(value) for output. ALL_TOOLS lists callable names; use searchTools(query) and describeTool(name) to discover arguments. Use image(value) for an image block and exit() to finish early. Only active tools are callable; normal approvals and Plan Mode restrictions apply. No direct filesystem, network, timers, or recursive scripts.".into(),
    parameters: Schema::new(json!({"type":"object","additionalProperties":false,"required":["code"],"properties":{"code":{"type":"string","maxLength":CODE_BYTES,"description":"JavaScript async function body, without Markdown fences."}}})),
    constrained_sampling: Some(ConstrainedSamplingConfig::Grammar {
        variants: [(GrammarFormat::OpenaiLark, SOURCE_GRAMMAR.into())].into(),
    }),
}
});

pub struct Codemode;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct CodemodeReport {
    pub calls: Vec<CodemodeCall>,
    pub elapsed_ms: Option<u64>,
}

impl CodemodeReport {
    pub fn retained_bytes(&self) -> usize {
        self.calls.capacity() * std::mem::size_of::<CodemodeCall>()
            + self
                .calls
                .iter()
                .map(|call| {
                    call.name.capacity()
                        + call.target.as_ref().map_or(0, String::capacity)
                        + call.query.as_ref().map_or(0, String::capacity)
                        + call.error.as_ref().map_or(0, String::capacity)
                        + call.preview.as_ref().map_or(0, String::capacity)
                })
                .sum::<usize>()
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CodemodeCall {
    pub name: String,
    pub state: CodemodeCallState,
    pub elapsed_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

impl CodemodeCall {
    pub fn running(name: &str, arguments: Option<&Json>) -> Self {
        let field = |key| {
            arguments
                .and_then(|args| args.get(key))
                .and_then(Json::as_str)
        };
        let path = || field("path");
        let (target, query) = match name {
            "read" | "write" | "edit" | "apply_patch" => (path(), None),
            "ls" => (path().or(Some(".")), None),
            "grep" | "find" => (path(), field("pattern")),
            "web_search" | "websearch" => (None, field("query")),
            "web_fetch" | "webfetch" => (None, field("url")),
            "bash" | "powershell" => (None, field("command")),
            _ => (None, None),
        };
        Self {
            name: name.chars().take(96).collect(),
            state: CodemodeCallState::Running,
            elapsed_ms: None,
            target: target.and_then(|text| call_label(text, 300)),
            query: query.and_then(|text| call_label(text, 120)),
            error: None,
            preview: None,
        }
    }

    pub fn output_preview(text: &str) -> Option<String> {
        const MAX_BYTES: usize = 768;
        const MAX_LINES: usize = 12;
        const OMITTED: &str = "\n[More output omitted]";
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let end = text
            .match_indices('\n')
            .nth(MAX_LINES - 1)
            .map_or(text.len(), |(at, _)| at);
        if end == text.len() && end <= MAX_BYTES {
            return Some(text.to_owned());
        }
        let mut end = end.min(MAX_BYTES - OMITTED.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut preview = String::with_capacity(end + OMITTED.len());
        preview.push_str(&text[..end]);
        preview.push_str(OMITTED);
        Some(preview)
    }

    pub fn detail(&self) -> Option<&str> {
        self.error.as_deref().or(self.preview.as_deref())
    }

    pub fn set_error(&mut self, message: &str) {
        self.error = call_label(message, 240);
    }
}

fn call_label(text: &str, limit: usize) -> Option<String> {
    let line = text.trim_start().lines().next()?.trim_end();
    if line.is_empty() {
        return None;
    }
    if line.len() <= limit {
        return Some(line.to_owned());
    }
    let mut end = limit - '…'.len_utf8();
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    let mut label = String::with_capacity(end + '…'.len_utf8());
    label.push_str(&line[..end]);
    label.push('…');
    Some(label)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum CodemodeCallState {
    Running,
    Completed,
    Failed,
    Cancelled,
}

struct CallTrace {
    report: std::sync::Mutex<CodemodeReport>,
    update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
}

impl CallTrace {
    fn change<T>(&self, edit: impl FnOnce(&mut CodemodeReport) -> T) -> Option<T> {
        let (result, snapshot) = {
            let mut report = self.report.lock().unwrap();
            if report.elapsed_ms.is_some() {
                return None;
            }
            let result = edit(&mut report);
            (result, json!({"codemode": *report}))
        };
        (self.update)(AgentToolResult {
            details: snapshot,
            ..Default::default()
        });
        Some(result)
    }

    fn finish(&self, started: Instant) -> Json {
        let mut report = self.report.lock().unwrap();
        report.elapsed_ms = Some(started.elapsed().as_millis() as u64);
        for call in &mut report.calls {
            if call.state == CodemodeCallState::Running {
                call.state = CodemodeCallState::Cancelled;
            }
        }
        json!({"codemode": *report})
    }
}

#[async_trait]
impl AgentTool for Codemode {
    fn schema(&self) -> &Tool {
        &SCHEMA
    }

    fn model_tool_filter(&self) -> Option<fn(&str) -> bool> {
        Some(is_direct_tool)
    }

    fn label(&self) -> &str {
        "Codemode"
    }

    fn execution_mode(&self) -> ToolExecutionMode {
        // The nested driver excludes outer peers while ordering its own calls.
        ToolExecutionMode::Sequential
    }

    async fn execute(
        &self,
        _: &str,
        args: Json,
        signal: CancellationToken,
        update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let code = args["code"]
            .as_str()
            .ok_or_else(|| AgentError::tool("code is required"))?;
        if code.len() > CODE_BYTES {
            return Err(AgentError::tool("codemode script exceeds 32 KiB"));
        }
        let (code, options) = script_options(code).map_err(AgentError::tool)?;
        let code = code.into_owned();
        let timeout = options.timeout_ms.map_or(TIMEOUT, Duration::from_millis);
        let program =
            tool_program::current().ok_or_else(|| AgentError::tool("no active tool program"))?;
        let started = Instant::now();
        let deadline = started + timeout;
        let permit = tokio::select! {
            biased;
            _ = signal.cancelled() => return Err(AgentError::Abort),
            acquired = tokio::time::timeout(timeout, WORKERS.acquire()) => {
                acquired.map_err(|_| AgentError::tool("timed out waiting for a codemode worker"))?
                    .map_err(|_| AgentError::tool("codemode workers are unavailable"))?
            }
        };
        let host = tokio::runtime::Handle::current();
        let worker_signal = signal.child_token();
        let _cancel = worker_signal.clone().drop_guard();
        let trace = Arc::new(CallTrace {
            report: Default::default(),
            update,
        });
        let worker_trace = trace.clone();
        let worker = tokio::task::spawn_blocking(move || {
            // Dropping the join handle cannot interrupt a running QuickJS builtin.
            let _permit = permit;
            let catalog = build_catalog(&program)?;
            run(
                &code,
                &catalog,
                options.output_bytes(),
                &host,
                program,
                worker_signal,
                deadline,
                &worker_trace,
            )
        });
        let result = tokio::select! {
            biased;
            _ = signal.cancelled() => Err("Script cancelled".into()),
            result = worker => result.unwrap_or_else(|error| Err(format!("codemode worker failed: {error}"))),
            _ = tokio::time::sleep_until(deadline.into()) => Err("Script timed out".into()),
        };
        let details = trace.finish(started);
        match result {
            Ok(mut result) => {
                result.details = details;
                Ok(result)
            }
            Err(error) => Err(AgentError::StructuredTool(Box::new(AgentToolResult {
                details,
                ..AgentToolResult::text(error)
            }))),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptOptions {
    timeout_ms: Option<u64>,
    max_output_tokens: Option<usize>,
}

impl ScriptOptions {
    fn output_bytes(&self) -> usize {
        self.max_output_tokens.map_or(OUTPUT_BYTES, |tokens| {
            tokens.saturating_mul(4).min(OUTPUT_BYTES)
        })
    }
}

fn script_options(code: &str) -> Result<(std::borrow::Cow<'_, str>, ScriptOptions), String> {
    let (first, body) = code.split_once('\n').unwrap_or((code, ""));
    if body
        .lines()
        .any(|line| line.trim_start().starts_with("// @options:"))
    {
        return Err("codemode options must be on the first line".into());
    }
    let Some(raw) = first.trim_start().strip_prefix("// @options:") else {
        if code.trim().is_empty() {
            return Err("codemode script is empty".into());
        }
        return Ok((code.into(), ScriptOptions::default()));
    };
    if body.trim().is_empty() {
        return Err("codemode options must be followed by a script".into());
    }
    let options: ScriptOptions =
        serde_json::from_str(raw).map_err(|err| format!("invalid codemode options: {err}"))?;
    if options
        .timeout_ms
        .is_some_and(|ms| ms == 0 || Duration::from_millis(ms) > TIMEOUT)
    {
        return Err("codemode timeout_ms must be between 1 and 120000".into());
    }
    if options.max_output_tokens == Some(0) {
        return Err("codemode max_output_tokens must be positive".into());
    }
    Ok((format!("\n{body}").into(), options))
}

fn build_catalog(program: &ToolProgram) -> Result<String, String> {
    let mut catalog = String::from("[");
    for (index, tool) in program
        .callable_tools()
        .filter(|tool| script_tool(&tool.name))
        .enumerate()
    {
        if index == 4096 {
            return Err("codemode tool catalog exceeds 4096 entries".into());
        }
        let schema = serde_json::to_string(
            &json!({"name":tool.name,"description":tool.description,"parameters":tool.parameters}),
        )
        .map_err(|error| error.to_string())?;
        if catalog.len() + schema.len() + 2 > CATALOG_BYTES {
            return Err("codemode tool catalog exceeds 1 MiB".into());
        }
        if index > 0 {
            catalog.push(',');
        }
        catalog.push_str(&schema);
    }
    catalog.push(']');
    Ok(catalog)
}

pub fn is_direct_tool(name: &str) -> bool {
    name != "batch" && !script_tool(name)
}

fn script_tool(name: &str) -> bool {
    // These tools have UI or execution semantics that only work as standalone calls.
    !matches!(
        name,
        NAME | "batch"
            | "propose_plan"
            | "preview_browser"
            | super::user_input::QUESTION
            | super::user_input::FORM
            | super::task_list::NAME
            | "subagent"
            | "delegate_task"
    )
}

const BOOTSTRAP: &str = r#"(enqueue, emit, emitImage, schemas, code) => {
    const stringify = JSON.stringify.bind(JSON);
    const display = value => typeof value === 'string' ? value : (stringify(value) ?? String(value));
    globalThis.text = value => emit(display(value));
    const log = (...values) => emit(values.map(display).join(' '));
    globalThis.console = Object.freeze({log, info: log, warn: log, error: log, debug: log});
    globalThis.image = value => emitImage(stringify(value));
    const exited = {};
    globalThis.exit = () => { throw exited; };
    const entries = JSON.parse(schemas);
    const catalog = new Map(entries.map(tool => [tool.name, tool]));
    const identifier = name => name.replace(/[^a-zA-Z0-9_$]/g, '_').replace(/^[0-9]/, '_$&');
    const tools = Object.create(null);
    for (const {name} of entries) {
        tools[name] = (args = {}) => new Promise((resolve, reject) => enqueue(name, stringify(args), resolve, reject));
    }
    const aliases = new Map();
    const counts = new Map();
    for (const {name} of entries) {
        const key = identifier(name);
        counts.set(key, (counts.get(key) ?? 0) + 1);
    }
    for (const {name} of entries) {
        const key = identifier(name);
        if (!Object.hasOwn(tools, key) && counts.get(key) === 1) {
            tools[key] = tools[name];
            aliases.set(key, name);
        }
    }
    globalThis.tools = Object.freeze(tools);
    const listed = Object.freeze(entries.map(({name, description}) => Object.freeze({name, description})));
    globalThis.ALL_TOOLS = listed;
    globalThis.describeTool = name => catalog.get(aliases.get(name) ?? name);
    globalThis.searchTools = async (query, {limit = 8} = {}) => {
        const words = query.toLowerCase().trim().split(/\s+/).filter(Boolean);
        return listed.map(tool => {
            const name = tool.name.toLowerCase();
            const description = tool.description.toLowerCase();
            const score = words.reduce((n, word) => n + (name.includes(word) ? 2 : description.includes(word) ? 1 : 0), 0);
            return {tool, score};
        }).filter(entry => entry.score > 0).sort((a, b) => b.score - a.score)
          .slice(0, Math.min(Math.max(0, limit), 32)).map(entry => entry.tool);
    };
    const script = new (Object.getPrototypeOf(async function() {}).constructor)(code);
    return script().then(value => { if (value !== undefined) emit(display(value)); }, error => {
        if (error !== exited) throw error;
    });
}"#;

type Request<'js> = (String, String, Function<'js>, Function<'js>);

struct ScriptOutput {
    content: Vec<TextContentOrImage>,
    remaining_text: usize,
    remaining_images: usize,
    remaining_items: usize,
    truncated: bool,
}

impl ScriptOutput {
    fn new(text_budget: usize) -> Self {
        Self {
            content: Vec::new(),
            remaining_text: text_budget,
            remaining_images: IMAGE_BYTES,
            remaining_items: MAX_OUTPUT_ITEMS,
            truncated: false,
        }
    }

    fn push_text(&mut self, text: &str) {
        let Some(remaining) = self.remaining_items.checked_sub(1) else {
            self.truncated = true;
            return;
        };
        self.remaining_items = remaining;
        if self.remaining_text == 0 {
            self.truncated = true;
            return;
        }
        let mut end = (self.remaining_text - 1).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.truncated |= end < text.len();
        self.remaining_text -= end + 1;
        if let Some(TextContentOrImage::Text(previous)) = self.content.last_mut() {
            previous.text.push_str(&text[..end]);
            previous.text.push('\n');
        } else {
            self.content
                .push(TextContentOrImage::text(format!("{}\n", &text[..end])));
        }
    }

    fn push_image(&mut self, encoded: &str) -> Result<(), &'static str> {
        if self.remaining_items == 0 || encoded.len() > self.remaining_images + 256 {
            return Err("codemode image output budget exceeded");
        }
        let value: Json = serde_json::from_str(encoded).map_err(|_| "invalid image value")?;
        let (mime, data) = if let Some(url) = value.as_str().or_else(|| value["image_url"].as_str())
        {
            url.strip_prefix("data:")
                .and_then(|v| v.split_once(";base64,"))
                .ok_or("expected a base64 image data URL")?
        } else if value["type"] == "image" {
            (
                value["mimeType"]
                    .as_str()
                    .ok_or("image is missing mimeType")?,
                value["data"].as_str().ok_or("image is missing data")?,
            )
        } else {
            return Err("expected an image block or base64 image data URL");
        };
        if !matches!(
            mime,
            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
        ) {
            return Err("unsupported image format");
        }
        if data.len() > self.remaining_images {
            return Err("codemode image output budget exceeded");
        }
        if data.is_empty()
            || base64::engine::general_purpose::STANDARD
                .decode(data)
                .is_err()
        {
            return Err("invalid base64 image data");
        }
        self.remaining_images -= data.len();
        self.remaining_items -= 1;
        self.content.push(TextContentOrImage::Image(ImageContent {
            kind: Default::default(),
            data: Arc::from(data),
            mime_type: mime.into(),
        }));
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    code: &str,
    catalog: &str,
    text_budget: usize,
    host: &tokio::runtime::Handle,
    program: Arc<ToolProgram>,
    signal: CancellationToken,
    deadline: Instant,
    trace: &CallTrace,
) -> Result<AgentToolResult, String> {
    let started = Instant::now();
    let rt = Runtime::new().map_err(|err| err.to_string())?;
    let interrupt = signal.clone();
    rt.set_memory_limit(64 * 1024 * 1024);
    rt.set_max_stack_size(512 * 1024);
    rt.set_interrupt_handler(Some(Box::new(move || {
        interrupt.is_cancelled() || Instant::now() >= deadline
    })));
    let context = Context::full(&rt).map_err(|err| err.to_string())?;
    let (result, output) = context.with(|ctx| {
        let output = Rc::new(RefCell::new(ScriptOutput::new(text_budget)));
        let result = drive(
            &ctx,
            code,
            catalog,
            host,
            program,
            &signal,
            deadline,
            trace,
            output.clone(),
        );
        (result, output.replace(ScriptOutput::new(0)))
    });
    let wall = started.elapsed().as_millis();
    let mut content = output.content;
    if content.is_empty() {
        content.push(TextContentOrImage::text("(no output)"));
    }
    if output.truncated {
        content.push(TextContentOrImage::text("[Codemode output truncated]"));
    }
    let result = if Instant::now() >= deadline {
        Err("Script timed out".to_owned())
    } else {
        result
    };
    if let Err(error) = result {
        let output: String = content
            .iter()
            .filter_map(|item| match item {
                TextContentOrImage::Text(text) => Some(text.text.as_str()),
                TextContentOrImage::Image(_) => None,
            })
            .collect();
        let error: String = error.chars().take(2048).collect();
        return Err(format!(
            "Script failed ({wall} ms)\n{output}\nScript error: {error}"
        ));
    }
    if let Some(TextContentOrImage::Text(text)) = content.first_mut() {
        text.text
            .insert_str(0, &format!("Script completed ({wall} ms)\n"));
    } else {
        content.insert(
            0,
            TextContentOrImage::text(format!("Script completed ({wall} ms)\n")),
        );
    }
    Ok(AgentToolResult {
        content,
        ..Default::default()
    })
}

#[allow(clippy::too_many_arguments)]
fn drive<'js>(
    ctx: &Ctx<'js>,
    code: &str,
    catalog: &str,
    host: &tokio::runtime::Handle,
    program: Arc<ToolProgram>,
    signal: &CancellationToken,
    deadline: Instant,
    trace: &CallTrace,
    output: Rc<RefCell<ScriptOutput>>,
) -> Result<(), String> {
    let requests = Rc::new(RefCell::new(Vec::<Request<'js>>::new()));
    let convert = |error: Error| Err::<(), _>(error).catch(ctx).unwrap_err().to_string();
    let run = ctx.eval::<Function, _>(BOOTSTRAP).map_err(convert)?;
    let enqueue = Function::new(ctx.clone(), {
        let requests = Rc::downgrade(&requests);
        let mut remaining = MAX_CALLS;
        rquickjs::function::MutFn::new(
            move |current: Ctx<'js>,
                  name: String,
                  args: String,
                  resolve: Function<'js>,
                  reject: Function<'js>| {
                if remaining == 0 {
                    return Err(Exception::throw_message(
                        &current,
                        "codemode tool call limit exceeded",
                    ));
                }
                if args.len() > ARG_BYTES {
                    return Err(Exception::throw_message(
                        &current,
                        "codemode tool arguments exceed 64 KiB",
                    ));
                }
                remaining -= 1;
                let requests = requests.upgrade().ok_or_else(|| {
                    Exception::throw_message(&current, "script is no longer running")
                })?;
                requests.borrow_mut().push((name, args, resolve, reject));
                Ok(())
            },
        )
    })
    .map_err(convert)?;
    let emit = Function::new(ctx.clone(), {
        let output = output.clone();
        move |text: String| output.borrow_mut().push_text(&text)
    })
    .map_err(convert)?;
    let emit_image = Function::new(ctx.clone(), move |current: Ctx<'js>, value: String| {
        output
            .borrow_mut()
            .push_image(&value)
            .map_err(|error| Exception::throw_message(&current, error))
    })
    .map_err(convert)?;
    let root: Promise = run
        .call((enqueue, emit, emit_image, catalog, code))
        .map_err(convert)?;
    let permits = Semaphore::new(4);
    let mut pending = FuturesUnordered::new();
    loop {
        if signal.is_cancelled() || Instant::now() >= deadline {
            return Err("script cancelled or timed out".into());
        }
        match root.finish::<()>() {
            Err(Error::WouldBlock) => {}
            result => return result.map_err(convert),
        }
        for (name, args, resolve, reject) in requests.take() {
            let program = program.clone();
            let permits = &permits;
            pending.push(async move {
                let _permit = permits.acquire().await.expect("private semaphore");
                let started = Instant::now();
                let arguments = serde_json::from_str(&args);
                let index = trace.change(|report| {
                    let index = report.calls.len();
                    report
                        .calls
                        .push(CodemodeCall::running(&name, arguments.as_ref().ok()));
                    index
                });
                let result = match arguments {
                    Ok(arguments) => call(&program, name, arguments).await,
                    Err(error) => Err(error.to_string()),
                };
                if let Some(index) = index {
                    trace.change(|report| {
                        let call = &mut report.calls[index];
                        call.elapsed_ms = Some(started.elapsed().as_millis() as u64);
                        call.state = match &result {
                            Ok(ScriptValue::Text(text)) => {
                                call.preview = CodemodeCall::output_preview(text);
                                CodemodeCallState::Completed
                            }
                            Ok(ScriptValue::Image(_)) => CodemodeCallState::Completed,
                            Err(error) => {
                                call.set_error(error);
                                CodemodeCallState::Failed
                            }
                        };
                    });
                }
                (resolve, reject, result)
            });
        }
        if pending.is_empty() {
            return Err("script is waiting on a promise with no pending tool calls".into());
        }
        let Some((resolve, reject, value)) = host.block_on(async {
            tokio::select! {
                biased;
                _ = signal.cancelled() => None,
                _ = tokio::time::sleep_until(deadline.into()) => None,
                next = pending.next() => next,
            }
        }) else {
            return Err("script cancelled or timed out".into());
        };
        match value {
            Ok(ScriptValue::Text(text)) => {
                resolve.call::<_, ()>((text,)).map_err(convert)?;
            }
            Ok(ScriptValue::Image(image)) => {
                let image = serde_json::to_string(&image).map_err(|error| error.to_string())?;
                let value: Value = ctx.json_parse(image).map_err(convert)?;
                resolve.call::<_, ()>((value,)).map_err(convert)?;
            }
            Err(error) => {
                let exception = Exception::from_message(ctx.clone(), &error).map_err(convert)?;
                reject.call::<_, ()>((exception,)).map_err(convert)?;
            }
        }
    }
}

enum ScriptValue {
    Text(String),
    Image(ImageContent),
}

async fn call(
    program: &Arc<ToolProgram>,
    name: String,
    arguments: Json,
) -> Result<ScriptValue, String> {
    let result = program.invoke_inline(name, arguments, 120_000).await?;
    if !result.is_error {
        if let Some(image) = result.content.iter().find_map(|item| match item {
            TextContentOrImage::Image(image) => Some(image),
            TextContentOrImage::Text(_) => None,
        }) {
            return Ok(ScriptValue::Image(image.clone()));
        }
    }
    let mut blocks = result.content.into_iter().filter_map(|block| match block {
        TextContentOrImage::Text(text) => Some(text.text),
        TextContentOrImage::Image(_) => None,
    });
    let mut text = blocks.next().unwrap_or_default();
    for block in blocks {
        text.push('\n');
        text.push_str(&block);
    }
    if result.is_error {
        Err(text)
    } else {
        Ok(ScriptValue::Text(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_bounded_and_preserve_the_source_line() {
        let (code, options) =
            script_options("// @options: {\"max_output_tokens\":9,\"timeout_ms\":3000}\nreturn 1")
                .unwrap();
        assert_eq!(code, "\nreturn 1");
        assert_eq!(options.timeout_ms, Some(3000));
        assert_eq!(options.output_bytes(), 36);
        for invalid in [
            " ",
            "// @options: {}",
            "\n// @options: {}\nreturn 1",
            "// @options: {\"timeout_ms\":120001}\nreturn 1",
            "// @options: {\"max_output_tokens\":0}\nreturn 1",
        ] {
            assert!(script_options(invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn bootstrap_discovers_tools_beyond_one_page_without_shadowing_names() -> rquickjs::Result<()> {
        let rt = Runtime::new()?;
        let context = Context::full(&rt)?;
        context.with(|ctx| {
            let mut catalog: Vec<_> = (0..128)
                .map(|n| json!({"name": format!("tool-{n}"), "description":"fixture"}))
                .collect();
            catalog.extend([
                json!({"name":"last-tool","description":"find a needle"}),
                json!({"name":"tool_0","description":"original"}),
            ]);
            let catalog = serde_json::to_string(&catalog).unwrap();
            let run: Function = ctx.eval(BOOTSTRAP)?;
            let enqueue = Function::new(
                ctx.clone(),
                |name: String, _: String, resolve: Function, _: Function| {
                    resolve.call::<_, ()>((name,))
                },
            )?;
            let seen = Rc::new(RefCell::new(Vec::new()));
            let emit = Function::new(ctx.clone(), {
                let seen = seen.clone();
                move |text: String| seen.borrow_mut().push(text)
            })?;
            let ignore_image = Function::new(ctx.clone(), |_: String| ())?;
            let code = r#"
                const [match] = await searchTools('needle');
                text(describeTool(match.name).name);
                text(await tools.last_tool());
                text(await tools.tool_0());
                exit();
                return 'unreachable';
            "#;
            let root: Promise = run.call((enqueue, emit, ignore_image, catalog, code))?;
            root.finish::<()>()?;
            assert_eq!(*seen.borrow(), ["last-tool", "last-tool", "tool_0"]);
            Ok(())
        })
    }

    #[test]
    fn output_preserves_order_and_truncates_at_utf8_boundaries() {
        let mut output = ScriptOutput::new(6);
        output.push_text("a");
        assert!(output
            .push_image("\"https://example.test/image.png\"")
            .is_err());
        output.push_image("\"data:image/png;base64,AA==\"").unwrap();
        output.push_text("éé");
        assert!(output.truncated);
        assert!(
            matches!(&output.content[..], [TextContentOrImage::Text(first), TextContentOrImage::Image(image), TextContentOrImage::Text(last)] if first.text == "a\n" && image.mime_type == "image/png" && last.text == "é\n")
        );
    }
}
