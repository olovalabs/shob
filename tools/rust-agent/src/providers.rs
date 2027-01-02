use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, Read, Write};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use engine_cli::native_auth::{self, Event};
use serde_json::{Value, json};

const MAX_INPUT: u64 = 128 * 1024;
const AUTH_PROMPT: &str = "Complete sign-in in your browser. For remote sign-in, paste the final redirect URL or authorization code.";
const GITHUB_HOST_PROMPT: &str = "GitHub Enterprise URL/domain (blank for github.com)";
const GITLAB_AGENT_CALLBACK: &str = "Complete GitLab login in your browser. If VS Code opens, copy the full vscode://gitlab.gitlab-workflow/authentication callback URL and paste it here.";

enum OAuthEvent {
    Engine(Event),
    Finished(bool),
}

fn browser_oauth(provider: &str) -> bool {
    matches!(
        provider,
        "anthropic"
            | "openai-codex"
            | "google-gemini-cli"
            | "openrouter"
            | "github-copilot"
            | "kimi-code"
            | "openai-codex-device"
            | "cursor"
            | "gitlab-duo"
            | "gitlab-duo-agent"
    )
}

fn oauth_frame(event: OAuthEvent) -> Option<Value> {
    match event {
        OAuthEvent::Engine(Event::BrowserUrl(url)) => {
            let parsed = url::Url::parse(&url).ok()?;
            (url.len() <= 4096
                && parsed.scheme() == "https"
                && parsed.host_str().is_some()
                && parsed.username().is_empty()
                && parsed.password().is_none())
            .then(|| json!({"type":"browser","url":url}))
        }
        OAuthEvent::Engine(Event::Output(text))
            if text == AUTH_PROMPT || text == GITHUB_HOST_PROMPT =>
        {
            Some(json!({"type":"prompt","text":text}))
        }
        OAuthEvent::Engine(Event::Output(text)) if text == GITLAB_AGENT_CALLBACK => {
            Some(json!({"type":"output","text":text}))
        }
        OAuthEvent::Engine(Event::Output(text)) => {
            let code = text.strip_prefix("Enter code: ")?;
            (!code.is_empty()
                && code.len() <= 32
                && code
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'))
            .then(|| json!({"type":"output","text":text}))
        }
        OAuthEvent::Finished(success) => {
            Some(json!({"type":if success { "done" } else { "failed" }}))
        }
    }
}

fn oauth(provider: &str, output: &mut impl Write) -> Result<Value> {
    let (inputs, read_input) = mpsc::sync_channel(1);
    let (events, receive) = mpsc::sync_channel(8);
    let provider = provider.to_owned();
    std::thread::Builder::new()
        .name("shob-oauth-input".into())
        .spawn(move || {
            let mut input = io::stdin().lock();
            while let Ok(mut line) = read_line(&mut input) {
                line.truncate(line.trim_end_matches(['\r', '\n']).len());
                if line.len() > 16 * 1024
                    || line.chars().any(char::is_control)
                    || inputs.try_send(line).is_err()
                {
                    break;
                }
            }
        })?;
    std::thread::Builder::new()
        .name("shob-oauth".into())
        .spawn(move || {
            let result = native_auth::login(
                &provider,
                &|event| {
                    let _ = events.send(OAuthEvent::Engine(event));
                },
                &read_input,
                false,
            );
            let _ = events.send(OAuthEvent::Finished(result.is_ok()));
        })?;
    while let Ok(event) = receive.recv_timeout(Duration::from_secs(610)) {
        let finished = matches!(event, OAuthEvent::Finished(_));
        if let Some(frame) = oauth_frame(event) {
            if finished {
                return Ok(frame);
            }
            send(output, frame)?;
        }
    }
    Ok(json!({"type":"failed"}))
}

pub(crate) fn available_models() -> Result<Vec<Value>, String> {
    let states = embedded::providers()?;
    let ready: BTreeSet<_> = states
        .iter()
        .filter(|row| row.ready)
        .map(|row| row.id.as_str())
        .collect();
    Ok(embedded::chat_catalog()?
        .into_iter()
        .filter(|row| ready.contains(row.provider.as_str()))
        .map(|row| {
            let allows_off = row.thinking_levels.iter().any(|level| level == "off");
            let efforts: Vec<_> = row
                .thinking_levels
                .into_iter()
                .filter(|level| !matches!(level.as_str(), "off" | "auto"))
                .collect();
            json!({
                "provider":row.provider,"id":row.id,"reasoning":!efforts.is_empty(),
                "thinking":{"efforts":efforts,"requiresEffort":!allows_off},
            })
        })
        .collect())
}

fn catalog() -> Result<Vec<Value>, String> {
    let states = embedded::providers()?;
    let mut models = BTreeMap::<_, Vec<_>>::new();
    for model in embedded::chat_catalog()? {
        models
            .entry(model.provider)
            .or_default()
            .push(json!({"id":model.id,"levels":model.thinking_levels}));
    }
    Ok(states.into_iter().map(|row| {
        let methods = embedded::auth_methods(&row.id);
        let model_rows = models.remove(&row.id).unwrap_or_default();
        json!({"provider":{"id":row.id,"name":row.name,"custom":row.custom,"ready":row.ready,"source":row.source},
               "methods":{"oauth":browser_oauth(&row.id),"api_key":methods.api_key || row.custom},"models":model_rows})
    }).collect())
}

fn read_line(input: &mut impl BufRead) -> Result<String> {
    let mut line = String::new();
    input.take(MAX_INPUT + 1).read_line(&mut line)?;
    ensure!(
        (line.len() as u64) <= MAX_INPUT && line.ends_with('\n'),
        "Invalid provider request"
    );
    Ok(line)
}

fn send(output: &mut impl Write, frame: Value) -> Result<()> {
    serde_json::to_writer(&mut *output, &frame)?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}

pub(super) fn literal_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 4096
        && !key.starts_with('!')
        && !key.chars().any(char::is_control)
        && (!key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || std::env::var_os(key).is_none())
}

pub(crate) fn run() -> Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let request: Value =
        serde_json::from_str(&read_line(&mut input)?).context("Invalid provider request")?;
    let provider = request["provider"].as_str().filter(|id| {
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    });
    let frame = match (request["action"].as_str(), provider) {
        (Some("catalog"), _) => match catalog() {
            Ok(rows) => json!({"type":"catalog","rows":rows,"configWarning":false}),
            Err(_) => json!({"type":"config_error"}),
        },
        (Some("oauth"), Some(provider)) if browser_oauth(provider) => {
            drop(input);
            oauth(provider, &mut output)?
        }
        (Some("api_key"), Some(provider)) => {
            let key = request["key"].as_str().unwrap_or_default().trim();
            let entered;
            let key = if key.is_empty() {
                send(
                    &mut output,
                    json!({"type":"prompt","text":"Enter your API key:"}),
                )?;
                entered = read_line(&mut input)?;
                entered.trim()
            } else {
                key
            };
            let supports_key = embedded::auth_methods(provider).api_key
                || embedded::providers().is_ok_and(|providers| {
                    providers.iter().any(|row| row.id == provider && row.custom)
                });
            if !literal_key(key) {
                json!({"type":"invalid_key"})
            } else if supports_key && embedded::save_api_key(provider, key).is_ok() {
                json!({"type":"done"})
            } else {
                json!({"type":"failed"})
            }
        }
        (Some(action @ ("add" | "update" | "remove")), Some(provider)) => {
            if action == "add" && !request["key"].as_str().is_some_and(literal_key) {
                json!({"type":"invalid_key"})
            } else if super::custom_providers::edit(action, provider, &request).is_ok() {
                json!({"type":"done"})
            } else {
                json!({"type":"model_error"})
            }
        }
        (Some("logout"), Some(provider)) if embedded::disconnect_provider(provider).is_ok() => {
            json!({"type":"done"})
        }
        _ => json!({"type":"failed"}),
    };
    send(&mut output, frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_oauth_messages_only_expose_valid_urls_and_the_fixed_prompt() {
        for url in [
            "file:///tmp/oauth",
            "http://example.test/login",
            "https://user@example.test/login",
        ] {
            assert!(oauth_frame(OAuthEvent::Engine(Event::BrowserUrl(url.into()))).is_none());
        }
        let target = "https://example.test/oauth?state=opaque";
        assert_eq!(
            oauth_frame(OAuthEvent::Engine(Event::BrowserUrl(target.into()))),
            Some(json!({"type":"browser","url":target})),
        );
        assert_eq!(
            oauth_frame(OAuthEvent::Engine(Event::Output(AUTH_PROMPT.into()))),
            Some(json!({"type":"prompt","text":AUTH_PROMPT})),
        );
        assert!(
            oauth_frame(OAuthEvent::Engine(Event::Output(
                "untrusted provider response".into()
            )))
            .is_none()
        );
        assert_eq!(
            oauth_frame(OAuthEvent::Finished(false)),
            Some(json!({"type":"failed"}))
        );
    }

    #[test]
    fn device_sign_in_forwards_the_host_prompt_and_only_usable_codes() {
        let output = |text: &str| oauth_frame(OAuthEvent::Engine(Event::Output(text.into())));
        assert_eq!(
            output(GITHUB_HOST_PROMPT),
            Some(json!({"type":"prompt","text":GITHUB_HOST_PROMPT}))
        );
        assert_eq!(
            output("Enter code: ABCD-EFGH"),
            Some(json!({"type":"output","text":"Enter code: ABCD-EFGH"}))
        );
        for invalid in [
            "Enter code: ",
            "Enter code: ABC\ninjected",
            "Enter code: AAAAAAAA-AAAAAAAA-AAAAAAAA-AAAAAAAA",
        ] {
            assert_eq!(output(invalid), None);
        }
    }
}
