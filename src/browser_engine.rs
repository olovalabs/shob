//! Transport for the pinned OpenCode Rune CEF engine.
//! https://github.com/anomalyco/opencode-rune/tree/f56afccf6cc0c8053b4ff7b42b70672b67739378/apps/browser-engine

#[cfg(target_os = "linux")]
mod audio;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use macos::{ARTIFACT, BUNDLE, check_bundle, command as desktop_command};
#[cfg(windows)]
use windows::{ARTIFACT, BUNDLE, check_bundle, command as desktop_command};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use async_process::{Child, Command};
use base64_simd::STANDARD;
use cap_fs_ext::{DirExt as _, FollowSymlinks, MetadataExt as _, OpenOptionsFollowExt as _};
use cap_std::{ambient_authority, fs::Dir};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use smol::Timer;
use smol::channel::{Receiver, Sender, bounded};
use smol::future::race;
use smol::io::{
    AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, BufReader,
};
#[cfg(unix)]
use smol::net::unix::UnixStream;
use std::collections::HashMap;
#[cfg(not(target_os = "macos"))]
use std::fs::OpenOptions;
use std::fs::{self, File};
#[cfg(unix)]
use std::fs::{DirBuilder, Permissions};
#[cfg(not(target_os = "macos"))]
use std::io::BufReader as FileReader;
use std::io::{self, Read, Write};
use std::ops::Range;
#[cfg(target_os = "linux")]
use std::os::unix::fs::OpenOptionsExt as _;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
#[cfg(any(not(target_os = "macos"), test))]
use std::path::Component;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::browser_automation::Reply;
use crate::canvas_source::CanvasSource;

#[cfg(target_os = "linux")]
const BUNDLE: &str = "OpenCode Browser Engine";
#[cfg(target_os = "linux")]
const EXECUTABLE: &str = "opencode-browser-engine";
#[cfg(target_os = "linux")]
const CACHE: &str = "opencode-browser-engine-156.0.26-28";
#[cfg(not(target_os = "linux"))]
const CACHE: &str = "opencode-browser-engine-156.0.26-40";

struct Artifact {
    sha: &'static str,
    size: u64,
    filename: &'static str,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const ARTIFACT: Artifact = Artifact {
    sha: "7ebdb6b516b081fe4b2488805f720ae168b50dfcb2ba46a4f803bdfe5ed41b9e",
    size: 133_097_195,
    filename: "OpenCode-Browser-Engine-156.0.26.28-linux-x64.tar.zst",
};
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const ARTIFACT: Artifact = Artifact {
    sha: "0528000159e8255741840cdc386bc005dbe314c21c1bef01e5894f33ec7d360f",
    size: 129_212_872,
    filename: "OpenCode-Browser-Engine-156.0.26.28-linux-arm64.tar.zst",
};
const MAX_EXTRACTED: u64 = 768 * 1024 * 1024;
const MAX_ENTRIES: usize = 512;
#[cfg(unix)]
const SOCKET_NAME: &str = "engine.sock";
#[cfg(windows)]
const SOCKET_NAME: &str = "e.sock";
const INPUT_QUEUE: usize = 128;
const EVENT_QUEUE: usize = 4;
const MAX_COMMAND: usize = 64 * 1024;
const MAX_MESSAGE: usize = 1024 * 1024;
pub(crate) const MAX_FRAME_SIDE: u32 = 2048;
pub(crate) const MAX_FRAME_PIXELS: u32 = 1920 * 1080;
// Chromium can round each device-pixel dimension up.
const MAX_PAINT_PIXELS: usize = (MAX_FRAME_PIXELS + 2 * MAX_FRAME_SIDE + 1) as usize;
const MAX_LINE: usize = (MAX_PAINT_PIXELS * 4).div_ceil(3) * 4 + 1024;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
const STARTUP_POLL: Duration = Duration::from_millis(50);

pub(crate) enum Event {
    Startup(Startup),
    Message(Value),
    Error(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Startup {
    Starting,
    Downloading,
    Installing,
    Ready,
}

pub(crate) enum Outbound {
    Canvas(Value, CanvasPreview),
    Manual(Value),
    Agent(Value, Arc<AgentGuard>),
}

#[derive(Clone)]
pub(crate) struct CanvasPreview {
    pub source: CanvasSource,
    pub project: Option<PathBuf>,
}

pub(crate) struct AgentGuard {
    pub reply: Sender<Result<Reply, String>>,
    cancelled: AtomicBool,
}

impl AgentGuard {
    pub(crate) fn new(reply: Sender<Result<Reply, String>>) -> Self {
        Self {
            reply,
            cancelled: AtomicBool::new(false),
        }
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub(crate) fn is_live(&self) -> bool {
        !self.cancelled.load(Ordering::Acquire) && !self.reply.is_closed()
    }
}

pub(crate) struct LatestFrames {
    tabs: Mutex<FrameTabs>,
    wake: Sender<()>,
    ready: Receiver<()>,
    decode_wake: Sender<()>,
    decode_ready: Receiver<()>,
}

#[derive(Default)]
struct FrameTabs {
    generation: u64,
    slots: HashMap<u64, FrameSlot>,
}

#[derive(Default)]
struct FrameSlot {
    generation: u64,
    pending: Option<PendingFrame>,
    phase: FramePhase,
    spare: Vec<u8>,
}

#[derive(Default)]
enum FramePhase {
    #[default]
    Idle,
    Scheduled,
    Requested,
    Decoding,
    Ready(Result<Arc<gpui::RenderImage>>),
}

pub(crate) struct FrameUpdate {
    pub(crate) request: FrameRequest,
    pub(crate) schedule: bool,
    pub(crate) image: Option<Result<Arc<gpui::RenderImage>>>,
}

#[derive(Clone, Copy)]
pub(crate) struct FrameRequest {
    pub(crate) tab_id: u64,
    generation: u64,
}

impl FrameTabs {
    fn slot(&mut self, request: FrameRequest) -> Option<&mut FrameSlot> {
        self.slots
            .get_mut(&request.tab_id)
            .filter(|slot| slot.generation == request.generation)
    }
}

impl Default for LatestFrames {
    fn default() -> Self {
        let (wake, ready) = bounded(1);
        let (decode_wake, decode_ready) = bounded(1);
        Self {
            tabs: Mutex::default(),
            wake,
            ready,
            decode_wake,
            decode_ready,
        }
    }
}

impl LatestFrames {
    pub(crate) fn show(&self, previous: Option<u64>, next: Option<u64>) -> Option<Vec<u64>> {
        if previous == next {
            return None;
        }
        let mut tabs = self.tabs.lock();
        let removed = previous.and_then(|id| tabs.slots.remove(&id));
        let inserted = next.filter(|id| !tabs.slots.contains_key(id));
        if let Some(id) = inserted {
            tabs.generation = tabs.generation.wrapping_add(1);
            let generation = tabs.generation;
            tabs.slots.insert(
                id,
                FrameSlot {
                    generation,
                    ..Default::default()
                },
            );
        }
        let visible =
            (removed.is_some() || inserted.is_some()).then(|| tabs.slots.keys().copied().collect());
        drop(tabs);
        drop(removed);
        visible
    }

    pub(crate) fn clear(&self) {
        let slots = std::mem::take(&mut self.tabs.lock().slots);
        self.wake.close();
        self.decode_wake.close();
        drop(slots);
    }

    fn replace(&self, tab_id: u64, paint: Result<Paint>, buffer: &mut Vec<u8>) -> Result<()> {
        let wake = {
            let mut tabs = self.tabs.lock();
            let Some(slot) = tabs.slots.get_mut(&tab_id) else {
                return Ok(());
            };
            let paint = paint?;
            let previous = slot.pending.replace(
                RawFrame {
                    paint,
                    line: std::mem::take(buffer),
                }
                .into(),
            );
            let wake = previous.is_none() && matches!(slot.phase, FramePhase::Idle);
            *buffer =
                previous.map_or_else(|| std::mem::take(&mut slot.spare), PendingFrame::recycle);
            wake
        };
        if wake {
            // A single signal covers every ready viewport; paints never block control reads.
            let _ = self.wake.try_send(());
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn replace_surface(&self, tab_id: u64, surface: macos::Surface) {
        let mut tabs = self.tabs.lock();
        let Some(slot) = tabs.slots.get_mut(&tab_id) else {
            return;
        };
        let previous = slot.pending.replace(PendingFrame::Surface(surface));
        let wake = previous.is_none() && matches!(slot.phase, FramePhase::Idle);
        drop(tabs);
        drop(previous);
        if wake {
            let _ = self.wake.try_send(());
        }
    }

    pub(crate) async fn wait(&self, updates: &mut Vec<FrameUpdate>) -> bool {
        if self.ready.recv().await.is_err() {
            return false;
        }
        for (&tab_id, slot) in &mut self.tabs.lock().slots {
            let image = match std::mem::take(&mut slot.phase) {
                FramePhase::Ready(image) => Some(image),
                phase => {
                    slot.phase = phase;
                    None
                }
            };
            let schedule = slot.pending.is_some() && matches!(slot.phase, FramePhase::Idle);
            if schedule {
                slot.phase = FramePhase::Scheduled;
            }
            if schedule || image.is_some() {
                let request = FrameRequest {
                    tab_id,
                    generation: slot.generation,
                };
                updates.push(FrameUpdate {
                    request,
                    schedule,
                    image,
                });
            }
        }
        true
    }

    pub(crate) fn is_current(&self, request: FrameRequest) -> bool {
        self.tabs.lock().slot(request).is_some()
    }

    pub(crate) fn request_decode(&self, request: FrameRequest) {
        let mut tabs = self.tabs.lock();
        let Some(slot) = tabs.slot(request) else {
            return;
        };
        if matches!(slot.phase, FramePhase::Scheduled) {
            slot.phase = FramePhase::Requested;
            drop(tabs);
            let _ = self.decode_wake.try_send(());
        }
    }

    fn take(&self) -> Option<(FrameRequest, PendingFrame)> {
        let mut tabs = self.tabs.lock();
        let (&tab_id, slot) = tabs
            .slots
            .iter_mut()
            .find(|(_, slot)| matches!(slot.phase, FramePhase::Requested))?;
        let pending = slot.pending.take()?;
        slot.phase = FramePhase::Decoding;
        let request = FrameRequest {
            tab_id,
            generation: slot.generation,
        };
        Some((request, pending))
    }

    fn finish(
        &self,
        request: FrameRequest,
        buffer: Vec<u8>,
        image: Result<Arc<gpui::RenderImage>>,
    ) {
        let mut tabs = self.tabs.lock();
        let Some(slot) = tabs.slot(request) else {
            return;
        };
        slot.phase = FramePhase::Ready(image);
        if buffer.capacity() > slot.spare.capacity() {
            slot.spare = buffer;
        }
        drop(tabs);
        let _ = self.wake.try_send(());
    }

    async fn decode(&self) {
        while self.decode_ready.recv().await.is_ok() {
            while let Some((request, frame)) = self.take() {
                let (image, buffer) = frame.decode();
                self.finish(request, buffer, image);
            }
        }
    }
}

pub(crate) fn start(
    cx: &gpui::App,
    frames: Arc<LatestFrames>,
) -> (Sender<Outbound>, Receiver<Event>) {
    let (commands, incoming) = bounded(INPUT_QUEUE);
    let (outgoing, events) = bounded(EVENT_QUEUE);
    let decoder = frames.clone();
    cx.background_executor()
        .spawn(async move { decoder.decode().await })
        .detach();
    cx.background_executor()
        .spawn(async move {
            let result = run(&incoming, &outgoing, &frames).await;
            let canceled = incoming.is_closed();
            drop(incoming);
            if let Err(error) = result
                && !canceled
            {
                let _ = outgoing.send(Event::Error(format!("{error:#}"))).await;
            }
        })
        .detach();
    (commands, events)
}

async fn run(
    commands: &Receiver<Outbound>,
    events: &Sender<Event>,
    frames: &Arc<LatestFrames>,
) -> Result<()> {
    let guard = commands.clone();
    let progress = events.clone();
    let Some(mut process) = smol::unblock(move || prepare(&guard, &progress)).await? else {
        return Ok(());
    };
    #[cfg(target_os = "linux")]
    let _playback = process.audio.take().map(|audio| smol::spawn(audio.run()));
    #[cfg(target_os = "macos")]
    let frame_receiver = macos::FrameReceiver::start(process.child.id(), Arc::clone(frames))?;
    #[cfg(target_os = "macos")]
    let mach_service = Some(frame_receiver.service());
    #[cfg(not(target_os = "macos"))]
    let mach_service = None;
    let socket = process.socket_dir.path().join(SOCKET_NAME);
    let child = &mut process.child;
    let mut connected = None;
    let result = async {
        let Some(mut stdout) = child.stdout.take() else {
            bail!("browser engine startup pipe is missing");
        };
        let Some((writer, reader, line, agent_tools)) = race(
            async {
                before(
                    STARTUP_TIMEOUT,
                    async {
                        let mut marker = [0; b"listening\n".len()];
                        let startup_error = if cfg!(target_os = "linux") {
                            "browser exited before opening its socket; check Bubblewrap, user namespaces and system libraries"
                        } else {
                            "browser exited before opening its socket"
                        };
                        stdout.read_exact(&mut marker).await.context(startup_error)?;
                        ensure!(&marker == b"listening\n", "invalid browser startup marker");
                        #[cfg(unix)]
                        let socket = UnixStream::connect(&socket).await?;
                        #[cfg(windows)]
                        let socket = windows::connect(&socket).await?;
                        let mut reader = BufReader::with_capacity(64 * 1024, socket.clone());
                        let mut writer = socket;
                        let mut line = Vec::new();
                        let agent_tools = negotiate(&mut writer, &mut reader, &mut line, mach_service).await?;
                        Ok(Some((writer, reader, line, agent_tools)))
                    },
                    "waiting for the browser engine to be ready",
                )
                .await
            },
            async {
                while !commands.is_closed() {
                    Timer::after(STARTUP_POLL).await;
                }
                Ok(None)
            },
        )
        .await? else {
            return Ok(());
        };
        let _ = events.send(Event::Startup(Startup::Ready)).await;
        let writer = connected.insert(writer);
        race(
            write_commands(writer, commands, agent_tools, process.socket_dir.path(), events),
            read_events(reader, line, events, frames),
        )
        .await
    }
    .await;
    stop(child, connected).await;
    result
}

struct EngineProcess {
    child: Child,
    #[cfg(unix)]
    socket_dir: tempfile::TempDir,
    #[cfg(windows)]
    socket_dir: windows::SocketDir,
    #[cfg(target_os = "linux")]
    audio: Option<audio::Playback>,
}

fn prepare(commands: &Receiver<Outbound>, events: &Sender<Event>) -> Result<Option<EngineProcess>> {
    if commands.is_closed() {
        return Ok(None);
    }
    #[cfg(target_os = "linux")]
    let bwrap = ["/usr/bin/bwrap", "/bin/bwrap", "/usr/local/bin/bwrap"]
        .into_iter()
        .map(Path::new)
        .find(|path| fs::metadata(path).is_ok_and(|m| m.is_file() && executable(&m)))
        .context("Browser requires Bubblewrap (bwrap) with Linux user namespaces enabled")?;
    let data = std::path::absolute(crate::paths::data_dir())?;
    let bundle = install(&data.join("tools"), commands, |phase| {
        let _ = events.try_send(Event::Startup(phase));
    })
    .context("installing browser engine")?;
    if commands.is_closed() {
        return Ok(None);
    }
    let profile = data.join("browser-profile");
    #[cfg(unix)]
    let created = DirBuilder::new().mode(0o700).create(&profile);
    #[cfg(windows)]
    let created = fs::create_dir(&profile);
    match created {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error).context("creating browser profile"),
    }
    let metadata = fs::symlink_metadata(&profile)?;
    ensure!(metadata.is_dir(), "browser profile is not a directory");
    #[cfg(unix)]
    ensure!(
        metadata.permissions().mode() & 0o077 == 0,
        "browser profile must be private: {}",
        profile.display()
    );
    // AF_UNIX paths have a tight length limit. This directory is random and private.
    #[cfg(unix)]
    let socket_dir = tempfile::Builder::new()
        .prefix("shob-cef-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    #[cfg(windows)]
    let socket_dir = windows::socket_dir()?;
    #[cfg(target_os = "linux")]
    let (mut cmd, audio) = sandbox_command(bwrap, &bundle, &profile, socket_dir.path());
    #[cfg(not(target_os = "linux"))]
    let mut cmd = desktop_command(&bundle, &profile, &socket_dir.path().join(SOCKET_NAME));
    let _ = events.try_send(Event::Startup(Startup::Starting));
    let stderr = if crate::diagnostics::enabled() {
        Stdio::inherit()
    } else {
        Stdio::null()
    };
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(stderr)
        .kill_on_drop(true)
        .spawn()
        .context("starting the browser engine")?;
    Ok(Some(EngineProcess {
        child,
        socket_dir,
        #[cfg(target_os = "linux")]
        audio,
    }))
}

#[cfg(target_os = "linux")]
fn sandbox_command(
    bwrap: &Path,
    bundle: &Path,
    profile: &Path,
    socket_dir: &Path,
) -> (Command, Option<audio::Playback>) {
    let audio = audio::Playback::bind(socket_dir).ok().flatten();
    let mut cmd = Command::new(bwrap);
    // This Linux pin disables CEF's own sandbox. Never execute it outside containment.
    cmd.env_clear().args([
        "--unshare-all",
        "--unshare-user",
        // Browser networking, including localhost development servers, stays on the host.
        "--share-net",
        "--die-with-parent",
        "--new-session",
        "--disable-userns",
        "--cap-drop",
        "ALL",
        "--clearenv",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--perms",
        "1777",
        "--tmpfs",
        "/tmp",
        "--dir",
        "/tmp/runtime",
        "--chmod",
        "0700",
        "/tmp/runtime",
    ]);
    for path in [
        "/lib",
        "/lib64",
        "/usr/lib",
        "/usr/lib64",
        "/etc/ld.so.cache",
        "/etc/hosts",
        "/etc/host.conf",
        "/etc/resolv.conf",
        "/etc/nsswitch.conf",
        "/etc/localtime",
        "/etc/fonts",
        "/usr/share/fonts",
        "/usr/share/fontconfig",
        "/usr/share/X11/xkb",
        "/etc/ssl/certs",
        "/usr/share/ca-certificates",
        "/etc/pki/tls/certs",
        "/etc/pki/ca-trust/extracted",
        "/usr/share/glib-2.0/schemas",
        "/usr/share/vulkan/icd.d",
    ] {
        cmd.args(["--ro-bind-try", path, path]);
    }
    if audio.is_some() {
        cmd.args(["--setenv", "PULSE_SERVER", audio::SANDBOX_SERVER]);
    }
    cmd.arg("--ro-bind")
        .arg(bundle)
        .arg("/engine")
        .arg("--bind")
        .arg(profile)
        .arg("/profile")
        .arg("--bind")
        .arg(socket_dir)
        .arg("/ipc")
        .args(["--remount-ro", "/"])
        .args(["--setenv", "HOME", "/profile"])
        .args(["--setenv", "LANG", "C.UTF-8"])
        .args(["--setenv", "TMPDIR", "/tmp"])
        .args(["--setenv", "XDG_RUNTIME_DIR", "/tmp/runtime"])
        .args(["--setenv", "OPENCODE_BROWSER_PROFILE", "/profile/chromium"])
        .args([
            "--chdir",
            "/engine",
            "--",
            "/engine/opencode-browser-engine",
        ])
        .args(["--socket", "/ipc/engine.sock", "--lang", "en-US"]);
    (cmd, audio)
}

async fn negotiate(
    stream: &mut (impl AsyncWrite + Unpin),
    reader: &mut BufReader<impl AsyncRead + Unpin>,
    line: &mut Vec<u8>,
    mach_service: Option<&str>,
) -> Result<bool> {
    let hello = json!({
        "type": "hello",
        "mach_service": mach_service,
        "pid": std::process::id(),
        "prompts": false,
        "extensions": false,
        "download_save": false,
        "tab_lifecycle": true,
    });
    let mut hello = serde_json::to_vec(&hello)?;
    hello.push(b'\n');
    write_line(stream, &hello).await?;
    let message: Value = serde_json::from_slice(read_line(reader, line, MAX_MESSAGE).await?)
        .context("reading the browser engine handshake")?;
    ensure!(
        message["type"] == "ready"
            && message["chromium_major"] == 156
            && message["pid"].as_u64().is_some_and(|pid| pid != 0)
            && message["tab_lifecycle"] == true,
        "incompatible browser engine handshake"
    );
    Ok(["policy", "partitions", "agent_tools", "frame_authority"]
        .into_iter()
        .all(|capability| message[capability] == true))
}

async fn stop(child: &mut Child, mut stream: Option<impl AsyncWrite + Unpin>) {
    if let Some(stream) = stream.as_mut() {
        let _ = write_line(stream, b"{\"type\":\"shutdown\"}\n").await;
    }
    drop(stream);
    if before(
        SHUTDOWN_TIMEOUT,
        async { Ok(child.status().await?) },
        "stopping the browser sandbox",
    )
    .await
    .is_err()
    {
        // Kill only the supervisor we started. Linux Bubblewrap closes its PID namespace.
        let _ = child.kill();
        let _ = before(
            SHUTDOWN_TIMEOUT,
            async { Ok(child.status().await?) },
            "reaping the browser sandbox",
        )
        .await;
    }
}

async fn before<T>(time: Duration, work: impl Future<Output = Result<T>>, what: &str) -> Result<T> {
    race(work, async {
        Timer::after(time).await;
        Err(anyhow!("timed out {what}"))
    })
    .await
}

async fn write_line(stream: &mut (impl AsyncWrite + Unpin), line: &[u8]) -> Result<()> {
    before(
        WRITE_TIMEOUT,
        async {
            stream.write_all(line).await?;
            Ok(())
        },
        "sending browser input",
    )
    .await
    .context("writing to the browser engine")
}

async fn write_commands(
    stream: &mut (impl AsyncWrite + Unpin),
    commands: &Receiver<Outbound>,
    agent_tools: bool,
    socket_dir: &Path,
    events: &Sender<Event>,
) -> Result<()> {
    let mut buffer = CommandBuffer(Vec::new());
    let mut canvas_files = HashMap::new();
    while !commands.is_closed() {
        let Ok(command) = commands.recv().await else {
            break;
        };
        if let Outbound::Agent(_, guard) = &command
            && !agent_tools
        {
            if guard.is_live() {
                let _ = guard.reply.try_send(Err(
                    "The browser engine does not support isolated agent tabs.".into(),
                ));
                guard.cancel();
            }
            continue;
        }
        let (value, closed, guard) = match command {
            Outbound::Canvas(mut value, preview) => {
                let id = value["tab_id"]
                    .as_u64()
                    .context("Canvas tab is missing its ID")?;
                let path = socket_dir.to_owned();
                match smol::unblock(move || stage_canvas(&path, &preview)).await {
                    Ok((dir, root)) => {
                        value["preview"] =
                            json!({"kind":"local", "root":root, "document":"index.html"});
                        canvas_files.insert(id, dir);
                    }
                    Err(error) => {
                        let _ = events
                            .send(Event::Message(json!({
                                "type":"refused", "tab_id":id,
                                "reason":format!("Could not prepare Canvas: {error}")
                            })))
                            .await;
                        continue;
                    }
                }
                (value, None, None)
            }
            Outbound::Manual(value) => {
                let closed = (value["type"] == "close_tab")
                    .then(|| value["tab_id"].as_u64())
                    .flatten();
                (value, closed, None)
            }
            Outbound::Agent(value, guard) => (value, None, Some(guard)),
        };
        buffer.0.clear();
        serde_json::to_writer(&mut buffer, &value).context("encoding browser input")?;
        buffer.0.push(b'\n');
        if guard.is_some_and(|guard| !guard.is_live()) {
            continue;
        }
        write_line(stream, &buffer.0).await?;
        if let Some(dir) = closed.and_then(|id| canvas_files.remove(&id)) {
            smol::unblock(move || drop(dir)).await;
        }
    }
    Ok(())
}

fn stage_canvas(socket_dir: &Path, preview: &CanvasPreview) -> Result<(tempfile::TempDir, String)> {
    let dir = tempfile::Builder::new()
        .prefix("canvas-")
        .tempdir_in(socket_dir)?;
    match &preview.source {
        CanvasSource::Html(html) => {
            let mut out = File::create(dir.path().join("index.html"))?;
            out.write_all(br#"<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline' blob:; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; base-uri 'none'; form-action 'none'; object-src 'none'">"#)?;
            out.write_all(html.as_bytes())?;
        }
        CanvasSource::Project(name) => {
            ensure!(
                CanvasSource::project(name).as_ref() == Some(&preview.source),
                "invalid Canvas folder name"
            );
            let project = preview
                .project
                .as_deref()
                .context("Canvas project is unavailable")?;
            let bundle = Dir::open_ambient_dir(project, ambient_authority())?
                .open_dir_nofollow(".shob")?
                .open_dir_nofollow("canvas")?
                .open_dir_nofollow(name.as_ref())
                .context("opening the project Canvas folder")?;
            copy_canvas_bundle(&bundle, dir.path(), 0, &mut 256, &mut (128 * 1024 * 1024))?;
            ensure!(
                dir.path().join("index.html").is_file(),
                "Canvas folder needs an index.html file"
            );
        }
    }
    let root = if cfg!(target_os = "linux") {
        Path::new("/ipc").join(
            dir.path()
                .file_name()
                .context("Canvas directory has no name")?,
        )
    } else {
        dir.path().to_owned()
    };
    let root = root
        .to_str()
        .context("Canvas directory is not UTF-8")?
        .to_owned();
    Ok((dir, root))
}

fn copy_canvas_bundle(
    source: &Dir,
    destination: &Path,
    depth: usize,
    entries_left: &mut usize,
    bytes_left: &mut u64,
) -> Result<()> {
    ensure!(depth <= 12, "Canvas folder is nested too deeply");
    for entry in source.entries()? {
        *entries_left = entries_left
            .checked_sub(1)
            .context("Canvas folder has more than 256 entries")?;
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().context("Canvas filenames must be UTF-8")?;
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        ensure!(
            !name
                .chars()
                .any(|c| c.is_control() || "\\/:*?\"<>|".contains(c)),
            "Canvas folder contains an unsupported filename"
        );
        let target = destination.join(name);
        let kind = entry.file_type()?;
        if kind.is_dir() {
            let child = source.open_dir_nofollow(name)?;
            fs::create_dir(&target)?;
            copy_canvas_bundle(&child, &target, depth + 1, entries_left, bytes_left)?;
        } else {
            ensure!(
                kind.is_file(),
                "Canvas folder can contain only regular files and directories"
            );
            let mut options = cap_std::fs::OpenOptions::new();
            options.read(true).follow(FollowSymlinks::No);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt as _;
                options.custom_flags(libc::O_NONBLOCK);
            }
            let file = source.open_with(name, &options)?;
            let metadata = file.metadata()?;
            ensure!(
                metadata.is_file() && metadata.nlink() == 1,
                "Canvas files cannot be links or special files"
            );
            ensure!(
                metadata.len() <= *bytes_left,
                "Canvas folder exceeds 128 MiB"
            );
            let copied = io::copy(
                &mut file.take(*bytes_left + 1),
                &mut File::create_new(target)?,
            )?;
            *bytes_left = bytes_left
                .checked_sub(copied)
                .context("Canvas folder exceeds 128 MiB")?;
        }
    }
    Ok(())
}

struct CommandBuffer(Vec<u8>);

impl Write for CommandBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() >= MAX_COMMAND - self.0.len() {
            return Err(io::Error::other("browser command is too large"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

async fn read_line<'a>(
    reader: &mut BufReader<impl AsyncRead + Unpin>,
    line: &'a mut Vec<u8>,
    limit: usize,
) -> Result<&'a [u8]> {
    line.clear();
    let bytes = reader
        .take((limit + 1) as u64)
        .read_until(b'\n', line)
        .await
        .context("reading from the browser engine")?;
    ensure!(bytes != 0, "browser engine disconnected");
    ensure!(
        bytes <= limit,
        "browser engine message exceeds its size limit"
    );
    line.strip_suffix(b"\n")
        .context("browser engine sent an incomplete message")
}

#[derive(Deserialize)]
struct Incoming<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    tab_id: Option<u64>,
    method: Option<&'a str>,
    width: Option<u32>,
    height: Option<u32>,
    bgra_b64: Option<&'a str>,
}

struct Paint {
    width: u32,
    height: u32,
    bgra: Range<usize>,
}

struct RawFrame {
    paint: Paint,
    line: Vec<u8>,
}

enum PendingFrame {
    Raw(RawFrame),
    #[cfg(target_os = "macos")]
    Surface(macos::Surface),
}

impl From<RawFrame> for PendingFrame {
    fn from(frame: RawFrame) -> Self {
        Self::Raw(frame)
    }
}

impl PendingFrame {
    fn recycle(self) -> Vec<u8> {
        match self {
            Self::Raw(frame) => frame.line,
            #[cfg(target_os = "macos")]
            Self::Surface(_) => Vec::new(),
        }
    }

    fn decode(self) -> (Result<Arc<gpui::RenderImage>>, Vec<u8>) {
        match self {
            Self::Raw(raw) => (raw.paint.decode(&raw.line), raw.line),
            #[cfg(target_os = "macos")]
            Self::Surface(surface) => (surface.decode(), Vec::new()),
        }
    }
}

fn frame_len(width: u32, height: u32) -> Result<usize> {
    ensure!(
        (1..=MAX_FRAME_SIDE).contains(&width) && (1..=MAX_FRAME_SIDE).contains(&height),
        "browser frame dimensions exceed the allowed size ({width}×{height})"
    );
    let pixels = width as usize * height as usize;
    ensure!(
        pixels <= MAX_PAINT_PIXELS,
        "browser frame exceeds the pixel budget"
    );
    Ok(pixels * 4)
}

impl Incoming<'_> {
    fn paint(self, line: &[u8]) -> Result<Paint> {
        let (Some(width), Some(height), Some(bgra)) = (self.width, self.height, self.bgra_b64)
        else {
            bail!("browser frame is missing a required field");
        };
        let bytes = frame_len(width, height)?;
        ensure!(
            bgra.len() == bytes.div_ceil(3) * 4,
            "incorrect browser frame length"
        );
        // `bgra` is borrowed from `line` by serde_json, so retain the offset, not a copy.
        let start = bgra.as_ptr() as usize - line.as_ptr() as usize;
        Ok(Paint {
            width,
            height,
            bgra: start..start + bgra.len(),
        })
    }
}

impl Paint {
    fn decode(self, line: &[u8]) -> Result<Arc<gpui::RenderImage>> {
        let Self {
            width,
            height,
            bgra,
        } = self;
        let pixels = STANDARD
            .decode_to_vec(&line[bgra])
            .context("decoding browser frame")?;
        ensure!(
            pixels.len() == width as usize * height as usize * 4,
            "incorrect browser frame length"
        );
        // RenderImage takes BGRA already. RgbaImage is just the owning four-byte pixel buffer.
        let pixels =
            image::RgbaImage::from_raw(width, height, pixels).context("building browser frame")?;
        Ok(Arc::new(gpui::RenderImage::new([image::Frame::new(
            pixels,
        )])))
    }
}

async fn read_events(
    mut reader: BufReader<impl AsyncRead + Unpin>,
    mut buffer: Vec<u8>,
    events: &Sender<Event>,
    frames: &LatestFrames,
) -> Result<()> {
    loop {
        let line = read_line(&mut reader, &mut buffer, MAX_LINE).await?;
        let incoming: Incoming<'_> =
            serde_json::from_slice(line).context("invalid browser engine message")?;
        if matches!(incoming.kind, "cdp_event" | "cdp_response") && line.len() > MAX_MESSAGE {
            continue;
        }
        if incoming.kind == "cdp_event"
            && !matches!(
                incoming.method,
                Some(
                    "Runtime.executionContextCreated"
                        | "Runtime.executionContextDestroyed"
                        | "Runtime.executionContextsCleared"
                )
            )
        {
            continue;
        }
        if incoming.kind == "cpu_frame" {
            let id = incoming
                .tab_id
                .context("browser frame is missing a tab ID")?;
            let paint = incoming.paint(line);
            frames.replace(id, paint, &mut buffer)?;
            continue;
        }
        ensure!(
            line.len() <= MAX_MESSAGE,
            "browser control message is too large"
        );
        let event = Event::Message(
            serde_json::from_slice(line).context("invalid browser control message")?,
        );
        if events.send(event).await.is_err() {
            return Ok(());
        }
    }
}

#[cfg(target_os = "linux")]
fn executable(metadata: &fs::Metadata) -> bool {
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(target_os = "linux")]
fn check_bundle(bundle: &Path) -> Result<()> {
    for filename in [EXECUTABLE, "opencode-browser-engine-helper"] {
        let path = bundle.join(filename);
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("missing browser engine file {}", path.display()))?;
        ensure!(
            metadata.is_file() && executable(&metadata),
            "invalid browser executable: {}",
            path.display()
        );
    }
    Ok(())
}

fn installed_bundle(directory: &Path) -> Result<PathBuf> {
    let bundle = directory.join(BUNDLE);
    for path in [directory, bundle.as_path()] {
        ensure!(
            fs::symlink_metadata(path)?.is_dir(),
            "invalid browser engine directory: {}",
            path.display()
        );
    }
    check_bundle(&bundle)?;
    Ok(bundle)
}

pub(crate) fn install_cli() -> Result<()> {
    let (_keep_open, commands) = bounded(1);
    let tools = std::path::absolute(crate::paths::data_dir())?.join("tools");
    let bundle = install(&tools, &commands, |phase| match phase {
        Startup::Downloading => eprintln!(
            "Downloading Chromium (about {} MB)…",
            ARTIFACT.size.div_ceil(1_000_000)
        ),
        Startup::Installing => eprintln!("Unpacking Chromium…"),
        _ => {}
    })
    .context("installing Shob's browser engine")?;
    println!("Browser engine ready at {}", bundle.display());
    Ok(())
}

fn install(
    tools: &Path,
    commands: &Receiver<Outbound>,
    progress: impl Fn(Startup),
) -> Result<PathBuf> {
    let destination = tools.join(CACHE);
    match fs::symlink_metadata(&destination) {
        Ok(_) => return installed_bundle(&destination),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("accessing the browser engine cache"),
    }
    fs::create_dir_all(tools)?;
    let temporary = tempfile::Builder::new()
        .prefix(".browser-engine-")
        .tempdir_in(tools)?;
    let archive = temporary.path().join("engine");
    let stage = temporary.path().join("stage");
    progress(Startup::Downloading);
    download(&archive, commands).context("downloading the pinned OpenCode browser engine")?;
    progress(Startup::Installing);
    fs::create_dir(&stage)?;
    let file = File::open(archive)?;
    #[cfg(not(target_os = "macos"))]
    {
        let mut decoder = zstd::stream::read::Decoder::with_buffer(FileReader::new(file))?;
        decoder.window_log_max(27)?;
        unpack(decoder, &stage, commands).context("extracting browser engine bundle")?;
    }
    #[cfg(target_os = "macos")]
    macos::unpack(file, &stage, commands).context("extracting browser engine bundle")?;
    let bundle = installed_bundle(&stage)?;
    #[cfg(windows)]
    windows::prepare_bundle(&bundle)?;
    #[cfg(not(windows))]
    let _ = bundle;
    ensure!(!commands.is_closed(), "browser closed during installation");
    match fs::rename(&stage, &destination) {
        Ok(()) => Ok(destination.join(BUNDLE)),
        // Another process may have installed the same pin while we were downloading.
        Err(error) => installed_bundle(&destination)
            .with_context(|| format!("publishing browser engine bundle: {error}")),
    }
}

fn download(archive: &Path, commands: &Receiver<Outbound>) -> Result<()> {
    let Artifact {
        sha,
        size,
        filename,
    } = ARTIFACT;
    let url = format!("https://anoma.ly/release/opencode-rune/files/{sha}/{filename}");
    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(120))
        .build()?;
    let start = Instant::now();
    let mut response = client.get(url).send()?.error_for_status()?;
    if let Some(length) = response.content_length() {
        ensure!(length == size, "incorrect browser engine download length");
    }
    let mut output = File::create_new(archive)?;
    let mut hash = Sha256::new();
    let mut total = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        ensure!(!commands.is_closed(), "browser closed during installation");
        ensure!(
            start.elapsed() < Duration::from_secs(180),
            "browser download timed out"
        );
        let count = response.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        total += count as u64;
        ensure!(total <= size, "browser engine download is too large");
        hash.update(&buffer[..count]);
        output.write_all(&buffer[..count])?;
    }
    ensure!(total == size, "incorrect browser engine download length");
    ensure!(
        format!("{:x}", hash.finalize()) == sha,
        "incorrect browser engine download SHA-256"
    );
    Ok(())
}

#[cfg(any(not(target_os = "macos"), test))]
fn bundle_path(path: &Path) -> Result<&Path> {
    let mut components = path.components();
    ensure!(
        components.next() == Some(Component::Normal(BUNDLE.as_ref()))
            && components.all(|component| matches!(component, Component::Normal(_))),
        "unsafe browser archive path: {}",
        path.display()
    );
    Ok(path)
}

#[cfg(not(target_os = "macos"))]
fn unpack(source: impl Read, destination: &Path, commands: &Receiver<Outbound>) -> Result<()> {
    let mut archive = tar::Archive::new(source);
    let mut remaining = MAX_EXTRACTED;
    for (index, entry) in archive.entries()?.raw(true).enumerate() {
        ensure!(!commands.is_closed(), "browser closed during installation");
        ensure!(
            index < MAX_ENTRIES,
            "browser engine archive has too many entries"
        );
        let mut entry = entry?;
        let path = destination.join(bundle_path(&entry.path()?)?);
        let kind = entry.header().entry_type();
        let size = entry.size();
        if kind.is_dir() {
            ensure!(size == 0, "invalid browser archive directory entry");
            fs::create_dir_all(path)?;
        } else if kind.is_file() {
            remaining = remaining
                .checked_sub(size)
                .context("browser engine archive is too large")?;
            fs::create_dir_all(path.parent().context("missing browser archive parent")?)?;
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(target_os = "linux")]
            options.mode(0o600);
            let mut output = options.open(path)?;
            ensure!(
                io::copy(&mut entry, &mut output)? == size,
                "truncated browser archive entry"
            );
            #[cfg(target_os = "linux")]
            output.set_permissions(Permissions::from_mode(
                0o644 | (entry.header().mode()? & 0o111),
            ))?;
        } else {
            bail!("unsupported browser archive entry type");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inline_canvas(html: &str) -> CanvasPreview {
        CanvasPreview {
            source: CanvasSource::Html(Arc::from(html)),
            project: None,
        }
    }

    #[test]
    fn canvas_stages_only_a_self_contained_document() {
        let socket = tempfile::tempdir().unwrap();
        let html = "<button onclick=\"this.textContent='Done'\">Go</button>";
        let (dir, root) = stage_canvas(socket.path(), &inline_canvas(html)).unwrap();
        let file = dir.path().join("index.html");
        let content = fs::read_to_string(&file).unwrap();
        assert!(content.starts_with("<!doctype html>") && content.contains("default-src 'none'"));
        assert!(content.ends_with(html));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(root.ends_with(dir.path().file_name().unwrap().to_str().unwrap()));
        drop(dir);
        assert!(!file.exists());
    }

    #[test]
    fn canvas_project_stages_only_regular_files_from_its_own_folder() -> Result<()> {
        let socket = tempfile::tempdir()?;
        let project = tempfile::tempdir()?;
        let folder = project.path().join(".shob/canvas/demo-f39a");
        fs::create_dir_all(folder.join("assets"))?;
        fs::write(
            folder.join("index.html"),
            "<script src='assets/app.js'></script>",
        )?;
        fs::write(folder.join("assets/app.js"), "document.title = 'Demo';")?;
        fs::write(folder.join(".env"), "not visible")?;
        let outside = project.path().join("outside.txt");
        fs::write(&outside, "not visible")?;
        let preview = CanvasPreview {
            source: CanvasSource::project("demo-f39a").unwrap(),
            project: Some(project.path().to_owned()),
        };
        let (staged, _) = stage_canvas(socket.path(), &preview)?;
        assert_eq!(
            fs::read_to_string(staged.path().join("assets/app.js"))?,
            "document.title = 'Demo';"
        );
        assert!(!staged.path().join(".env").exists());
        assert!(!staged.path().join("outside.txt").exists());
        fs::hard_link(&outside, folder.join("linked.txt"))?;
        assert!(stage_canvas(socket.path(), &preview).is_err());
        fs::remove_file(folder.join("linked.txt"))?;
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, folder.join("linked.txt"))?;
            assert!(stage_canvas(socket.path(), &preview).is_err());
            fs::remove_file(folder.join("linked.txt"))?;
            let real = folder.with_extension("real");
            fs::rename(&folder, &real)?;
            std::os::unix::fs::symlink(&real, &folder)?;
            assert!(stage_canvas(socket.path(), &preview).is_err());
            fs::remove_file(&folder)?;
            fs::rename(real, &folder)?;
        }
        File::create(folder.join("big.webm"))?.set_len(128 * 1024 * 1024 + 1)?;
        assert!(stage_canvas(socket.path(), &preview).is_err());
        fs::remove_file(folder.join("big.webm"))?;
        fs::remove_file(folder.join("index.html"))?;
        assert!(stage_canvas(socket.path(), &preview).is_err());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "downloads the pinned Chromium engine and needs working Bubblewrap"]
    fn chromium_canvas_clicks_and_shuts_down() -> Result<()> {
        use std::{collections::HashSet, sync::atomic::AtomicUsize};

        fn descendants(pid: u32) -> HashSet<u32> {
            let mut seen = HashSet::new();
            let mut pending = vec![pid];
            while let Some(parent) = pending.pop() {
                for task in fs::read_dir(format!("/proc/{parent}/task"))
                    .into_iter()
                    .flatten()
                    .flatten()
                {
                    let children =
                        fs::read_to_string(task.path().join("children")).unwrap_or_default();
                    for child in children.split_whitespace().filter_map(|id| id.parse().ok()) {
                        if seen.insert(child) {
                            pending.push(child);
                        }
                    }
                }
            }
            seen
        }

        fn memory_kib(pid: u32, file: &str, key: &str) -> Option<usize> {
            fs::read_to_string(format!("/proc/{pid}/{file}"))
                .ok()?
                .lines()
                .find_map(|line| {
                    line.strip_prefix(key)?
                        .split_whitespace()
                        .next()?
                        .parse()
                        .ok()
                })
        }

        async fn await_color(frames: &LatestFrames, rgb: [u8; 4], timeout: Duration) -> Result<()> {
            let mut updates = Vec::new();
            before(
                timeout,
                async {
                    while frames.wait(&mut updates).await {
                        for update in updates.drain(..) {
                            if update.schedule {
                                frames.request_decode(update.request);
                            }
                            if let Some(image) = update.image {
                                let image = image?;
                                let offset = (75 * image.size(0).width.0 as usize + 100) * 4;
                                if image
                                    .as_bytes(0)
                                    .and_then(|bytes| bytes.get(offset..offset + 4))
                                    == Some(rgb.as_slice())
                                {
                                    return Ok(());
                                }
                            }
                        }
                    }
                    bail!("Canvas frame channel closed")
                },
                "waiting for a Chromium Canvas frame",
            )
            .await
        }

        ensure!(
            std::env::var_os("SHOB_DATA_DIR").is_some(),
            "use a scratch SHOB_DATA_DIR"
        );
        smol::block_on(async {
            let (send, commands) = bounded(INPUT_QUEUE);
            let (events, recv) = bounded(EVENT_QUEUE);
            let frames = Arc::new(LatestFrames::default());
            let decoder = frames.clone();
            let _decode = smol::spawn(async move { decoder.decode().await });
            let engine_frames = frames.clone();
            let engine = smol::spawn(async move {
                let result = run(&commands, &events, &engine_frames).await;
                engine_frames.clear();
                result
            });
            let tab = 91;
            let pages_seen = Arc::new(AtomicUsize::new(0));
            let observed = pages_seen.clone();
            let _events = smol::spawn(async move {
                while let Ok(event) = recv.recv().await {
                    if let Event::Message(message) = event {
                        if message["type"] == "refused" {
                            eprintln!("engine refused Canvas: {}", message["reason"]);
                        }
                        if message["tab"]["preview"].as_str() == Some("local") {
                            observed.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            });
            let html = r#"<style>html,body {margin:0;background:red} button {width:80px;height:40px}</style>
                <button id="counter">Click</button><script>
                let count = 0;
                document.querySelector('button').onclick = () => {
                    document.body.style.background = ++count === 1 ? 'lime' : 'blue';
                    document.body.style.minHeight = '100vh';
                };
                </script>"#;
            let preview = match std::env::var_os("SHOB_CANVAS_TEST_PROJECT") {
                Some(project) => CanvasPreview {
                    source: CanvasSource::project("media-preview").unwrap(),
                    project: Some(project.into()),
                },
                None => inline_canvas(html),
            };
            let visible = frames.show(None, Some(tab)).unwrap();
            send.send(Outbound::Canvas(json!({"type":"open_tab", "tab_id":tab, "url":"about:blank",
                    "width_pt":800, "height_pt":600, "scale":1, "focused":false, "context":{"kind":"default"}}), preview)).await?;
            send.send(Outbound::Manual(
                json!({"type":"set_visible_tabs", "tab_ids":visible}),
            ))
            .await?;
            let click = async || {
                for up in [false, true] {
                    send.send(Outbound::Manual(
                        json!({"type":"mouse_button", "tab_id":tab,
                        "x":20, "y":12, "button":"primary", "up":up, "clicks":1, "mods":0}),
                    ))
                    .await?;
                }
                Ok::<(), anyhow::Error>(())
            };
            let result: Result<()> = async {
                await_color(&frames, [0, 0, 255, 255], Duration::from_secs(155)).await?;
                click().await?;
                await_color(&frames, [0, 255, 0, 255], Duration::from_secs(10)).await?;
                click().await?;
                await_color(&frames, [255, 0, 0, 255], Duration::from_secs(10)).await?;
                ensure!(
                    pages_seen.load(Ordering::Relaxed) != 0,
                    "no isolated Local preview"
                );
                let processes = descendants(std::process::id());
                ensure!(!processes.is_empty(), "Chromium process tree was not found");
                let pss: Option<usize> = processes
                    .iter()
                    .map(|&pid| memory_kib(pid, "smaps_rollup", "Pss:"))
                    .sum();
                if let Some(pss) = pss {
                    eprintln!("Chromium descendants: {pss} KiB PSS with Canvas displayed");
                } else {
                    let rss: Option<usize> = processes
                        .iter()
                        .map(|&pid| memory_kib(pid, "status", "VmRSS:"))
                        .sum();
                    eprintln!(
                        "Chromium descendants: {} KiB summed RSS with Canvas displayed",
                        rss.context("could not measure Chromium process memory")?
                    );
                }
                Ok(())
            }
            .await;
            send.close();
            engine.await?;
            result?;
            assert!(descendants(std::process::id()).is_empty());
            Ok(())
        })
    }

    #[test]
    fn rejects_archive_paths_outside_the_bundle() {
        assert!(bundle_path(&Path::new(BUNDLE).join("locales/en-US.pak")).is_ok());
        for path in [
            format!("/{BUNDLE}/libcef.so"),
            format!("{BUNDLE}/../escape"),
            "other/file".into(),
        ] {
            let path = Path::new(&path);
            assert!(bundle_path(path).is_err(), "{}", path.display());
        }
    }

    #[test]
    fn decodes_bgra_without_swapping_channels() {
        let line = br#"{"type":"cpu_frame","tab_id":5,"frame_id":7,"width":1,"height":1,"bgra_b64":"AQID/w=="}"#;
        let msg: Incoming<'_> = serde_json::from_slice(line).unwrap();
        assert_eq!(msg.tab_id, Some(5));
        let image = msg.paint(line).unwrap().decode(line).unwrap();
        assert_eq!(image.as_bytes(0), Some([1, 2, 3, 255].as_slice()));
    }

    #[test]
    fn rejects_oversized_or_invalid_frames() {
        for (width, height, bgra_b64) in [
            (0, 1, ""),
            (MAX_FRAME_SIDE + 1, 1, ""),
            (MAX_FRAME_SIDE, MAX_FRAME_SIDE, ""),
            (1, 1, ""),
            (1, 1, "AQID////"),
            (1, 1, "AQID//=="),
        ] {
            let message = Incoming {
                kind: "cpu_frame",
                tab_id: Some(1),
                method: None,
                width: Some(width),
                height: Some(height),
                bgra_b64: Some(bgra_b64),
            };
            let line = bgra_b64.as_bytes();
            assert!(
                message
                    .paint(line)
                    .and_then(|paint| paint.decode(line))
                    .is_err()
            );
        }
    }

    #[test]
    fn coalesces_raw_paints_per_subscription() {
        let frames = LatestFrames::default();
        let publish = |id, payload: &str| {
            let mut buffer = payload.as_bytes().to_vec();
            let paint = Paint {
                width: 1,
                height: 1,
                bgra: 0..buffer.len(),
            };
            frames.replace(id, Ok(paint), &mut buffer).unwrap();
        };
        let queued = || {
            let mut updates = Vec::new();
            assert_eq!(frames.ready.len(), 1);
            assert!(smol::block_on(frames.wait(&mut updates)));
            updates
        };
        publish(1, "AQID/w==");
        assert!(frames.ready.is_empty());
        frames.show(None, Some(1));
        frames.show(None, Some(2));
        publish(1, "invalid!");
        publish(2, "AQID/w==");
        let mut updates = queued();
        assert_eq!(updates.len(), 2);
        updates.sort_by_key(|update| update.request.tab_id);
        let first = updates[0].request;
        let other = updates[1].request;
        publish(1, "AQID/w==");
        assert!(frames.ready.is_empty());
        frames.request_decode(first);
        let (request, raw) = frames.take().unwrap();
        assert_eq!(request.tab_id, first.tab_id);
        let (image, buffer) = raw.decode();
        publish(1, "AAAA/w==");
        assert!(frames.ready.is_empty());
        frames.finish(first, buffer, image);
        let update = queued().pop().unwrap();
        assert!(update.schedule);
        assert_eq!(
            update.image.unwrap().unwrap().as_bytes(0),
            Some([1, 2, 3, 255].as_slice())
        );

        frames.request_decode(first);
        let (_, old) = frames.take().unwrap();
        frames.show(Some(1), None);
        frames.show(None, Some(1));
        publish(1, "AAAA/w==");
        let new = queued()[0].request;
        frames.request_decode(first);
        assert!(frames.take().is_none());
        let (old_image, buffer) = old.decode();
        frames.finish(first, buffer, old_image);
        assert!(frames.ready.is_empty());
        frames.request_decode(new);
        assert_eq!(frames.take().unwrap().1.recycle().as_slice(), b"AAAA/w==");
        frames.request_decode(other);
        assert_eq!(frames.take().unwrap().0.tab_id, 2);
    }
}
