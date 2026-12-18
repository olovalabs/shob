use super::{DebugState, Results};
use async_process::Child;
use gpui::App;
use serde::Deserialize;
use serde_json::Value;
use smol::{
    Timer,
    channel::{Receiver, Sender, bounded},
    future::race,
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
};
use std::{path::PathBuf, process::Stdio, time::Duration};

const REQUEST_LIMIT: usize = 64 * 1024;
const RESPONSE_LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Reply {
    Results(Results),
    Debug(DebugState),
    Error(String),
}

type Response = Result<Reply, String>;
type Request = (Value, Sender<Response>);

pub(super) struct Worker(Sender<Request>);

impl Worker {
    pub(super) fn start(root: PathBuf, cx: &App) -> Self {
        let (tx, rx) = bounded(1);
        cx.background_executor().spawn(serve(root, rx)).detach();
        Self(tx)
    }

    pub(super) fn send(&self, command: Value) -> Receiver<Response> {
        let (tx, rx) = bounded(1);
        if let Err(err) = self.0.try_send((command, tx)) {
            let _ = err
                .into_inner()
                .1
                .try_send(Err("Developer tools worker disconnected.".into()));
        }
        rx
    }
}

fn start(root: PathBuf) -> Result<Child, String> {
    let mut command = crate::shob_runtime::command()?;
    command.current_dir(root).arg("devtools");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    async_process::Command::from(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Cannot start developer tools: {e}"))
}

async fn serve(root: PathBuf, requests: Receiver<Request>) {
    let mut child = match start(root) {
        Ok(child) => child,
        Err(message) => {
            if let Ok((_, reply)) = requests.recv().await {
                let _ = reply.try_send(Err(message));
            }
            return;
        }
    };
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    let mut buffer = Vec::new();
    while let Ok((cmd, reply)) = requests.recv().await {
        let mut data = serde_json::to_vec(&cmd).unwrap();
        data.push(b'\n');
        if data.len() > REQUEST_LIMIT {
            let _ = reply.try_send(Ok(Reply::Error("Request exceeds 64 KiB.".into())));
            continue;
        }
        let exchange = async {
            input.write_all(&data).await.map_err(|e| e.to_string())?;
            buffer.clear();
            BufReader::new((&mut output).take(RESPONSE_LIMIT + 1))
                .read_until(b'\n', &mut buffer)
                .await
                .map_err(|e| e.to_string())?;
            if buffer.last() != Some(&b'\n') {
                return Err(
                    "Developer tools worker stopped or exceeded the 2 MiB reply limit.".into(),
                );
            }
            serde_json::from_slice(&buffer)
                .map_err(|e| format!("Malformed developer tools response: {e}"))
        };
        let cancel = async {
            race(reply.closed(), async {
                Timer::after(Duration::from_secs(130)).await;
            })
            .await;
            Err("Developer tools timed out.".to_owned())
        };
        let response = race(exchange, cancel).await;
        let failed = response.is_err();
        if reply.try_send(response).is_err() || failed {
            break;
        }
    }
    // EOF lets the worker disconnect its own adapter, debuggee and servers first.
    drop(input);
    race(
        async {
            let _ = child.status().await;
        },
        async {
            Timer::after(Duration::from_secs(4)).await;
        },
    )
    .await;
}
