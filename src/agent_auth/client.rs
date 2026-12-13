use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use smol::channel::{Receiver, Sender};
use smol::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::CatalogRow;

const MAX_CATALOG: u64 = 8 * 1024 * 1024;
const MAX_EVENT: u64 = 16 * 1024;

#[derive(Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(super) enum Request<'a> {
    Catalog,
    Logout {
        provider: &'a str,
    },
    Oauth {
        provider: &'a str,
    },
    ApiKey {
        provider: &'a str,
        key: &'a str,
    },
    Add {
        provider: &'a str,
        key: &'a str,
        definition: serde_json::Value,
    },
    Update {
        provider: &'a str,
        models: &'a [String],
        fields: serde_json::Value,
    },
    Remove {
        provider: &'a str,
    },
}

impl Request<'_> {
    pub fn run(&self) -> Result<Vec<CatalogRow>, String> {
        smol::block_on(self.execute(None))
    }

    async fn execute(&self, login: Option<Interaction>) -> Result<Vec<CatalogRow>, String> {
        let timeout = Duration::from_secs(if login.is_some() { 660 } else { 60 });
        let (mut child, _dir) = smol::unblock(start_omp).await?;
        let mut stdin = child.stdin.take().ok_or("Missing OMP input")?;
        let mut output = BufReader::new(child.stdout.take().ok_or("Missing OMP output")?);
        let mut request = serde_json::to_vec(self).map_err(|_| "Invalid OMP request")?;
        request.push(b'\n');
        let login = login.as_ref();
        let write = async move {
            let closed = "OMP closed the authentication channel";
            stdin.write_all(&request).await.map_err(|_| closed)?;
            if let Some(login) = login {
                while let Ok(mut line) = login.input.recv().await {
                    line.push('\n');
                    stdin.write_all(line.as_bytes()).await.map_err(|_| closed)?;
                }
            }
            smol::future::pending().await
        };
        let read = async move {
            let mut line = Vec::new();
            let catalog = matches!(self, Self::Catalog);
            let cap = if catalog { MAX_CATALOG } else { MAX_EVENT };
            let rows = loop {
                line.clear();
                (&mut output)
                    .take(cap)
                    .read_until(b'\n', &mut line)
                    .await
                    .map_err(|_| "Cannot read the OMP response")?;
                if line.last() != Some(&b'\n') {
                    return Err("OMP exited or exceeded the authentication response limit".into());
                }
                let message = serde_json::from_slice(&line).map_err(|_| "Invalid OMP response")?;
                let event = match message {
                    Message::Catalog { rows } if catalog => break rows,
                    Message::Done if !catalog => break Vec::new(),
                    Message::ConfigError => {
                        return Err("Check the providers in OMP’s models.yml.".into());
                    }
                    Message::ModelError => {
                        return Err("Enter exact OpenAI Chat Completions model IDs for this provider. Nothing was changed.".into());
                    }
                    Message::InvalidKey => {
                        return Err(
                            "Enter a literal API key, not a command or environment variable."
                                .into(),
                        );
                    }
                    Message::Reserved => return Err(super::ID_TAKEN.into()),
                    Message::Browser { url } => {
                        let target = url::Url::parse(&url).map_err(|_| "Invalid OMP login URL")?;
                        if !matches!(target.scheme(), "http" | "https")
                            || !target.username().is_empty()
                            || target.password().is_some()
                        {
                            return Err("Invalid OMP login URL".into());
                        }
                        LoginEvent::BrowserUrl(url)
                    }
                    Message::Prompt { text } => LoginEvent::Prompt(text),
                    Message::Output { text } => LoginEvent::Output(text),
                    _ => return Err("OMP could not complete the provider operation.".into()),
                };
                login
                    .ok_or("Unexpected OMP login prompt")?
                    .send(event)
                    .await?;
            };
            Ok::<_, String>(rows)
        };
        let exchange = async {
            let result = smol::future::race(read, write).await?;
            let status = child.status().await.map_err(|_| "Cannot wait for OMP")?;
            if !status.success() {
                return Err("OMP authentication exited unexpectedly.".into());
            }
            Ok(result)
        };
        smol::future::race(exchange, async {
            smol::Timer::after(timeout).await;
            Err("OMP authentication timed out.".into())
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
    ModelError,
    InvalidKey,
    Reserved,
    Failed,
}

fn start_omp() -> Result<(async_process::Child, tempfile::TempDir), String> {
    let mut command = crate::omp_runtime::command()?;
    // Resolve a relative override before isolating the helper from the project.
    if let Some(dir) = std::env::var_os("PI_CODING_AGENT_DIR").filter(|d| !d.is_empty()) {
        let dir = std::path::absolute(dir).map_err(|error| error.to_string())?;
        command.env("PI_CODING_AGENT_DIR", dir);
    } else if cfg!(test) {
        return Err("Set PI_CODING_AGENT_DIR to a scratch directory for tests.".into());
    }
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir().map_err(|error| error.to_string())?;
    // Catalog discovery must not inherit the open project's local settings.
    command.current_dir(dir.path()).arg("providers");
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
        .map_err(|error| format!("Cannot start OMP authentication: {error}"))?;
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
            let request = match key.as_deref() {
                Some(key) => Request::ApiKey {
                    provider: &provider,
                    key,
                },
                None => Request::Oauth {
                    provider: &provider,
                },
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
            return Err("OMP is not waiting for input.".into());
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
