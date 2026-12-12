use super::*;
use sha2::{Digest, Sha256};
use url::Url;

pub(super) async fn map(cwd: &Path) -> Result<Value> {
    let mut git = Worker::spawn(
        cwd,
        "git",
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )?;
    let mut bytes = Vec::new();
    (&mut git.output)
        .take(512 * 1024)
        .read_to_end(&mut bytes)
        .await
        .map_err(err)?;
    let capped = bytes.len() == 512 * 1024;
    if !capped && !git._child.status().await.map_err(err)?.success() {
        return Err("Repository map requires a Git worktree".into());
    }
    let mut files = Vec::new();
    let mut counts = std::collections::BTreeMap::new();
    for path in bytes
        .split_inclusive(|b| *b == 0)
        .filter_map(|p| p.strip_suffix(&[0]))
    {
        let path = String::from_utf8_lossy(path);
        let ext = Path::new(path.as_ref())
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("");
        if !matches!(
            ext,
            "rs" | "js"
                | "ts"
                | "tsx"
                | "jsx"
                | "go"
                | "py"
                | "c"
                | "cpp"
                | "h"
                | "java"
                | "toml"
                | "json"
        ) {
            continue;
        }
        *counts.entry(ext.to_owned()).or_insert(0usize) += 1;
        if files.len() < 200 && path.len() <= 200 {
            files.push(path.into_owned());
        }
    }
    Ok(json!({"sample":files,"counts":counts,"scan_capped":capped}))
}

impl Worker {
    pub(super) async fn send_rpc(&mut self, msg: Value) -> Result<()> {
        let body = msg.to_string();
        let packet = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        self.input.write_all(packet.as_bytes()).await.map_err(err)?;
        self.input.flush().await.map_err(err)
    }

    pub(super) async fn frame(&mut self) -> Result<Value> {
        let mut size = None;
        for _ in 0..16 {
            let line = self.line(4096).await?;
            if line.trim().is_empty() {
                break;
            }
            if let Some((key, value)) = line.split_once(':')
                && key.eq_ignore_ascii_case("Content-Length")
            {
                size = value.trim().parse::<usize>().ok();
            }
        }
        let size = size
            .filter(|v| *v <= 4194304)
            .ok_or("Invalid protocol frame")?;
        let mut body = vec![0; size];
        self.output.read_exact(&mut body).await.map_err(err)?;
        serde_json::from_slice(&body).map_err(err)
    }

    async fn response(&mut self, id: i64) -> Result<Value> {
        loop {
            let msg = self.frame().await?;
            if msg.get("method").is_some() {
                if let Some(key) = msg.get("id") {
                    self.send_rpc(json!({"jsonrpc":"2.0","id":key,"error":{"code":-32601,"message":"Unsupported client request"}})).await?;
                }
                continue;
            }
            if msg["id"] == id {
                if let Some(error) = msg.get("error") {
                    return Err(error.to_string());
                }
                return Ok(msg["result"].clone());
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Index(smol::lock::Mutex<Option<Server>>);

struct Server {
    name: &'static str,
    base: String,
    worker: Worker,
    id: i64,
    document: Option<(String, [u8; 32])>,
}

impl Index {
    pub(super) async fn query(&self, cwd: &Path, args: &Value) -> Result<Value> {
        let root = smol::fs::canonicalize(cwd).await.map_err(err)?;
        let path = smol::fs::canonicalize(root.join(args["path"].as_str().ok_or("path required")?))
            .await
            .map_err(err)?;
        if !path.starts_with(&root) {
            return Err("File outside project".into());
        }
        let (server, language, flags): (&str, &str, &[&str]) =
            match path.extension().and_then(|e| e.to_str()) {
                Some("rs") => ("rust-analyzer", "rust", &[]),
                Some("py") => ("pyright-langserver", "python", &["--stdio"]),
                Some("ts") => ("typescript-language-server", "typescript", &["--stdio"]),
                Some("tsx") => (
                    "typescript-language-server",
                    "typescriptreact",
                    &["--stdio"],
                ),
                Some("js") => ("typescript-language-server", "javascript", &["--stdio"]),
                Some("go") => ("gopls", "go", &[]),
                Some("c") => ("clangd", "c", &[]),
                Some("cpp" | "h") => ("clangd", "cpp", &[]),
                _ => return Err("Unsupported language".into()),
            };
        let meta = smol::fs::metadata(&path).await.map_err(err)?;
        if !meta.is_file() || meta.len() > 2097152 {
            return Err("Expected a source file up to 2 MiB".into());
        }
        let mut slot = self.0.lock().await;
        let mut text = String::new();
        smol::fs::File::open(&path)
            .await
            .map_err(err)?
            .take(2097153)
            .read_to_string(&mut text)
            .await
            .map_err(err)?;
        if text.len() > 2097152 {
            return Err("Source grew beyond 2 MiB".into());
        }
        let uri = Url::from_file_path(path)
            .map_err(|_| "Invalid file URI")?
            .to_string();
        let base = Url::from_directory_path(root)
            .map_err(|_| "Invalid root URI")?
            .to_string();
        let cached = slot
            .take()
            .filter(|s| s.name == server && s.base == base && args["reset"] != true);
        let reused = cached.is_some();
        let mut session = if let Some(session) = cached {
            session
        } else {
            let mut worker = Worker::spawn(cwd, server, flags)?;
            worker
                .send_rpc(
                    json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                        "processId":std::process::id(),"rootUri":base,"capabilities":{},
                        "workspaceFolders":[{"name":"project","uri":base}]
                    }}),
                )
                .await?;
            worker.response(1).await?;
            worker
                .send_rpc(json!({"jsonrpc":"2.0","method":"initialized","params":{}}))
                .await?;
            Server {
                name: server,
                base,
                worker,
                id: 1,
                document: None,
            }
        };
        session.id += 1;
        let worker = &mut session.worker;
        let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        match session.document.as_ref() {
            Some((open, previous)) if open == &uri => {
                if previous != &digest {
                    worker.send_rpc(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                        "textDocument":{"uri":uri,"version":session.id},"contentChanges":[{"text":text}]
                    }})).await?;
                }
            }
            previous => {
                if let Some((open, _)) = previous {
                    worker.send_rpc(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":open}}})).await?;
                }
                worker.send_rpc(json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                    "textDocument":{"uri":uri,"version":session.id,"languageId":language,"text":text}
                }})).await?;
            }
        }
        session.document = Some((uri.clone(), digest));
        let mut params = json!({"textDocument":{"uri":uri}});
        let method = match args["action"].as_str() {
            Some("symbols") => "textDocument/documentSymbol",
            Some("hover") => "textDocument/hover",
            Some("workspace_symbols") => {
                let query = args["query"]
                    .as_str()
                    .filter(|q| !q.trim().is_empty() && q.len() <= 256)
                    .ok_or("Provide a symbol query up to 256 bytes")?;
                params = json!({"query":query});
                "workspace/symbol"
            }
            Some("references") => {
                params["context"] = json!({"includeDeclaration":true});
                "textDocument/references"
            }
            _ => "textDocument/definition",
        };
        if !matches!(method, "textDocument/documentSymbol" | "workspace/symbol") {
            let line = args["line"]
                .as_u64()
                .and_then(|n| n.checked_sub(1))
                .ok_or("positive line required")?;
            let col = args["column"].as_u64().unwrap_or(1).saturating_sub(1);
            params["position"] = json!({"line":line,"character":col});
        }
        worker
            .send_rpc(json!({"jsonrpc":"2.0","id":session.id,"method":method,"params":params}))
            .await?;
        let mut result = worker.response(session.id).await?;
        *slot = Some(session);
        let mut truncated = false;
        if let Some(rows) = result.as_array_mut() {
            truncated = rows.len() > 100;
            rows.truncate(100);
        }
        if result.to_string().len() > 65536 {
            return Err("Result exceeds 64 KiB. Narrow the query.".into());
        }
        Ok(json!({"server":server,"reused":reused,"result":result,"truncated":truncated}))
    }
}

#[test]
#[ignore = "requires clangd"]
fn syncs_current_sources_without_restarting_the_index() {
    smol::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let index = Index::default();
        for (name, reused, reset) in [
            ("alpha", false, false),
            ("beta", true, false),
            ("gamma", false, true),
        ] {
            std::fs::write(
                root.path().join("a.c"),
                format!("int {name}(void) {{return 1;}}\n"),
            )
            .unwrap();
            let result = deadline(
                10,
                index.query(
                    root.path(),
                    &json!({"action":"symbols","path":"a.c","reset":reset}),
                ),
            )
            .await
            .unwrap();
            assert_eq!(result["reused"], reused);
            assert_eq!(result["result"][0]["name"], name);
        }
    });
}

#[test]
#[ignore = "requires Python 3"]
fn rpc_handles_interleaved_notifications_and_replies() {
    smol::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let mut server = Worker::spawn(
            dir.path(),
            python(),
            &[
                "-I",
                "-u",
                "-c",
                r#"
import json, sys
def send(obj):
    body=json.dumps(obj).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n'%len(body)+body)
    sys.stdout.buffer.flush()
send({"method":"window/logMessage","params":{}})
send({"id":7,"method":"unsupported"})
size=int(sys.stdin.buffer.readline().split(b':')[1])
sys.stdin.buffer.readline()
reply=json.loads(sys.stdin.buffer.read(size))
assert reply["id"]==7 and reply["error"]["code"]==-32601
send({"id":2,"result":[{"name":"test"}]})
"#,
            ],
        )
        .unwrap();
        let result = deadline(5, server.response(2)).await.unwrap();
        assert_eq!(result[0]["name"], "test");
    });
}
