use super::*;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

fn options() -> Options {
    Options {
        timeout: Duration::from_secs(3),
        string_ids: true,
    }
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_keeps_process_and_negotiation_across_paginated_catalog_and_call() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"
        printf '%s\n' 'not a protocol message' >&2
        while IFS= read -r line; do
            case "$line" in
                *'"id":"1"'*'"method":"initialize"'*|*'"method":"initialize"'*'"id":"1"'*)
                    printf '%s\n' '{"jsonrpc":"2.0","id":"1","result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"instructions":"fixture instructions"}}' ;;
                *'"method":"notifications/initialized"'*) initialized=yes ;;
                *'"method":"tools/list"'*'"cursor":"page2"'*)
                    printf '%s\n' '{"jsonrpc":"2.0","id":"3","result":{"tools":[{"name":"second"}]}}' ;;
                *'"method":"tools/list"'*)
                    [ "$initialized" = yes ] || exit 1
                    printf '%s\n' '{"jsonrpc":"2.0","id":"2","result":{"tools":[{"name":"first"}],"nextCursor":"page2"}}' ;;
                *'"method":"tools/call"'*'"name":"second"'*'"value":15'*)
                    printf '%s\n' '{"jsonrpc":"2.0","id":"4","result":{"content":[{"type":"text","text":"fixture output"}]}}' ;;
                *) exit 1 ;;
            esac
        done
    "#;
    let stop = CancellationToken::new();
    let client = Client::connect_with_options(
        Connection::Stdio {
            command: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: dir.path().to_owned(),
            env: HashMap::new(),
        },
        options(),
        &stop,
    )
    .await
    .unwrap();
    assert_eq!(client.instructions(), Some("fixture instructions"));
    assert!(client.list_resources(&stop).await.unwrap().is_empty());
    assert_eq!(
        client.list_tools(&stop).await.unwrap(),
        vec![json!({"name":"first"}), json!({"name":"second"})]
    );
    let result = client
        .call_tool("second", json!({"value":15}), &stop)
        .await
        .unwrap();
    assert_eq!(result["content"][0]["text"], "fixture output");
}

struct Request {
    line: String,
    headers: HashMap<String, String>,
    body: Value,
    stream: TcpStream,
}

impl Request {
    async fn receive(listener: &TcpListener) -> Self {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        let mut headers = HashMap::new();
        loop {
            let mut header = String::new();
            assert!(stream.read_line(&mut header).await.unwrap() > 0);
            if header == "\r\n" {
                break;
            }
            let (key, value) = header.split_once(':').unwrap();
            headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
        }
        let len = headers
            .get("content-length")
            .map_or(0, |s| s.parse().unwrap());
        let mut body = vec![0; len];
        stream.read_exact(&mut body).await.unwrap();
        let body = if len == 0 {
            Value::Null
        } else {
            serde_json::from_slice(&body).unwrap()
        };
        Self {
            line: line.trim_end().to_owned(),
            headers,
            body,
            stream: stream.into_inner(),
        }
    }

    async fn answer(mut self, status: &str, headers: &str, body: &str) {
        let response = format!(
            "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        self.stream.write_all(response.as_bytes()).await.unwrap();
    }

    async fn result(self, headers: &str, value: Value) {
        let reply = json!({"jsonrpc":"2.0","id":self.body["id"],"result":value});
        self.answer(
            "200 OK",
            &format!("Content-Type: application/json\r\n{headers}"),
            &reply.to_string(),
        )
        .await;
    }

    async fn accepted(self) {
        self.answer("202 Accepted", "", "").await;
    }
}

async fn endpoint() -> (TcpListener, Url) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/mcp", listener.local_addr().unwrap())).unwrap();
    (listener, url)
}

fn init_result(version: &str) -> Value {
    json!({"protocolVersion":version,"capabilities":{"tools":{},"prompts":{},"resources":{}}})
}

#[tokio::test]
async fn streamable_http_resumes_with_session_auth_and_negotiated_version() {
    let (listener, url) = endpoint().await;
    let server = tokio::spawn(async move {
        let initialize = Request::receive(&listener).await;
        assert_eq!(initialize.line, "POST /mcp HTTP/1.1");
        assert_eq!(initialize.headers["authorization"], "Bearer fixture-token");
        assert_eq!(
            initialize.headers["accept"],
            "application/json, text/event-stream"
        );
        assert_eq!(initialize.body["method"], "initialize");
        assert!(!initialize.headers.contains_key("mcp-session-id"));
        initialize
            .result("MCP-Session-Id: session-1\r\n", init_result("2025-06-18"))
            .await;
        let initialized = Request::receive(&listener).await;
        assert_eq!(initialized.body["method"], "notifications/initialized");
        assert_eq!(initialized.headers["mcp-session-id"], "session-1");
        assert_eq!(initialized.headers["mcp-protocol-version"], "2025-06-18");
        initialized.accepted().await;
        let list = Request::receive(&listener).await;
        assert_eq!(list.body["method"], "prompts/list");
        let id = list.body["id"].clone();
        list.answer(
            "200 OK",
            "Content-Type: text/event-stream\r\n",
            "id: cursor-1\r\ndata:\r\n\r\nretry: 5\r\n\r\n",
        )
        .await;
        let resume = Request::receive(&listener).await;
        assert_eq!(resume.line, "GET /mcp HTTP/1.1");
        assert_eq!(resume.headers["last-event-id"], "cursor-1");
        assert_eq!(resume.headers["mcp-session-id"], "session-1");
        assert_eq!(resume.headers["authorization"], "Bearer fixture-token");
        assert_eq!(resume.headers["mcp-protocol-version"], "2025-06-18");
        let result = json!({"jsonrpc":"2.0","id":id,"result":{"prompts":[{"name":"fixture"}]}});
        resume
            .answer(
                "200 OK",
                "Content-Type: text/event-stream; charset=utf-8\r\n",
                &format!("id: cursor-2\ndata: {result}\n\n"),
            )
            .await;
        let disconnect = Request::receive(&listener).await;
        assert_eq!(disconnect.line, "DELETE /mcp HTTP/1.1");
        assert_eq!(disconnect.headers["mcp-session-id"], "session-1");
        disconnect.answer("204 No Content", "", "").await;
    });
    let stop = CancellationToken::new();
    let authorization = Some(Authorization::parse("Bearer fixture-token").unwrap());
    let client = Client::connect_with_options(
        Connection::StreamableHttp { url, authorization },
        options(),
        &stop,
    )
    .await
    .unwrap();
    assert_eq!(
        client.list_prompts(&stop).await.unwrap(),
        vec![json!({"name":"fixture"})]
    );
    drop(client);
    timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn streamable_http_cancel_notifies_server_and_next_request_still_works() {
    let (listener, url) = endpoint().await;
    let stop = CancellationToken::new();
    let call_cancel = stop.child_token();
    let cancel = call_cancel.clone();
    let server = tokio::spawn(async move {
        Request::receive(&listener)
            .await
            .result("", init_result(LATEST_VERSION))
            .await;
        Request::receive(&listener).await.accepted().await;
        let hung = Request::receive(&listener).await;
        assert_eq!(hung.body["method"], "tools/call");
        cancel.cancel();
        let cancellation = Request::receive(&listener).await;
        assert_eq!(cancellation.body["method"], "notifications/cancelled");
        assert_eq!(cancellation.body["params"]["requestId"], hung.body["id"]);
        cancellation.accepted().await;
        drop(hung);
        let next = Request::receive(&listener).await;
        assert_eq!(next.body["method"], "resources/list");
        next.result(
            "",
            json!({"resources":[{"uri":"fixture://local/resource"}]}),
        )
        .await;
    });
    let client = Client::connect(
        Connection::StreamableHttp {
            url,
            authorization: None,
        },
        &stop,
    )
    .await
    .unwrap();
    let error = client
        .call_tool("hang", json!({}), &call_cancel)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("cancelled"));
    assert_eq!(
        client.list_resources(&stop).await.unwrap()[0]["uri"],
        "fixture://local/resource"
    );
    timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn legacy_sse_retains_event_stream_and_posts_only_to_its_same_origin_endpoint() {
    let (listener, url) = endpoint().await;
    let server = tokio::spawn(async move {
        let channel = Request::receive(&listener).await;
        assert_eq!(channel.line, "GET /mcp HTTP/1.1");
        assert_eq!(channel.headers["authorization"], "Bearer fixture-token");
        let mut stream = channel.stream;
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\nevent: endpoint\r\ndata: /messages?session=fixture\r\n\r\n").await.unwrap();
        let initialize = Request::receive(&listener).await;
        assert_eq!(initialize.line, "POST /messages?session=fixture HTTP/1.1");
        assert_eq!(initialize.headers["authorization"], "Bearer fixture-token");
        assert_eq!(initialize.body["params"]["protocolVersion"], LEGACY_VERSION);
        let result = json!({"jsonrpc":"2.0","id":initialize.body["id"],"result":init_result(LEGACY_VERSION)});
        initialize.accepted().await;
        stream
            .write_all(format!("event: message\ndata: {result}\n\n").as_bytes())
            .await
            .unwrap();
        let initialized = Request::receive(&listener).await;
        assert_eq!(initialized.body["method"], "notifications/initialized");
        initialized.accepted().await;
        let list = Request::receive(&listener).await;
        assert_eq!(list.body["method"], "tools/list");
        let result =
            json!({"jsonrpc":"2.0","id":list.body["id"],"result":{"tools":[{"name":"fixture"}]}});
        list.accepted().await;
        stream
            .write_all(format!("data: {result}\n\n").as_bytes())
            .await
            .unwrap();
    });
    let stop = CancellationToken::new();
    let authorization = Some(Authorization::parse("Bearer fixture-token").unwrap());
    let client =
        Client::connect_with_options(Connection::Sse { url, authorization }, options(), &stop)
            .await
            .unwrap();
    assert_eq!(
        client.list_tools(&stop).await.unwrap(),
        vec![json!({"name":"fixture"})]
    );
    timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn legacy_endpoint_cannot_redirect_authorization_to_another_origin() {
    let (listener, url) = endpoint().await;
    let (other_listener, other) = endpoint().await;
    let server = tokio::spawn(async move {
        Request::receive(&listener)
            .await
            .answer(
                "200 OK",
                "Content-Type: text/event-stream\r\n",
                &format!("event: endpoint\ndata: {other}\n\n"),
            )
            .await;
    });
    let stop = CancellationToken::new();
    let authorization = Some(Authorization::parse("Bearer fixture-token").unwrap());
    let error =
        Client::connect_with_options(Connection::Sse { url, authorization }, options(), &stop)
            .await
            .err()
            .unwrap();
    assert!(error.to_string().contains("approved origin"));
    assert!(
        timeout(Duration::from_millis(30), other_listener.accept())
            .await
            .is_err()
    );
    timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn expired_session_reinitializes_without_replaying_a_tool_call() {
    let (listener, url) = endpoint().await;
    let server = tokio::spawn(async move {
        Request::receive(&listener)
            .await
            .result("MCP-Session-Id: first\r\n", init_result(LATEST_VERSION))
            .await;
        Request::receive(&listener).await.accepted().await;
        let tool = Request::receive(&listener).await;
        assert_eq!(tool.body["method"], "tools/call");
        assert_eq!(tool.headers["mcp-session-id"], "first");
        tool.answer("404 Not Found", "", "fixture-secret-must-not-be-logged")
            .await;
        let initialize = Request::receive(&listener).await;
        assert_eq!(initialize.body["method"], "initialize");
        assert!(!initialize.headers.contains_key("mcp-session-id"));
        initialize
            .result("MCP-Session-Id: second\r\n", init_result(LATEST_VERSION))
            .await;
        let initialized = Request::receive(&listener).await;
        assert_eq!(initialized.body["method"], "notifications/initialized");
        assert_eq!(initialized.headers["mcp-session-id"], "second");
        initialized.accepted().await;
        let list = Request::receive(&listener).await;
        assert_eq!(list.body["method"], "tools/list");
        assert_eq!(list.headers["mcp-session-id"], "second");
        list.result("", json!({"tools":[{"name":"fixture"}]})).await;
    });
    let stop = CancellationToken::new();
    let client = Client::connect_with_options(
        Connection::StreamableHttp {
            url,
            authorization: None,
        },
        options(),
        &stop,
    )
    .await
    .unwrap();
    let error = client
        .call_tool("do-not-replay", json!({}), &stop)
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "MCP server session expired");
    assert_eq!(
        client.list_tools(&stop).await.unwrap(),
        vec![json!({"name":"fixture"})]
    );
    timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn http_rejects_oversized_reply_without_reading_body_or_echoing_details() {
    let (listener, url) = endpoint().await;
    let server = tokio::spawn(async move {
        let mut request = Request::receive(&listener).await;
        request.stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", MAX_FRAME + 1).as_bytes()).await.unwrap();
        let mut byte = [0];
        let _ = request.stream.read(&mut byte).await;
    });
    let error = Client::connect_with_options(
        Connection::StreamableHttp {
            url,
            authorization: None,
        },
        options(),
        &CancellationToken::new(),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(
        error.to_string(),
        "MCP HTTP response exceeds the size limit"
    );
    timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
}
