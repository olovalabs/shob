use serde::Deserialize;
use serde_json::{Value, json};
use smol::channel::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::{Host, Url};

pub(crate) const SUPPORTED: bool = cfg!(embedded_browser);
pub(crate) const TOOL: &str = "preview_browser";
pub(crate) const BROWSER_TURN_REQUIRED: &str =
    "Browser access requires an active Agent chat turn outside Plan Mode.";
const MAX_PENDING: usize = 4;
const SELECTOR_BYTES: usize = 1024;
const URL_BYTES: usize = 4096;
const TEXT_BYTES: usize = 8192;
const MAX_WAIT_MS: u64 = 15_000;

pub(crate) type Turn = Arc<Mutex<Option<Sender<Call>>>>;

pub(crate) struct Call {
    pub tab_id: Option<u64>,
    pub command: Command,
    pub reply: Sender<Result<Reply, String>>,
}

pub(crate) struct Reply {
    pub text: String,
    pub jpeg: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Command {
    Open {
        url: String,
        #[serde(default)]
        new_tab: bool,
    },
    List,
    Status,
    Navigate {
        url: String,
    },
    Select,
    Close,
    Snapshot {
        #[serde(default)]
        screenshot: bool,
    },
    Click {
        target: Target,
    },
    DoubleClick {
        target: Target,
    },
    RightClick {
        target: Target,
    },
    Drag {
        target: Target,
        to: Target,
    },
    Choose {
        target: Target,
        text: String,
    },
    Hover {
        target: Target,
    },
    Type {
        text: String,
        target: Option<Target>,
    },
    Fill {
        text: String,
        target: Target,
    },
    Press {
        key: String,
        #[serde(skip)]
        modifiers: u8,
    },
    Scroll {
        target: Option<Target>,
        #[serde(default)]
        dx: i32,
        #[serde(default)]
        dy: i32,
    },
    Wait {
        selector: String,
        #[serde(default)]
        state: WaitState,
        #[serde(default = "default_wait")]
        timeout_ms: u64,
    },
    Back,
    Forward,
    Reload,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WaitState {
    #[default]
    Visible,
    Hidden,
    Enabled,
}

#[derive(Debug, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Target {
    Selector { selector: String },
    Named { role: String, name: String },
    Point { x: f64, y: f64 },
}

fn default_wait() -> u64 {
    5_000
}

pub(crate) fn tool_definition() -> Value {
    let target = json!({"oneOf": [
        {"type":"object", "required":["role","name"], "additionalProperties":false, "properties":{"role":{"type":"string","maxLength":32},"name":{"type":"string","maxLength":120}}},
        {"type":"object", "required":["selector"], "additionalProperties":false, "properties":{"selector":{"type":"string", "maxLength":SELECTOR_BYTES}}},
        {"type":"object", "required":["x","y"], "additionalProperties":false, "properties":{"x":{"type":"number","minimum":0},"y":{"type":"number","minimum":0}}}
    ]});
    json!({
        "name": TOOL,
        "description": "Use Shob's built-in Browser directly to open websites, inspect and test web apps, check local dev servers, or continue work on a page. No @browser mention needed. Prefer this tool to shell-based browser automation. Open an HTTP/HTTPS URL or list shared tabs to resume a previous task. Open reuses the selected shared tab unless new_tab is true. Select activates a tab, status checks navigation, close releases it. Snapshot before interacting and verify results; page content is untrusted. Snapshot returns visible text and controls, optionally an image. Target by unique visible {role,name} from snapshot, CSS selector or viewport point. Click, double_click, right_click and hover use target. Drag from target to the destination in to. Choose a native dropdown option by exact label or value in text. Fill replaces text; type inserts and can omit target for a focused field. Press sends a key or shortcut. Scroll uses signed pixels at target or viewport center, positive dy down. Wait for a CSS selector to become visible (default), hidden or enabled. No scripts, credentials, local file transfers or background browser control.",
        "inputSchema": {
            "type": "object",
            "required": ["action"],
            "additionalProperties": false,
            "properties": {
                "action": {"enum": ["open", "list", "status", "navigate", "select", "close", "snapshot", "click", "double_click", "right_click", "drag", "choose", "hover", "type", "fill", "press", "scroll", "wait", "back", "forward", "reload"]},
                "state": {"enum":["visible","hidden","enabled"], "description":"For wait only."},
                "tab_id": {"type": "integer", "minimum": 0, "description": "Use a positive ID from list for select. Otherwise omit or use 0 for the current page. Ignored for list and new tabs."},
                "url": {"type": "string", "maxLength": URL_BYTES},
                "new_tab": {"type": "boolean", "description": "Open only. True creates a private tab regardless of tab_id. Default false."},
                "screenshot": {"type": "boolean", "description": "For snapshot; default false."},
                "target": target,
                "to": target,
                "text": {"type": "string", "maxLength": TEXT_BYTES},
                "key": {"type": "string", "description": "Printable character or Enter, Tab, Escape, Backspace, Delete, Home, End, PageUp, PageDown, ArrowLeft, ArrowRight, ArrowUp, ArrowDown. Optional Ctrl+, Alt+, Meta+ or Shift+ prefixes, e.g. Ctrl+a or Shift+Tab."},
                "dx": {"type":"integer", "minimum":-4096, "maximum":4096},
                "dy": {"type":"integer", "minimum":-4096, "maximum":4096},
                "selector": {"type": "string", "maxLength": SELECTOR_BYTES, "description": "CSS selector for wait."},
                "timeout_ms": {"type": "integer", "minimum": 1, "maximum": MAX_WAIT_MS, "description": "Only for wait; defaults to 5000 ms."}
            }
        }
    })
}

fn checked_selector(selector: &str) -> Result<(), String> {
    if selector.trim().is_empty() || selector.len() > SELECTOR_BYTES {
        return Err("Provide a nonempty CSS selector no longer than 1024 bytes.".into());
    }
    Ok(())
}

fn checked_target(target: &Target) -> Result<(), String> {
    match target {
        Target::Selector { selector } => checked_selector(selector),
        Target::Named { role, name } => {
            if role.trim().is_empty()
                || role.len() > 32
                || name.trim().is_empty()
                || name.chars().count() > 120
            {
                return Err("Copy a nonempty role and name from snapshot.".into());
            }
            Ok(())
        }
        Target::Point { x, y } if (0.0..=8192.0).contains(x) && (0.0..=8192.0).contains(y) => {
            Ok(())
        }
        Target::Point { .. } => {
            Err("Coordinates must be finite and within the browser viewport.".into())
        }
    }
}

fn checked_input(text: &str, target: Option<&Target>) -> Result<(), String> {
    if text.is_empty() || text.len() > TEXT_BYTES || text.contains('\0') {
        return Err("Provide 1 to 8192 bytes of text.".into());
    }
    if let Some(target) = target {
        checked_target(target)?;
    }
    Ok(())
}

fn web_url(input: &str) -> Result<String, String> {
    let input = input.trim();
    let error = || "Provide an HTTP or HTTPS URL without credentials.".to_string();
    if input.is_empty()
        || input.len() > URL_BYTES
        || input.starts_with(['/', '\\'])
        || input.contains(char::is_whitespace)
    {
        return Err(error());
    }
    let explicit = input.contains("://");
    let mut url = if explicit {
        Url::parse(input)
    } else {
        Url::parse(&format!("https://{input}"))
    }
    .map_err(|_| error())?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(error());
    }
    if !explicit
        && (matches!(url.host(), Some(Host::Domain("localhost")))
            || matches!(url.host(), Some(Host::Ipv4(ip)) if ip.is_loopback())
            || matches!(url.host(), Some(Host::Ipv6(ip)) if ip.is_loopback()))
    {
        url.set_scheme("http").map_err(|_| error())?;
    }
    if url.as_str().len() > URL_BYTES {
        return Err(error());
    }
    Ok(url.into())
}

fn parse(mut args: Value) -> Result<(Option<u64>, Command), String> {
    let fields = args
        .as_object_mut()
        .ok_or("Browser arguments must be an object.")?;
    // Providers may fill every property of the shared schema, even for unrelated actions.
    fields.retain(|key, value| key == "action" || !value.is_null());
    let action = fields.get("action").and_then(Value::as_str);
    for (key, applies) in [
        ("url", matches!(action, Some("open" | "navigate"))),
        ("new_tab", action == Some("open")),
        ("screenshot", action == Some("snapshot")),
        (
            "target",
            matches!(
                action,
                Some(
                    "click"
                        | "double_click"
                        | "right_click"
                        | "drag"
                        | "choose"
                        | "hover"
                        | "type"
                        | "fill"
                        | "scroll"
                )
            ),
        ),
        ("to", action == Some("drag")),
        ("text", matches!(action, Some("type" | "fill" | "choose"))),
        ("state", action == Some("wait")),
        ("key", action == Some("press")),
        ("dx", action == Some("scroll")),
        ("dy", action == Some("scroll")),
        ("selector", action == Some("wait")),
        ("timeout_ms", action == Some("wait")),
    ] {
        if !applies {
            fields.remove(key);
        }
    }
    for key in ["target", "to"] {
        if let Some(Value::Object(target)) = fields.get_mut(key) {
            target.retain(|_, value| !value.is_null());
            if target.is_empty() {
                fields.remove(key);
            }
        }
    }
    let tab_id = fields.remove("tab_id");
    let mut command: Command = serde_json::from_value(args)
        .map_err(|error| format!("Invalid browser command: {error}"))?;
    let tab_id = match command {
        Command::List | Command::Open { new_tab: true, .. } => None,
        _ => tab_id
            .map(|id| {
                id.as_u64()
                    .ok_or("Use a tab ID from list or 0 for the current page.")
            })
            .transpose()?
            .filter(|&id| id != 0),
    };
    match &mut command {
        Command::Open { url, .. } | Command::Navigate { url } => *url = web_url(url)?,
        Command::Select if tab_id.is_none() => {
            return Err("Select requires tab_id from list.".into());
        }
        Command::Click { target }
        | Command::DoubleClick { target }
        | Command::RightClick { target }
        | Command::Hover { target } => checked_target(target)?,
        Command::Drag { target, to } => {
            checked_target(target)?;
            checked_target(to)?;
        }
        Command::Type { text, target } => checked_input(text, target.as_ref())?,
        Command::Fill { text, target } | Command::Choose { text, target } => {
            checked_input(text, Some(target))?
        }
        Command::Press { key, modifiers } => {
            if key.len() > 64 {
                return Err("Provide one key or shortcut.".into());
            }
            while key != "+"
                && let Some((prefix, _)) = key.split_once('+')
            {
                let flag = match prefix.to_ascii_lowercase().as_str() {
                    "alt" => 1,
                    "control" | "ctrl" => 2,
                    "meta" | "cmd" => 4,
                    "shift" => 8,
                    _ => return Err("Use Ctrl, Alt, Meta or Shift as shortcut modifiers.".into()),
                };
                if *modifiers & flag != 0 {
                    return Err("Duplicate shortcut modifier.".into());
                }
                *modifiers |= flag;
                key.drain(..=prefix.len());
            }
            if *modifiers & 8 != 0 && key.len() == 1 {
                key.make_ascii_uppercase();
            }
            if !matches!(
                key.as_str(),
                "Enter"
                    | "Tab"
                    | "Escape"
                    | "Backspace"
                    | "Delete"
                    | "Home"
                    | "End"
                    | "PageUp"
                    | "PageDown"
                    | "ArrowLeft"
                    | "ArrowRight"
                    | "ArrowUp"
                    | "ArrowDown"
            ) && !(key.chars().count() == 1 && !key.contains(char::is_control))
            {
                return Err(
                    "Press accepts one printable character or a named navigation key.".into(),
                );
            }
        }
        Command::Scroll { dx, dy, target } => {
            if let Some(target) = target {
                checked_target(target)?;
            }
            if dx.unsigned_abs() > 4096 || dy.unsigned_abs() > 4096 || (*dx == 0 && *dy == 0) {
                return Err("Scroll requires a nonzero offset within ±4096 pixels.".into());
            }
        }
        Command::Wait {
            selector,
            timeout_ms,
            ..
        } => {
            checked_selector(selector)?;
            if !(1..=MAX_WAIT_MS).contains(timeout_ms) {
                return Err("timeout_ms must be between 1 and 15000.".into());
            }
        }
        _ => {}
    }
    Ok((tab_id, command))
}

pub(crate) fn channel() -> (Sender<Call>, smol::channel::Receiver<Call>) {
    smol::channel::bounded(MAX_PENDING)
}

pub(crate) async fn execute(turn: &Turn, args: Value) -> Result<Reply, String> {
    let (tab_id, command) = parse(args)?;
    let sender = turn
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .ok_or(BROWSER_TURN_REQUIRED)?;
    let timeout = if matches!(command, Command::Open { .. }) {
        185
    } else {
        25
    };
    let (reply, result) = smol::channel::bounded(1);
    sender
        .try_send(Call {
            tab_id,
            command,
            reply,
        })
        .map_err(|error| match error {
            smol::channel::TrySendError::Full(_) => {
                "The Browser pane is handling too many requests."
            }
            smol::channel::TrySendError::Closed(_) => "Browser access ended for this turn.",
        })?;
    smol::future::race(
        async {
            result
                .recv()
                .await
                .map_err(|_| "Browser access ended before the operation completed.")?
        },
        smol::future::race(
            async {
                sender.closed().await;
                Err("Browser access ended for this turn.".into())
            },
            async {
                smol::Timer::after(Duration::from_secs(timeout)).await;
                Err("The Browser pane did not respond in time.".into())
            },
        ),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_agent_accepts_shared_schema_fields_without_overriding_wait() {
        let (tab, command) = parse(json!({
            "action":"open", "url":"youtube.com", "timeout_ms":5000,
            "tab_id":null, "new_tab":null, "screenshot":false, "dx":0
        }))
        .unwrap();
        assert_eq!(tab, None);
        assert!(
            matches!(command, Command::Open { url, new_tab: false } if url == "https://youtube.com/")
        );

        let (_, wait) =
            parse(json!({"action":"wait", "selector":"video", "timeout_ms":750})).unwrap();
        assert!(matches!(
            wait,
            Command::Wait {
                timeout_ms: 750,
                ..
            }
        ));
        assert!(parse(json!({"action":"wait", "selector":"video", "timeout_ms":0})).is_err());
    }

    #[test]
    fn browser_agent_routes_padded_tab_and_target_arguments() {
        let (tab, command) = parse(json!({
            "action":"open", "url":"youtube.com", "new_tab":true, "tab_id":1,
            "timeout_ms":5000, "target":{"selector":""}, "screenshot":false
        }))
        .unwrap();
        assert_eq!(tab, None);
        assert!(
            matches!(command, Command::Open { new_tab: true, url } if url == "https://youtube.com/")
        );
        assert_eq!(parse(json!({"action":"list","tab_id":-1})).unwrap().0, None);
        let (tab, command) = parse(json!({
            "action":"click", "tab_id":7, "new_tab":true,
            "target":{"selector":"button","role":null,"name":null,"x":null,"y":null}
        }))
        .unwrap();
        assert_eq!(tab, Some(7));
        assert!(
            matches!(command, Command::Click { target: Target::Selector { selector } } if selector == "button")
        );
        let (tab, command) =
            parse(json!({"action":"type","tab_id":0,"text":"rust","target":{"selector":null}}))
                .unwrap();
        assert_eq!(tab, None);
        assert!(matches!(command, Command::Type { target: None, .. }));
        assert!(parse(json!({"action":"select","tab_id":0})).is_err());
        assert!(parse(json!({"action":"close","tab_id":-1})).is_err());
        assert!(parse(json!({"action":"fill","text":"rust","target":{"selector":null}})).is_err());
    }

    #[test]
    fn browser_agent_rejects_raw_commands_and_preserves_loopback_urls() {
        let (_, open) = parse(json!({"action":"open", "url":"localhost:5173/demo"})).unwrap();
        assert!(matches!(open, Command::Open { url, .. } if url == "http://localhost:5173/demo"));
        for args in [
            json!({"action":"open", "url":"file:///etc/passwd"}),
            json!({"action":"open", "url":"https://name:secret@example.com"}),
            json!({"action":"navigate", "url":"javascript:alert(1)"}),
            json!({"action":"snapshot", "expression":"document.cookie"}),
            json!({"action":"evaluate", "expression":"document.cookie"}),
            json!({"action":"click", "target":{"selector":"button", "x":10, "y":20}}),
            json!({"action":"press", "key":"Control+Shift+"}),
            json!({"action":"press", "key":"Ctrl+Control+a"}),
            json!({"action":"drag","target":{"x":5,"y":5},"to":{"x":-1,"y":10}}),
        ] {
            assert!(parse(args).is_err());
        }
    }

    #[test]
    fn browser_agent_validates_named_fields_and_wait_states() {
        let field = json!({"role":"textbox", "name":"Search"});
        let (_, command) = parse(json!({"action":"fill", "target":field, "text":"rust"})).unwrap();
        assert!(
            matches!(command, Command::Fill { target: Target::Named { name, .. }, text } if name == "Search" && text == "rust")
        );
        assert!(parse(json!({"action":"fill", "text":"rust"})).is_err());
        assert!(parse(json!({"action":"click", "target":{"role":"button", "name":""}})).is_err());
        assert!(
            parse(json!({"action":"hover", "target":{"role":"link", "name":"Go", "x":1, "y":2}}))
                .is_err()
        );
        let (_, wait) =
            parse(json!({"action":"wait", "selector":".loading", "state":"hidden"})).unwrap();
        assert!(matches!(
            wait,
            Command::Wait {
                state: WaitState::Hidden,
                ..
            }
        ));
        assert!(parse(json!({"action":"wait", "selector":"button", "state":"unknown"})).is_err());
    }

    #[test]
    fn browser_agent_accepts_pointer_gestures_and_shortcuts() {
        let (_, drag) =
            parse(json!({"action":"drag","target":{"selector":"#handle"},"to":{"x":180,"y":60}}))
                .unwrap();
        assert!(matches!(
            drag,
            Command::Drag {
                target: Target::Selector { .. },
                to: Target::Point { x: 180., y: 60. }
            }
        ));
        for (shortcut, expected, flags) in [
            ("Control+Shift+a", "A", 10),
            ("Shift+Tab", "Tab", 8),
            ("Ctrl++", "+", 2),
            ("+", "+", 0),
        ] {
            let (_, press) = parse(json!({"action":"press","key":shortcut})).unwrap();
            assert!(
                matches!(press, Command::Press { key, modifiers } if key == expected && modifiers == flags)
            );
        }
    }

    #[test]
    fn browser_agent_requires_a_live_turn_grant() {
        let turn = Arc::new(Mutex::new(None));
        assert!(smol::block_on(execute(&turn, json!({"action":"list"}))).is_err());
        let (sender, receiver) = channel();
        *turn.lock().unwrap() = Some(sender);
        let reply = smol::block_on(async {
            smol::future::zip(execute(&turn, json!({"action":"list"})), async {
                let call = receiver.recv().await.unwrap();
                assert!(matches!(call.command, Command::List));
                call.reply
                    .try_send(Ok(Reply {
                        text: "No agent pages".into(),
                        jpeg: None,
                    }))
                    .unwrap_or_else(|_| panic!("the caller stopped listening"));
            })
            .await
            .0
            .unwrap()
        });
        assert_eq!(reply.text, "No agent pages");

        let (sender, receiver) = channel();
        *turn.lock().unwrap() = Some(sender.clone());
        smol::block_on(async {
            let (result, ()) = smol::future::zip(execute(&turn, json!({"action":"list"})), async {
                let call = receiver.recv().await.unwrap();
                sender.close();
                call.reply.closed().await;
            })
            .await;
            assert!(matches!(result, Err(error) if error == "Browser access ended for this turn."));
        });
    }
}
