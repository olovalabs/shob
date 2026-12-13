//! Per-user, per-Shob-instance lifecycle event transport.
//!
//! The socket accepts small newline-delimited JSON events from integrations.
//! Each event is addressed to the pane generation that launched the agent; a
//! delayed event cannot affect a replacement pane or a second Shob window.

use crate::thread_tools::{Action, Reply, Source};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_EVENT_BYTES: usize = 16 * 1024;
const MAX_QUEUED_EVENTS: usize = 4096;
const MAX_CONNECTIONS: usize = 128;
const MAX_THREAD_CONNECTIONS: usize = 16;
const MAX_THREAD_REPLY_BYTES: usize = 1024 * 1024;
const THREAD_METHOD: &str = "thread.request";

struct ConnectionSlot(Arc<AtomicUsize>);

impl ConnectionSlot {
    fn acquire(active: &Arc<AtomicUsize>, limit: usize) -> Option<Self> {
        let mut count = active.load(Ordering::Relaxed);
        while count < limit {
            match active.compare_exchange_weak(
                count,
                count + 1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Some(Self(Arc::clone(active))),
                Err(current) => count = current,
            }
        }
        None
    }
}

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusEvent {
    pub version: u8,
    pub app_id: String,
    pub pane_id: u64,
    pub pane_generation: String,
    pub reporter: String,
    pub reporter_generation: String,
    pub sequence: u64,
    pub session_id: Option<String>,
    pub turn_id: Option<String>,
    pub event: String,
    pub message: Option<String>,
    pub approval_id: Option<String>,
    /// A worker started by this pane's agent. Its events update the parent's
    /// sub-agent list and never drive the parent's own status or an alert.
    #[serde(default)]
    pub agent_id: Option<String>,
    /// The terminal address of the parent agent, when the reporter knows it.
    #[serde(default)]
    pub parent: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThreadRequest {
    method: String,
    app_id: String,
    pane_id: usize,
    pane_generation: String,
    action: Action,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusSnapshot {
    pub version: u8,
    pub app_id: String,
    pub pane_id: u64,
    pub pane_generation: String,
    pub state: String,
    pub evidence: String,
    pub confidence: String,
    pub reporter: Option<String>,
    pub updated_ms: u128,
}

pub fn snapshot_path(bus: &BusIdentity, pane_id: usize, generation: &str) -> PathBuf {
    bus.socket
        .parent()
        .unwrap_or(Path::new("/tmp"))
        .join(format!(
            "snapshot-{}-{pane_id}-{generation}.json",
            bus.app_id
        ))
}

static EVENTS: LazyLock<Arc<Mutex<VecDeque<StatusEvent>>>> =
    LazyLock::new(|| Arc::new(Mutex::new(VecDeque::new())));

#[derive(Debug, Clone)]
pub struct BusIdentity {
    pub socket: PathBuf,
    pub app_id: String,
}

pub fn new_generation() -> String {
    random_token()
}

pub fn start() -> std::io::Result<BusIdentity> {
    let uid = unsafe { libc::getuid() };
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("shob-{uid}"));
    std::fs::create_dir_all(&base)?;
    #[cfg(unix)]
    std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700))?;
    if let Ok(entries) = std::fs::read_dir(&base) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("status-") && name.ends_with(".sock"))
                && UnixStream::connect(&path).is_err()
            {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    let app_id = format!("{}-{}", uid, random_token());
    let socket = base.join(format!("status-{}.sock", std::process::id()));
    if socket.exists() {
        std::fs::remove_file(&socket)?;
    }
    let listener = UnixListener::bind(&socket)?;
    #[cfg(unix)]
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    let queue = Arc::clone(&EVENTS);
    let listener_app_id: Arc<str> = Arc::from(app_id.as_str());
    std::thread::Builder::new()
        .name("shob-status-socket".into())
        .spawn(move || {
            let active = Arc::new(AtomicUsize::new(0));
            let thread_active = Arc::new(AtomicUsize::new(0));
            for connection in listener.incoming() {
                let Ok(stream) = connection else { continue };
                if !peer_is_same_user(&stream) {
                    continue;
                }
                let Some(slot) = ConnectionSlot::acquire(&active, MAX_CONNECTIONS) else {
                    continue;
                };
                let queue = Arc::clone(&queue);
                let app_id = Arc::clone(&listener_app_id);
                let thread_active = Arc::clone(&thread_active);
                let _ = std::thread::Builder::new()
                    .name("shob-status-event".into())
                    .spawn(move || {
                        let _slot = slot;
                        read_events(stream, queue, &app_id, &thread_active);
                    });
            }
        })?;
    Ok(BusIdentity { socket, app_id })
}

pub(crate) fn peer_is_same_user(stream: &UnixStream) -> bool {
    #[cfg(target_os = "linux")]
    {
        let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
        let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let result = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut credentials as *mut libc::ucred).cast(),
                &mut length,
            )
        };
        result == 0 && credentials.uid == unsafe { libc::getuid() }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = stream;
        true
    }
}

use std::os::fd::AsRawFd;

fn read_events(
    stream: UnixStream,
    queue: Arc<Mutex<VecDeque<StatusEvent>>>,
    app_id: &str,
    thread_active: &Arc<AtomicUsize>,
) {
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = Vec::with_capacity(512);
        match reader
            .by_ref()
            .take(MAX_EVENT_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(0) | Err(_) => return,
            Ok(n) if n <= MAX_EVENT_BYTES => {
                if let Ok(request) = serde_json::from_slice::<serde_json::Value>(&line)
                    && request.get("method").is_some()
                {
                    if request["method"] == THREAD_METHOD {
                        let stream = reader.get_mut();
                        if stream
                            .set_write_timeout(Some(Duration::from_secs(2)))
                            .is_ok()
                        {
                            if let Some(_slot) =
                                ConnectionSlot::acquire(thread_active, MAX_THREAD_CONNECTIONS)
                            {
                                let reply = dispatch_thread(request, app_id);
                                let _ = write_thread_reply(stream, reply);
                            } else {
                                let _ = write_thread_reply(
                                    stream,
                                    Err("thread service is busy".into()),
                                );
                            }
                        }
                        return;
                    }
                    let (events, response) = crate::shob_compat::request(request);
                    {
                        let mut queue = queue.lock();
                        for event in events.into_iter().filter(valid) {
                            if queue.len() >= MAX_QUEUED_EVENTS {
                                queue.pop_front();
                            }
                            queue.push_back(event);
                        }
                    }
                    let _ = serde_json::to_writer(reader.get_mut(), &response);
                    let _ = reader.get_mut().write_all(b"\n");
                    continue;
                }
                if let Ok(event) = serde_json::from_slice::<StatusEvent>(&line)
                    && valid(&event)
                {
                    let mut queue = queue.lock();
                    if queue.len() >= MAX_QUEUED_EVENTS {
                        queue.pop_front();
                    }
                    queue.push_back(event);
                }
            }
            _ => return,
        }
    }
}

fn thread_timeout(action: &Action) -> Duration {
    Duration::from_secs(match action {
        Action::Wait { .. } => 30,
        Action::Create { worktree: true, .. } => 25,
        _ => 5,
    })
}

fn dispatch_thread(request: serde_json::Value, app_id: &str) -> Reply {
    let request: ThreadRequest =
        serde_json::from_value(request).map_err(|err| format!("invalid thread request: {err}"))?;
    if request.app_id != app_id
        || request.pane_id == 0
        || request.pane_generation.is_empty()
        || request.pane_generation.len() > 128
    {
        return Err("invalid Shob terminal credentials".into());
    }
    let timeout = thread_timeout(&request.action);
    let reply = crate::thread_tools::submit(
        Source::Terminal {
            app_id: request.app_id,
            pane_id: request.pane_id,
            generation: request.pane_generation,
        },
        request.action,
    )?;
    smol::block_on(smol::future::race(
        async {
            reply
                .recv()
                .await
                .map_err(|_| "thread service disconnected".to_owned())?
        },
        async {
            smol::Timer::after(timeout).await;
            Err("thread request timed out".into())
        },
    ))
}

fn write_thread_reply(stream: &mut UnixStream, reply: Reply) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(&reply)?;
    if bytes.len() < MAX_THREAD_REPLY_BYTES {
        stream.write_all(&bytes)?;
        stream.write_all(b"\n")
    } else {
        stream.write_all(b"{\"Err\":\"thread reply exceeds the size limit\"}\n")
    }
}

pub(crate) fn request_thread(
    socket: &Path,
    app_id: String,
    pane_id: usize,
    pane_generation: String,
    action: Action,
) -> anyhow::Result<serde_json::Value> {
    use anyhow::Context as _;

    let timeout = thread_timeout(&action);
    let mut bytes = serde_json::to_vec(&ThreadRequest {
        method: THREAD_METHOD.to_owned(),
        app_id,
        pane_id,
        pane_generation,
        action,
    })?;
    anyhow::ensure!(
        bytes.len() < MAX_EVENT_BYTES,
        "thread request exceeds the size limit"
    );
    bytes.push(b'\n');
    let mut stream =
        UnixStream::connect(socket).context("cannot connect to the Shob thread service")?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    stream.set_read_timeout(Some(timeout + Duration::from_secs(1)))?;
    stream
        .write_all(&bytes)
        .context("cannot send the thread request")?;

    let mut line = Vec::new();
    BufReader::new(stream)
        .take(MAX_THREAD_REPLY_BYTES as u64 + 1)
        .read_until(b'\n', &mut line)
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => {
                anyhow::anyhow!("thread request timed out")
            }
            _ => anyhow::Error::new(err).context("cannot read the thread reply"),
        })?;
    anyhow::ensure!(
        line.len() <= MAX_THREAD_REPLY_BYTES,
        "thread reply exceeds the size limit"
    );
    anyhow::ensure!(
        line.ends_with(b"\n"),
        "Shob closed the connection without replying; the thread service may be busy or unavailable"
    );
    serde_json::from_slice::<Reply>(&line)
        .context("invalid thread reply from Shob")?
        .map_err(anyhow::Error::msg)
}

fn valid(event: &StatusEvent) -> bool {
    event.version == 1
        && event.pane_id > 0
        && event.sequence > 0
        && !event.app_id.is_empty()
        && event.app_id.len() <= 128
        && !event.pane_generation.is_empty()
        && event.pane_generation.len() <= 128
        && !event.reporter.is_empty()
        && event.reporter.len() <= 64
        && !event.reporter_generation.is_empty()
        && event.reporter_generation.len() <= 128
        && event
            .session_id
            .as_ref()
            .is_none_or(|id| id.len() <= 256 && !id.chars().any(char::is_control))
        && event
            .turn_id
            .as_ref()
            .is_none_or(|id| id.len() <= 256 && !id.chars().any(char::is_control))
        && matches!(
            event.event.as_str(),
            "working"
                | "idle"
                | "blocked"
                | "approval_resolved"
                | "done"
                | "error"
                | "clear"
                | "cancelled"
                | "register"
                | "heartbeat"
        )
}

pub fn drain() -> Vec<StatusEvent> {
    EVENTS.lock().drain(..).collect()
}

pub fn send(socket: &Path, event: &StatusEvent) -> std::io::Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    serde_json::to_writer(&mut stream, event)?;
    stream.write_all(b"\n")?;
    stream.flush()
}

fn random_token() -> String {
    let mut bytes = [0u8; 12];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes))
        .is_err()
    {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        bytes.copy_from_slice(&nanos.to_le_bytes()[..12]);
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shob_compat_socket_requests_normalize_and_reply_before_the_next_report() {
        use serde_json::json;
        let token = "socket-compatibility-test";
        crate::shob_compat::register("socket-test-app", 21, token);
        let (client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let output = Arc::clone(&queue);
        let worker = std::thread::spawn(move || {
            read_events(server, output, "socket-test-app", &Arc::default());
        });
        let mut client = BufReader::new(client);
        for (sequence, state, expected) in [
            (1, "working", "working"),
            (2, "blocked", "blocked"),
            (3, "working", "working"),
            (4, "idle", "done"),
        ] {
            let request = json!({"id":sequence.to_string(),"method":"pane.report_agent","params":{
                "pane_id":token,"source":"custom:cmd","agent":"cmd","seq":sequence,
                "agent_session_id":"native-session","state":state
            }});
            serde_json::to_writer(client.get_mut(), &request).unwrap();
            client.get_mut().write_all(b"\n").unwrap();
            let mut reply = String::new();
            client.read_line(&mut reply).unwrap();
            let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
            assert_eq!(reply["ok"], true);
            let mut events = queue.lock();
            let latest = events.back().unwrap();
            assert_eq!(latest.event, expected);
            assert_eq!(latest.app_id, "socket-test-app");
            assert_eq!(latest.pane_id, 21);
            assert!(events.iter().all(valid));
            events.clear();
        }
        crate::shob_compat::unregister(token);
        drop(client);
        worker.join().unwrap();
    }

    #[test]
    fn thread_requests_cannot_impersonate_native_calls_or_cross_instances() {
        for (request, expected) in [
            (
                serde_json::json!({"method": THREAD_METHOD, "app_id": "actual-instance",
                    "pane_id": 2, "pane_generation": "generation", "source": {"native": 1},
                    "action": {"action": "list"}}),
                "invalid thread request",
            ),
            (
                serde_json::json!({"method": THREAD_METHOD, "app_id": "other-instance",
                    "pane_id": 2, "pane_generation": "generation", "action": {"action": "list"}}),
                "invalid Shob terminal credentials",
            ),
        ] {
            let (client, server) = UnixStream::pair().unwrap();
            let queue = Arc::new(Mutex::new(VecDeque::new()));
            let mut client = BufReader::new(client);
            serde_json::to_writer(client.get_mut(), &request).unwrap();
            client.get_mut().write_all(b"\n").unwrap();
            read_events(
                server,
                Arc::clone(&queue),
                "actual-instance",
                &Arc::default(),
            );

            let mut line = String::new();
            client.read_line(&mut line).unwrap();
            let reply: Reply = serde_json::from_str(&line).unwrap();
            assert!(reply.unwrap_err().starts_with(expected));
            assert!(queue.lock().is_empty());
        }
    }

    #[test]
    fn connection_slots_are_bounded_and_reusable() {
        let active = Arc::new(AtomicUsize::new(0));
        let mut slots: Vec<_> = (0..MAX_CONNECTIONS)
            .map(|_| ConnectionSlot::acquire(&active, MAX_CONNECTIONS).unwrap())
            .collect();
        assert!(ConnectionSlot::acquire(&active, MAX_CONNECTIONS).is_none());
        drop(slots.pop());
        assert!(ConnectionSlot::acquire(&active, MAX_CONNECTIONS).is_some());
    }

    fn valid_event() -> StatusEvent {
        StatusEvent {
            version: 1,
            app_id: "app".into(),
            pane_id: 4,
            pane_generation: "pane-run".into(),
            reporter: "codex".into(),
            reporter_generation: "session-1".into(),
            sequence: 2,
            session_id: Some("session-1".into()),
            turn_id: Some("turn-2".into()),
            event: "working".into(),
            message: None,
            approval_id: None,
            agent_id: None,
            parent: None,
        }
    }

    #[test]
    fn validates_version_identity_and_lifecycle_event() {
        assert!(valid(&valid_event()));
        let mut event = valid_event();
        event.version = 2;
        assert!(!valid(&event));
        let mut event = valid_event();
        event.event = "finished-ish".into();
        assert!(!valid(&event));
        let mut event = valid_event();
        event.sequence = 0;
        assert!(!valid(&event));
        let mut event = valid_event();
        event.turn_id = Some("bad\nturn".into());
        assert!(!valid(&event));
    }

    #[test]
    fn subagent_fields_are_optional_on_the_wire() {
        // Older reporters omit them entirely.
        let old = r#"{"version":1,"app_id":"a","pane_id":1,"pane_generation":"g",
            "reporter":"claude","reporter_generation":"r","sequence":3,
            "session_id":null,"turn_id":null,"event":"working","message":null,
            "approval_id":null}"#;
        let event: StatusEvent = serde_json::from_str(old).unwrap();
        assert!(event.agent_id.is_none() && event.parent.is_none());

        let mut event = valid_event();
        event.agent_id = Some("child".into());
        event.parent = Some("t1".into());
        let round: StatusEvent =
            serde_json::from_str(&serde_json::to_string(&event).unwrap()).unwrap();
        assert_eq!(round.agent_id.as_deref(), Some("child"));
        assert_eq!(round.parent.as_deref(), Some("t1"));
    }
}
