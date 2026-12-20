//! Transport for the pinned OpenCode Rune CEF engine.
//! https://github.com/anomalyco/opencode-rune/tree/f56afccf6cc0c8053b4ff7b42b70672b67739378/apps/browser-engine

#[cfg(target_os = "linux")]
mod audio;
mod installer;
#[cfg(target_os = "macos")]
mod macos;
mod release;
mod transfer;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use macos::{BUNDLE, check_bundle, command as desktop_command};
#[cfg(windows)]
use windows::{BUNDLE, check_bundle, command as desktop_command};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use async_process::{Child, Command};
use base64_simd::STANDARD;
use installer::Installed;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Value, json};
use smol::Timer;
use smol::channel::{Receiver, Sender, bounded};
use smol::future::race;
use smol::io::{
    AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, BufReader,
};
#[cfg(unix)]
use smol::net::unix::UnixStream;
use std::collections::HashMap;
use std::fs;
#[cfg(not(target_os = "macos"))]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::fs::{DirBuilder, Permissions};
#[cfg(not(target_os = "macos"))]
use std::io::Read;
use std::io::{self, Write};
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
use std::time::Duration;

use crate::browser_automation::Reply;

#[cfg(target_os = "linux")]
const BUNDLE: &str = "OpenCode Browser Engine";
#[cfg(target_os = "linux")]
const EXECUTABLE: &str = "opencode-browser-engine";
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
const FRAME_BUFFER_IDLE: Duration = Duration::from_secs(2);
const STARTUP_POLL: Duration = Duration::from_millis(50);

pub(crate) enum Event {
    Message(Value),
    Error(String),
}

pub(crate) enum Outbound {
    Manual(Value),
    Agent(Value, Arc<AgentGuard>),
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
    spare: Vec<u8>,
}

#[derive(Default)]
struct FrameSlot {
    generation: u64,
    pending: Option<PendingFrame>,
    phase: FramePhase,
}

#[derive(Default)]
enum FramePhase {
    #[default]
    Idle,
    Decoding,
    Ready(Result<Arc<gpui::RenderImage>>),
}

pub(crate) struct FrameUpdate {
    pub(crate) request: FrameRequest,
    pub(crate) image: Result<Arc<gpui::RenderImage>>,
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
        let spare = tabs
            .slots
            .is_empty()
            .then(|| std::mem::take(&mut tabs.spare));
        drop(tabs);
        drop((removed, spare));
        visible
    }

    pub(crate) fn clear(&self) {
        let mut tabs = self.tabs.lock();
        let slots = std::mem::take(&mut tabs.slots);
        let spare = std::mem::take(&mut tabs.spare);
        drop(tabs);
        self.wake.close();
        self.decode_wake.close();
        drop((slots, spare));
    }

    fn take_spare(&self) -> Vec<u8> {
        std::mem::take(&mut self.tabs.lock().spare)
    }

    fn recycle(&self, buffer: Vec<u8>) {
        // One wire reader serves every viewport. Don’t retain pre-resize allocations.
        if buffer.capacity() > buffer.len().saturating_mul(2).max(64 * 1024) {
            return;
        }
        let mut tabs = self.tabs.lock();
        if !tabs.slots.is_empty() && tabs.spare.capacity() == 0 {
            tabs.spare = buffer;
        }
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
            drop(tabs);
            if let Some(previous) = previous {
                self.recycle(previous.recycle());
            }
            wake
        };
        if wake {
            let _ = self.decode_wake.try_send(());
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
            let _ = self.decode_wake.try_send(());
        }
    }

    pub(crate) async fn wait(&self, updates: &mut Vec<FrameUpdate>) -> bool {
        if self.ready.recv().await.is_err() {
            return false;
        }
        // A ready image holds back further decoding, not incoming paints.
        let mut resume = false;
        for (&tab_id, slot) in &mut self.tabs.lock().slots {
            let image = match std::mem::take(&mut slot.phase) {
                FramePhase::Ready(image) => image,
                phase => {
                    slot.phase = phase;
                    continue;
                }
            };
            resume |= slot.pending.is_some();
            updates.push(FrameUpdate {
                request: FrameRequest {
                    tab_id,
                    generation: slot.generation,
                },
                image,
            });
        }
        if resume {
            let _ = self.decode_wake.try_send(());
        }
        true
    }

    pub(crate) fn is_current(&self, request: FrameRequest) -> bool {
        self.tabs.lock().slot(request).is_some()
    }

    fn take(&self) -> Option<(FrameRequest, PendingFrame)> {
        let mut tabs = self.tabs.lock();
        let (&tab_id, slot) = tabs
            .slots
            .iter_mut()
            .find(|(_, slot)| slot.pending.is_some() && matches!(slot.phase, FramePhase::Idle))?;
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
        drop(tabs);
        self.recycle(buffer);
        let _ = self.wake.try_send(());
    }

    async fn decode(&self) {
        let mut recycle_large = false;
        loop {
            let wake = self.decode_ready.recv();
            let result = if recycle_large {
                race(wake, async {
                    Timer::after(FRAME_BUFFER_IDLE).await;
                    drop(self.take_spare());
                    self.decode_ready.recv().await
                })
                .await
            } else {
                wake.await
            };
            if result.is_err() {
                return;
            }
            recycle_large = false;
            while let Some((request, frame)) = self.take() {
                let (image, buffer) = frame.decode();
                recycle_large |= buffer.capacity() > 64 * 1024;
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
    start_decoder(cx, &frames);
    let progress = cx.try_global::<InstallStatus>().map(|s| s.sender.clone());
    cx.background_executor()
        .spawn(async move {
            let result = run(&incoming, &outgoing, &frames, progress).await;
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

fn start_decoder(cx: &gpui::App, frames: &Arc<LatestFrames>) {
    // Linux GPUI can resume a task on any worker. Keep multi-MiB pixel allocations
    // on one arena instead of leaving a frame in each worker's allocator cache.
    // This is one decoder per shared engine, not per tab. clear() wakes it to exit.
    #[cfg(target_os = "linux")]
    {
        let decoder = frames.clone();
        if std::thread::Builder::new()
            .name("browser-decode".into())
            .spawn(move || smol::block_on(decoder.decode()))
            .is_ok()
        {
            return;
        }
    }
    let decoder = frames.clone();
    cx.background_executor()
        .spawn(async move { decoder.decode().await })
        .detach();
}

async fn run(
    commands: &Receiver<Outbound>,
    events: &Sender<Event>,
    frames: &Arc<LatestFrames>,
    progress: Option<Sender<String>>,
) -> Result<()> {
    let guard = commands.clone();
    let Some(mut process) = smol::unblock(move || prepare(&guard, progress.as_ref())).await? else {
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
        let writer = connected.insert(writer);
        race(
            write_commands(writer, commands, agent_tools),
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
    _installation: Installed,
    #[cfg(unix)]
    socket_dir: tempfile::TempDir,
    #[cfg(windows)]
    socket_dir: windows::SocketDir,
    #[cfg(target_os = "linux")]
    audio: Option<audio::Playback>,
}

fn prepare(
    commands: &Receiver<Outbound>,
    progress: Option<&Sender<String>>,
) -> Result<Option<EngineProcess>> {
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
    let installation = installer::install(&data.join("tools"), commands, progress)?;
    let bundle = &installation.bundle;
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
    let (mut cmd, audio) = sandbox_command(bwrap, bundle, &profile, socket_dir.path());
    #[cfg(not(target_os = "linux"))]
    let mut cmd = desktop_command(bundle, &profile, &socket_dir.path().join(SOCKET_NAME));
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
        _installation: installation,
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
    // CEF may fall back to unsandboxed mode. Never execute it outside containment.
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
        .args([
            "--socket",
            "/ipc/engine.sock",
            "--lang",
            "en-US",
            "--cpu-frames",
        ]);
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
        "software_frames": !cfg!(target_os = "macos"),
    });
    let mut hello = serde_json::to_vec(&hello)?;
    hello.push(b'\n');
    write_line(stream, &hello).await?;
    let message: Value = serde_json::from_slice(read_line(reader, line, MAX_MESSAGE).await?)
        .context("reading the browser engine handshake")?;
    ensure!(
        message["type"] == "ready"
            && message["chromium_major"] == release::MAJOR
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
) -> Result<()> {
    let mut buffer = CommandBuffer(Vec::new());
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
        let (value, guard) = match command {
            Outbound::Manual(value) => (value, None),
            Outbound::Agent(value, guard) => (value, Some(guard)),
        };
        buffer.0.clear();
        serde_json::to_writer(&mut buffer, &value).context("encoding browser input")?;
        buffer.0.push(b'\n');
        if guard.is_some_and(|guard| !guard.is_live()) {
            continue;
        }
        write_line(stream, &buffer.0).await?;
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
    // SIMD base64 decoding validates the alphabet; no UTF-8 pass over the full paint.
    #[serde(borrow)]
    bgra_b64: Option<&'a [u8]>,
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

// Rune normally sends the pixels last. Parse only the small header; the SIMD
// decoder validates the base64 without a second JSON scan of the entire frame.
fn frame_header(prefix: &[u8]) -> Option<(u64, Paint)> {
    const PAYLOAD: &str = r#","bgra_b64":""#;
    let prefix = std::str::from_utf8(&prefix[..prefix.len().min(256)]).ok()?;
    let (header, _) = prefix.split_once(PAYLOAD)?;
    let start = header.len() + PAYLOAD.len();
    let mut json = [0; 256];
    json[..header.len()].copy_from_slice(header.as_bytes());
    json[header.len()] = b'}';
    let message: Incoming<'_> = serde_json::from_slice(&json[..=header.len()]).ok()?;
    if message.kind != "cpu_frame" || message.bgra_b64.is_some() {
        return None;
    }
    let (width, height) = (message.width?, message.height?);
    let bytes = frame_len(width, height).ok()?;
    Some((
        message.tab_id?,
        Paint {
            width,
            height,
            bgra: start..start + bytes.div_ceil(3) * 4,
        },
    ))
}

async fn read_events(
    mut reader: BufReader<impl AsyncRead + Unpin>,
    mut buffer: Vec<u8>,
    events: &Sender<Event>,
    frames: &LatestFrames,
) -> Result<()> {
    loop {
        if buffer.capacity() > MAX_MESSAGE {
            buffer = Vec::new();
        }
        // Wait for input before borrowing a large buffer, so hiding the final tab can free it.
        let prefix = reader.fill_buf().await?;
        let mut header = None;
        if prefix.starts_with(br#"{"type":"cpu_frame""#) {
            let spare = frames.take_spare();
            if spare.capacity() > buffer.capacity() {
                buffer = spare;
            }
            header = frame_header(prefix);
            if let Some((_, paint)) = &header {
                let capacity = paint.bgra.end + 3;
                if buffer.capacity() < capacity {
                    buffer = Vec::with_capacity(capacity);
                }
            }
        }
        let line = read_line(&mut reader, &mut buffer, MAX_LINE).await?;
        if let Some((id, paint)) = header
            && line.get(paint.bgra.end..) == Some(b"\"}")
        {
            frames.replace(id, Ok(paint), &mut buffer)?;
            continue;
        }
        // Fragmented, reordered or extended messages still use the general parser.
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
    for name in ["libcef.so", "resources.pak", "icudtl.dat"] {
        ensure!(
            fs::symlink_metadata(bundle.join(name))?.is_file(),
            "missing Chromium resource {name}"
        );
    }
    let locales = bundle.join("locales");
    ensure!(
        fs::symlink_metadata(&locales)?.is_dir()
            && fs::symlink_metadata(locales.join("en-US.pak"))?.is_file(),
        "invalid browser engine locale"
    );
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

pub(crate) struct InstallStatus {
    sender: Sender<String>,
    pub(crate) label: Option<gpui::SharedString>,
}

impl gpui::Global for InstallStatus {}

pub(crate) fn install_on_startup(cx: &mut gpui::App) {
    let (sender, updates) = bounded::<String>(1);
    cx.set_global(InstallStatus {
        sender: sender.clone(),
        label: Some("Checking Chromium installation…".into()),
    });
    cx.spawn(async move |cx| {
        while let Ok(message) = updates.recv().await {
            cx.update(|cx| {
                let sender = cx.global::<InstallStatus>().sender.clone();
                let label = (!message.is_empty()).then(|| message.into());
                cx.set_global(InstallStatus { sender, label });
            });
        }
    })
    .detach();
    cx.background_executor()
        .spawn(smol::unblock(move || {
            if let Err(error) = ensure_installed(Some(&sender)) {
                eprintln!("Browser setup failed; opening a page will retry: {error:#}");
            }
        }))
        .detach();
}

fn ensure_installed(progress: Option<&Sender<String>>) -> Result<Installed> {
    let (_keep_open, commands) = bounded(1);
    let tools = std::path::absolute(crate::paths::data_dir())?.join("tools");
    installer::install(&tools, &commands, progress)
}

pub(crate) fn install_cli() -> Result<()> {
    let installation = ensure_installed(None)?;
    println!("Browser engine ready at {}", installation.bundle.display());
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

// Both launchers force --lang en-US. Leave the signed macOS app intact.
#[cfg(not(target_os = "macos"))]
fn unused_locale(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name != "en-US.pak")
        && path.extension().is_some_and(|ext| ext == "pak")
}

#[cfg(not(target_os = "macos"))]
fn unpack(source: impl Read, destination: &Path, commands: &Receiver<Outbound>) -> Result<()> {
    let mut archive = tar::Archive::new(source);
    let locales = destination.join(BUNDLE).join("locales");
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
            if path.parent() == Some(locales.as_path()) && unused_locale(&path) {
                continue;
            }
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

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn installs_only_the_requested_locale_without_removing_other_resources() -> Result<()> {
        let mut archive = tar::Builder::new(Vec::new());
        for name in ["locales/en-US.pak", "locales/fr.pak", "resources.pak"] {
            let mut header = tar::Header::new_gnu();
            header.set_size(1);
            header.set_mode(0o644);
            archive.append_data(&mut header, Path::new(BUNDLE).join(name), &b"x"[..])?;
        }
        let stage = tempfile::tempdir()?;
        let (_sender, commands) = bounded(1);
        unpack(&archive.into_inner()?[..], stage.path(), &commands)?;
        let bundle = stage.path().join(BUNDLE);
        let french = bundle.join("locales/fr.pak");
        assert!(!french.exists());
        assert_eq!(fs::read(bundle.join("locales/en-US.pak"))?, b"x");
        assert_eq!(fs::read(bundle.join("resources.pak"))?, b"x");
        Ok(())
    }

    #[test]
    fn decodes_bgra_without_swapping_channels() {
        let line = br#"{"type":"cpu_frame","tab_id":5,"frame_id":7,"width":1,"height":1,"bgra_b64":"AQID/w=="}"#;
        let (id, paint) = frame_header(line).unwrap();
        assert_eq!(id, 5);
        assert_eq!(
            paint.decode(line).unwrap().as_bytes(0),
            Some(&[1, 2, 3, 255][..])
        );
        assert!(frame_header(&line[..50]).is_none());
        assert!(
            frame_header(
                br#"{"type":"cpu_frame","tab_id":5,"width":99999,"height":1,"bgra_b64":""}"#
            )
            .is_none()
        );
        let msg: Incoming<'_> = serde_json::from_slice(line).unwrap();
        assert_eq!(msg.tab_id, Some(5));
        let image = msg.paint(line).unwrap().decode(line).unwrap();
        assert_eq!(image.as_bytes(0), Some([1, 2, 3, 255].as_slice()));
    }

    #[test]
    fn reads_fragmented_frames_and_control_messages_in_order() {
        let wire = br#"{"type":"tab_update","tab_id":1}
{"type":"cpu_frame","tab_id":2,"width":1,"height":1,"bgra_b64":"AAAA/w=="}
{"bgra_b64":"AQID/w==","height":1,"type":"cpu_frame","width":1,"tab_id":1}
{"type":"tab_update","tab_id":3}
"#;
        for capacity in [3, wire.len()] {
            let frames = LatestFrames::default();
            frames.show(None, Some(1));
            let (sender, events) = bounded(EVENT_QUEUE);
            let reader = BufReader::with_capacity(capacity, &wire[..]);
            let error =
                smol::block_on(read_events(reader, Vec::new(), &sender, &frames)).unwrap_err();
            assert_eq!(error.to_string(), "browser engine disconnected");
            for id in [1, 3] {
                let Event::Message(message) = events.try_recv().unwrap() else {
                    panic!("expected a control message");
                };
                assert_eq!(message, json!({"type":"tab_update", "tab_id":id}));
            }
            assert!(events.is_empty());
            assert_eq!(frames.decode_ready.try_recv(), Ok(()));
            let (request, frame) = frames.take().unwrap();
            assert_eq!(request.tab_id, 1);
            let image = frame.decode().0.unwrap();
            assert_eq!(image.as_bytes(0), Some([1, 2, 3, 255].as_slice()));
        }
    }

    #[test]
    fn byte_payloads_still_reject_non_base64_and_invalid_utf8() {
        for invalid in [b'!', 0xff] {
            let mut line =
                br#"{"type":"cpu_frame","width":1,"height":1,"bgra_b64":"AQID/w=="}"#.to_vec();
            let index = line.iter().position(|&c| c == b'Q').unwrap();
            line[index] = invalid;
            let message: Incoming<'_> = serde_json::from_slice(&line).unwrap();
            assert!(message.paint(&line).unwrap().decode(&line).is_err());
        }
    }

    #[test]
    fn shares_one_wire_buffer_and_releases_it_on_resize_or_last_hide() {
        let frames = LatestFrames::default();
        frames.show(None, Some(1));
        frames.show(None, Some(2));
        frames.recycle(vec![0; 128 * 1024]);
        frames.show(Some(1), None);
        let mut large = frames.take_spare();
        assert_eq!(large.len(), 128 * 1024);
        large.truncate(64);
        frames.recycle(large);
        assert_eq!(frames.take_spare().capacity(), 0);
        frames.recycle(vec![0; 1024]);
        frames.show(Some(2), None);
        frames.recycle(vec![0; 1024]);
        assert_eq!(frames.take_spare().capacity(), 0);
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
                bgra_b64: Some(bgra_b64.as_bytes()),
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
        publish(1, "AQID/w==");
        assert!(frames.decode_ready.is_empty());
        frames.show(None, Some(1));
        publish(1, "invalid!");
        publish(1, "AQID/w==");
        assert_eq!(frames.decode_ready.try_recv(), Ok(()));
        assert!(frames.ready.is_empty());
        let (first, raw) = frames.take().unwrap();
        let (image, buffer) = raw.decode();
        publish(1, "invalid!");
        frames.finish(first, buffer, image);
        publish(1, "AAAA/w==");
        assert!(frames.take().is_none());
        assert!(frames.decode_ready.is_empty());

        frames.show(None, Some(2));
        publish(2, "AQID/w==");
        assert_eq!(frames.decode_ready.try_recv(), Ok(()));
        assert_eq!(frames.take().unwrap().0.tab_id, 2);

        let mut updates = Vec::new();
        assert_eq!(frames.ready.len(), 1);
        assert!(smol::block_on(frames.wait(&mut updates)));
        assert_eq!(
            updates.pop().unwrap().image.unwrap().as_bytes(0),
            Some([1, 2, 3, 255].as_slice())
        );
        assert_eq!(frames.decode_ready.try_recv(), Ok(()));
        let (_, old) = frames.take().unwrap();
        let (old_image, buffer) = old.decode();
        assert_eq!(
            old_image.as_ref().unwrap().as_bytes(0),
            Some([0, 0, 0, 255].as_slice())
        );
        frames.show(Some(1), None);
        frames.show(None, Some(1));
        publish(1, "AQID/w==");
        frames.finish(first, buffer, old_image);
        assert!(frames.ready.is_empty());
        assert!(!frames.is_current(first));
        assert_eq!(frames.take().unwrap().1.recycle().as_slice(), b"AQID/w==");
    }
}
