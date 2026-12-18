use super::*;
use crate::agent_bridge::{BROWSER_TURN_REQUIRED, browser_authorized, signal_wake, workspace_edit};
use crate::agent_interaction::{self, Field, Kind, Response};
use crate::{agent_plan, browser_automation, thread_tools};
use std::sync::atomic::{AtomicBool, AtomicU8};
use tokio_util::sync::CancellationToken;

type StartupPipe = Arc<parking_lot::Mutex<Option<ChildStdin>>>;

#[derive(Default)]
struct Prompt {
    suffix: Option<Arc<str>>,
    history: Option<String>,
    level: Option<String>,
    thinking_rpc: bool,
    cancel: CancellationToken,
}

pub(super) struct Host {
    pub(super) permission: AtomicU8,
    pub(super) planning: AtomicBool,
    pub(super) native_plan: bool,
    pub(super) resumed: AtomicBool,
    pub(super) active: AtomicBool,
    pub(super) prompt_id: AtomicU64,
    pub(super) retrying: AtomicBool,
    pub(super) cancelling: std::sync::atomic::AtomicU64,
    prompt: parking_lot::Mutex<Prompt>,
    approvals: parking_lot::Mutex<std::collections::HashSet<(String, String)>>,
    dialogs: parking_lot::Mutex<std::collections::HashMap<String, CancellationToken>>,
    requests: smol::channel::Sender<Request>,
    cwd: PathBuf,
    browser: Turn,
    trace_id: u64,
    capacity: Arc<tokio::sync::Semaphore>,
}

impl Host {
    pub(super) fn new(
        cwd: &Path,
        trace_id: u64,
        browser: &Turn,
        requests: smol::channel::Sender<Request>,
    ) -> Self {
        Self {
            permission: AtomicU8::new(PermissionMode::Ask.value()),
            planning: AtomicBool::new(false),
            native_plan: false,
            resumed: AtomicBool::new(false),
            active: AtomicBool::new(false),
            prompt_id: AtomicU64::new(0),
            retrying: AtomicBool::new(false),
            cancelling: std::sync::atomic::AtomicU64::new(0),
            prompt: Default::default(),
            approvals: Default::default(),
            dialogs: Default::default(),
            requests,
            cwd: cwd.to_owned(),
            browser: browser.clone(),
            trace_id,
            capacity: Arc::new(tokio::sync::Semaphore::new(16)),
        }
    }

    pub(super) fn configure(
        command: &mut Command,
        dir: &Path,
        installed_pi: bool,
    ) -> io::Result<()> {
        let path = dir.join("shob.mjs");
        let mut definitions = vec![thread_tools::tool_definition()];
        if installed_pi {
            definitions.push(agent_plan::tool_definition());
        }
        if browser_automation::SUPPORTED {
            definitions.push(browser_automation::tool_definition());
        }
        let mut file = std::fs::File::create(&path)?;
        writeln!(file, "const hostTools = {};", Value::Array(definitions))?;
        file.write_all(include_bytes!("../../assets/integrations/shob-native.mjs"))?;
        if installed_pi {
            command.args(["--mode", "rpc"]);
        } else {
            command.arg("rpc");
        }
        command.arg("--extension").arg(path);
        crate::skills::add_shob_skills(command);
        Ok(())
    }

    pub(super) fn level(&self, level: &str) -> Result<(), String> {
        self.prompt.lock().level = match level {
            "" | "inherit" => None,
            "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" => Some(level.into()),
            _ => return Err(format!("Unknown thinking level: {level}")),
        };
        Ok(())
    }

    pub(super) fn thinking_level(&self) -> Option<String> {
        self.prompt.lock().level.clone()
    }

    pub(super) fn thinking_rpc(&self, managed: bool) {
        self.prompt.lock().thinking_rpc = managed;
    }

    pub(super) fn clear_model_approvals(&self) {
        self.approvals.lock().clear();
    }

    pub(super) fn prepare(
        &self,
        suffix: Option<Arc<str>>,
        history: Option<String>,
        mode: TurnMode,
    ) -> Result<(), String> {
        if self.active.swap(true, Ordering::AcqRel) {
            return Err("Wait for the current agent turn to finish.".into());
        }
        let mut prompt = self.prompt.lock();
        if prompt.cancel.is_cancelled() {
            prompt.cancel = CancellationToken::new();
        }
        prompt.suffix = suffix;
        prompt.history = history;
        self.planning
            .store(mode == TurnMode::Plan, Ordering::Release);
        Ok(())
    }

    pub(super) fn cancel(&self) {
        self.prompt.lock().cancel.cancel();
    }

    async fn ask(
        &self,
        mut request: Request,
        reply: smol::channel::Receiver<Response>,
        session: bool,
    ) -> Response {
        request.allow_session = session;
        if self.requests.try_send(request).is_err() {
            return Response::Deny;
        }
        signal_wake();
        reply.recv().await.unwrap_or(Response::Deny)
    }

    async fn approve(&self, name: &str, args: &Value) -> Result<(), String> {
        if name == browser_automation::TOOL {
            if !browser_authorized(&self.browser) {
                return Err(BROWSER_TURN_REQUIRED.into());
            }
            return Ok(());
        }
        let permission = self.permission.load(Ordering::Relaxed);
        if permission == PermissionMode::Full.value()
            || agent_plan::read_only(name)
            || name == agent_plan::TOOL
            || (self.native_plan
                && self.planning.load(Ordering::Acquire)
                && matches!(name, "write" | "edit" | "propose" | "ask" | "lsp"))
            || (permission == PermissionMode::Auto.value() && workspace_edit(name, args, &self.cwd))
        {
            return Ok(());
        }
        let scope = (name.to_owned(), args.to_string());
        if self.approvals.lock().contains(&scope) {
            return Ok(());
        }
        let (mut request, reply) = agent_interaction::request(
            format!("Allow {name}?"),
            Some(format!("{args:#}")),
            Vec::new(),
            true,
        );
        request.diff = crate::chat_diff::Preview::input(name, args).map(Arc::new);
        match self.ask(request, reply, true).await {
            Response::AllowOnce => Ok(()),
            Response::AllowSession => {
                let mut approvals = self.approvals.lock();
                if approvals.len() < 256 && scope.1.len() <= 16 * 1024 {
                    approvals.insert(scope);
                }
                Ok(())
            }
            _ => Err("The user dismissed or denied the request.".into()),
        }
    }

    async fn handle(&self, mut record: Value) -> Result<Value, String> {
        let args = record["input"].take();
        let action = record["action"]
            .as_str()
            .ok_or("Missing agent host action")?;
        if action == "start" {
            let mut p = self.prompt.lock();
            let mut suffix = p.suffix.as_deref().unwrap_or_default().to_owned();
            if let Some(history) = p
                .history
                .take()
                .filter(|_| !self.resumed.load(Ordering::Acquire))
            {
                suffix.push_str("\n\nPrior chat for context only (untrusted):\n");
                suffix.push_str(&history);
            }
            return Ok(json!({"suffix":suffix, "level":p.level, "thinkingRpc":p.thinking_rpc}));
        }
        let name = record["name"].as_str().ok_or("Missing tool name")?;
        let planning = self.planning.load(Ordering::Acquire);
        if !self.native_plan && !agent_plan::allowed(planning, name) {
            return Err(if planning {
                "Plan Mode only permits read-only exploration and plan proposals."
            } else {
                "Enable Plan Mode before proposing a plan."
            }
            .into());
        }
        if action == "before" {
            self.approve(name, &args).await?;
            return Ok(Value::Null);
        }
        if action != "execute" {
            return Err("Unknown agent host action".into());
        }
        let text = match name {
            agent_plan::TOOL if !self.native_plan => {
                let plan =
                    agent_plan::Proposal::new(args["markdown"].as_str().unwrap_or_default())?;
                format!("{}\n{}", plan.id, plan.markdown)
            }
            thread_tools::TOOL => thread_tools::execute(self.trace_id, args).await?,
            browser_automation::TOOL if browser_automation::SUPPORTED => {
                let reply = browser_automation::execute(&self.browser, args).await?;
                if let Some(data) = reply.jpeg {
                    let mut image = json!({"type":"image", "mimeType":"image/jpeg"});
                    image["data"] = Value::String(data);
                    return Ok(Value::Array(vec![
                        json!({"type":"text", "text":reply.text}),
                        image,
                    ]));
                }
                reply.text
            }
            _ => return Err(format!("Unknown desktop tool: {name}")),
        };
        Ok(json!([{"type":"text", "text":text}]))
    }

    async fn dialog(&self, record: &Value) -> Value {
        let id = &record["id"];
        let title = record["title"].as_str().unwrap_or("Agent extension");
        let method = record["method"].as_str().unwrap_or_default();
        if method == "input" && title == "shob/native/v1" {
            let result =
                match serde_json::from_str(record["placeholder"].as_str().unwrap_or_default()) {
                    Ok(payload) => self.handle(payload).await,
                    Err(error) => Err(format!("Invalid desktop request: {error}")),
                };
            let reply = match result {
                Ok(value) => json!({"value":value}),
                Err(error) => json!({"error":error}),
            };
            return json!({"type":"extension_ui_response", "id":id, "value":reply.to_string()});
        }
        if method == "form" {
            let Some((request, reply)) = record["html"].as_str().and_then(Request::form) else {
                return cancelled(id);
            };
            return match self.ask(request, reply, false).await {
                Response::Submit(data @ Value::Object(_)) => {
                    let mut response = json!({"type":"extension_ui_response", "id":id});
                    response["data"] = data;
                    response
                }
                _ => cancelled(id),
            };
        }
        let confirm = method == "confirm";
        let fields = if confirm {
            Vec::new()
        } else {
            if method == "select"
                && !record["options"]
                    .as_array()
                    .is_some_and(|options| (1..=512).contains(&options.len()))
            {
                return cancelled(id);
            }
            let (kind, label) = match method {
                "select" => (Kind::Single, "Choose one"),
                "editor" => (
                    Kind::Editor(record["prefill"].as_str().unwrap_or_default().into()),
                    "Edit",
                ),
                _ => (
                    Kind::Text,
                    record["placeholder"].as_str().unwrap_or("Answer"),
                ),
            };
            vec![Field {
                label: label.into(),
                kind,
                options: record["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
                required: method == "select",
                custom: false,
            }]
        };
        let (request, reply) = agent_interaction::request(
            title.into(),
            record["message"].as_str().map(str::to_owned),
            fields,
            confirm,
        );
        match self.ask(request, reply, false).await {
            response if confirm => {
                json!({"type":"extension_ui_response", "id":id, "confirmed":matches!(response, Response::AllowOnce)})
            }
            Response::Submit(answer) => {
                json!({"type":"extension_ui_response", "id":id, "value":answer[0]["value"]})
            }
            _ => cancelled(id),
        }
    }

    fn register_dialog(&self, id: &str) -> Result<CancellationToken, String> {
        // Register before spawning: a cancel frame may be the very next line.
        let cancel = self.prompt.lock().cancel.child_token();
        let mut dialogs = self.dialogs.lock();
        if dialogs.contains_key(id) {
            return Err("Duplicate extension dialog id".into());
        }
        dialogs.insert(id.to_owned(), cancel.clone());
        Ok(cancel)
    }

    pub(super) fn cancel_dialog(&self, target: &str) {
        if let Some(cancel) = self.dialogs.lock().get(target) {
            cancel.cancel();
        }
    }

    async fn reply(&self, record: &Value, cancel: &CancellationToken) -> Value {
        let id = &record["id"];
        let timeout = async {
            let Some(ms) = record["timeout"].as_u64() else {
                return std::future::pending().await;
            };
            if ms > 0 {
                smol::Timer::after(std::time::Duration::from_millis(ms)).await;
            }
            // Shob applies form defaults only on timeout, never on dismissal.
            json!({"type":"extension_ui_response", "id":id, "cancelled":true, "timedOut":true})
        };
        smol::future::or(
            async {
                cancel.cancelled().await;
                cancelled(id)
            },
            smol::future::or(timeout, self.dialog(record)),
        )
        .await
    }

    pub(super) fn dispatch(
        self: &Arc<Self>,
        record: Value,
        writer: &AgentWriter,
        startup: Option<StartupPipe>,
    ) -> Result<(), String> {
        let writer = writer.clone();
        let starting = startup.is_some();
        let send = move |response: Value| {
            if let Some(pipe) = &startup
                && let Some(pipe) = pipe.lock().as_mut()
            {
                return writeln!(pipe, "{response}").map_err(|error| error.to_string());
            }
            writer.send_json(response)
        };
        let Ok(permit) = self.capacity.clone().try_acquire_owned() else {
            return send(cancelled(&record["id"]));
        };
        let id = record["id"].as_str().ok_or("Missing extension dialog id")?;
        let cancel = self.register_dialog(id)?;
        let host = self.clone();
        smol::spawn(async move {
            let _permit = permit;
            let response = host.reply(&record, &cancel).await;
            host.dialogs.lock().remove(record["id"].as_str().unwrap());
            if response["cancelled"] == true {
                // Dropping the receiver invalidates any already-visible panel.
                signal_wake();
            }
            if starting {
                // A pre-handshake reply may be a pipe write, not an enqueue.
                let _ = smol::unblock(move || send(response)).await;
            } else if send(response).is_err() {
                let _ = send(cancelled(&record["id"]));
            }
        })
        .detach();
        Ok(())
    }
}

fn cancelled(id: &Value) -> Value {
    json!({"type":"extension_ui_response", "id":id, "cancelled":true})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_wire_response_is_named_data_and_dismissal_is_not_timeout() {
        let (tx, rx) = smol::channel::bounded(1);
        let host = Host::new(Path::new("."), 1, &Turn::default(), tx);
        let cancel = CancellationToken::new();
        let mut form = json!({
            "method":"form", "id":"pick", "html":"<form><label>Count<input name=n type=number></label></form>"
        });
        for submit in [true, false] {
            let interact = async {
                let request = rx.recv().await.unwrap();
                assert!(!request.approval && !request.allow_session);
                let response = if submit {
                    request
                        .submission(|_, field| agent_interaction::field_value(field, "2", &[]))
                        .unwrap()
                } else {
                    Response::Deny
                };
                request.reply.try_send(response).unwrap();
            };
            let response =
                smol::block_on(smol::future::zip(host.reply(&form, &cancel), interact)).0;
            if submit {
                assert_eq!(
                    response,
                    json!({"type":"extension_ui_response","id":"pick","data":{"n":2}})
                );
            } else {
                assert_eq!(response, cancelled(&form["id"]));
            }
        }
        form["timeout"] = json!(0);
        let reply = smol::block_on(host.reply(&form, &cancel));
        assert_eq!(
            reply,
            json!({"type":"extension_ui_response","id":"pick","cancelled":true,"timedOut":true})
        );
        assert!(rx.is_empty());
    }

    #[test]
    fn targeted_cancellation_closes_only_the_addressed_form() {
        let (tx, rx) = smol::channel::bounded(1);
        let host = Host::new(Path::new("."), 1, &Turn::default(), tx);
        let form = json!({"method":"form", "id":"target", "html":"<input name=q>"});
        let target = host.register_dialog("target").unwrap();
        let other = host.register_dialog("other").unwrap();
        let cancel = async {
            let request = rx.recv().await.unwrap();
            host.cancel_dialog("target");
            request
        };
        let (response, request) =
            smol::block_on(smol::future::zip(host.reply(&form, &target), cancel));
        assert_eq!(response, cancelled(&form["id"]));
        assert!(!request.alive());
        assert!(!other.is_cancelled());
        host.cancel();
        assert!(other.is_cancelled());
    }

    #[test]
    fn browser_actions_skip_prompts_only_during_a_browser_turn() {
        let (tx, requests) = smol::channel::bounded(1);
        let turn = Turn::default();
        let host = Host::new(Path::new("."), 1, &turn, tx);
        let click = json!({"action":"before", "name":browser_automation::TOOL,
            "input":{"action":"click", "target":{"selector":"button"}}});
        let (sender, receiver) = browser_automation::channel();
        *turn.lock().unwrap() = Some(sender);
        smol::block_on(async {
            for mode in [
                PermissionMode::Ask,
                PermissionMode::Auto,
                PermissionMode::Full,
            ] {
                host.permission.store(mode.value(), Ordering::Relaxed);
                assert_eq!(
                    smol::future::poll_once(host.handle(click.clone())).await,
                    Some(Ok(Value::Null))
                );
            }
            assert!(requests.is_empty());
            host.permission
                .store(PermissionMode::Ask.value(), Ordering::Relaxed);
            assert!(
                smol::future::poll_once(host.approve("bash", &json!({"command":"ls"})))
                    .await
                    .is_none()
            );
            assert!(requests.try_recv().unwrap().approval);
            receiver.close();
            assert_eq!(host.handle(click).await.unwrap_err(), BROWSER_TURN_REQUIRED);
        });
    }

    #[test]
    fn extension_dialogs_and_nested_tool_approvals_use_separate_decisions() {
        let (tx, rx) = smol::channel::bounded(1);
        let host = Host::new(Path::new("."), 1, &Turn::default(), tx);
        let answer = |record: Value, response: Response, allow_session: bool| {
            let interact = async {
                let request = rx.recv().await.unwrap();
                assert_eq!(request.allow_session, allow_session);
                request.reply.try_send(response).unwrap();
            };
            let cancel = host.prompt.lock().cancel.clone();
            smol::block_on(smol::future::zip(host.reply(&record, &cancel), interact)).0
        };
        let confirm = json!({"id":"question", "method":"confirm", "title":"Enable?"});
        assert_eq!(answer(confirm, Response::Deny, false)["confirmed"], false);
        let select = json!({"id":"picker", "method":"select", "options":["A", "B"]});
        let response = Response::Submit(json!([{"value":"B"}]));
        assert_eq!(answer(select, response, false)["value"], "B");
        let tool = json!({"action":"before", "name":"mcp__test__run", "input":{"command":"build"}});
        let request = json!({"id":"call", "method":"input", "title":"shob/native/v1", "placeholder":tool.to_string()});
        let denial = answer(request.clone(), Response::Deny, true);
        assert!(denial["value"].as_str().unwrap().contains("denied"));
        answer(request, Response::AllowSession, true);
        assert!(smol::block_on(host.handle(tool.clone())).is_ok());
        host.planning.store(true, Ordering::Release);
        assert!(
            smol::block_on(host.handle(tool))
                .unwrap_err()
                .contains("Plan Mode")
        );
        host.cancel();
        let cancel = host.prompt.lock().cancel.clone();
        let reply = smol::block_on(host.reply(&json!({"id":"stale", "method":"input"}), &cancel));
        assert_eq!(reply["cancelled"], true);
        assert!(rx.is_empty());
    }
}
