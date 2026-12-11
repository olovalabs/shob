use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use smol::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use smol::net::{TcpListener, TcpStream};

use crate::browser_automation::{self, Turn};

const MAX_HEADERS: usize = 8192;
const MAX_BODY: usize = 64 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECTIONS: usize = 4;

type Active = Arc<Mutex<Option<Turn>>>;

pub(super) struct BrowserServer {
    url: String,
    active: Active,
    _workers: [smol::Task<()>; CONNECTIONS],
}

pub(super) struct Grant(Active);

impl Drop for Grant {
    fn drop(&mut self) {
        if let Some(turn) = self.0.lock().unwrap().take()
            && let Some(sender) = turn.lock().unwrap().take()
        {
            sender.close();
        }
    }
}

impl BrowserServer {
    pub(super) async fn start() -> Result<Self, String> {
        let mut token = [0; 32];
        getrandom::fill(&mut token).map_err(super::error_string)?;
        let path: Arc<str> = format!("/{}", URL_SAFE_NO_PAD.encode(token)).into();
        let listener = Arc::new(
            TcpListener::bind("127.0.0.1:0")
                .await
                .map_err(super::error_string)?,
        );
        let host: Arc<str> = listener
            .local_addr()
            .map_err(super::error_string)?
            .to_string()
            .into();
        let url = format!("http://{host}{path}");
        let active = Active::default();
        let workers = std::array::from_fn(|_| {
            let (listener, host, path, active) =
                (listener.clone(), host.clone(), path.clone(), active.clone());
            smol::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    serve(stream, &host, &path, &active).await;
                }
            })
        });
        Ok(Self {
            url,
            active,
            _workers: workers,
        })
    }

    pub(super) fn definition(&self) -> Value {
        json!({"name": "shob", "type": "http", "url": self.url, "headers": []})
    }

    pub(super) fn grant(&self, turn: Turn) -> Grant {
        *self.active.lock().unwrap() = Some(turn);
        Grant(self.active.clone())
    }
}

async fn serve(mut stream: TcpStream, host: &str, path: &str, active: &Active) {
    let (status, result) = match super::with_timeout(IO_TIMEOUT, async {
        Ok(read_request(&mut stream, host, path).await)
    })
    .await
    {
        Ok(Ok(request)) => match dispatch(request, active).await {
            Some(result) => ("200 OK", result.to_string()),
            None => ("202 Accepted", String::new()),
        },
        Ok(Err(status)) => (status, String::new()),
        Err(_) => return,
    };
    let _ = super::with_timeout(IO_TIMEOUT, async {
        let headers = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", result.len());
        stream.write_all(headers.as_bytes()).await.map_err(super::error_string)?;
        stream.write_all(result.as_bytes()).await.map_err(super::error_string)
    }).await;
}

async fn read_request(
    stream: &mut TcpStream,
    host: &str,
    path: &str,
) -> Result<Value, &'static str> {
    const BAD: &str = "400 Bad Request";
    let mut reader = BufReader::new(stream);
    let mut header = Vec::with_capacity(1024);
    while !header.ends_with(b"\r\n\r\n") {
        if header.len() == MAX_HEADERS {
            return Err("431 Request Header Fields Too Large");
        }
        let mut byte = [0];
        reader.read_exact(&mut byte).await.map_err(|_| BAD)?;
        header.push(byte[0]);
    }
    let mut fields = [httparse::EMPTY_HEADER; 32];
    let mut request = httparse::Request::new(&mut fields);
    if request.parse(&header).map_err(|_| BAD)? != httparse::Status::Complete(header.len()) {
        return Err(BAD);
    }
    if request.path != Some(path) {
        return Err("404 Not Found");
    }
    let mut host_seen = false;
    let mut length = None;
    for field in request.headers {
        if field.name.eq_ignore_ascii_case("origin") {
            return Err("403 Forbidden");
        } else if field.name.eq_ignore_ascii_case("host") {
            if host_seen || field.value != host.as_bytes() {
                return Err(BAD);
            }
            host_seen = true;
        } else if field.name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(BAD);
        } else if field.name.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return Err(BAD);
            }
            length = Some(
                std::str::from_utf8(field.value)
                    .map_err(|_| BAD)?
                    .parse::<usize>()
                    .map_err(|_| BAD)?,
            );
        }
    }
    if !host_seen {
        return Err(BAD);
    }
    if request.method != Some("POST") {
        return Err("405 Method Not Allowed");
    }
    let len = length.ok_or("411 Length Required")?;
    if len > MAX_BODY {
        return Err("413 Content Too Large");
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body).await.map_err(|_| BAD)?;
    serde_json::from_slice(&body).map_err(|_| BAD)
}

async fn dispatch(request: Value, active: &Active) -> Option<Value> {
    let id = request.get("id")?;
    let result = match request["method"].as_str() {
        Some("initialize") => {
            let version = request["params"]["protocolVersion"]
                .as_str()
                .filter(|version| matches!(*version, "2025-03-26" | "2025-06-18" | "2025-11-25"))
                .unwrap_or("2025-11-25");
            json!({"protocolVersion": version, "capabilities": {"tools": {}},
                "serverInfo": {"name": "shob", "version": env!("CARGO_PKG_VERSION")}})
        }
        Some("ping") => json!({}),
        Some("tools/list") => json!({"tools": [browser_automation::tool_definition()]}),
        Some("tools/call") if request["params"]["name"] == browser_automation::TOOL => {
            let turn = active.lock().unwrap().clone();
            let reply = if let Some(turn) = turn {
                browser_automation::execute(&turn, request["params"]["arguments"].clone()).await
            } else {
                Err("Include @browser in the current Agent chat request to use Shob's Browser pane.".into())
            };
            match reply {
                Ok(reply) => {
                    let mut content = vec![json!({"type": "text", "text": reply.text})];
                    if let Some(data) = reply.jpeg {
                        content
                            .push(json!({"type": "image", "data": data, "mimeType": "image/jpeg"}));
                    }
                    json!({"content": content})
                }
                Err(error) => {
                    json!({"isError": true, "content": [{"type": "text", "text": error}]})
                }
            }
        }
        _ => {
            return Some(
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method or tool not found"}}),
            );
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_mcp_is_authenticated_and_only_executes_during_the_granted_turn() {
        smol::block_on(async {
            let server = BrowserServer::start().await.unwrap();
            let (host, path) = server
                .url
                .strip_prefix("http://")
                .unwrap()
                .split_once('/')
                .unwrap();
            let post = |path: String, extra: &'static str, body: Value| async move {
                let mut tcp = TcpStream::connect(host).await.unwrap();
                let body = body.to_string();
                let request = format!(
                    "POST /{path} HTTP/1.1\r\nHost: {host}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                tcp.write_all(request.as_bytes()).await.unwrap();
                let mut response = String::new();
                tcp.read_to_string(&mut response).await.unwrap();
                response
            };
            let list = || json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
            let call = || {
                json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                    "name": "preview_browser", "arguments": {"action": "open", "url": "https://example.com"}
                }})
            };
            assert!(
                post("wrong".into(), "", list())
                    .await
                    .starts_with("HTTP/1.1 404")
            );
            assert!(
                post(path.into(), "Origin: https://example.com\r\n", list())
                    .await
                    .starts_with("HTTP/1.1 403")
            );
            assert!(
                post(path.into(), "", list())
                    .await
                    .contains("preview_browser")
            );
            assert!(
                post(path.into(), "", call())
                    .await
                    .contains("\"isError\":true")
            );

            let (sender, receiver) = browser_automation::channel();
            let grant = server.grant(Arc::new(Mutex::new(Some(sender))));
            let mut response = std::pin::pin!(post(path.into(), "", call()));
            let browser_call = smol::future::race(async { Err(response.as_mut().await) }, async {
                Ok(receiver.recv().await.unwrap())
            })
            .await
            .unwrap();
            assert!(
                matches!(browser_call.command, browser_automation::Command::Open { url, .. } if url == "https://example.com/")
            );
            assert!(
                browser_call
                    .reply
                    .try_send(Ok(browser_automation::Reply {
                        text: "opened".into(),
                        jpeg: None
                    }))
                    .is_ok()
            );
            assert!(response.await.contains("\"text\":\"opened\""));

            drop(grant);
            assert!(receiver.is_closed());
            assert!(
                post(path.into(), "", call())
                    .await
                    .contains("\"isError\":true")
            );
        });
    }
}
