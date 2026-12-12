//! Connection-local Responses v2. A lease owns the socket exclusively until
//! a completed response; no durable message or request body is ever shortened.
use super::{
    apply_response_metadata, AssistantMessage, Context, Message, Model, SimpleStreamOptions,
    StopReason,
};
use crate::{AiError, Api};
use futures::{SinkExt, StreamExt};
use serde::ser::{SerializeMap, Serializer};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::{timeout, timeout_at, Instant};
use tokio_tungstenite::tungstenite::{
    handshake::{client::generate_key, derive_accept_key},
    protocol::{Role, WebSocketConfig},
    Message as Frame,
};
use tokio_tungstenite::WebSocketStream;

type Socket = WebSocketStream<reqwest::Upgraded>;
type Headers = BTreeMap<String, String>;
const MAX_FRAME: usize = 16 * 1024 * 1024;
const IDLE_LIMIT: Duration = Duration::from_secs(240);
const CONNECT_LIMIT: Duration = Duration::from_secs(5);
const COOLDOWN: Duration = Duration::from_secs(60);

#[cfg(test)]
mod tests;

/// Use the same trusted endpoint for connection warmup and authenticated upgrades.
pub fn codex_websocket_endpoint(model: &Model) -> Option<&'static str> {
    if model.api == Api::OpenaiCodexResponses
        && matches!(
            model.provider.as_str(),
            "openai-codex" | "openai-codex-device"
        )
        && matches!(
            model.base_url.trim_end_matches('/'),
            "https://chatgpt.com/backend-api"
                | "https://chatgpt.com/backend-api/codex"
                | "https://chatgpt.com/backend-api/codex/responses"
        )
    {
        Some("https://chatgpt.com/backend-api/codex/responses")
    } else {
        None
    }
}

#[derive(Default)]
pub(super) struct Pool {
    generation: u64,
    idle: Option<Box<Idle>>,
    retry_at: Option<Instant>,
}

struct Idle {
    socket: Socket,
    completed: Instant,
    response_id: String,
    output: [u8; 32],
    request: Stamp,
}

struct Stamp {
    input_count: usize,
    digest: [u8; 32],
}

pub(super) struct Attempt {
    pool: Arc<Mutex<Pool>>,
    generation: u64,
    previous: Option<Box<Idle>>,
    output_count: usize,
}

fn fingerprint(value: &impl serde::Serialize) -> [u8; 32] {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, value).expect("serializable response content");
    hash.finalize().into()
}

impl Pool {
    pub(super) fn checkout(
        pool: &Arc<Mutex<Self>>,
        model: &Model,
        ctx: &Context,
        opts: &SimpleStreamOptions,
    ) -> Option<Attempt> {
        let (generation, idle) = {
            let mut state = pool.lock().unwrap_or_else(|e| e.into_inner());
            state.generation = state.generation.wrapping_add(1);
            if state.retry_at.is_some_and(|t| t > Instant::now()) {
                return None;
            }
            (state.generation, state.idle.take())
        };
        if codex_websocket_endpoint(model).is_none()
            || opts
                .session_id
                .as_deref()
                .is_none_or(|id| id.trim().is_empty())
            || opts.cache_retention == super::CacheRetention::None
            || opts.signal.is_cancelled()
        {
            return None;
        }
        let mut output_count = 0;
        let previous = idle.filter(|prior| {
            if prior.completed.elapsed() >= IDLE_LIMIT {
                return false;
            }
            let Some(last) = ctx.messages.iter().rev().find_map(|m| match m {
                Message::Assistant(a) => Some(a),
                _ => None,
            }) else {
                return false;
            };
            output_count = last.content.len();
            last.response_id.as_deref() == Some(prior.response_id.as_str())
                && last.model == model.id
                && last.provider == model.provider
                && last.api == model.api
                && matches!(last.stop_reason, StopReason::Stop | StopReason::ToolUse)
                && fingerprint(&last.content) == prior.output
        });
        Some(Attempt {
            pool: pool.clone(),
            generation,
            previous,
            output_count,
        })
    }
}

// Digest the actual wire prefix, including instructions, tools, request options,
// endpoint and routed credentials. Nothing from the prompt is kept in the pool.
fn stamp(url: &str, headers: &Headers, body: &Value, prior: Option<&Stamp>) -> (Stamp, bool) {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &(url, headers)).expect("serializable headers");
    for (k, v) in body.as_object().unwrap() {
        if k != "input" {
            serde_json::to_writer(&mut hash, &(k, v)).expect("serializable request setting");
        }
    }
    let input = body["input"].as_array().unwrap();
    let mut matches = false;
    for (index, item) in input.iter().enumerate() {
        if let Some(prior) = prior.filter(|p| p.input_count == index) {
            matches = <[u8; 32]>::from(hash.clone().finalize()) == prior.digest;
        }
        serde_json::to_writer(&mut hash, item).expect("serializable request item");
    }
    (
        Stamp {
            input_count: input.len(),
            digest: hash.finalize().into(),
        },
        matches,
    )
}

fn create_frame(body: &Value, previous: Option<(&str, usize)>) -> serde_json::Result<Frame> {
    let mut encoder = serde_json::Serializer::new(Vec::new());
    let mut map = encoder.serialize_map(None)?;
    map.serialize_entry("type", "response.create")?;
    for (key, value) in body.as_object().unwrap() {
        match (key.as_str(), previous) {
            ("type" | "stream" | "background" | "previous_response_id", _) => continue,
            ("input", Some((id, offset))) => {
                map.serialize_entry("previous_response_id", id)?;
                map.serialize_entry("input", &value.as_array().unwrap()[offset..])?;
            }
            _ => map.serialize_entry(key, value)?,
        }
    }
    map.end()?;
    Ok(Frame::text(
        String::from_utf8(encoder.into_inner()).expect("JSON is UTF-8"),
    ))
}

async fn upgrade(http: &reqwest::Client, url: &str, headers: &Headers) -> Option<Socket> {
    let key = generate_key();
    let mut request = http.get(url).version(reqwest::Version::HTTP_11);
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("connection")
            || name.eq_ignore_ascii_case("upgrade")
            || name
                .get(..14)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("sec-websocket-"))
        {
            return None;
        }
        if !name.eq_ignore_ascii_case("openai-beta") {
            request = request.header(name, value);
        }
    }
    let response = request
        .header("OpenAI-Beta", "responses_websockets=2026-02-06")
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", &key)
        .send()
        .await
        .ok()?;
    let headers = response.headers();
    if response.status() != reqwest::StatusCode::SWITCHING_PROTOCOLS
        || response.url().as_str() != url
        || !headers
            .get("upgrade")?
            .to_str()
            .ok()?
            .eq_ignore_ascii_case("websocket")
        || !headers
            .get("connection")?
            .to_str()
            .ok()?
            .split(',')
            .any(|s| s.trim().eq_ignore_ascii_case("upgrade"))
        || headers.get("sec-websocket-accept")?.as_bytes()
            != derive_accept_key(key.as_bytes()).as_bytes()
        || headers.contains_key("sec-websocket-extensions")
        || headers.contains_key("sec-websocket-protocol")
    {
        return None;
    }
    let config = WebSocketConfig::default()
        .read_buffer_size(16 * 1024)
        .write_buffer_size(16 * 1024)
        .max_frame_size(Some(MAX_FRAME))
        .max_message_size(Some(MAX_FRAME))
        .max_write_buffer_size(MAX_FRAME + 1024);
    Some(Socket::from_raw_socket(response.upgrade().await.ok()?, Role::Client, Some(config)).await)
}

fn error(message: &str) -> AiError {
    AiError::Http {
        status: None,
        message: message.into(),
    }
}

async fn receive(socket: &mut Socket) -> Result<Value, AiError> {
    loop {
        let frame = match socket.next().await {
            Some(Ok(frame @ (Frame::Text(_) | Frame::Binary(_)))) => frame,
            Some(Ok(Frame::Ping(_) | Frame::Pong(_))) => continue,
            _ => return Err(error("Codex WebSocket closed before a terminal response")),
        };
        return serde_json::from_slice(frame.into_data().as_ref())
            .map_err(|_| error("Invalid Codex WebSocket event"));
    }
}

pub(super) struct Stream {
    attempt: Attempt,
    socket: Socket,
    request: Stamp,
    pending: Option<Value>,
    deadline: Instant,
}

impl Attempt {
    fn update(&self, idle: Option<Box<Idle>>) {
        let mut pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
        if pool.generation == self.generation {
            pool.retry_at = idle.is_none().then(|| Instant::now() + COOLDOWN);
            pool.idle = idle;
        }
    }

    pub(super) async fn start(
        mut self,
        http: &reqwest::Client,
        url: &str,
        headers: &Headers,
        body: &Value,
        opts: &SimpleStreamOptions,
        out: &mut AssistantMessage,
    ) -> Option<Stream> {
        if !headers
            .keys()
            .any(|name| name.eq_ignore_ascii_case("authorization"))
        {
            return None;
        }
        let deadline = Instant::now().checked_add(opts.request_timeout())?;
        let input = body.get("input")?.as_array()?;
        let (request, same_prefix) = stamp(
            url,
            headers,
            body,
            self.previous.as_ref().map(|p| &p.request),
        );
        let previous = self.previous.take().filter(|p| {
            let offset = p.request.input_count + self.output_count;
            same_prefix
                && offset < input.len()
                && input[p.request.input_count..offset].iter().all(|i| {
                    matches!(
                        i["type"].as_str(),
                        Some("message" | "function_call" | "custom_tool_call" | "reasoning")
                    )
                })
                && input[offset..].iter().all(|i| {
                    i["role"] == "user"
                        || matches!(
                            i["type"].as_str(),
                            Some("function_call_output" | "custom_tool_call_output")
                        )
                })
        });
        let output_count = self.output_count;
        let open = async {
            let link = previous
                .as_ref()
                .map(|p| (p.response_id.as_str(), p.request.input_count + output_count));
            let frame = create_frame(body, link).ok()?;
            if frame.len() > MAX_FRAME {
                return None;
            }
            let mut socket = match previous {
                Some(p) => p.socket,
                None => timeout(CONNECT_LIMIT, upgrade(http, url, headers))
                    .await
                    .ok()??,
            };
            socket.send(frame).await.ok()?;
            // No event has been published yet. Only pre-output failures may
            // retry over SSE; once handed off this socket is the sole source.
            loop {
                let value = receive(&mut socket).await.ok()?;
                match value.get("type")?.as_str()? {
                    "response.created" | "response.in_progress" | "response.queued" => {
                        apply_response_metadata(out, &value["response"]);
                    }
                    "codex.rate_limits" => continue,
                    "error" | "response.failed" => {
                        let code = value["error"]["code"]
                            .as_str()
                            .or_else(|| value["response"]["error"]["code"].as_str());
                        if !matches!(
                            code,
                            Some(
                                "rate_limit_exceeded"
                                    | "insufficient_quota"
                                    | "invalid_api_key"
                                    | "usage_limit_reached"
                                    | "context_length_exceeded"
                            )
                        ) {
                            return None;
                        }
                        return Some((socket, value));
                    }
                    _ => return Some((socket, value)),
                }
            }
        };
        let first_deadline = read_deadline(deadline, opts);
        let result = tokio::select! {
            biased;
            _ = opts.signal.cancelled() => return None,
            result = timeout_at(first_deadline, open) => result.ok().flatten(),
        };
        let Some((socket, pending)) = result else {
            self.update(None);
            return None;
        };
        Some(Stream {
            attempt: self,
            socket,
            request,
            pending: Some(pending),
            deadline,
        })
    }
}

fn read_deadline(deadline: Instant, opts: &SimpleStreamOptions) -> Instant {
    opts.stream_idle_timeout()
        .and_then(|idle| Instant::now().checked_add(idle))
        .map_or(deadline, |idle| deadline.min(idle))
}

impl Stream {
    pub(super) async fn next_before(
        &mut self,
        flush: Option<Instant>,
        opts: &SimpleStreamOptions,
    ) -> Option<Result<Value, AiError>> {
        let read = async {
            if let Some(value) = self.pending.take() {
                return Ok(value);
            }
            timeout_at(
                read_deadline(self.deadline, opts),
                receive(&mut self.socket),
            )
            .await
            .map_err(|_| error("Codex WebSocket timed out"))?
        };
        tokio::select! {
            biased;
            _ = opts.signal.cancelled() => Some(Err(AiError::Abort { message: "Request aborted".into() })),
            _ = tokio::time::sleep_until(flush.unwrap_or(self.deadline)), if flush.is_some() => None,
            result = read => Some(result),
        }
    }

    pub(super) fn complete(self, out: &AssistantMessage) {
        let Some(id) = out
            .response_id
            .as_deref()
            .filter(|id| !id.is_empty() && id.len() <= 256)
        else {
            return;
        };
        if out.content.is_empty() {
            return;
        }
        self.attempt.update(Some(Box::new(Idle {
            socket: self.socket,
            request: self.request,
            completed: Instant::now(),
            response_id: id.to_owned(),
            output: fingerprint(&out.content),
        })));
    }
}
