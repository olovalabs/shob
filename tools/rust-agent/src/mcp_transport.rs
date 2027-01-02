mod wire;

#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    fmt,
    io::{self, Write},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use anyhow::{Result, anyhow, bail, ensure};
use reqwest::header::HeaderValue;
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    time::{Instant, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;
use url::Url;
use wire::Wire;

const MAX_FRAME: usize = 4 * 1024 * 1024;
const MAX_PAGES: usize = 32;
const MAX_CATALOG_BYTES: usize = 8 * 1024 * 1024;
const MAX_CATALOG_ITEMS: usize = 4096;
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(1);
const LATEST_VERSION: &str = "2025-11-25";
const LEGACY_VERSION: &str = "2024-11-05";

// Only the trusted manager constructs connection parameters. Operations on Client cannot
// change the executable, environment, URL, or credential used by an established session.
pub enum Connection {
    Stdio {
        command: String,
        args: Vec<String>,
        cwd: PathBuf,
        env: HashMap<String, String>,
    },
    StreamableHttp {
        url: Url,
        authorization: Option<Authorization>,
    },
    Sse {
        url: Url,
        authorization: Option<Authorization>,
    },
}

#[derive(Clone)]
pub struct Authorization(HeaderValue);

impl Authorization {
    pub fn from_env(name: &str) -> Result<Self> {
        let value = std::env::var(name)
            .map_err(|_| anyhow!("MCP Authorization environment variable is missing or invalid"))?;
        Self::parse(&value)
    }

    pub(crate) fn parse(value: &str) -> Result<Self> {
        ensure!(
            !value.trim().is_empty() && value.len() <= 8192,
            "MCP Authorization header is empty or too large"
        );
        let mut header = HeaderValue::from_str(value)
            .map_err(|_| anyhow!("Invalid MCP Authorization header"))?;
        header.set_sensitive(true);
        Ok(Self(header))
    }
}

impl fmt::Debug for Authorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Authorization([redacted])")
    }
}

#[derive(Clone, Copy)]
pub struct Options {
    pub timeout: Duration,
    pub string_ids: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            string_ids: false,
        }
    }
}

#[derive(Clone)]
pub struct Client {
    jobs: mpsc::Sender<Job>,
    instructions: Option<Arc<str>>,
    timeout: Duration,
}

struct Job {
    operation: Operation,
    stop: CancellationToken,
    deadline: Instant,
    reply: oneshot::Sender<Result<Reply>>,
}

enum Operation {
    List(&'static str, &'static str),
    Call(Vec<u8>),
}

enum Reply {
    Catalog(Vec<Value>),
    Tool(Value),
}

impl Client {
    #[cfg(test)]
    pub async fn connect(connection: Connection, stop: &CancellationToken) -> Result<Self> {
        Self::connect_with_options(connection, Options::default(), stop).await
    }

    pub async fn connect_with_options(
        connection: Connection,
        options: Options,
        stop: &CancellationToken,
    ) -> Result<Self> {
        ensure!(!options.timeout.is_zero(), "MCP timeout must be positive");
        let deadline = deadline(options.timeout)?;
        let wire = interruptible(stop, deadline, Wire::open(connection)).await?;
        let mut session = Session {
            wire,
            next_id: 0,
            string_ids: options.string_ids,
            capabilities: Value::Null,
        };
        let instructions = match interruptible(stop, deadline, session.initialize()).await {
            Ok(instructions) => instructions.map(Arc::from),
            Err(error) => {
                tokio::spawn(session.wire.close());
                return Err(error);
            }
        };
        let (jobs, pending) = mpsc::channel(8);
        tokio::spawn(session.serve(pending));
        Ok(Self {
            jobs,
            instructions,
            timeout: options.timeout,
        })
    }

    pub fn instructions(&self) -> Option<&str> {
        self.instructions.as_deref()
    }

    pub fn is_closed(&self) -> bool {
        self.jobs.is_closed()
    }

    pub async fn list_tools(&self, stop: &CancellationToken) -> Result<Vec<Value>> {
        self.list("tools/list", "tools", stop).await
    }

    pub async fn list_prompts(&self, stop: &CancellationToken) -> Result<Vec<Value>> {
        self.list("prompts/list", "prompts", stop).await
    }

    pub async fn list_resources(&self, stop: &CancellationToken) -> Result<Vec<Value>> {
        self.list("resources/list", "resources", stop).await
    }

    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        stop: &CancellationToken,
    ) -> Result<Value> {
        ensure!(
            arguments.is_object(),
            "MCP tool arguments must be an object"
        );
        let mut params = BoundedJson::default();
        params.write_all(b"{\"name\":")?;
        serde_json::to_writer(&mut params, name)
            .map_err(|_| anyhow!("MCP tool request exceeds the size limit"))?;
        params.write_all(b",\"arguments\":")?;
        serde_json::to_writer(&mut params, &arguments)
            .map_err(|_| anyhow!("MCP tool request exceeds the size limit"))?;
        params.write_all(b"}")?;
        match self.run(Operation::Call(params.0), stop).await? {
            Reply::Tool(value) => Ok(value),
            Reply::Catalog(_) => unreachable!(),
        }
    }

    async fn list(
        &self,
        method: &'static str,
        key: &'static str,
        stop: &CancellationToken,
    ) -> Result<Vec<Value>> {
        match self.run(Operation::List(method, key), stop).await? {
            Reply::Catalog(items) => Ok(items),
            Reply::Tool(_) => unreachable!(),
        }
    }

    async fn run(&self, operation: Operation, stop: &CancellationToken) -> Result<Reply> {
        ensure!(!stop.is_cancelled(), "MCP request cancelled");
        let deadline = deadline(self.timeout)?;
        let (reply, result) = oneshot::channel();
        let stop = stop.child_token();
        // A future dropped by a caller also cancels its queued or in-flight request.
        let _cancel = stop.clone().drop_guard();
        let job = Job {
            operation,
            deadline,
            stop: stop.clone(),
            reply,
        };
        self.jobs.try_send(job).map_err(|error| match error {
            mpsc::error::TrySendError::Full(_) => anyhow!("MCP server request queue is full"),
            mpsc::error::TrySendError::Closed(_) => {
                anyhow!("MCP session is closed; reconnect the server")
            }
        })?;
        interruptible(&stop, deadline, async {
            result
                .await
                .map_err(|_| anyhow!("MCP session closed before replying"))?
        })
        .await
    }
}

fn deadline(duration: Duration) -> Result<Instant> {
    Instant::now()
        .checked_add(duration)
        .ok_or_else(|| anyhow!("MCP timeout is too large"))
}

async fn interruptible<T>(
    stop: &CancellationToken,
    deadline: Instant,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {
        biased;
        _ = stop.cancelled() => bail!("MCP request cancelled"),
        _ = sleep_until(deadline) => bail!("MCP request timed out"),
        result = work => result,
    }
}

#[derive(Default)]
struct BoundedJson(Vec<u8>);

impl Write for BoundedJson {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_FRAME - self.0.len() {
            return Err(io::Error::other("MCP request exceeds the size limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(value: &Value) -> Result<Vec<u8>> {
    let mut bytes = BoundedJson::default();
    serde_json::to_writer(&mut bytes, value)
        .map_err(|_| anyhow!("MCP request exceeds the size limit"))?;
    Ok(bytes.0)
}

struct Session {
    wire: Wire,
    next_id: u64,
    string_ids: bool,
    capabilities: Value,
}

impl Session {
    async fn initialize(&mut self) -> Result<Option<String>> {
        let requested_version = if self.wire.legacy() {
            LEGACY_VERSION
        } else {
            LATEST_VERSION
        };
        let id = self.id();
        let result = self
            .exchange(
                &id,
                "initialize",
                &encode(&json!({
                    "protocolVersion": requested_version,
                    "capabilities": {},
                    "clientInfo": {"name": "Shob", "version": env!("CARGO_PKG_VERSION")},
                }))?,
            )
            .await?;
        let version = result.get("protocolVersion").and_then(Value::as_str);
        let version = match version {
            Some(version @ (LATEST_VERSION | "2025-06-18" | "2025-03-26" | LEGACY_VERSION)) => {
                version
            }
            _ => bail!("MCP server negotiated an unsupported protocol version"),
        };
        self.wire.set_version(version);
        let Value::Object(mut result) = result else {
            unreachable!()
        };
        let capabilities = result
            .remove("capabilities")
            .filter(Value::is_object)
            .ok_or_else(|| anyhow!("Invalid MCP initialization capabilities"))?;
        self.wire
            .send(
                encode(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?,
                false,
                false,
            )
            .await?;
        self.capabilities = capabilities;
        Ok(match result.remove("instructions") {
            Some(Value::String(text)) => Some(text),
            _ => None,
        })
    }

    fn id(&mut self) -> Value {
        self.next_id += 1;
        if self.string_ids {
            Value::String(self.next_id.to_string())
        } else {
            self.next_id.into()
        }
    }

    async fn serve(mut self, mut pending: mpsc::Receiver<Job>) {
        loop {
            tokio::select! {
                biased;
                job = pending.recv() => {
                    let Some(job) = job else { break };
                    let result = self.perform(job.operation, &job.stop, job.deadline).await;
                    let _ = job.reply.send(result);
                    if self.wire.broken() { break; }
                }
                incoming = self.wire.recv() => {
                    let Ok(message) = incoming else { break };
                    let reply = timeout(CLEANUP_TIMEOUT, self.receive(message, None)).await;
                    if !matches!(reply, Ok(Ok(_))) { break; }
                }
            }
        }
        drop(pending);
        self.wire.close().await;
    }

    async fn perform(
        &mut self,
        operation: Operation,
        stop: &CancellationToken,
        deadline: Instant,
    ) -> Result<Reply> {
        if self.wire.is_expired() {
            self.wire.reset_session();
            if let Err(error) = interruptible(stop, deadline, self.initialize()).await {
                self.wire.expire();
                return Err(error);
            }
        }
        match operation {
            Operation::List(method, key) => self
                .catalog(method, key, stop, deadline)
                .await
                .map(Reply::Catalog),
            Operation::Call(params) => {
                ensure!(
                    self.capabilities.get("tools").is_some_and(Value::is_object),
                    "MCP server does not offer tools"
                );
                self.request("tools/call", &params, stop, deadline)
                    .await
                    .map(Reply::Tool)
            }
        }
    }

    async fn catalog(
        &mut self,
        method: &str,
        key: &str,
        stop: &CancellationToken,
        deadline: Instant,
    ) -> Result<Vec<Value>> {
        if !self.capabilities.get(key).is_some_and(Value::is_object) {
            return Ok(Vec::new());
        }
        let mut items = Vec::new();
        let mut cursor = None;
        let mut seen = Vec::new();
        let mut budget = MAX_CATALOG_BYTES;
        for _ in 0..MAX_PAGES {
            let params = match cursor {
                Some(cursor) => encode(&json!({"cursor": cursor}))?,
                None => b"{}".to_vec(),
            };
            let result = self.request(method, &params, stop, deadline).await?;
            let Value::Object(mut page) = result else {
                bail!("Invalid MCP catalog page")
            };
            let Some(Value::Array(entries)) = page.remove(key) else {
                bail!("Invalid MCP catalog entries")
            };
            ensure!(
                entries.len() <= MAX_CATALOG_ITEMS - items.len(),
                "MCP catalog exceeds the item limit"
            );
            for item in &entries {
                serde_json::to_writer(Budget(&mut budget), item)
                    .map_err(|_| anyhow!("MCP catalog exceeds the size limit"))?;
            }
            items.extend(entries);
            match page.remove("nextCursor") {
                None | Some(Value::Null) => return Ok(items),
                Some(Value::String(next))
                    if !next.is_empty() && next.len() <= 8192 && !seen.contains(&next) =>
                {
                    seen.push(next.clone());
                    cursor = Some(next);
                }
                _ => bail!("Invalid or repeated MCP catalog cursor"),
            }
        }
        bail!("MCP catalog exceeds the page limit")
    }

    async fn request(
        &mut self,
        method: &str,
        params: &[u8],
        stop: &CancellationToken,
        deadline: Instant,
    ) -> Result<Value> {
        ensure!(!stop.is_cancelled(), "MCP request cancelled");
        ensure!(Instant::now() < deadline, "MCP request timed out");
        let id = self.id();
        let reason = tokio::select! {
            biased;
            _ = stop.cancelled() => "cancelled",
            _ = sleep_until(deadline) => "timed out",
            result = self.exchange(&id, method, params) => return result,
        };
        if !self.wire.broken() {
            let cancel = encode(&json!({
                "jsonrpc": "2.0", "method": "notifications/cancelled",
                "params": {"requestId": id, "reason": reason},
            }))?;
            let _ = timeout(CLEANUP_TIMEOUT, self.wire.send(cancel, false, false)).await;
        }
        bail!("MCP request {reason}")
    }

    async fn exchange(&mut self, id: &Value, method: &str, params: &[u8]) -> Result<Value> {
        let mut message = encode(&json!({"jsonrpc": "2.0", "id": id, "method": method}))?;
        message.pop(); // Append bounded, already encoded params to the JSON object.
        ensure!(
            message.len() + params.len() + 11 <= MAX_FRAME,
            "MCP request exceeds the size limit"
        );
        message.extend_from_slice(b",\"params\":");
        message.extend_from_slice(params);
        message.push(b'}');
        let response = self
            .wire
            .send(message, true, method == "initialize")
            .await?;
        if let Some(response) = response {
            if wire::has_type(&response, "application/json") {
                let message = wire::read_json(response).await?;
                return self
                    .receive(message, Some(id))
                    .await?
                    .ok_or_else(|| anyhow!("MCP HTTP reply did not match the request"));
            }
            let mut stream = wire::EventReply::new(response)?;
            loop {
                let message = stream.next(&mut self.wire).await?;
                if let Some(result) = self.receive(message, Some(id)).await? {
                    return Ok(result);
                }
            }
        }
        loop {
            let message = self.wire.recv().await?;
            if let Some(result) = self.receive(message, Some(id)).await? {
                return Ok(result);
            }
        }
    }

    async fn receive(&mut self, message: Value, expected: Option<&Value>) -> Result<Option<Value>> {
        let Value::Object(mut message) = message else {
            bail!("Invalid MCP JSON-RPC message")
        };
        ensure!(
            message.get("jsonrpc").and_then(Value::as_str) == Some("2.0"),
            "Invalid MCP JSON-RPC version"
        );
        let id = message.remove("id");
        if let Some(method) = message.remove("method") {
            let method = method
                .as_str()
                .ok_or_else(|| anyhow!("Invalid MCP JSON-RPC method"))?;
            if let Some(id) = id {
                ensure!(
                    id.is_string() || id.as_i64().is_some() || id.as_u64().is_some(),
                    "Invalid MCP server request ID"
                );
                let answer = if method == "ping" {
                    json!({"jsonrpc": "2.0", "id": id, "result": {}})
                } else {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not supported"}})
                };
                self.wire.send(encode(&answer)?, false, false).await?;
            }
        } else if expected.is_some() && id.as_ref() == expected {
            return match (message.remove("result"), message.remove("error")) {
                (Some(result), None) => Ok(Some(result)),
                (None, Some(error)) => {
                    let code = error
                        .get("code")
                        .and_then(Value::as_i64)
                        .ok_or_else(|| anyhow!("Invalid MCP JSON-RPC error"))?;
                    // Server-controlled messages and data may contain secrets.
                    bail!("MCP server returned JSON-RPC error {code}")
                }
                _ => bail!("Invalid MCP JSON-RPC response"),
            };
        }
        Ok(None)
    }
}

struct Budget<'a>(&'a mut usize);

impl Write for Budget<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        *self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("MCP catalog exceeds the size limit"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
