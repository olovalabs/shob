use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use smol::channel::{Receiver, Sender};
use smol::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::{CatalogRow, config};

const MAX_CATALOG: u64 = 8 * 1024 * 1024;
const MAX_EVENT: u64 = 16 * 1024;

#[derive(Serialize)]
pub(super) struct Request<'a> {
    pub action: &'static str,
    pub provider: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<&'a str>,
    #[serde(rename = "modelsPath", skip_serializing_if = "Option::is_none")]
    pub models_path: Option<&'a Path>,
}

impl<'a> Request<'a> {
    pub fn new(action: &'static str, provider: &'a str) -> Self {
        Self {
            action,
            provider,
            key: None,
            models_path: None,
        }
    }

    pub fn run(&self) -> Result<Vec<CatalogRow>, String> {
        smol::block_on(self.execute(None))
    }

    async fn execute(&self, login: Option<Interaction>) -> Result<Vec<CatalogRow>, String> {
        let timeout = Duration::from_secs(if login.is_some() { 660 } else { 60 });
        let (mut child, _dir) = smol::unblock(start_pi).await?;
        let mut stdin = child.stdin.take().ok_or("Missing Pi input")?;
        let mut output = BufReader::new(child.stdout.take().ok_or("Missing Pi output")?);
        let mut request = serde_json::to_vec(self).map_err(|_| "Invalid Pi request")?;
        request.push(b'\n');
        let write = async {
            let closed = "Pi closed the authentication channel";
            stdin.write_all(&request).await.map_err(|_| closed)?;
            if let Some(login) = login.as_ref() {
                while let Ok(mut line) = login.input.recv().await {
                    line.push('\n');
                    stdin.write_all(line.as_bytes()).await.map_err(|_| closed)?;
                }
            }
            smol::future::pending::<Result<Vec<CatalogRow>, String>>().await
        };
        let read = async {
            let mut line = Vec::new();
            let cap = if self.action == "catalog" {
                MAX_CATALOG
            } else {
                MAX_EVENT
            };
            loop {
                line.clear();
                (&mut output)
                    .take(cap)
                    .read_until(b'\n', &mut line)
                    .await
                    .map_err(|_| "Cannot read the Pi response")?;
                if line.last() != Some(&b'\n') {
                    return Err("Pi exited or exceeded the authentication response limit".into());
                }
                let message = serde_json::from_slice(&line).map_err(|_| "Invalid Pi response")?;
                let event = match message {
                    Message::Catalog { rows } if self.action == "catalog" => return Ok(rows),
                    Message::Done if self.action != "catalog" => return Ok(Vec::new()),
                    Message::ConfigError => {
                        return Err("Check Pi's models.json and auth.json configuration.".into());
                    }
                    Message::Reserved => return Err(super::ID_TAKEN.into()),
                    Message::Browser { url } => {
                        let target = url::Url::parse(&url).map_err(|_| "Invalid Pi login URL")?;
                        if !matches!(target.scheme(), "http" | "https")
                            || !target.username().is_empty()
                            || target.password().is_some()
                        {
                            return Err("Invalid Pi login URL".into());
                        }
                        LoginEvent::BrowserUrl(url)
                    }
                    Message::Prompt { text } => LoginEvent::Prompt(text),
                    Message::Output { text } => LoginEvent::Output(text),
                    _ => return Err("Pi could not complete the provider operation.".into()),
                };
                let login = login.as_ref().ok_or("Unexpected Pi login prompt")?;
                login.send(event).await?;
            }
        };
        let exchange = async {
            let result = smol::future::race(read, write).await?;
            let status = child.status().await.map_err(|_| "Cannot wait for Pi")?;
            if !status.success() {
                return Err("Pi authentication exited unexpectedly.".into());
            }
            Ok(result)
        };
        smol::future::race(exchange, async {
            smol::Timer::after(timeout).await;
            Err("Pi authentication timed out.".into())
        })
        .await
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Message {
    Catalog { rows: Vec<CatalogRow> },
    Browser { url: String },
    Output { text: String },
    Prompt { text: String },
    Done,
    ConfigError,
    Reserved,
    Failed,
}

fn start_pi() -> Result<(async_process::Child, tempfile::TempDir), String> {
    let mut command = Command::new(crate::pi_runtime::binary()?);
    let agent_dir = config::agent_dir()?;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir().map_err(|error| error.to_string())?;
    let extension = dir.path().join("provider.ts");
    std::fs::write(&extension, include_bytes!("provider.ts")).map_err(|error| error.to_string())?;
    // Metadata mode keeps stdout available and cannot issue a model request on failure.
    command
        .current_dir(dir.path())
        .env("PI_CODING_AGENT_DIR", agent_dir)
        .args([
            "--list-models",
            "--no-session",
            "--no-extensions",
            "--no-mcp",
            "--no-context-files",
            "--no-prompt-templates",
            "--no-skills",
            "--no-themes",
            "--no-approve",
            "-e",
        ])
        .arg(extension);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let child = async_process::Command::from(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("Cannot start Pi authentication: {error}"))?;
    Ok((child, dir))
}

pub enum LoginEvent {
    BrowserUrl(String),
    Output(String),
    Prompt(String),
    Finished(Result<(), String>),
}

struct Interaction {
    events: Sender<LoginEvent>,
    input: Receiver<String>,
}

impl Interaction {
    async fn send(&self, event: LoginEvent) -> Result<(), String> {
        self.events.send(event).await.map_err(|_| "Login closed")?;
        crate::agent_bridge::signal_wake();
        Ok(())
    }
}

pub struct Login {
    events: Receiver<LoginEvent>,
    input: Sender<String>,
    waiting: bool,
    _task: smol::Task<()>,
}

impl Login {
    pub fn start(provider: &str, key: Option<String>) -> Result<Self, String> {
        if let Some(key) = &key
            && !key.is_empty()
        {
            super::validate_key(key)?;
        }
        let provider = provider.to_owned();
        let (events, receiver) = smol::channel::bounded(16);
        let (input, answers) = smol::channel::bounded(1);
        let task = smol::spawn(async move {
            let action = if key.is_some() { "api_key" } else { "oauth" };
            let request = Request {
                key: key.as_deref().filter(|key| !key.is_empty()),
                ..Request::new(action, &provider)
            };
            let login = Interaction {
                events: events.clone(),
                input: answers,
            };
            let result = request.execute(Some(login)).await.map(|_| ());
            let _ = events.send(LoginEvent::Finished(result)).await;
            crate::agent_bridge::signal_wake();
        });
        Ok(Self {
            events: receiver,
            input,
            waiting: false,
            _task: task,
        })
    }

    pub fn try_event(&mut self) -> Option<LoginEvent> {
        let event = self.events.try_recv().ok()?;
        if matches!(event, LoginEvent::Prompt(_)) {
            self.waiting = true;
        }
        Some(event)
    }

    pub fn submit(&mut self, input: &str) -> Result<(), String> {
        if !self.waiting {
            return Err("Pi is not waiting for input.".into());
        }
        if input.contains(['\r', '\n', '\0']) || input.len() > MAX_EVENT as usize {
            return Err("Enter a single line of up to 16 KiB.".into());
        }
        self.input
            .try_send(input.to_owned())
            .map_err(|_| "Authentication has closed")?;
        self.waiting = false;
        Ok(())
    }
}
