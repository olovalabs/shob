use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use agent::tool_program::{self, ToolProgram};
use agent::{
    AgentError, AgentTool, AgentToolResult, TextContentOrImage, ToolExecutionMode,
    ToolResultPartial,
};
use ai::types::{Schema, Tool};
use async_trait::async_trait;
use futures::stream::{FuturesUnordered, StreamExt};
use rquickjs::{CatchResultExt, Context, Ctx, Error, Exception, Function, Promise, Runtime, Value};
use serde::Deserialize;
use serde_json::{json, Value as Json};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

pub const NAME: &str = "codemode";
const CODE_BYTES: usize = 32 * 1024;
const ARG_BYTES: usize = 64 * 1024;
const OUTPUT_BYTES: usize = 32 * 1024;
const MAX_CALLS: usize = 32;
const TIMEOUT: Duration = Duration::from_secs(120);
static WORKERS: Semaphore = Semaphore::const_new(2);
static SCHEMA: LazyLock<Tool> = LazyLock::new(|| {
    Tool {
    name: NAME.into(),
    description: "Run an async JavaScript body in a sandbox. Use this to search, read based on the results, and return a compact summary in one model turn. Use await tools.read({path: 'README.md'}), Promise.all for independent calls, and return or text(value) for output. ALL_TOOLS lists callable names and describeTool(name) returns their argument schema. Only active tools are callable; normal approvals and Plan Mode restrictions apply. No direct filesystem, network, timers, or recursive scripts.".into(),
    parameters: Schema::new(json!({"type":"object","additionalProperties":false,"required":["code"],"properties":{"code":{"type":"string","maxLength":CODE_BYTES,"description":"JavaScript async function body, without Markdown fences."}}})),
    constrained_sampling: None,
}
});

pub struct Codemode;

#[async_trait]
impl AgentTool for Codemode {
    fn schema(&self) -> &Tool {
        &SCHEMA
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
        _: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let code = args["code"]
            .as_str()
            .ok_or_else(|| AgentError::tool("code is required"))?;
        if code.len() > CODE_BYTES {
            return Err(AgentError::tool("codemode script exceeds 32 KiB"));
        }
        let (code, timeout) = script_options(code).map_err(AgentError::tool)?;
        let code = code.to_owned();
        let program =
            tool_program::current().ok_or_else(|| AgentError::tool("no active tool program"))?;
        let deadline = Instant::now() + timeout;
        let permit = tokio::select! {
            biased;
            _ = signal.cancelled() => return Err(AgentError::Abort),
            acquired = tokio::time::timeout(timeout, WORKERS.acquire()) => {
                acquired.map_err(|_| AgentError::tool("timed out waiting for a codemode worker"))?
                    .map_err(|_| AgentError::tool("codemode workers are unavailable"))?
            }
        };
        let catalog = program
            .handle(json!({"op":"list", "limit":128}))
            .await
            .map_err(AgentError::tool)?;
        let mut schemas = serde_json::Map::new();
        if let Some(tools) = catalog["tools"].as_array() {
            for tool in tools {
                if let Some(name) = tool["name"].as_str().filter(|name| script_tool(name)) {
                    schemas.insert(name.into(), tool.clone());
                }
            }
        }
        let names = schemas.keys().cloned().collect();
        let host = tokio::runtime::Handle::current();
        let worker_signal = signal.child_token();
        let _cancel = worker_signal.clone().drop_guard();
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            run(
                &code,
                names,
                Json::Object(schemas),
                &host,
                program,
                worker_signal,
                deadline,
            )
        })
        .await
        .map_err(|error| AgentError::tool(format!("codemode worker failed: {error}")))?;
        if signal.is_cancelled() {
            return Err(AgentError::Abort);
        }
        result
            .map(|text| AgentToolResult {
                content: vec![TextContentOrImage::text(text)],
                ..Default::default()
            })
            .map_err(AgentError::tool)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptOptions {
    timeout_ms: Option<u64>,
}

fn script_options(code: &str) -> Result<(&str, Duration), String> {
    let (first, body) = code.split_once('\n').unwrap_or((code, ""));
    let Some(raw) = first.strip_prefix("// @options:") else {
        return Ok((code, TIMEOUT));
    };
    let options: ScriptOptions =
        serde_json::from_str(raw).map_err(|err| format!("invalid codemode options: {err}"))?;
    match options.timeout_ms {
        Some(ms) if ms > 0 && Duration::from_millis(ms) <= TIMEOUT => {
            Ok((body, Duration::from_millis(ms)))
        }
        Some(_) => Err("codemode timeout_ms must be between 1 and 120000".into()),
        None => Ok((body, TIMEOUT)),
    }
}

fn script_tool(name: &str) -> bool {
    // These tools have UI or execution semantics that only work as standalone calls.
    !matches!(
        name,
        NAME | "batch"
            | "propose_plan"
            | super::user_input::QUESTION
            | super::user_input::FORM
            | super::task_list::NAME
            | "subagent"
            | "delegate_task"
    )
}

const BOOTSTRAP: &str = r#"(enqueue, emit, names, schemas, code) => {
    const stringify = JSON.stringify.bind(JSON);
    const display = value => typeof value === 'string' ? value : (stringify(value) ?? String(value));
    globalThis.text = value => emit(display(value));
    const log = (...values) => emit(values.map(display).join(' '));
    globalThis.console = Object.freeze({log, info: log, warn: log, error: log, debug: log});
    const catalog = JSON.parse(schemas);
    const toolNames = JSON.parse(names);
    globalThis.ALL_TOOLS = Object.freeze(toolNames.map(name => Object.freeze({name, description: catalog[name]?.description ?? ''})));
    globalThis.describeTool = name => Object.hasOwn(catalog, name) ? catalog[name] : undefined;
    globalThis.searchTools = async (query, {limit = 8} = {}) => {
        const words = query.toLowerCase().trim().split(/\s+/).filter(Boolean);
        return ALL_TOOLS.map(tool => {
            const name = tool.name.toLowerCase();
            const description = tool.description.toLowerCase();
            const score = words.reduce((n, word) => n + (name.includes(word) ? 2 : description.includes(word) ? 1 : 0), 0);
            return {tool, score};
        }).filter(entry => entry.score > 0).sort((a, b) => b.score - a.score)
          .slice(0, Math.min(Math.max(0, limit), 32)).map(entry => entry.tool);
    };
    const tools = Object.create(null);
    for (const name of toolNames) {
        tools[name] = (args = {}) => new Promise((resolve, reject) => enqueue(name, stringify(args), resolve, reject));
    }
    globalThis.tools = Object.freeze(tools);
    const script = new (Object.getPrototypeOf(async function() {}).constructor)(code);
    return script().then(value => { if (value !== undefined) emit(display(value)); });
}"#;

type Request<'js> = (String, String, Function<'js>, Function<'js>);

fn run(
    code: &str,
    names: Vec<String>,
    schemas: Json,
    host: &tokio::runtime::Handle,
    program: Arc<ToolProgram>,
    signal: CancellationToken,
    deadline: Instant,
) -> Result<String, String> {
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
        let output = Rc::new(RefCell::new(String::new()));
        let result = drive(
            &ctx,
            code,
            &names,
            schemas,
            host,
            program,
            &signal,
            deadline,
            output.clone(),
        );
        (result, output.take())
    });
    let wall = started.elapsed().as_millis();
    let output = if output.is_empty() {
        "(no output)"
    } else {
        &output
    };
    if Instant::now() >= deadline {
        return Err(format!("Script timed out\nOutput:\n{output}"));
    }
    match result {
        Ok(()) => Ok(format!("Script completed ({wall} ms)\n{output}")),
        Err(error) => {
            let error: String = error.chars().take(2048).collect();
            Err(format!(
                "Script failed ({wall} ms)\n{output}\nScript error: {error}"
            ))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn drive<'js>(
    ctx: &Ctx<'js>,
    code: &str,
    names: &[String],
    schemas: Json,
    host: &tokio::runtime::Handle,
    program: Arc<ToolProgram>,
    signal: &CancellationToken,
    deadline: Instant,
    output: Rc<RefCell<String>>,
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
        move |current: Ctx<'js>, text: String| {
            let mut output = output.borrow_mut();
            if output.len() + text.len() + 1 > OUTPUT_BYTES {
                return Err(Exception::throw_message(
                    &current,
                    "codemode output exceeds 32 KiB; return a smaller summary",
                ));
            }
            output.push_str(&text);
            output.push('\n');
            Ok(())
        }
    })
    .map_err(convert)?;
    let root: Promise = run
        .call((
            enqueue,
            emit,
            json!(names).to_string(),
            schemas.to_string(),
            code,
        ))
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
                (resolve, reject, call(&program, name, &args).await)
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
            Ok(value) => {
                let value: Value = ctx.json_parse(value.to_string()).map_err(convert)?;
                resolve.call::<_, ()>((value,)).map_err(convert)?;
            }
            Err(error) => {
                let exception = Exception::from_message(ctx.clone(), &error).map_err(convert)?;
                reject.call::<_, ()>((exception,)).map_err(convert)?;
            }
        }
    }
}

async fn call(program: &Arc<ToolProgram>, name: String, args: &str) -> Result<Json, String> {
    let arguments: Json = serde_json::from_str(args).map_err(|error| error.to_string())?;
    let started = program
        .handle(json!({"op":"start", "name":name, "arguments":arguments, "timeoutMs":120000}))
        .await?;
    let id = started["requestId"]
        .as_str()
        .ok_or("nested request did not start")?;
    let result = program.wait_result(id).await;
    program
        .handle(json!({"op":"dispose", "requestId":id}))
        .await?;
    let mut result = result?;
    if let Some(error) = result["error"].as_str() {
        return Err(error.to_owned());
    }
    let failed = result["isError"] == true;
    let content = result["result"]["content"]
        .as_array_mut()
        .ok_or("nested result has no content")?;
    let text = content
        .iter()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if failed {
        return Err(text);
    }
    Ok(
        if let Some(image) = content.iter_mut().find(|block| block["type"] == "image") {
            image.take()
        } else {
            Json::String(text)
        },
    )
}
