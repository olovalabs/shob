use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use smol::io::{AsyncReadExt, AsyncWriteExt};

pub(crate) const USAGE: &str =
    "Run @desktop windows [app], then @desktop inspect <code> or @desktop focus <code>.";
const STALE: &str = "Run @desktop windows again and use a unique code from this pane.";
const ERROR: &str =
    "Could not verify the local desktop worker response. Check the window before trying again.";
const TIMEOUT: &str = "Desktop request timed out. Check the window. Shob did not retry.";
const TOKEN_TTL: Duration = Duration::from_secs(120);
const RESPONSE_LIMIT: u64 = 8192;

/// Only the human composer dispatches these. Queues and model-backed turns must not.
pub(crate) fn command(text: &str) -> Option<&str> {
    let text = text.trim();
    let first = text.split(|c: char| c == ':' || c.is_whitespace()).next()?;
    (first.eq_ignore_ascii_case("@desktop") || first.eq_ignore_ascii_case("/desktop"))
        .then(|| text[first.len()..].trim_start_matches(' '))
}

#[derive(Debug, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum Request {
    Windows {
        #[serde(skip_serializing_if = "Option::is_none")]
        filter: Option<String>,
    },
    Inspect {
        key: String,
    },
    Focus {
        key: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Reply {
    message: String,
    windows: Option<Vec<Window>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Window {
    key: String,
    label: String,
}

// Never restored or included in conversation context. Keep only hashes, not window labels.
#[derive(Default)]
pub(crate) struct Roster(Option<(Instant, Vec<String>)>);

impl Roster {
    pub(crate) fn prepare(&mut self, text: &str, plan: bool) -> Result<Request, &'static str> {
        if text.len() > 320 || text.chars().any(char::is_control) {
            return Err(USAGE);
        }
        let (verb, rest) = text
            .split_once(' ')
            .map_or((text, ""), |(v, r)| (v, r.trim()));
        if verb == "windows" && rest.encode_utf16().count() <= 64 {
            self.0 = None;
            return Ok(Request::Windows {
                filter: (!rest.is_empty()).then(|| rest.to_owned()),
            });
        }
        let code = rest;
        if !matches!(verb, "inspect" | "focus")
            || code.len() != 6
            || !code.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(USAGE);
        }
        if verb == "focus" && plan {
            return Err("Focus is unavailable in Plan mode. Inspect the window or switch to Chat.");
        }
        let (_, keys) = self
            .0
            .as_ref()
            .filter(|(at, _)| at.elapsed() < TOKEN_TTL)
            .ok_or(STALE)?;
        let mut matches = keys.iter().filter(|key| key.starts_with(code));
        let key = matches.next().ok_or(STALE)?.clone();
        if matches.next().is_some() {
            return Err(STALE);
        }
        if verb == "inspect" {
            Ok(Request::Inspect { key })
        } else {
            Ok(Request::Focus { key })
        }
    }

    pub(crate) fn display(&mut self, reply: Reply) -> Result<String, &'static str> {
        let Some(windows) = reply.windows else {
            return Ok(reply.message);
        };
        if windows.len() > 8 {
            return Err(ERROR);
        }
        let mut message = String::new();
        let mut keys = Vec::with_capacity(windows.len());
        for window in windows {
            if window.key.len() != 64
                || !window.key.bytes().all(|b| b.is_ascii_hexdigit())
                || window.label.len() > 256
                || window.label.chars().any(char::is_control)
            {
                return Err(ERROR);
            }
            message.push_str(&format!("{}  {}\n", &window.key[..6], window.label));
            keys.push(window.key);
        }
        self.0 = Some((Instant::now(), keys));
        message.push_str(&reply.message);
        Ok(message)
    }
}

impl Request {
    pub(crate) async fn run(self) -> Result<Reply, &'static str> {
        smol::future::race(self.exchange(), async {
            smol::Timer::after(Duration::from_secs(8)).await;
            Err(TIMEOUT)
        })
        .await
    }

    async fn exchange(self) -> Result<Reply, &'static str> {
        let data = serde_json::to_vec(&self).map_err(|_| USAGE)?;
        if data.len() > 1024 {
            return Err(USAGE);
        }
        let (mut child, _scratch) =
            smol::unblock(|| super::start_isolated(super::command()?, "local-desktop"))
                .await
                .map_err(|_| "Could not start Shob’s local desktop worker.")?;
        let mut input = child.stdin.take().ok_or(ERROR)?;
        input.write_all(&data).await.map_err(|_| ERROR)?;
        drop(input);
        let mut output = Vec::new();
        child
            .stdout
            .take()
            .ok_or(ERROR)?
            .take(RESPONSE_LIMIT + 1)
            .read_to_end(&mut output)
            .await
            .map_err(|_| ERROR)?;
        if output.len() > RESPONSE_LIMIT as usize
            || !child.status().await.map_err(|_| ERROR)?.success()
        {
            return Err(ERROR);
        }
        let reply: Reply = serde_json::from_slice(&output).map_err(|_| ERROR)?;
        if reply.windows.is_some() && !matches!(self, Self::Windows { .. }) {
            return Err(ERROR);
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_command_is_explicit_and_never_a_shell_or_a_queue() {
        assert_eq!(command("  @desktop windows  "), Some("windows"));
        assert_eq!(command("/desktop inspect abcdef"), Some("inspect abcdef"));
        assert_eq!(command("Mention @desktop windows"), None);
        assert_eq!(command("@desktop.ini"), None);
        let mut roster = Roster::default();
        for bad in [
            "",
            "send hello",
            "windows\nfocus abcdef",
            "focus desktop",
            "inspect abcdef x",
            "focus abcdef Find",
        ] {
            assert_eq!(roster.prepare(bad, false).unwrap_err(), USAGE);
        }
        assert_eq!(roster.prepare("focus abcdef", false).unwrap_err(), STALE);
    }

    #[test]
    fn desktop_tokens_are_pane_local_unique_and_expire() {
        let mut roster = Roster::default();
        let key = "abcdef".to_owned() + &"0".repeat(58);
        let reply = Reply {
            message: "local".into(),
            windows: Some(vec![Window {
                key: key.clone(),
                label: "Fixture".into(),
            }]),
        };
        assert!(roster.display(reply).unwrap().contains("abcdef  Fixture"));
        assert!(roster.prepare("focus abcdef", true).is_err());
        let request = roster.prepare("focus abcdef", false).unwrap();
        assert_eq!(
            serde_json::to_value(request).unwrap(),
            serde_json::json!({"action":"focus", "key":key})
        );
        assert!(Roster::default().prepare("inspect abcdef", false).is_err());
        roster.0 = Some((Instant::now(), vec![key.clone(), key.clone()]));
        assert!(roster.prepare("inspect abcdef", false).is_err());
        roster.0 = Some((Instant::now() - TOKEN_TTL, vec![key]));
        assert!(roster.prepare("inspect abcdef", false).is_err());
    }
}
