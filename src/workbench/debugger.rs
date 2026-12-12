use super::*;

#[derive(Default)]
pub(super) struct Debugger(smol::lock::Mutex<Option<Session>>);

struct Session {
    worker: Worker,
    seq: u64,
    initialized: bool,
    stopped: Option<Value>,
    thread: Option<u64>,
    output: String,
    synchronized: bool,
}

async fn project_file(cwd: &Path, value: &Value) -> Result<PathBuf> {
    let root = smol::fs::canonicalize(cwd).await.map_err(err)?;
    let path = smol::fs::canonicalize(root.join(value.as_str().ok_or("File required")?))
        .await
        .map_err(err)?;
    if !path.starts_with(root) || !smol::fs::metadata(&path).await.map_err(err)?.is_file() {
        return Err("Expected a file inside the project".into());
    }
    Ok(path)
}

impl Session {
    async fn send(&mut self, command: &str, arguments: Value) -> Result<u64> {
        self.seq += 1;
        self.worker
            .send_rpc(
                json!({"seq":self.seq,"type":"request","command":command,"arguments":arguments}),
            )
            .await?;
        Ok(self.seq)
    }

    // Launch can complete before or after configurationDone. Consume both
    // orders and retain stop events even when they precede the response.
    async fn receive(&mut self, expected: Option<u64>) -> Result<Option<Value>> {
        let m = self.worker.frame().await?;
        match m["type"].as_str() {
            Some("response") => {
                if m["success"] != true {
                    self.synchronized = expected.is_some() && m["request_seq"].as_u64() == expected;
                    return Err(format!("{} failed: {}", m["command"], m["message"]));
                }
                if expected.is_some() && m["request_seq"].as_u64() == expected {
                    return Ok(Some(m["body"].clone()));
                }
            }
            Some("event") => match m["event"].as_str() {
                Some("initialized") => self.initialized = true,
                Some("stopped" | "terminated" | "exited") => {
                    self.thread = m["body"]["threadId"].as_u64();
                    self.stopped = Some(json!({"state":m["event"],"details":m["body"]}));
                }
                Some("output") => {
                    if let Some(text) = m["body"]["output"].as_str() {
                        let remaining = 8192 - self.output.len();
                        self.output
                            .push_str(&text[..text.floor_char_boundary(remaining)]);
                    }
                }
                _ => {}
            },
            Some("request") => return Err("Reverse debugger requests are unsupported".into()),
            _ => return Err("Malformed DAP message".into()),
        }
        Ok(None)
    }

    async fn request(&mut self, command: &str, arguments: Value) -> Result<Value> {
        self.synchronized = false;
        let seq = self.send(command, arguments).await?;
        loop {
            if let Some(body) = self.receive(Some(seq)).await? {
                self.synchronized = true;
                return Ok(body);
            }
        }
    }

    async fn pause_result(&mut self) -> Result<Value> {
        self.synchronized = false;
        while self.stopped.is_none() {
            self.receive(None).await?;
        }
        self.synchronized = true;
        let mut result = self.stopped.take().unwrap();
        result["output"] = Value::String(std::mem::take(&mut self.output));
        Ok(result)
    }

    async fn breakpoints(&mut self, cwd: &Path, args: &Value) -> Result<Value> {
        let source = project_file(cwd, &args["path"]).await?;
        let lines = args["lines"]
            .as_array()
            .filter(|a| a.len() <= 32)
            .ok_or("Provide up to 32 breakpoint lines")?;
        let mut points = Vec::new();
        for line in lines {
            let line = line
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or("Invalid breakpoint")?;
            points.push(json!({"line":line}));
        }
        self.request(
            "setBreakpoints",
            json!({"source":{"path":source},"breakpoints":points}),
        )
        .await
    }

    async fn launch(cwd: &Path, args: &Value) -> Result<(Self, Value)> {
        let program = project_file(cwd, &args["program"]).await?;
        let adapter = args["adapter"]
            .as_str()
            .ok_or("Select gdb, lldb or debugpy")?;
        let worker = match adapter {
            "gdb" => Worker::spawn(cwd, "gdb", &["-q", "-nx", "-i=dap"]),
            "lldb" => Worker::spawn(cwd, "lldb-dap", &[]),
            "debugpy" => Worker::spawn(cwd, python(), &["-I", "-m", "debugpy.adapter"]),
            _ => return Err("Unsupported debug adapter".into()),
        }?;
        let mut session = Self {
            worker,
            seq: 0,
            initialized: false,
            stopped: None,
            thread: None,
            output: String::new(),
            synchronized: false,
        };
        session.request("initialize",json!({"adapterID":adapter,"linesStartAt1":true,"columnsStartAt1":true,"pathFormat":"path","supportsRunInTerminalRequest":false})).await?;
        let mut launch =
            json!({"program":program,"cwd":cwd,"console":"internalConsole","subProcess":false});
        if let Some(argv) = args.get("argv") {
            launch["args"] = argv.clone();
        }
        session.send("launch", launch).await?;
        while !session.initialized {
            session.receive(None).await?;
        }
        let points = session.breakpoints(cwd, args).await?;
        session.request("configurationDone", json!({})).await?;
        let mut result = session.pause_result().await?;
        result["breakpoints"] = points["breakpoints"].clone();
        Ok((session, result))
    }

    async fn command(&mut self, cwd: &Path, args: &Value) -> Result<Value> {
        let thread = args["thread"].as_u64().or(self.thread);
        let id = || {
            args["ref"]
                .as_u64()
                .ok_or("Provide frame ID or variablesReference in ref")
        };
        match args["action"].as_str() {
            Some("debug_breakpoints") => self.breakpoints(cwd,args).await,
            Some("debug_threads") => self.request("threads",json!({})).await,
            Some("debug_stack") => self.request("stackTrace",json!({"threadId":thread.ok_or("Select a thread")?,"levels":20})).await,
            Some("debug_scopes") => self.request("scopes",json!({"frameId":id()?})).await,
            Some("debug_variables") => self.request("variables",json!({"variablesReference":id()?,"count":50})).await,
            Some("debug_evaluate") => self.request("evaluate",json!({"frameId":id()?,"context":"watch","expression":args["query"].as_str().ok_or("Expression required")?})).await,
            Some("debug_stop") => {
                self.request("disconnect",json!({"terminateDebuggee":true})).await?;
                Ok(json!({"state":"disconnected"}))
            }
            Some("debug_resume") => {
                let op = args["step"].as_str().unwrap_or("continue");
                if !matches!(op,"continue"|"next"|"stepIn"|"stepOut") { return Err("Invalid step".into()); }
                self.request(op,json!({"threadId":thread.ok_or("Select a thread")?})).await?;
                self.pause_result().await
            }
            _ => Err("Unknown debug action".into()),
        }
    }
}

impl Debugger {
    pub(super) async fn run(&self, cwd: &Path, args: &Value) -> Result<Value> {
        let mut slot = self.0.lock().await;
        let (session, result) = if args["action"] == "debug_start" {
            if slot.is_some() {
                return Err("Stop the current debug session first".into());
            }
            Session::launch(cwd, args).await?
        } else {
            let mut session = slot.take().ok_or("No active debug session")?;
            match session.command(cwd, args).await {
                Ok(result) => (session, result),
                Err(error) => {
                    if session.synchronized && args["action"] != "debug_stop" {
                        *slot = Some(session);
                    }
                    return Err(error);
                }
            }
        };
        if !matches!(
            result["state"].as_str(),
            Some("exited" | "terminated" | "disconnected")
        ) {
            *slot = Some(session);
        }
        if result.to_string().len() > 65536 {
            return Err("Debugger response exceeds 64 KiB".into());
        }
        Ok(result)
    }
}

#[test]
#[ignore = "requires gcc and GDB with DAP"]
fn native_breakpoint_inspect_and_resume() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("sample.c"),
        "int main(void){\n int x=5;\n x++;\n return x;\n}\n",
    )
    .unwrap();
    assert!(
        std::process::Command::new("gcc")
            .current_dir(root)
            .args(["-g", "sample.c", "-o", "sample"])
            .status()
            .unwrap()
            .success()
    );
    let debugger = Debugger::default();
    let run = |args: Value| smol::block_on(deadline(10, debugger.run(root, &args))).unwrap();
    let stop = run(
        json!({"action":"debug_start","adapter":"gdb","program":"sample","path":"sample.c","lines":[3]}),
    );
    assert_eq!(stop["state"], "stopped", "{stop}");
    assert!(smol::block_on(debugger.run(root, &json!({"action":"debug_evaluate"}))).is_err());
    let stack = run(json!({"action":"debug_stack"}));
    let frame = &stack["stackFrames"][0];
    assert_eq!(frame["line"], 3);
    let value = run(json!({"action":"debug_evaluate","ref":frame["id"],"query":"x"}));
    assert_eq!(value["result"], "5");
    assert_eq!(
        run(json!({"action":"debug_resume","step":"next"}))["state"],
        "stopped"
    );
    let end = run(json!({"action":"debug_resume"}));
    assert!(matches!(
        end["state"].as_str(),
        Some("exited" | "terminated")
    ));
}
