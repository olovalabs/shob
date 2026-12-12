use super::super::{build_request, prepare_request, run_stream};
use super::*;
use crate::event_stream::create_assistant_message_event_stream_with_cancellation;
use crate::types::{Content, ToolResultMessage, ToolResultRole, UserMessage};
use crate::AssistantMessageEventStream;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::handshake::server::Request;

struct Session {
    model: Model,
    opts: SimpleStreamOptions,
    ctx: Context,
    pool: Arc<Mutex<Pool>>,
    http: reqwest::Client,
    url: String,
}

impl Session {
    async fn new() -> (Self, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let session = Self {
            model: Model::new(
                "codex",
                "Codex",
                Api::OpenaiCodexResponses,
                "openai-codex",
                "https://chatgpt.com/backend-api",
            ),
            opts: SimpleStreamOptions {
                api_key: Some("fixture-token".into()),
                session_id: Some("thread-a".into()),
                ..Default::default()
            },
            ctx: Context::new(vec![UserMessage::new("Read file.rs", 0).into()]),
            pool: Arc::default(),
            http: reqwest::Client::builder()
                .no_proxy()
                .http1_only()
                .build()
                .unwrap(),
            url: format!("http://{}/codex/responses", listener.local_addr().unwrap()),
        };
        (session, listener)
    }

    fn request(&self) -> AssistantMessageEventStream {
        let mut req = prepare_request(
            &self.model,
            &self.ctx,
            &self.opts,
            &None,
            false,
            true,
            build_request,
        )
        .unwrap();
        req.url = Some(self.url.clone());
        let attempt = Pool::checkout(&self.pool, &self.model, &self.ctx, &self.opts);
        let (mut producer, stream) =
            create_assistant_message_event_stream_with_cancellation(&self.opts.signal);
        let mut opts = self.opts.clone();
        opts.signal = producer.cancellation_token();
        let http = self.http.clone();
        let model = self.model.clone();
        tokio::spawn(async move {
            run_stream(&mut producer, http, &model, Ok(req), &opts, attempt).await;
        });
        stream
    }
}

async fn accept(listener: &TcpListener) -> WebSocketStream<TcpStream> {
    let socket = listener.accept().await.unwrap().0;
    tokio_tungstenite::accept_hdr_async(socket, |request: &Request, response| {
        assert_eq!(
            request.headers()["openai-beta"],
            "responses_websockets=2026-02-06"
        );
        assert_eq!(request.headers()["authorization"], "Bearer fixture-token");
        Ok(response)
    })
    .await
    .unwrap()
}

async fn read_create(socket: &mut WebSocketStream<TcpStream>) -> Value {
    let frame = socket.next().await.unwrap().unwrap();
    let value: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
    assert_eq!(value["type"], "response.create");
    assert_eq!(value["prompt_cache_key"], "thread-a");
    assert_eq!(value["store"], false);
    assert!(value.get("stream").is_none());
    value
}

#[tokio::test]
async fn tool_result_uses_same_socket_then_rejected_chain_replays_complete_transcript_once() {
    let (mut session, listener) = Session::new().await;
    session.ctx.system_prompt = Some("Inspect the repository.".into());
    session.ctx.messages[0] = UserMessage::new("a".repeat(32 * 1024), 0).into();
    let first = session.request();
    let mut socket = accept(&listener).await;
    let initial = read_create(&mut socket).await;
    assert!(initial.get("previous_response_id").is_none());
    let response = json!({"type":"response.completed","response":{"id":"resp_1","status":"completed","output":[
        {"type":"reasoning","id":"rs_1","encrypted_content":"opaque","summary":[]},
        {"type":"function_call","id":"fc_1","call_id":"call_1","name":"read","arguments":"{\"path\":\"file.rs\"}"}
    ]}});
    socket
        .send(Frame::text(response.to_string()))
        .await
        .unwrap();
    let message = first.result().await.unwrap();
    assert_eq!(message.stop_reason, StopReason::ToolUse);
    session.ctx.messages.push(message.into());
    session.ctx.messages.push(
        ToolResultMessage {
            role: ToolResultRole,
            tool_call_id: "call_1|fc_1".into(),
            tool_name: "read".into(),
            content: vec![Content::text("file contents")],
            details: None,
            usage: None,
            added_tool_names: Vec::new(),
            is_error: false,
            timestamp: 1,
        }
        .into(),
    );
    let full = build_request(&session.model, &session.ctx, &session.opts);
    let second = session.request();
    let delta = tokio::select! {
        frame = read_create(&mut socket) => frame,
        _ = listener.accept() => panic!("did not reuse the connection"),
    };
    assert_eq!(delta["previous_response_id"], "resp_1");
    assert_eq!(delta["input"], json!([full["input"][3]]));
    assert_eq!(delta["input"][0]["type"], "function_call_output");
    let full_bytes = serde_json::to_vec(&full).unwrap().len();
    let delta_bytes = serde_json::to_vec(&delta).unwrap().len();
    assert!(delta_bytes < full_bytes - 32 * 1024);
    eprintln!("Codex tool continuation: full POST {full_bytes} bytes, incremental WebSocket {delta_bytes} bytes (JSON payloads)");
    socket
        .send(Frame::text(
            r#"{"type":"response.created","response":{"id":"transient"}}"#,
        ))
        .await
        .unwrap();
    socket
        .send(Frame::text(
            r#"{"type":"error","error":{"code":"previous_response_not_found"}}"#,
        ))
        .await
        .unwrap();
    let mut fallback = BufReader::new(listener.accept().await.unwrap().0);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert_ne!(fallback.read_line(&mut headers).await.unwrap(), 0);
    }
    assert!(headers.starts_with("POST /codex/responses "));
    assert!(!headers.to_ascii_lowercase().contains("openai-beta:"));
    let len = headers
        .to_ascii_lowercase()
        .lines()
        .find_map(|s| s.strip_prefix("content-length: "))
        .unwrap()
        .parse::<usize>()
        .unwrap();
    let mut bytes = vec![0; len];
    fallback.read_exact(&mut bytes).await.unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), full);
    assert_eq!(full["input"][1]["encrypted_content"], "opaque");
    assert!(full.get("previous_response_id").is_none());
    let data = "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n";
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{data}",
        data.len()
    );
    fallback
        .get_mut()
        .write_all(reply.as_bytes())
        .await
        .unwrap();
    let result = second.result().await.unwrap();
    assert_eq!(result.stop_reason, StopReason::Stop);
    assert!(result.response_id.is_none());
    assert!(session.pool.lock().unwrap().idle.is_none());
}

#[tokio::test]
async fn dropped_socket_after_output_or_cancel_does_not_post_a_second_request() {
    for cancel in [false, true] {
        let (session, listener) = Session::new().await;
        let stream = session.request();
        let mut socket = accept(&listener).await;
        read_create(&mut socket).await;
        if cancel {
            session.opts.signal.cancel();
        } else {
            socket
                .send(Frame::text(
                    r#"{"type":"response.output_text.delta","output_index":0,"delta":"visible"}"#,
                ))
                .await
                .unwrap();
            socket.close(None).await.unwrap();
        }
        let result = tokio::select! {
            value = stream.result() => value.unwrap(),
            _ = listener.accept() => panic!("replayed interrupted request"),
        };
        if cancel {
            assert_eq!(result.stop_reason, StopReason::Aborted);
        } else {
            assert_eq!(result.stop_reason, StopReason::Error);
            assert!(matches!(&result.content[0], Content::Text(text) if text.text == "visible"));
        }
        assert!(session.pool.lock().unwrap().idle.is_none());
    }
}

#[tokio::test]
async fn edited_assistant_message_cannot_reuse_its_original_response_id() {
    let (mut session, listener) = Session::new().await;
    let first = session.request();
    let mut socket = accept(&listener).await;
    read_create(&mut socket).await;
    let response = json!({"type":"response.completed","response":{"id":"r","status":"completed","output":[
        {"type":"message","role":"assistant","id":"m","content":[{"type":"output_text","text":"first"}]}
    ]}});
    socket
        .send(Frame::text(response.to_string()))
        .await
        .unwrap();
    let mut message = first.result().await.unwrap();
    assert_eq!(message.response_id.as_deref(), Some("r"));
    message.content = vec![Content::text("edited")];
    session.ctx.messages.push(message.into());
    session
        .ctx
        .messages
        .push(UserMessage::new("continue", 1).into());
    let next = session.request();
    let incoming = accept(&listener);
    tokio::pin!(incoming);
    let mut fresh = tokio::select! {
        socket = &mut incoming => socket,
        msg = socket.next() => {
            assert!(!matches!(msg, Some(Ok(Frame::Text(_)))));
            incoming.await
        },
    };
    let create = read_create(&mut fresh).await;
    assert!(create.get("previous_response_id").is_none());
    assert_eq!(create["input"][1]["content"][0]["text"], "edited");
    fresh.send(Frame::text(response.to_string())).await.unwrap();
    assert_eq!(next.result().await.unwrap().stop_reason, StopReason::Stop);
}

#[test]
fn prefix_changes_disable_incremental_replay() {
    let url = "https://chatgpt.com/backend-api/codex/responses";
    let mut headers = Headers::from([("authorization".into(), "Bearer first".into())]);
    let mut body = json!({"model":"m","prompt_cache_key":"a","tools":["read"],"instructions":"plan","input":[{"role":"user","content":"first"}]});
    let (prior, _) = stamp(url, &headers, &body, None);
    body["input"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"assistant"}));
    assert!(stamp(url, &headers, &body, Some(&prior)).1);
    for field in ["model", "prompt_cache_key", "tools", "instructions"] {
        let mut changed = body.clone();
        changed[field] = json!("other");
        assert!(!stamp(url, &headers, &changed, Some(&prior)).1);
    }
    let mut changed = body.clone();
    changed["input"][0]["content"] = json!("compacted");
    assert!(!stamp(url, &headers, &changed, Some(&prior)).1);
    headers.insert("authorization".into(), "Bearer renewed".into());
    assert!(!stamp(url, &headers, &body, Some(&prior)).1);
}
