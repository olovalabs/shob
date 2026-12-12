use super::*;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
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
    if !capped && !git.child.0.status().await.map_err(err)?.success() {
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
        write_frame(&mut self.input, msg).await
    }

    pub(super) async fn frame(&mut self) -> Result<Value> {
        read_frame(&mut self.output).await
    }
}

async fn write_frame(input: &mut ChildStdin, msg: Value) -> Result<()> {
    let body = msg.to_string();
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    input.write_all(header.as_bytes()).await.map_err(err)?;
    input.write_all(body.as_bytes()).await.map_err(err)?;
    input.flush().await.map_err(err)
}

async fn read_frame(output: &mut BufReader<ChildStdout>) -> Result<Value> {
    let mut size = None;
    for _ in 0..16 {
        let line = Worker::line(output, 4096).await?;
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
    output.read_exact(&mut body).await.map_err(err)?;
    serde_json::from_slice(&body).map_err(err)
}

pub(super) const ACTIONS: &[&str] = &[
    "symbols",
    "workspace_symbols",
    "definition",
    "hover",
    "references",
    "implementations",
    "diagnostics",
    "rename",
];

const MAX_SERVERS: usize = 3;
const MAX_OPEN: usize = 8;
const MAX_SOURCE: u64 = 2 * 1024 * 1024;

type Slot = Arc<smol::lock::Mutex<Option<Server>>>;

struct Entry {
    root: PathBuf,
    name: &'static str,
    slot: Slot,
}

#[derive(Default)]
pub(super) struct Index(Mutex<VecDeque<Entry>>);

impl Index {
    fn slot(&self, root: &Path, name: &'static str) -> Result<Slot> {
        let mut entries = self.0.lock().unwrap();
        let entry = if let Some(i) = entries
            .iter()
            .position(|e| e.name == name && e.root == root)
        {
            entries.remove(i).unwrap()
        } else {
            if entries.len() == MAX_SERVERS {
                let idle = entries
                    .iter()
                    .position(|e| Arc::strong_count(&e.slot) == 1)
                    .ok_or("All language servers are busy")?;
                entries.remove(idle);
            }
            Entry {
                root: root.to_owned(),
                name,
                slot: Slot::default(),
            }
        };
        let slot = entry.slot.clone();
        entries.push_back(entry);
        Ok(slot)
    }

    pub(super) async fn query(&self, cwd: &Path, args: &Value) -> Result<Value> {
        self.query_server(cwd, args, false).await
    }

    pub(super) async fn warm_diagnostics(&self, cwd: &Path, path: &str) -> Result<Value> {
        if self.0.lock().unwrap().is_empty() {
            return Err("No active language server".into());
        }
        self.query_server(cwd, &json!({"action":"diagnostics","path":path}), true)
            .await
    }

    async fn query_server(&self, cwd: &Path, args: &Value, warm_only: bool) -> Result<Value> {
        let root = smol::fs::canonicalize(cwd).await.map_err(err)?;
        let target = root.join(args["path"].as_str().ok_or("path required")?);
        let path = smol::fs::canonicalize(&target).await.map_err(err)?;
        if !path.starts_with(&root) {
            return Err("File outside project".into());
        }
        let (name, language, flags): (&str, &str, &[&str]) =
            match path.extension().and_then(|e| e.to_str()) {
                Some("rs") => ("rust-analyzer", "rust", &[]),
                Some("py" | "pyi") => ("pyright-langserver", "python", &["--stdio"]),
                Some("ts" | "mts" | "cts") => {
                    ("typescript-language-server", "typescript", &["--stdio"])
                }
                Some("tsx") => (
                    "typescript-language-server",
                    "typescriptreact",
                    &["--stdio"],
                ),
                Some("js" | "cjs" | "mjs") => {
                    ("typescript-language-server", "javascript", &["--stdio"])
                }
                Some("jsx") => (
                    "typescript-language-server",
                    "javascriptreact",
                    &["--stdio"],
                ),
                Some("go") => ("gopls", "go", &[]),
                Some("c") => ("clangd", "c", &[]),
                Some("cpp" | "cc" | "cxx" | "h" | "hpp") => ("clangd", "cpp", &[]),
                _ => return Err("Unsupported language".into()),
            };
        let uri = Url::from_file_path(&path)
            .map_err(|_| "Invalid file URI")?
            .to_string();
        let (method, params) = request_params(args, &uri)?;
        let slot = if warm_only {
            self.0
                .lock()
                .unwrap()
                .iter()
                .find(|entry| entry.root == root && entry.name == name)
                .map(|entry| Arc::clone(&entry.slot))
                .ok_or("No active language server")?
        } else {
            self.slot(&root, name)?
        };
        let mut guard = if let Some(guard) = slot.try_lock() {
            guard
        } else {
            let guard = slot.lock().await;
            if smol::fs::canonicalize(&target).await.map_err(err)? != path {
                return Err("Source path changed while waiting for the language server".into());
            }
            guard
        };
        let text = source(&path).await?;
        // A cancelled write may leave a partial frame; keep the session only once writes finish.
        let cached = guard
            .take()
            .filter(|s| args["reset"] != true && !s.reader.is_finished());
        let reused = cached.is_some();
        let mut server = if let Some(server) = cached {
            server
        } else if warm_only {
            return Err("No active language server".into());
        } else {
            Server::start(&root, Worker::spawn(&root, name, flags)?).await?
        };
        server
            .sync(path.clone(), &uri, text, language, !warm_only)
            .await?;
        let diagnostics = method == "textDocument/diagnostic";
        let id = if diagnostics && !server.pull {
            None
        } else {
            Some(server.send_request(method, params).await?)
        };
        // Once all writes finish a timed-out wait need not kill the warm session.
        let server = guard.insert(server);
        let ((result, truncated), versioned) = if let Some(id) = id {
            let mut response = wait_for_result(warm_only, server.response(id)).await?;
            if let Some(error) = response.get("error") {
                let reason = error["message"].as_str().unwrap_or("Language server error");
                return Err(reason[..reason.floor_char_boundary(4096)].to_owned());
            }
            let result = if diagnostics {
                response["result"]
                    .get_mut("items")
                    .map(Value::take)
                    .unwrap_or_default()
            } else {
                response["result"].take()
            };
            (bounded(result, diagnostics)?, true)
        } else {
            wait_for_result(warm_only, server.published(&uri, warm_only)).await?
        };
        let mut reply = json!({"server":name,"reused":reused,"truncated":truncated});
        if diagnostics {
            let version = server.reports.lock().unwrap()[&uri].version;
            let digest = server.open.back().ok_or("Missing document")?.digest;
            drop(guard);
            if smol::fs::canonicalize(target).await.map_err(err)? != path
                || digest != Sha256::digest(source(&path).await?)[..]
            {
                return Err("Source changed during diagnostics; request a fresh report".into());
            }
            reply["document_version"] = version.into();
            reply["diagnostic_version_verified"] = versioned.into();
            if !versioned {
                reply["warning"] =
                    "Server omitted the diagnostic version; these results may be stale.".into();
            }
        }
        reply["result"] = result;
        if method == "textDocument/rename" {
            reply["applied"] = Value::Bool(false);
        }
        Ok(reply)
    }
}

async fn wait_for_result<T>(warm_only: bool, result: impl Future<Output = Result<T>>) -> Result<T> {
    if warm_only {
        smol::future::race(result, async {
            smol::Timer::after(Duration::from_millis(1200)).await;
            Err("No diagnostics available yet".into())
        })
        .await
    } else {
        result.await
    }
}

fn request_params(args: &Value, uri: &str) -> Result<(&'static str, Value)> {
    let mut params = json!({"textDocument":{"uri":uri}});
    let method = match args["action"].as_str() {
        Some("symbols") => return Ok(("textDocument/documentSymbol", params)),
        Some("diagnostics") => return Ok(("textDocument/diagnostic", params)),
        Some("workspace_symbols") => {
            let query = args["query"]
                .as_str()
                .filter(|q| !q.trim().is_empty() && q.len() <= 256)
                .ok_or("Provide a symbol query up to 256 bytes")?;
            return Ok(("workspace/symbol", json!({"query":query})));
        }
        Some("definition") => "textDocument/definition",
        Some("implementations") => "textDocument/implementation",
        Some("hover") => "textDocument/hover",
        Some("references") => {
            params["context"] = json!({"includeDeclaration":true});
            "textDocument/references"
        }
        Some("rename") => {
            let name = args["new_name"]
                .as_str()
                .filter(|s| !s.trim().is_empty() && s.len() <= 256 && !s.contains(char::is_control))
                .ok_or("Provide new_name up to 256 bytes")?;
            params["newName"] = Value::String(name.to_owned());
            "textDocument/rename"
        }
        _ => return Err("Unknown language server operation".into()),
    };
    let line = args["line"]
        .as_u64()
        .and_then(|n| n.checked_sub(1))
        .ok_or("positive line required")?;
    let column = args["column"]
        .as_u64()
        .unwrap_or(1)
        .checked_sub(1)
        .ok_or("positive column required")?;
    params["position"] = json!({"line":line,"character":column});
    Ok((method, params))
}

async fn source(path: &Path) -> Result<String> {
    let meta = smol::fs::metadata(path).await.map_err(err)?;
    if !meta.is_file() || meta.len() > MAX_SOURCE {
        return Err("Expected a source file up to 2 MiB".into());
    }
    let mut text = String::with_capacity(meta.len() as usize);
    smol::fs::File::open(path)
        .await
        .map_err(err)?
        .take(MAX_SOURCE + 1)
        .read_to_string(&mut text)
        .await
        .map_err(err)?;
    if text.len() as u64 > MAX_SOURCE {
        return Err("Source grew beyond 2 MiB".into());
    }
    Ok(text)
}

type Output = (Value, bool);

fn bounded(mut result: Value, diagnostics: bool) -> Result<Output> {
    if diagnostics && !result.is_array() {
        return Err("Server did not return a full diagnostic report".into());
    }
    let mut truncated = false;
    if let Some(rows) = result.as_array_mut() {
        truncated = rows.len() > 100;
        if truncated {
            rows.truncate(100);
            rows.shrink_to_fit();
        }
    }
    if result.to_string().len() > 65536 {
        return Err("Result exceeds 64 KiB. Narrow the query.".into());
    }
    Ok((result, truncated))
}

struct Document {
    path: PathBuf,
    uri: String,
    digest: [u8; 32],
    end: (usize, usize),
}

struct Report {
    version: i64,
    versioned: bool,
    latest: Option<Result<Output>>,
}

impl Report {
    fn publish(&mut self, version: &Value, rows: Value) -> bool {
        // Unversioned pushes are useful on explicit queries only. They cannot
        // supersede a report known to match this particular document.
        if version.is_null() {
            if self.versioned {
                return false;
            }
        } else if version.as_i64() == Some(self.version) {
            self.versioned = true;
        } else {
            return false;
        }
        self.latest = Some(bounded(rows, true));
        true
    }

    fn read(&self, require_version: bool) -> Option<Result<(Output, bool)>> {
        if require_version && !self.versioned {
            return None;
        }
        Some(self.latest.clone()?.map(|output| (output, self.versioned)))
    }
}

type Reports = Arc<Mutex<HashMap<String, Report>>>;

enum Event {
    Published,
    Response(Value),
}

struct Server {
    _child: Process,
    input: Arc<smol::lock::Mutex<ChildStdin>>,
    reader: smol::Task<()>,
    events: smol::channel::Receiver<Result<Event>>,
    reports: Reports,
    open: VecDeque<Document>,
    version: i64,
    incremental: bool,
    pull: bool,
}

impl Server {
    async fn start(root: &Path, worker: Worker) -> Result<Self> {
        let base = Url::from_directory_path(root).map_err(|_| "Invalid root URI")?;
        let Worker {
            child,
            input,
            mut output,
        } = worker;
        let input = Arc::new(smol::lock::Mutex::new(input));
        let reports = Reports::default();
        let (tx, events) = smol::channel::bounded(1);
        // Drain pushes even between requests: a full stdout pipe can otherwise
        // stall a warm server before it reads our next document change.
        let reader = {
            let reports = reports.clone();
            let input = input.clone();
            smol::spawn(async move {
                loop {
                    if let Err(error) = receive(&mut output, &input, &reports, &tx).await {
                        let _ = tx.send(Err(error)).await;
                        break;
                    }
                }
            })
        };
        let mut server = Self {
            _child: child,
            input,
            reader,
            events,
            reports,
            open: VecDeque::new(),
            version: 0,
            incremental: false,
            pull: false,
        };
        let init = server.request("initialize", json!({
            "processId":std::process::id(),"rootUri":base.as_str(),
            "capabilities":{
                "textDocument":{"diagnostic":{},"publishDiagnostics":{"versionSupport":true}},
                "workspace":{"workspaceEdit":{"documentChanges":true},"applyEdit":false}
            },
            "workspaceFolders":[{"name":"project","uri":base.as_str()}]
        })).await?;
        let caps = &init["result"]["capabilities"];
        if !caps.is_object() {
            return Err("Language server initialization failed".into());
        }
        server.pull = caps["diagnosticProvider"].is_object() || caps["diagnosticProvider"] == true;
        server.incremental =
            caps["textDocumentSync"] == 2 || caps["textDocumentSync"]["change"] == 2;
        server
            .send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}))
            .await?;
        Ok(server)
    }

    async fn send(&mut self, msg: Value) -> Result<()> {
        let mut input = self.input.lock().await;
        write_frame(&mut input, msg).await
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.send_request(method, params).await?;
        self.response(id).await
    }

    async fn send_request(&mut self, method: &str, params: Value) -> Result<i64> {
        self.version += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.version,"method":method,"params":params}))
            .await?;
        Ok(self.version)
    }

    async fn response(&self, id: i64) -> Result<Value> {
        loop {
            if let Event::Response(response) = self.events.recv().await.map_err(err)??
                && response["id"] == id
            {
                return Ok(response);
            }
        }
    }

    async fn published(&self, uri: &str, require_version: bool) -> Result<(Output, bool)> {
        loop {
            if let Some(report) = self.reports.lock().unwrap()[uri].read(require_version) {
                return report;
            }
            self.events.recv().await.map_err(err)??;
        }
    }

    async fn close(&mut self, doc: Document) -> Result<()> {
        self.reports.lock().unwrap().remove(&doc.uri);
        self.send(json!({"jsonrpc":"2.0","method":"textDocument/didClose",
            "params":{"textDocument":{"uri":doc.uri}}}))
            .await
    }

    async fn sync(
        &mut self,
        path: PathBuf,
        uri: &str,
        text: String,
        language: &str,
        refresh_others: bool,
    ) -> Result<()> {
        let current = self
            .open
            .iter()
            .position(|doc| doc.path == path)
            .and_then(|i| self.open.remove(i));
        if self.open.len() == MAX_OPEN {
            let oldest = self.open.pop_front().unwrap();
            self.close(oldest).await?;
        }
        for _ in 0..if refresh_others { self.open.len() } else { 0 } {
            let doc = self.open.pop_front().unwrap();
            // Never follow a previously open path that now redirects elsewhere.
            if !smol::fs::canonicalize(&doc.path)
                .await
                .is_ok_and(|path| path == doc.path)
            {
                self.close(doc).await?;
                continue;
            }
            match source(&doc.path).await {
                Ok(text) => self.update(doc, text).await?,
                Err(_) => self.close(doc).await?,
            }
        }
        if let Some(doc) = current {
            self.update(doc, text).await
        } else {
            let doc = Document {
                path,
                uri: uri.to_owned(),
                digest: Sha256::digest(text.as_bytes()).into(),
                end: end_position(&text),
            };
            self.invalidate(uri);
            let mut msg = json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument":{"uri":uri,"version":self.version,"languageId":language}
            }});
            msg["params"]["textDocument"]["text"] = Value::String(text);
            self.send(msg).await?;
            self.open.push_back(doc);
            Ok(())
        }
    }

    fn invalidate(&mut self, uri: &str) {
        self.version += 1;
        self.reports.lock().unwrap().insert(
            uri.to_owned(),
            Report {
                version: self.version,
                versioned: false,
                latest: None,
            },
        );
    }

    async fn update(&mut self, mut doc: Document, text: String) -> Result<()> {
        let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        if digest != doc.digest {
            self.invalidate(&doc.uri);
            let mut msg = json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                "textDocument":{"uri":doc.uri,"version":self.version},"contentChanges":[{}]
            }});
            let change = &mut msg["params"]["contentChanges"][0];
            if self.incremental {
                change["range"] = json!({"start":{"line":0,"character":0},"end":{"line":doc.end.0,"character":doc.end.1}});
            }
            doc.end = end_position(&text);
            doc.digest = digest;
            change["text"] = Value::String(text);
            self.send(msg).await?;
        }
        self.open.push_back(doc);
        Ok(())
    }
}

fn end_position(text: &str) -> (usize, usize) {
    let line = text.bytes().filter(|b| *b == b'\n').count();
    let last = text.rsplit('\n').next().unwrap_or_default();
    (line, last.encode_utf16().count())
}

async fn receive(
    output: &mut BufReader<ChildStdout>,
    input: &smol::lock::Mutex<ChildStdin>,
    reports: &Reports,
    tx: &smol::channel::Sender<Result<Event>>,
) -> Result<()> {
    let mut msg = read_frame(output).await?;
    match msg["method"].as_str() {
        None => tx.send(Ok(Event::Response(msg))).await.map_err(err)?,
        Some(_) if msg.get("id").is_some() => {
            // In particular never execute workspace/applyEdit.
            let reply = json!({"jsonrpc":"2.0","id":msg["id"],"error":{"code":-32601,"message":"Unsupported client request"}});
            let mut input = input.lock().await;
            write_frame(&mut input, reply).await?;
        }
        Some("textDocument/publishDiagnostics") => {
            let params = &mut msg["params"];
            let rows = params
                .get_mut("diagnostics")
                .map(Value::take)
                .unwrap_or_default();
            if let Some(uri) = params["uri"].as_str()
                && let Some(report) = reports.lock().unwrap().get_mut(uri)
                && report.publish(&params["version"], rows)
            {
                let _ = tx.try_send(Ok(Event::Published));
            }
        }
        _ => {}
    }
    Ok(())
}

#[test]
fn language_sessions_evict_only_idle_least_recently_used_entries() {
    let index = Index::default();
    let slot = |path: &str| index.slot(Path::new(path), "clangd").unwrap();
    let active = slot("a");
    let b = Arc::downgrade(&slot("b"));
    let c = Arc::downgrade(&slot("c"));
    assert!(Arc::ptr_eq(&slot("b"), &b.upgrade().unwrap()));
    let python = index.slot(Path::new("a"), "pyright-langserver").unwrap();
    assert!(c.upgrade().is_none());
    assert!(!Arc::ptr_eq(&python, &active));
    assert!(Arc::ptr_eq(&slot("a"), &active));
    let _busy = b.upgrade().unwrap();
    assert!(index.slot(Path::new("d"), "clangd").is_err());
}

#[test]
fn rename_requires_a_name_and_uses_utf16_coordinates() {
    let mut args = json!({"action":"rename","line":2,"column":4});
    assert!(request_params(&args, "file:///example.ts").is_err());
    args["new_name"] = json!("value");
    let (_, params) = request_params(&args, "file:///example.ts").unwrap();
    assert_eq!(params["position"], json!({"line":1,"character":3}));
    assert_eq!(params["newName"], "value");
    assert_eq!(end_position("a\r\n𐐀 "), (1, 3));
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
        let file = root.path().join("a.c");
        let source = "int foo(void){int x=1;return x;}\n";
        std::fs::write(&file, source).unwrap();
        let proposal = deadline(
            10,
            index.query(
                root.path(),
                &json!({
                    "action":"rename","path":"a.c","line":1,"column":19,"new_name":"value"
                }),
            ),
        )
        .await
        .unwrap();
        assert_eq!(proposal["applied"], false);
        assert!(proposal["result"].is_object(), "{proposal}");
        assert_eq!(std::fs::read_to_string(file).unwrap(), source);
    });
}

#[test]
#[ignore = "requires Python 3"]
fn rpc_handles_interleaved_notifications_and_replies() {
    smol::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::spawn(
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
def read():
    size=int(sys.stdin.buffer.readline().split(b':')[1])
    sys.stdin.buffer.readline()
    return json.loads(sys.stdin.buffer.read(size))
request=read()
send({"method":"window/logMessage","params":{}})
send({"id":7,"method":"workspace/applyEdit"})
reply=read()
assert reply["id"]==7 and reply["error"]["code"]==-32601
send({"id":request["id"],"result":{"capabilities":{"textDocumentSync":2}}})
assert read()["method"]=="initialized"
first=read()["params"]["textDocument"]
edit=read()["params"]
assert edit["textDocument"]["uri"]==first["uri"]
assert edit["contentChanges"][0]["range"]["end"]=={"line":0,"character":2}
assert edit["contentChanges"][0]["text"]=="updated"
second=read()["params"]["textDocument"]
assert first["uri"]!=second["uri"]
for doc, message in [(edit["textDocument"],"new"), (first,"old"), ({"uri": first["uri"]}, "uncertain")]:
    send({"method":"textDocument/publishDiagnostics","params":dict(doc, diagnostics=[{"message":message}])})
request=read()
send({"id":request["id"]-1,"result":[{"name":"stale"}]})
send({"id":request["id"],"result":[{"name":"test"}]})
request=read()
assert request["method"]=="textDocument/diagnostic"
with open("first.py", "w") as f:
    f.write("changed during request")
send({"id":request["id"],"result":{"kind":"full","items":[{"message":"out of date"}]}})
"#,
            ],
        )
        .unwrap();
        let mut server = deadline(5, Server::start(dir.path(), worker))
            .await
            .unwrap();
        let root = dir.path().canonicalize().unwrap();
        let first = root.join("first.py");
        let uri = Url::from_file_path(&first).unwrap().to_string();
        server
            .sync(first.clone(), &uri, "𐐀".into(), "python", true)
            .await
            .unwrap();
        std::fs::write(first, "updated").unwrap();
        server
            .sync(
                root.join("second.py"),
                "file:///second.py",
                "value".into(),
                "python",
                true,
            )
            .await
            .unwrap();
        let result = deadline(
            5,
            server.request("workspace/symbol", json!({"query":"test"})),
        )
        .await
        .unwrap();
        assert_eq!(result["result"][0]["name"], "test");
        let ((report, _), versioned) = deadline(5, server.published(&uri, true)).await.unwrap();
        assert!(versioned);
        assert_eq!(report[0]["message"], "new");
        let index = Index::default();
        let slot = index.slot(&root, "pyright-langserver").unwrap();
        *slot.lock().await = Some(server);
        let pushed = index.warm_diagnostics(&root, "first.py").await.unwrap();
        assert_eq!(pushed["diagnostic_version_verified"], true);
        assert_eq!(pushed["result"][0]["message"], "new");
        slot.lock().await.as_mut().unwrap().pull = true;
        let error = index.warm_diagnostics(&root, "first.py").await.unwrap_err();
        assert!(error.contains("Source changed"), "{error}");
    });
}

#[test]
fn post_edit_never_accepts_unversioned_or_out_of_order_pushes() {
    let mut report = Report {
        version: 4,
        versioned: false,
        latest: None,
    };
    assert!(report.publish(&Value::Null, json!([{"message":"uncertain"}])));
    assert!(report.read(true).is_none());
    assert!(!report.read(false).unwrap().unwrap().1);
    for v in [json!(3), json!(5), json!("4")] {
        assert!(!report.publish(&v, json!([])));
    }
    assert!(report.publish(&json!(4), json!([])));
    assert!(!report.publish(&Value::Null, json!([{"message":"late"}])));
    let ((rows, _), versioned) = report.read(true).unwrap().unwrap();
    assert_eq!(rows, json!([]));
    assert!(versioned);
}
