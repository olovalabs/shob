use super::InputDevice;
use anyhow::{Context as _, Result, bail, ensure};
use async_process::{Command, Stdio};
use serde::Deserialize;
use smol::{Timer, future, io::AsyncReadExt as _};
use std::time::Duration;

const MAX_GRAPH_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Deserialize)]
struct Node {
    #[serde(rename = "type")]
    kind: String,
    info: Option<NodeInfo>,
}

#[derive(Deserialize)]
struct NodeInfo {
    props: Option<Properties>,
}

#[derive(Deserialize)]
struct Properties {
    #[serde(rename = "media.class")]
    class: Option<String>,
    #[serde(rename = "node.name")]
    name: Option<String>,
    #[serde(rename = "node.description")]
    description: Option<String>,
    #[serde(rename = "node.nick")]
    nickname: Option<String>,
    #[serde(rename = "object.serial")]
    serial: Option<u64>,
}

struct Source {
    device: InputDevice,
    serial: u64,
}

fn parse_sources(json: &[u8]) -> Result<Vec<Source>> {
    Ok(serde_json::from_slice::<Vec<Node>>(json)
        .context("Could not read the PipeWire input device list")?
        .into_iter()
        .filter_map(|node| {
            if node.kind != "PipeWire:Interface:Node" {
                return None;
            }
            let props = node.info?.props?;
            if !matches!(
                props.class.as_deref(),
                Some("Audio/Source" | "Audio/Duplex")
            ) && !props.class.as_deref()?.starts_with("Audio/Source/")
            {
                return None;
            }
            let id = props.name.filter(|name| !name.is_empty())?;
            let name = props
                .description
                .filter(|name| !name.is_empty())
                .or_else(|| props.nickname.filter(|name| !name.is_empty()))
                .unwrap_or_else(|| id.clone());
            Some(Source {
                device: InputDevice { id, name },
                serial: props.serial?,
            })
        })
        .collect())
}

async fn sources() -> Result<Vec<Source>> {
    future::race(
        async {
            let mut child = Command::new("pw-dump")
                .arg("Node")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .context("Could not list microphones. Install PipeWire’s pw-dump tool.")?;
            let mut json = Vec::new();
            child
                .stdout
                .take()
                .context("Missing PipeWire device list")?
                .take(MAX_GRAPH_BYTES + 1)
                .read_to_end(&mut json)
                .await
                .context("Could not read the PipeWire input device list")?;
            ensure!(
                json.len() as u64 <= MAX_GRAPH_BYTES,
                "PipeWire device list exceeds its limit"
            );
            ensure!(
                child.status().await?.success(),
                "Could not list microphones. Check that PipeWire is running."
            );
            parse_sources(&json)
        },
        async {
            Timer::after(Duration::from_secs(3)).await;
            bail!("PipeWire did not respond when listing microphones")
        },
    )
    .await
}

pub(super) async fn devices() -> Result<Vec<InputDevice>> {
    Ok(sources()
        .await?
        .into_iter()
        .map(|source| source.device)
        .collect())
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(super) struct Capture {
    audio: async_process::ChildStdout,
    _child: async_process::Child,
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
impl Capture {
    pub(super) async fn read(&mut self) -> Result<super::Frame> {
        let mut frame = [0; size_of::<super::Frame>()];
        self.audio
            .read_exact(&mut frame)
            .await
            .context("Microphone stream ended. Check the input device in Settings → Voice.")?;
        Ok(frame)
    }
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(super) async fn open(preferred: Option<&str>) -> Result<Capture> {
    let mut command = Command::new("pw-record");
    let properties = if let Some(id) = preferred {
        let target = sources().await?.into_iter().find(|source| source.device.id == id)
            .context("The selected microphone is unavailable. Choose an input device in Settings → Voice.")?;
        command.arg("--target").arg(target.serial.to_string());
        // Never record another source if the selected node disappears between lookup and capture.
        r#"{ application.name = Shob node.description = "Shob Dictation" node.dont-fallback = true node.dont-reconnect = true }"#
    } else {
        r#"{ application.name = Shob node.description = "Shob Dictation" }"#
    };
    let mut child = command
        .args([
            "--raw",
            "--rate",
            "16000",
            "--channels",
            "1",
            "--format",
            "s16",
            "--latency",
            "32ms",
            "--properties",
            properties,
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("Could not open the microphone. Install PipeWire’s pw-record tool.")?;
    let audio = child
        .stdout
        .take()
        .context("Missing microphone audio stream")?;
    Ok(Capture {
        audio,
        _child: child,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipewire_lists_only_input_sources_with_a_stable_name() {
        let graph = br#"[
            {"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Audio/Sink","node.name":"speakers","object.serial":1}}},
            {"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Audio/Source","node.name":"alsa_input.usb","node.description":"USB \"Studio\" Mic","object.serial":32}}},
            {"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Audio/Source/Virtual","node.name":"virtual-mic","node.nick":"Virtual Mic","object.serial":33}}},
            {"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Audio/Source","object.serial":34}}}
        ]"#;
        let sources = parse_sources(graph).unwrap();
        let devices: Vec<_> = sources
            .iter()
            .map(|source| {
                (
                    source.device.id.as_str(),
                    source.device.name.as_str(),
                    source.serial,
                )
            })
            .collect();
        assert_eq!(
            devices,
            [
                ("alsa_input.usb", "USB \"Studio\" Mic", 32),
                ("virtual-mic", "Virtual Mic", 33)
            ]
        );
    }
}
