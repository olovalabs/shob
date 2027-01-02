use std::{future, io, path::Path, process::Stdio, time::Duration};

use anyhow::{Result, anyhow, bail, ensure};
use bytes::Bytes;
use futures_util::{StreamExt, stream::BoxStream};
use reqwest::{
    Method, RequestBuilder, Response, StatusCode,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue},
};
use serde_json::Value;
use sse_stream::{Sse, SseByteStream};
use tokio::{
    io::AsyncWriteExt,
    process::{Child, ChildStdin, ChildStdout, Command},
    time::{sleep, timeout},
};
use tokio_util::codec::{FramedRead, LinesCodec};
use url::{Host, Url};

use super::{Authorization, CLEANUP_TIMEOUT, Connection, MAX_FRAME};

const JSON: &str = "application/json";
const SSE: &str = "text/event-stream";
const HTTP_ACCEPT: &str = "application/json, text/event-stream";
const SESSION: &str = "mcp-session-id";
const VERSION: &str = "mcp-protocol-version";
const LAST_EVENT: &str = "last-event-id";

pub(super) enum Wire {
    Stdio(StdioWire),
    Http(Remote),
    Sse {
        remote: Remote,
        events: Events,
        broken: bool,
    },
}

pub(super) struct StdioWire {
    child: Child,
    input: ChildStdin,
    output: FramedRead<ChildStdout, LinesCodec>,
    broken: bool,
}

pub(super) struct Remote {
    client: reqwest::Client,
    url: Url,
    authorization: Option<Authorization>,
    session: Option<HeaderValue>,
    version: Option<HeaderValue>,
    expired: bool,
}

impl Wire {
    pub(super) async fn open(connection: Connection) -> Result<Self> {
        Ok(match connection {
            Connection::Stdio {
                command,
                args,
                cwd,
                env,
            } => {
                let executable = Path::new(&command);
                let executable = if executable.is_relative()
                    && executable
                        .parent()
                        .is_some_and(|parent| !parent.as_os_str().is_empty())
                {
                    cwd.join(executable)
                } else {
                    command.into()
                };
                let mut child = Command::new(executable)
                    .args(args)
                    .current_dir(cwd)
                    .env_clear()
                    .envs(env)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|error| {
                        anyhow!("Could not start MCP subprocess ({})", error.kind())
                    })?;
                let input = child.stdin.take().expect("piped MCP stdin");
                let output = FramedRead::new(
                    child.stdout.take().expect("piped MCP stdout"),
                    LinesCodec::new_with_max_length(MAX_FRAME),
                );
                Self::Stdio(StdioWire {
                    child,
                    input,
                    output,
                    broken: false,
                })
            }
            Connection::StreamableHttp { url, authorization } => {
                Self::Http(Remote::new(url, authorization)?)
            }
            Connection::Sse { url, authorization } => {
                let mut remote = Remote::new(url, authorization)?;
                let response = remote
                    .execute(remote.request(Method::GET).header(ACCEPT, SSE))
                    .await?;
                let mut events = events(response)?;
                let endpoint = loop {
                    let Some(event) = events.next().await else {
                        bail!("MCP SSE stream closed before endpoint handshake")
                    };
                    let event = event.map_err(|_| anyhow!("Invalid or oversized MCP SSE event"))?;
                    if event.event.as_deref() == Some("endpoint") {
                        break event
                            .data
                            .filter(|endpoint| !endpoint.is_empty() && endpoint.len() <= 8192)
                            .ok_or_else(|| anyhow!("Invalid MCP SSE message endpoint"))?;
                    }
                };
                let url = remote
                    .url
                    .join(&endpoint)
                    .map_err(|_| anyhow!("Invalid MCP SSE message endpoint"))?;
                validate_url(&url, remote.authorization.is_some())?;
                ensure!(
                    url.origin() == remote.url.origin(),
                    "MCP SSE message endpoint must keep the approved origin"
                );
                remote.url = url;
                Self::Sse {
                    remote,
                    events,
                    broken: false,
                }
            }
        })
    }

    pub(super) fn legacy(&self) -> bool {
        matches!(self, Self::Sse { .. })
    }

    pub(super) fn set_version(&mut self, version: &str) {
        if let Self::Http(remote) = self {
            remote.version = Some(
                HeaderValue::from_str(version).expect("supported MCP version is a valid header"),
            );
        }
    }

    pub(super) fn is_expired(&self) -> bool {
        matches!(self, Self::Http(remote) if remote.expired)
    }

    pub(super) fn expire(&mut self) {
        if let Self::Http(remote) = self {
            remote.expired = true;
        }
    }

    pub(super) fn reset_session(&mut self) {
        if let Self::Http(remote) = self {
            remote.session = None;
            remote.version = None;
            remote.expired = false;
        }
    }

    pub(super) fn broken(&self) -> bool {
        match self {
            Self::Stdio(stdio) => stdio.broken,
            Self::Sse { broken, .. } => *broken,
            Self::Http(_) => false,
        }
    }

    pub(super) async fn send(
        &mut self,
        mut bytes: Vec<u8>,
        request: bool,
        initializing: bool,
    ) -> Result<Option<Response>> {
        match self {
            Self::Stdio(stdio) => {
                // write_all can be dropped mid-frame. Do not reuse this stream if that happens.
                stdio.broken = true;
                bytes.push(b'\n');
                stdio
                    .input
                    .write_all(&bytes)
                    .await
                    .map_err(|_| anyhow!("Could not write to MCP subprocess"))?;
                stdio.broken = false;
                Ok(None)
            }
            Self::Sse { remote, .. } => {
                let post = remote
                    .request(Method::POST)
                    .header(CONTENT_TYPE, JSON)
                    .body(bytes);
                remote.execute(post).await?;
                Ok(None)
            }
            Self::Http(remote) => {
                let post = remote
                    .request(Method::POST)
                    .header(ACCEPT, HTTP_ACCEPT)
                    .header(CONTENT_TYPE, JSON)
                    .body(bytes);
                let response = remote.execute(post).await?;
                if initializing {
                    remote.capture_session(&response)?;
                }
                Ok(request.then_some(response))
            }
        }
    }

    pub(super) async fn recv(&mut self) -> Result<Value> {
        match self {
            Self::Stdio(stdio) => {
                let result = match stdio.output.next().await {
                    Some(Ok(line)) => decode(line.as_bytes()),
                    Some(Err(_)) => Err(anyhow!("Invalid or oversized MCP subprocess frame")),
                    None => Err(anyhow!("MCP subprocess closed its output")),
                };
                stdio.broken = result.is_err();
                result
            }
            Self::Sse { events, broken, .. } => loop {
                match events.next().await {
                    Some(Ok(event)) => {
                        if let Some(data) = message_data(event) {
                            let result = decode(data.as_bytes());
                            *broken = result.is_err();
                            return result;
                        }
                    }
                    Some(Err(_)) => {
                        *broken = true;
                        bail!("Invalid or oversized MCP SSE event");
                    }
                    None => {
                        *broken = true;
                        bail!("MCP SSE stream closed");
                    }
                }
            },
            // A standalone GET stream is optional. Request-bound streams and resume GETs
            // are consumed by EventReply, not by this unsolicited-message reader.
            Self::Http(_) => future::pending().await,
        }
    }

    pub(super) async fn close(self) {
        match self {
            Self::Stdio(StdioWire {
                mut child, input, ..
            }) => {
                drop(input);
                let _ = timeout(CLEANUP_TIMEOUT, child.wait()).await;
                // kill_on_drop terminates children that did not exit on EOF.
            }
            Self::Http(remote) if remote.session.is_some() && !remote.expired => {
                let _ = timeout(CLEANUP_TIMEOUT, remote.request(Method::DELETE).send()).await;
            }
            _ => {}
        }
    }
}

impl Remote {
    fn new(url: Url, authorization: Option<Authorization>) -> Result<Self> {
        validate_url(&url, authorization.is_some())?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| anyhow!("Could not construct MCP HTTP client"))?;
        Ok(Self {
            client,
            url,
            authorization,
            session: None,
            version: None,
            expired: false,
        })
    }

    fn request(&self, method: Method) -> RequestBuilder {
        let mut request = self.client.request(method, self.url.clone());
        if let Some(authorization) = &self.authorization {
            request = request.header(AUTHORIZATION, authorization.0.clone());
        }
        if let Some(session) = &self.session {
            request = request.header(SESSION, session.clone());
        }
        if let Some(version) = &self.version {
            request = request.header(VERSION, version.clone());
        }
        request
    }

    async fn execute(&mut self, request: RequestBuilder) -> Result<Response> {
        let response = request
            .send()
            .await
            .map_err(|_| anyhow!("MCP HTTP request failed"))?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            bail!(
                "MCP server requires authorization; configure an approved Authorization environment variable or sign in through a trusted client"
            );
        }
        if status == StatusCode::NOT_FOUND && self.session.is_some() {
            self.expired = true;
            bail!("MCP server session expired");
        }
        ensure!(
            status.is_success(),
            "MCP HTTP request failed (status {})",
            status.as_u16()
        );
        Ok(response)
    }

    fn capture_session(&mut self, response: &Response) -> Result<()> {
        let ids = response.headers().get_all(SESSION);
        let mut values = ids.iter();
        if let Some(value) = values.next() {
            let id = value.as_bytes();
            ensure!(
                values.next().is_none()
                    && !id.is_empty()
                    && id.len() <= 1024
                    && id.iter().all(|b| (0x21..=0x7e).contains(b)),
                "Invalid MCP session ID"
            );
            let mut value = value.clone();
            value.set_sensitive(true);
            self.session = Some(value);
        }
        Ok(())
    }
}

fn validate_url(url: &Url, has_authorization: bool) -> Result<()> {
    ensure!(
        matches!(url.scheme(), "https" | "http")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "MCP endpoint must be an HTTP(S) URL without a userinfo or fragment"
    );
    if has_authorization && url.scheme() != "https" {
        let loopback = match url.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            Some(Host::Domain(host)) => host == "localhost",
            None => false,
        };
        ensure!(
            loopback,
            "MCP Authorization requires HTTPS except on loopback"
        );
    }
    Ok(())
}

pub(super) fn has_type(response: &Response, expected: &str) -> bool {
    response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .eq_ignore_ascii_case(expected)
        })
}

fn decode(bytes: &[u8]) -> Result<Value> {
    // serde_json diagnostics can include the received input; never pass them through.
    serde_json::from_slice(bytes).map_err(|_| anyhow!("Invalid MCP JSON-RPC payload"))
}

pub(super) async fn read_json(response: Response) -> Result<Value> {
    let length = response.content_length();
    ensure!(
        length.is_none_or(|length| length <= MAX_FRAME as u64),
        "MCP HTTP response exceeds the size limit"
    );
    let mut body = response.bytes_stream();
    let read_error = |_| anyhow!("Could not read MCP HTTP response");
    let first = body
        .next()
        .await
        .transpose()
        .map_err(read_error)?
        .unwrap_or_default();
    ensure!(
        first.len() <= MAX_FRAME,
        "MCP HTTP response exceeds the size limit"
    );
    let Some(second) = body.next().await.transpose().map_err(read_error)? else {
        return decode(&first);
    };
    let mut bytes = Vec::with_capacity(length.unwrap_or(0) as usize);
    bytes.extend_from_slice(&first);
    let mut next = Some(second);
    while let Some(chunk) = next {
        ensure!(
            chunk.len() <= MAX_FRAME - bytes.len(),
            "MCP HTTP response exceeds the size limit"
        );
        bytes.extend_from_slice(&chunk);
        next = body.next().await.transpose().map_err(read_error)?;
    }
    decode(&bytes)
}

type Events = SseByteStream<BoxStream<'static, io::Result<Bytes>>>;

fn events(response: Response) -> Result<Events> {
    ensure!(
        has_type(&response, SSE),
        "Expected MCP text/event-stream response"
    );
    let mut bound = EventBound::default();
    let chunks = response
        .bytes_stream()
        .map(move |chunk| {
            let chunk = chunk.map_err(|_| io::Error::from(io::ErrorKind::ConnectionReset))?;
            bound.update(&chunk)?;
            Ok(chunk)
        })
        .boxed();
    Ok(Events::new(chunks))
}

// Enforce the limit on the raw SSE event before the decoder buffers any field.
// CR, LF and CRLF (including across network chunks) are valid line endings.
#[derive(Default)]
struct EventBound {
    bytes: usize,
    line_has_bytes: bool,
    after_cr: bool,
}

#[cfg(test)]
#[test]
fn sse_size_limit_is_per_event_even_when_crlf_crosses_chunks() {
    let mut bound = EventBound::default();
    let full_line = vec![b'x'; MAX_FRAME - 2];
    bound.update(&full_line).unwrap();
    bound.update(b"\r").unwrap();
    bound.update(b"\n\r").unwrap();
    bound.update(b"\n").unwrap();
    bound.update(&full_line).unwrap();
    assert_eq!(
        bound.update(b"xxx").unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

impl EventBound {
    fn update(&mut self, chunk: &[u8]) -> io::Result<()> {
        for &byte in chunk {
            if std::mem::replace(&mut self.after_cr, byte == b'\r') && byte == b'\n' {
                continue;
            }
            self.bytes += 1;
            if self.bytes > MAX_FRAME {
                return Err(io::Error::from(io::ErrorKind::InvalidData));
            }
            if matches!(byte, b'\r' | b'\n') {
                if !std::mem::take(&mut self.line_has_bytes) {
                    self.bytes = 0;
                }
            } else {
                self.line_has_bytes = true;
            }
        }
        Ok(())
    }
}

fn message_data(event: Sse) -> Option<String> {
    match event.event.as_deref() {
        None | Some("" | "message") => event.data.filter(|data| !data.is_empty()),
        _ => None,
    }
}

pub(super) struct EventReply {
    events: Events,
    last_id: Option<HeaderValue>,
    retry: Duration,
    resumes: usize,
}

impl EventReply {
    pub(super) fn new(response: Response) -> Result<Self> {
        Ok(Self {
            events: events(response)?,
            last_id: None,
            retry: Duration::from_millis(250),
            resumes: 0,
        })
    }

    pub(super) async fn next(&mut self, wire: &mut Wire) -> Result<Value> {
        loop {
            match self.events.next().await {
                Some(Ok(mut event)) => {
                    if let Some(id) = event.id.take() {
                        ensure!(id.len() <= 1024, "MCP SSE event ID exceeds the size limit");
                        self.last_id = if id.is_empty() {
                            None
                        } else {
                            Some(
                                HeaderValue::from_str(&id)
                                    .map_err(|_| anyhow!("Invalid MCP SSE event ID"))?,
                            )
                        };
                    }
                    if let Some(retry) = event.retry {
                        self.retry = Duration::from_millis(retry.max(50));
                    }
                    if let Some(data) = message_data(event) {
                        return decode(data.as_bytes());
                    }
                }
                Some(Err(sse_stream::Error::Body(error)))
                    if error
                        .downcast_ref::<io::Error>()
                        .is_some_and(|error| error.kind() == io::ErrorKind::ConnectionReset) =>
                {
                    self.resume(wire).await?
                }
                Some(Err(_)) => bail!("Invalid or oversized MCP SSE event"),
                None => self.resume(wire).await?,
            }
        }
    }

    async fn resume(&mut self, wire: &mut Wire) -> Result<()> {
        let Some(mut id) = self.last_id.clone() else {
            bail!("MCP SSE response closed without a reply")
        };
        ensure!(
            self.resumes < 8,
            "MCP SSE response exceeded its resume limit"
        );
        self.resumes += 1;
        sleep(self.retry).await;
        let Wire::Http(remote) = wire else {
            unreachable!()
        };
        id.set_sensitive(true);
        let get = remote
            .request(Method::GET)
            .header(ACCEPT, SSE)
            .header(LAST_EVENT, id);
        self.events = events(remote.execute(get).await?)?;
        Ok(())
    }
}
