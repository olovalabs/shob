use super::*;
use crate::agent_bridge::{BROWSER_TURN_REQUIRED, browser_authorized, signal_wake, workspace_edit};
use crate::agent_interaction::{self, Field, Kind, Response};
use crate::{agent_plan, browser_automation, thread_tools};
use std::sync::atomic::{AtomicBool, AtomicU8};
use tokio_util::sync::CancellationToken;

type StartupPipe = Arc<parking_lot::Mutex<Option<ChildStdin>>>;

// The bundled runtime can run 32 children at once, alongside the parent.
const MAX_PENDING_DIALOGS: usize = 64;

#[derive(Eq, Hash, PartialEq)]
struct ApprovalScope {
    name: String,
    args: String,
    child: Option<(String, PathBuf)>,
}

fn plain_task(args: &Value) -> bool {
    // The child asks separately for every protected tool. Isolation can merge
    // changes itself, and eval-defined tools are not ordinary delegation.
    let ordinary = |item: &Value| {
        item.as_object().is_some_and(|fields| {
            fields.iter().all(|(key, value)| match key.as_str() {
                "agent" | "name" | "task" | "steps" | "solutionSpace" | "effort" | "model"
                | "outputSchema" | "schemaMode" => true,
                "isolated" => value == false || value.is_null(),
                "tools" => value.is_null() || value.as_array().is_some_and(Vec::is_empty),
                _ => false,
            })
        })
    };
    let Some(fields) = args.as_object() else {
        return false;
    };
    match fields.get("tasks") {
        None => ordinary(args),
        Some(Value::Array(tasks)) => {
            fields
                .keys()
                .all(|key| matches!(key.as_str(), "context" | "tasks"))
                && tasks.iter().all(ordinary)
        }
        _ => false,
    }
}

#[derive(Default)]
struct Prompt {
    suffix: Option<Arc<str>>,
    history: Option<String>,
    cancel: CancellationToken,
}

pub(super) struct Host {
    pub(super) permission: AtomicU8,
    pub(super) planning: AtomicBool,
    pub(super) native_plan: bool,
    pub(super) resumed: AtomicBool,
    pub(super) active: AtomicBool,
    pub(super) sharing: AtomicBool,
    pub(super) prompt_id: AtomicU64,
    pub(super) retrying: AtomicBool,
    pub(super) cancelling: std::sync::atomic::AtomicU64,
    pub(super) model: parking_lot::Mutex<ModelControl>,
    prompt: parking_lot::Mutex<Prompt>,
    lifetime: CancellationToken,
    approvals: parking_lot::Mutex<std::collections::HashSet<ApprovalScope>>,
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
        let lifetime = CancellationToken::new();
        Self {
            permission: AtomicU8::new(PermissionMode::Ask.value()),
            planning: AtomicBool::new(false),
            native_plan: false,
            resumed: AtomicBool::new(false),
            active: AtomicBool::new(false),
            sharing: AtomicBool::new(false),
            prompt_id: AtomicU64::new(0),
            retrying: AtomicBool::new(false),
            cancelling: std::sync::atomic::AtomicU64::new(0),
            model: Default::default(),
            prompt: parking_lot::Mutex::new(Prompt {
                cancel: lifetime.child_token(),
                ..Prompt::default()
            }),
            lifetime,
            approvals: Default::default(),
            dialogs: Default::default(),
            requests,
            cwd: cwd.to_owned(),
            browser: browser.clone(),
            trace_id,
            capacity: Arc::new(tokio::sync::Semaphore::new(MAX_PENDING_DIALOGS)),
        }
    }

    pub(super) fn configure(
        command: &mut Command,
        dir: &Path,
        installed_pi: bool,
        rust: bool,
    ) -> io::Result<()> {
        let mut definitions = vec![thread_tools::tool_definition()];
        if installed_pi || rust {
            definitions.push(agent_plan::tool_definition());
        }
        if browser_automation::SUPPORTED {
            definitions.push(browser_automation::tool_definition());
        }
        if rust {
            let path = dir.join("host-tools.json");
            let file = std::fs::File::create(&path)?;
            serde_json::to_writer(file, &definitions)?;
            command.arg("rpc").arg("--host-tools").arg(path);
            return Ok(());
        }
        let path = dir.join("shob.mjs");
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
            prompt.cancel = self.lifetime.child_token();
        }
        prompt.suffix = suffix;
        prompt.history = history;
        self.planning
            .store(mode == TurnMode::Plan, Ordering::Release);
        Ok(())
    }

    pub(super) fn cancel(&self) {
        self.lifetime.cancel();
    }

    pub(super) fn cancel_turn(&self) {
        self.prompt.lock().cancel.cancel();
    }

    async fn ask(
        &self,
        mut request: Request,
        reply: smol::channel::Receiver<Response>,
        session: bool,
    ) -> Response {
        request.allow_session = session;
        if self.requests.send(request).await.is_err() {
            return Response::Deny;
        }
        signal_wake();
        reply.recv().await.unwrap_or(Response::Deny)
    }

    fn native_approval_unneeded(&self, name: &str, args: &Value, child: bool) -> bool {
        match name {
            "wait" | "yield" | "ask" | "todo" | "think" | "ast_grep" => true,
            "task" => plain_task(args),
            "write" | "edit" | "propose" | "lsp" => !child && self.planning.load(Ordering::Acquire),
            _ => false,
        }
    }

    fn auto_edit(&self, name: &str, args: &Value, cwd: &Path) -> bool {
        workspace_edit(name, args, cwd)
            && (cwd == self.cwd
                || self
                    .cwd
                    .canonicalize()
                    .is_ok_and(|root| cwd.canonicalize().is_ok_and(|path| path.starts_with(root))))
    }

    async fn approve(
        &self,
        name: &str,
        args: &Value,
        child: Option<(&str, &Path)>,
        call: &Value,
    ) -> Result<(), String> {
        if name == browser_automation::TOOL {
            if !browser_authorized(&self.browser) {
                return Err(BROWSER_TURN_REQUIRED.into());
            }
            return Ok(());
        }
        let permission = self.permission.load(Ordering::Relaxed);
        let cwd = child.map_or(self.cwd.as_path(), |(_, cwd)| cwd);
        if permission == PermissionMode::Full.value()
            || (!self.native_plan && child.is_none() && name == "subagent")
            || agent_plan::read_only(name)
            || name == agent_plan::TOOL
            || (self.native_plan && self.native_approval_unneeded(name, args, child.is_some()))
            || (permission == PermissionMode::Auto.value() && self.auto_edit(name, args, cwd))
        {
            return Ok(());
        }
        let scope = ApprovalScope {
            name: name.to_owned(),
            args: args.to_string(),
            child: child.map(|(id, cwd)| (id.to_owned(), cwd.to_owned())),
        };
        if self.approvals.lock().contains(&scope) {
            return Ok(());
        }
        let title = match child {
            Some((_, cwd)) if cwd != self.cwd => format!("Allow {name} in {}?", cwd.display()),
            _ => format!("Allow {name}?"),
        };
        let (mut request, reply) =
            agent_interaction::request(title, Some(format!("{args:#}")), Vec::new(), true);
        request.identify_tool(call)?;
        request.diff = crate::chat_diff::Preview::input(name, args).map(Arc::new);
        let cacheable = scope.args.len() <= 16 * 1024;
        match self.ask(request, reply, cacheable).await {
            Response::AllowOnce => Ok(()),
            Response::AllowSession if cacheable => {
                let mut approvals = self.approvals.lock();
                if approvals.len() < 256 {
                    approvals.insert(scope);
                }
                Ok(())
            }
            _ => Err("The user dismissed or denied the request.".into()),
        }
    }

    async fn handle(&self, mut record: Value) -> Result<Value, String> {
        let args = record.get_mut("input").map(Value::take).unwrap_or_default();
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
            drop(p);
            let mut model = self.model.lock();
            let managed = model.thinking_rpc;
            let level = model.extension_level();
            let planning = self.planning.load(Ordering::Acquire);
            return Ok(
                json!({"suffix":suffix, "level":level, "thinkingRpc":managed, "planning":planning}),
            );
        }
        let name = record["name"].as_str().ok_or("Missing tool name")?;
        let child = match record.get("agentId") {
            Some(value) => {
                let id = value
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or("Missing subagent identity")?;
                let cwd = record["cwd"]
                    .as_str()
                    .map(Path::new)
                    .filter(|cwd| cwd.is_absolute())
                    .ok_or("Missing subagent working directory")?;
                if !self.native_plan
                    && (action != "before"
                        || (cwd != self.cwd
                            && !self.cwd.canonicalize().is_ok_and(|root| {
                                cwd.canonicalize().is_ok_and(|path| path == root)
                            })))
                {
                    return Err("Child host call is outside its inherited scope".into());
                }
                Some((id, cwd))
            }
            None => None,
        };
        let planning = self.planning.load(Ordering::Acquire);
        if name == "shob_mcp" && (planning || child.is_some()) {
            return Err("MCP proxy calls are unavailable in this scope".into());
        }
        let allowed = if self.native_plan {
            !planning || child.is_none() || agent_plan::child_allowed(name)
        } else if child.is_some() && planning {
            agent_plan::read_only(name)
        } else {
            agent_plan::allowed(planning, name)
                || (action == "before" && child.is_none() && name == "subagent")
        };
        if !allowed {
            return Err(if planning {
                "Plan Mode only permits read-only exploration and plan proposals."
            } else {
                "Enable Plan Mode before proposing a plan."
            }
            .into());
        }
        if action == "before" {
            self.approve(name, &args, child, &record).await?;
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
            let result = match serde_json::from_str::<Value>(
                record["placeholder"].as_str().unwrap_or_default(),
            ) {
                Ok(Value::Object(mut payload)) => {
                    if let Some(task) = record.get("taskToolCallId") {
                        payload.insert("taskToolCallId".into(), task.clone());
                    }
                    self.handle(Value::Object(payload)).await
                }
                _ => Err("Invalid desktop request".into()),
            };
            let reply = match result {
                Ok(value) => json!({"value":value}),
                Err(error) => json!({"error":error}),
            };
            return json!({"type":"extension_ui_response", "id":id, "value":reply.to_string()});
        }
        if method == "form" {
            let Some((mut request, reply)) = record["html"].as_str().and_then(Request::form) else {
                return cancelled(id);
            };
            if request.identify_tool(record).is_err() {
                return cancelled(id);
            }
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
        let permission = method == "select" && record["approval"] == true;
        let fields = if confirm {
            Vec::new()
        } else {
            let mut options = Vec::new();
            let (kind, label) = match method {
                "select" => {
                    let Some(choices) = record["options"]
                        .as_array()
                        .filter(|choices| (1..=512).contains(&choices.len()))
                    else {
                        return cancelled(id);
                    };
                    options.reserve(choices.len());
                    for choice in choices {
                        let Some(label) = choice.as_str() else {
                            return cancelled(id);
                        };
                        options.push(label.to_owned());
                    }
                    (Kind::Single, "Choose one")
                }
                "editor" => (
                    Kind::Editor(record["prefill"].as_str().unwrap_or_default().into()),
                    "Edit",
                ),
                "input" if record["secret"] == true => (Kind::Secret, "Secret"),
                "input" => (
                    Kind::Text,
                    record["placeholder"].as_str().unwrap_or("Answer"),
                ),
                _ => return cancelled(id),
            };
            vec![Field {
                label: label.into(),
                kind,
                options,
                required: method == "select",
                custom: false,
            }]
        };
        // Runtime approvals put the entire review (including grants) in the select title.
        let (heading, detail) = if permission {
            ("Runtime permission", Some(title))
        } else {
            (title, record["message"].as_str())
        };
        let (mut request, reply) = agent_interaction::request(
            heading.into(),
            detail.map(str::to_owned),
            fields,
            confirm || permission,
        );
        if request.identify_tool(record).is_err() {
            return cancelled(id);
        }
        match self.ask(request, reply, false).await {
            response if confirm => {
                json!({"type":"extension_ui_response", "id":id, "confirmed":matches!(response, Response::AllowOnce)})
            }
            Response::Submit(answer) => {
                let value = &answer[0]["value"];
                if !value.is_string()
                    || (method == "select"
                        && !record["options"]
                            .as_array()
                            .is_some_and(|items| items.contains(value)))
                {
                    return cancelled(id);
                }
                json!({"type":"extension_ui_response", "id":id, "value":value})
            }
            _ => cancelled(id),
        }
    }

    fn register_dialog(&self, id: &str, child: bool) -> Option<CancellationToken> {
        // Runtime signals own child cancellation; a detached child can outlive this turn.
        let cancel = if child {
            self.lifetime.child_token()
        } else {
            self.prompt.lock().cancel.child_token()
        };
        // Register before spawning: a cancel frame may be the very next line.
        let mut dialogs = self.dialogs.lock();
        if let Some(previous) = dialogs.get(id) {
            // Neither request can safely accept an answer for an ambiguous wire id.
            previous.cancel();
            return None;
        }
        dialogs.insert(id.to_owned(), cancel.clone());
        Some(cancel)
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
        let Some(id) = record["id"].as_str().filter(|id| !id.is_empty()) else {
            return Ok(());
        };
        let Some(cancel) = self.register_dialog(id, record["agentId"].is_string()) else {
            return Ok(());
        };
        let Ok(permit) = self.capacity.clone().try_acquire_owned() else {
            self.dialogs.lock().remove(id);
            return send(cancelled(&record["id"]));
        };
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
        let target = host.register_dialog("target", true).unwrap();
        let other = host.register_dialog("other", true).unwrap();
        let parent = host.register_dialog("parent", false).unwrap();
        let cancel = async {
            let request = rx.recv().await.unwrap();
            host.cancel_turn();
            assert!(!target.is_cancelled() && !other.is_cancelled());
            assert!(parent.is_cancelled());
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
    fn runtime_approval_answers_and_cancellation_are_keyed_by_dialog_not_tool() {
        let (tx, rx) = smol::channel::bounded(2);
        let host = Host::new(Path::new("."), 1, &Turn::default(), tx);
        let select = |id: &str, agent: &str, parent: &str| {
            json!({"method":"select","approval":true,"id":id,"toolCallId":"inner",
                "agentId":agent,"taskToolCallId":"launch","parentToolCallId":parent,
                "title":"Allow write?\nfile.txt","options":["Approve File","Approve Once","Deny"]})
        };
        smol::block_on(async {
            let a = select("a", "Writer", "cell-1");
            let b = select("b", "Reviewer", "cell-2");
            let first = host.register_dialog("a", true).unwrap();
            let second = host.register_dialog("b", true).unwrap();
            let mut one = std::pin::pin!(host.reply(&a, &first));
            let mut two = std::pin::pin!(host.reply(&b, &second));
            assert!(smol::future::poll_once(one.as_mut()).await.is_none());
            assert!(smol::future::poll_once(two.as_mut()).await.is_none());
            let stale = rx.try_recv().unwrap();
            let current = rx.try_recv().unwrap();
            for (request, agent, parent) in [
                (&stale, "Writer", "cell-1"),
                (&current, "Reviewer", "cell-2"),
            ] {
                assert!(request.approval && !request.allow_session && request.is_child());
                assert_eq!(request.agent_id.as_deref(), Some(agent));
                assert_eq!(request.task_tool_call_id.as_deref(), Some("launch"));
                assert_eq!(request.tool_call_id.as_deref(), Some("inner"));
                assert_eq!(request.parent_tool_call_id.as_deref(), Some(parent));
                assert!(
                    request
                        .submission(|_, field| agent_interaction::field_value(field, "", &[]))
                        .is_err()
                );
            }
            host.cancel_dialog("a");
            assert_eq!(one.await, cancelled(&a["id"]));
            assert!(stale.reply.try_send(Response::AllowOnce).is_err());
            assert!(current.alive());
            let response = current
                .submission(|_, field| agent_interaction::field_value(field, "", &[1]))
                .unwrap();
            current.reply.try_send(response).unwrap();
            assert_eq!(
                two.await,
                json!({"type":"extension_ui_response","id":"b","value":"Approve Once"})
            );
        });
    }

    #[test]
    fn malformed_approval_and_duplicate_dialog_fail_closed_without_stopping_siblings() {
        let (tx, rx) = smol::channel::bounded(1);
        let host = Host::new(Path::new("."), 1, &Turn::default(), tx);
        let sibling = host.register_dialog("sibling", true).unwrap();
        let duplicate = host.register_dialog("repeat", true).unwrap();
        assert!(host.register_dialog("repeat", true).is_none());
        assert!(duplicate.is_cancelled());
        let mut select = json!({"method":"select","approval":true,"id":"bad",
            "toolCallId":"call\nParent: spoof","options":["Approve","Deny"]});
        smol::block_on(async {
            assert_eq!(
                smol::future::poll_once(host.reply(&select, &sibling)).await,
                Some(cancelled(&select["id"]))
            );
            select["toolCallId"] = json!("call");
            select["options"][0] = Value::Null;
            assert_eq!(
                smol::future::poll_once(host.reply(&select, &sibling)).await,
                Some(cancelled(&select["id"]))
            );
            assert!(host.handle(json!([])).await.is_err());
        });
        assert!(!sibling.is_cancelled());
        assert!(rx.is_empty());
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
                smol::future::poll_once(host.approve(
                    "bash",
                    &json!({"command":"ls"}),
                    None,
                    &Value::Null,
                ))
                .await
                .is_none()
            );
            assert!(requests.try_recv().unwrap().approval);
            receiver.close();
            assert_eq!(host.handle(click).await.unwrap_err(), BROWSER_TURN_REQUIRED);
        });
    }

    #[test]
    fn native_delegation_gates_actions_not_coordination() {
        let (tx, rx) = smol::channel::bounded(1);
        let mut host = Host::new(Path::new("."), 1, &Turn::default(), tx);
        let task = json!({"task":"check files", "agent":"scout"});
        let batch = json!({"context":"review", "tasks":[task, task]});
        let denied = |host: &Host, name: &str, input: &Value| {
            smol::block_on(async {
                let mut call = std::pin::pin!(host.approve(name, input, None, &Value::Null));
                assert!(smol::future::poll_once(call.as_mut()).await.is_none());
                let request = rx.try_recv().unwrap();
                request.reply.try_send(Response::Deny).unwrap();
                assert!(call.await.unwrap_err().contains("denied"));
            });
        };
        denied(&host, "task", &task);
        host.native_plan = true;
        for (name, args) in [
            ("task", &task),
            ("task", &batch),
            ("wait", &Value::Null),
            ("yield", &Value::Null),
            ("ask", &Value::Null),
            ("ast_grep", &Value::Null),
        ] {
            assert_eq!(
                smol::block_on(smol::future::poll_once(host.approve(
                    name,
                    args,
                    None,
                    &Value::Null,
                ))),
                Some(Ok(())),
                "{name}"
            );
        }
        assert!(rx.is_empty());
        denied(&host, "task", &json!({"task":"merge", "isolated":true}));
        denied(
            &host,
            "task",
            &json!({"tasks":[task, {"tools":["custom"]}]}),
        );
        denied(&host, "ast_edit", &json!({"path":"file"}));
    }

    #[test]
    fn embedded_plan_and_child_scope_override_full_permission() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        let (tx, rx) = smol::channel::bounded(1);
        let host = Host::new(root, 1, &Turn::default(), tx);
        host.planning.store(true, Ordering::Release);
        host.permission
            .store(PermissionMode::Full.value(), Ordering::Relaxed);
        smol::block_on(async {
            assert_eq!(
                host.handle(json!({"action":"start"})).await.unwrap()["planning"],
                true
            );
            let launch = json!({"action":"before","name":"subagent","input":{"task":"read files"}});
            assert_eq!(host.handle(launch).await, Ok(Value::Null));
            let mut child =
                json!({"action":"before","name":"read","agentId":"scoped-child","cwd":root});
            assert_eq!(host.handle(child.clone()).await, Ok(Value::Null));
            child["name"] = json!("write");
            assert!(host.handle(child.clone()).await.is_err());
            child["name"] = json!("shob_mcp");
            assert!(host.handle(child.clone()).await.is_err());
            host.planning.store(false, Ordering::Release);
            assert!(host.handle(child.clone()).await.is_err());
            child["name"] = json!("read");
            child["cwd"] = json!(root.join("other"));
            assert!(host.handle(child).await.is_err());
        });
        assert!(rx.is_empty());
    }

    #[test]
    fn native_child_permissions_use_the_calling_workspace_and_plan() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        let child = root.join("child");
        std::fs::create_dir(&child).unwrap();
        std::fs::write(root.join("file"), "parent").unwrap();
        let (tx, rx) = smol::channel::bounded(1);
        let mut host = Host::new(root, 1, &Turn::default(), tx);
        host.native_plan = true;
        host.permission
            .store(PermissionMode::Auto.value(), Ordering::Relaxed);
        let mut edit = json!({"action":"before","name":"write","input":{"path":"file"},
            "agentId":"Editor","cwd":child});
        let answer = |call: Value, response| {
            smol::block_on(async {
                let mut pending = std::pin::pin!(host.handle(call));
                assert!(smol::future::poll_once(pending.as_mut()).await.is_none());
                let request = rx.try_recv().unwrap();
                assert_eq!(request.agent_id.as_deref(), Some("Editor"));
                request.reply.try_send(response).unwrap();
                pending.await
            })
        };
        assert!(answer(edit.clone(), Response::AllowSession).is_ok());
        assert_eq!(
            smol::block_on(smol::future::poll_once(host.handle(edit.clone()))),
            Some(Ok(Value::Null))
        );
        host.permission
            .store(PermissionMode::Ask.value(), Ordering::Relaxed);
        edit["cwd"] = json!(root);
        assert!(answer(edit.clone(), Response::Deny).is_err());
        host.permission
            .store(PermissionMode::Auto.value(), Ordering::Relaxed);
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("file"), "outside").unwrap();
        edit["cwd"] = json!(outside.path());
        assert!(answer(edit.clone(), Response::Deny).is_err());
        host.permission
            .store(PermissionMode::Full.value(), Ordering::Relaxed);
        host.planning.store(true, Ordering::Release);
        edit["cwd"] = json!(child);
        for name in ["write", "bash", "lsp", "task", "shob_thread"] {
            edit["name"] = json!(name);
            assert!(smol::block_on(host.handle(edit.clone())).is_err());
        }
        for name in ["read", "yield"] {
            edit["name"] = json!(name);
            assert!(smol::block_on(host.handle(edit.clone())).is_ok());
        }
        assert!(rx.is_empty());
    }

    #[test]
    fn parallel_approvals_wait_for_space_and_cancel_independently() {
        let (tx, rx) = smol::channel::bounded(1);
        let host = Host::new(Path::new("."), 1, &Turn::default(), tx);
        let dialog = |id: &str| {
            let tool = json!({"action":"before","name":"bash","toolCallId":format!("call-{id}"),
                "parentToolCallId":"outer","input":{"command":id,"toolCallId":"not-the-id"}});
            json!({"id":id,"method":"input","title":"shob/native/v1","placeholder":tool.to_string()})
        };
        smol::block_on(async {
            let a = dialog("first");
            let b = dialog("second");
            let c = dialog("third");
            let first = host.register_dialog("first", false).unwrap();
            let second = host.register_dialog("second", false).unwrap();
            let third = host.register_dialog("third", false).unwrap();
            let mut one = std::pin::pin!(host.reply(&a, &first));
            let mut two = std::pin::pin!(host.reply(&b, &second));
            let mut three = std::pin::pin!(host.reply(&c, &third));
            assert!(smol::future::poll_once(one.as_mut()).await.is_none());
            assert!(smol::future::poll_once(two.as_mut()).await.is_none());
            assert!(smol::future::poll_once(three.as_mut()).await.is_none());
            host.cancel_dialog("second");
            assert_eq!(two.await, cancelled(&b["id"]));
            let first_request = rx.try_recv().unwrap();
            assert!(smol::future::poll_once(three.as_mut()).await.is_none());
            let third_request = rx.try_recv().unwrap();
            assert_eq!(third_request.tool_call_id.as_deref(), Some("call-third"));
            assert_eq!(third_request.parent_tool_call_id.as_deref(), Some("outer"));
            assert!(third_request.detail.as_ref().unwrap().contains("third"));
            third_request.reply.try_send(Response::Deny).unwrap();
            assert!(three.await["value"].as_str().unwrap().contains("denied"));
            first_request.reply.try_send(Response::AllowOnce).unwrap();
            assert_eq!(one.await["value"], r#"{"value":null}"#);
            assert!(rx.is_empty());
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
