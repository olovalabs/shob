use super::*;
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
    async fn send_rpc(&mut self, msg: Value) -> Result<()> {
        let body = msg.to_string();
        let packet = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        self.input.write_all(packet.as_bytes()).await.map_err(err)?;
        self.input.flush().await.map_err(err)
    }

    async fn response(&mut self, id: i64) -> Result<Value> {
        loop {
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
            let size = size.filter(|v| *v <= 4194304).ok_or("Invalid LSP frame")?;
            let mut body = vec![0; size];
            self.output.read_exact(&mut body).await.map_err(err)?;
            let msg: Value = serde_json::from_slice(&body).map_err(err)?;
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

pub(super) async fn query(cwd: &Path, args: &Value) -> Result<Value> {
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
    let text = smol::fs::read_to_string(&path).await.map_err(err)?;
    let uri = Url::from_file_path(path)
        .map_err(|_| "Invalid file URI")?
        .to_string();
    let base = Url::from_directory_path(root)
        .map_err(|_| "Invalid root URI")?
        .to_string();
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
    worker
        .send_rpc(
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument":{"uri":uri,"version":1,"languageId":language,"text":text}
            }}),
        )
        .await?;
    let mut params = json!({"textDocument":{"uri":uri}});
    let method = match args["action"].as_str() {
        Some("symbols") => "textDocument/documentSymbol",
        Some("references") => {
            params["context"] = json!({"includeDeclaration":true});
            "textDocument/references"
        }
        _ => "textDocument/definition",
    };
    if method != "textDocument/documentSymbol" {
        let line = args["line"]
            .as_u64()
            .and_then(|n| n.checked_sub(1))
            .ok_or("positive line required")?;
        let col = args["column"].as_u64().unwrap_or(1).saturating_sub(1);
        params["position"] = json!({"line":line,"character":col});
    }
    worker
        .send_rpc(json!({"jsonrpc":"2.0","id":2,"method":method,"params":params}))
        .await?;
    let mut result = worker.response(2).await?;
    let mut truncated = false;
    if let Some(rows) = result.as_array_mut() {
        truncated = rows.len() > 100;
        rows.truncate(100);
    }
    if result.to_string().len() > 65536 {
        return Err("Result exceeds 64 KiB. Narrow the query.".into());
    }
    Ok(json!({"server":server,"result":result,"truncated":truncated}))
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
