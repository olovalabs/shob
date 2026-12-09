use anyhow::{Context as _, Result, bail, ensure};
use async_process::Command;
use mach2::kern_return::{KERN_SUCCESS, kern_return_t};
use mach2::mach_port::{
    mach_port_allocate, mach_port_deallocate, mach_port_insert_right, mach_port_mod_refs,
};
use mach2::message::{
    MACH_MSG_MASK, MACH_MSG_PORT_DESCRIPTOR, MACH_MSG_SUCCESS, MACH_MSG_TRAILER_FORMAT_0,
    MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MAKE_SEND, MACH_MSG_TYPE_MOVE_SEND,
    MACH_MSGH_BITS_COMPLEX, MACH_RCV_BODY_ERROR, MACH_RCV_HEADER_ERROR, MACH_RCV_MSG,
    MACH_RCV_TOO_LARGE, MACH_RCV_TRAILER_AUDIT, MACH_SEND_MSG, MACH_SEND_TIMEOUT, audit_token_t,
    mach_msg, mach_msg_audit_trailer_t, mach_msg_body_t, mach_msg_destroy, mach_msg_header_t,
    mach_msg_port_descriptor_t,
};
use mach2::port::{MACH_PORT_DEAD, MACH_PORT_NULL, MACH_PORT_RIGHT_RECEIVE, mach_port_t};
use mach2::task_special_ports::task_get_bootstrap_port;
use mach2::traps::mach_task_self;
use smol::channel::Receiver;
use std::ffi::{CString, OsString, c_char, c_void};
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{BufReader, Read as _, Write as _};
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _, symlink};
use std::path::{Component, Path, PathBuf};
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use super::{
    Artifact, LatestFrames, MAX_ENTRIES, MAX_EXTRACTED, MAX_FRAME_SIDE, Outbound, frame_len,
};

#[cfg(target_arch = "aarch64")]
pub(super) const ARTIFACT: Artifact = Artifact {
    sha: "4c1b56023a78fc343920c1917a5af4589a201fe2e6083d16918b626c85404f1a",
    size: 129_843_665,
    filename: "OpenCode-Browser-Engine-156.0.26.40-macos-arm64.zip",
};
#[cfg(target_arch = "x86_64")]
pub(super) const ARTIFACT: Artifact = Artifact {
    sha: "2749970008bf0c3189468bdcb41e3cb0ca5381439c577b74e54f27bcd317f311",
    size: 146_814_058,
    filename: "OpenCode-Browser-Engine-156.0.26.40-macos-x64.zip",
};

pub(super) const BUNDLE: &str = "OpenCode Browser Engine.app";
const EXECUTABLE: &str = "Contents/MacOS/opencode-browser-engine";
const FRAMEWORKS: &str = "Contents/Frameworks";
const FRAMEWORK: &str = "Chromium Embedded Framework";
const FRAME_MESSAGE_ID: i32 = 0x4345_4632;
const RECEIVE_AUDIT_TRAILER: i32 = (MACH_RCV_TRAILER_AUDIT << 24) as i32;
const IOSURFACE_READ_ONLY: u32 = 1;
const MAX_SURFACE_BYTES: usize = MAX_FRAME_SIDE as usize * MAX_FRAME_SIDE as usize * 4;

unsafe extern "C" {
    fn bootstrap_register2(
        bootstrap: mach_port_t,
        service: *const c_char,
        port: mach_port_t,
        flags: u64,
    ) -> kern_return_t;
}

#[link(name = "bsm")]
unsafe extern "C" {
    fn audit_token_to_pid(token: audit_token_t) -> libc::pid_t;
}

#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {
    fn IOSurfaceLookupFromMachPort(port: mach_port_t) -> *mut c_void;
    fn IOSurfaceGetWidth(surface: *const c_void) -> usize;
    fn IOSurfaceGetHeight(surface: *const c_void) -> usize;
    fn IOSurfaceGetPlaneCount(surface: *const c_void) -> usize;
    fn IOSurfaceGetPixelFormat(surface: *const c_void) -> u32;
    fn IOSurfaceGetBytesPerElement(surface: *const c_void) -> usize;
    fn IOSurfaceGetBytesPerRow(surface: *const c_void) -> usize;
    fn IOSurfaceGetAllocSize(surface: *const c_void) -> usize;
    fn IOSurfaceGetBaseAddress(surface: *const c_void) -> *mut u8;
    fn IOSurfaceLock(surface: *const c_void, options: u32, seed: *mut u32) -> kern_return_t;
    fn IOSurfaceUnlock(surface: *const c_void, options: u32, seed: *mut u32) -> kern_return_t;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(object: *const c_void);
}

#[repr(C)]
#[derive(Default)]
struct FrameMessage {
    header: mach_msg_header_t,
    body: mach_msg_body_t,
    surface: mach_msg_port_descriptor_t,
    tab_id: u64,
    _frame_id: u64,
    width: u32,
    height: u32,
}

const _: () = assert!(size_of::<FrameMessage>() == 64);

#[repr(C)]
#[derive(Default)]
struct ReceiveBuffer {
    frame: FrameMessage,
    trailer: mach_msg_audit_trailer_t,
}

struct SendRight(mach_port_t);

impl Drop for SendRight {
    fn drop(&mut self) {
        unsafe { mach_port_deallocate(mach_task_self(), self.0) };
    }
}

struct ReceiveRight(mach_port_t);

impl Drop for ReceiveRight {
    fn drop(&mut self) {
        // launchd removes the dynamic registration when the receive right dies.
        unsafe { mach_port_mod_refs(mach_task_self(), self.0, MACH_PORT_RIGHT_RECEIVE, -1) };
    }
}

pub(super) struct FrameReceiver {
    service: String,
    wake: SendRight,
    stop: Arc<AtomicBool>,
}

impl FrameReceiver {
    pub(super) fn start(engine_pid: u32, frames: Arc<LatestFrames>) -> Result<Self> {
        let mut nonce = 0_u128;
        unsafe { libc::arc4random_buf((&raw mut nonce).cast(), size_of::<u128>()) };
        let service = format!("shob.browser.{}.{nonce:032x}", std::process::id());
        let name = CString::new(service.as_str())?;
        let mut port = MACH_PORT_NULL;
        let task = unsafe { mach_task_self() };
        mach_status(
            unsafe { mach_port_allocate(task, MACH_PORT_RIGHT_RECEIVE, &mut port) },
            "allocating browser Mach port",
        )?;
        let receive = ReceiveRight(port);
        mach_status(
            unsafe { mach_port_insert_right(task, port, port, MACH_MSG_TYPE_MAKE_SEND) },
            "creating browser Mach send right",
        )?;
        let wake = SendRight(port);
        let mut bootstrap = MACH_PORT_NULL;
        mach_status(
            unsafe { task_get_bootstrap_port(task, &mut bootstrap) },
            "getting browser Mach bootstrap port",
        )?;
        let bootstrap = SendRight(bootstrap);
        mach_status(
            unsafe { bootstrap_register2(bootstrap.0, name.as_ptr(), port, 0) },
            "registering browser Mach service",
        )?;

        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        thread::Builder::new()
            .name("shob-browser-mach".into())
            .spawn(move || receive.run(engine_pid, &frames, &worker_stop))
            .context("starting browser Mach receiver")?;
        Ok(Self {
            service,
            wake,
            stop,
        })
    }

    pub(super) fn service(&self) -> &str {
        &self.service
    }
}

impl Drop for FrameReceiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let size = size_of::<mach_msg_header_t>() as u32;
        let mut message = mach_msg_header_t {
            msgh_bits: MACH_MSG_TYPE_COPY_SEND,
            msgh_size: size,
            msgh_remote_port: self.wake.0,
            ..Default::default()
        };
        // If the queue is full, an existing message already wakes the worker.
        unsafe {
            mach_msg(
                &mut message,
                MACH_SEND_MSG | MACH_SEND_TIMEOUT,
                size,
                0,
                MACH_PORT_NULL,
                0,
                MACH_PORT_NULL,
            );
        }
    }
}

impl ReceiveRight {
    fn run(self, engine_pid: u32, frames: &LatestFrames, stop: &AtomicBool) {
        while !stop.load(Ordering::Acquire) {
            let mut buffer = ReceiveBuffer::default();
            let message = &raw mut buffer;
            let status = unsafe {
                mach_msg(
                    message.cast(),
                    MACH_RCV_MSG | RECEIVE_AUDIT_TRAILER,
                    0,
                    size_of::<ReceiveBuffer>() as u32,
                    self.0,
                    0,
                    MACH_PORT_NULL,
                )
            };
            match status & !MACH_MSG_MASK {
                MACH_MSG_SUCCESS => {
                    let frame = unsafe { (*message).take_frame(engine_pid) };
                    unsafe { mach_msg_destroy(message.cast()) };
                    if let Some((tab_id, surface)) = frame
                        && !stop.load(Ordering::Acquire)
                    {
                        frames.replace_surface(tab_id, surface);
                    }
                }
                MACH_RCV_BODY_ERROR => unsafe { mach_msg_destroy(message.cast()) },
                MACH_RCV_HEADER_ERROR | MACH_RCV_TOO_LARGE => {}
                _ => {
                    eprintln!("browser Mach receiver failed: {status:#x}");
                    break;
                }
            }
        }
    }
}

impl ReceiveBuffer {
    fn take_frame(&mut self, engine_pid: u32) -> Option<(u64, Surface)> {
        let frame = &mut self.frame;
        if frame.header.msgh_id != FRAME_MESSAGE_ID
            || frame.header.msgh_size as usize != size_of::<FrameMessage>()
            || frame.header.msgh_bits & MACH_MSGH_BITS_COMPLEX == 0
            || frame.body.msgh_descriptor_count != 1
            || u32::from(frame.surface.type_) != MACH_MSG_PORT_DESCRIPTOR
            || u32::from(frame.surface.disposition) != MACH_MSG_TYPE_MOVE_SEND
            || matches!(frame.surface.name, MACH_PORT_NULL | MACH_PORT_DEAD)
            || self.trailer.msgh_trailer_type != MACH_MSG_TRAILER_FORMAT_0
            || self.trailer.msgh_trailer_size as usize != size_of::<mach_msg_audit_trailer_t>()
            || unsafe { audit_token_to_pid(self.trailer.msgh_audit) } as u32 != engine_pid
            || frame_len(frame.width, frame.height).is_err()
        {
            return None;
        }
        // Transfer the right out of the message before mach_msg_destroy releases its other rights.
        let port = SendRight(std::mem::replace(&mut frame.surface.name, MACH_PORT_NULL));
        Some((
            frame.tab_id,
            Surface {
                port,
                width: frame.width,
                height: frame.height,
            },
        ))
    }
}

fn mach_status(status: kern_return_t, operation: &str) -> Result<()> {
    ensure!(status == KERN_SUCCESS, "{operation} failed: {status:#x}");
    Ok(())
}

pub(super) struct Surface {
    // A live IOSurface Mach right keeps the backing storage retained and marked in use.
    port: SendRight,
    width: u32,
    height: u32,
}

impl Surface {
    pub(super) fn decode(self) -> Result<Arc<gpui::RenderImage>> {
        let len = frame_len(self.width, self.height)?;
        let raw = NonNull::new(unsafe { IOSurfaceLookupFromMachPort(self.port.0) })
            .context("looking up browser IOSurface")?;
        let surface = SurfaceRef(raw);
        let raw = raw.as_ptr();
        let width = self.width as usize;
        let height = self.height as usize;
        ensure!(
            unsafe {
                IOSurfaceGetWidth(raw) == width
                    && IOSurfaceGetHeight(raw) == height
                    && IOSurfaceGetPlaneCount(raw) == 0
                    && IOSurfaceGetBytesPerElement(raw) == 4
            },
            "invalid browser IOSurface dimensions or layout"
        );
        let format = unsafe { IOSurfaceGetPixelFormat(raw) }.to_be_bytes();
        ensure!(
            matches!(&format, b"BGRA" | b"RGBA"),
            "unsupported browser IOSurface pixel format"
        );
        let row = width * 4;
        let stride = unsafe { IOSurfaceGetBytesPerRow(raw) };
        let allocation = unsafe { IOSurfaceGetAllocSize(raw) };
        ensure!(
            stride >= row
                && allocation <= MAX_SURFACE_BYTES
                && stride
                    .checked_mul(height - 1)
                    .and_then(|offset| offset.checked_add(row))
                    .is_some_and(|span| span <= allocation),
            "invalid browser IOSurface stride or allocation size"
        );
        let lock = surface.read_lock()?;
        let base = NonNull::new(unsafe { IOSurfaceGetBaseAddress(raw) })
            .context("missing browser IOSurface base address")?;
        let mut pixels = Vec::<u8>::with_capacity(len);
        // The validated layout bounds every source row; the vector only exposes initialized bytes.
        unsafe {
            let output = pixels.as_mut_ptr();
            if stride == row {
                ptr::copy_nonoverlapping(base.as_ptr(), output, len);
            } else {
                for y in 0..height {
                    ptr::copy_nonoverlapping(
                        base.as_ptr().add(y * stride),
                        output.add(y * row),
                        row,
                    );
                }
            }
            pixels.set_len(len);
        }
        drop(lock);
        drop(surface);
        drop(self.port);
        if &format == b"RGBA" {
            for pixel in pixels.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
        }
        let pixels = image::RgbaImage::from_raw(self.width, self.height, pixels)
            .context("building browser IOSurface frame")?;
        Ok(Arc::new(gpui::RenderImage::new([image::Frame::new(
            pixels,
        )])))
    }
}

struct SurfaceRef(NonNull<c_void>);

impl SurfaceRef {
    fn read_lock(&self) -> Result<ReadLock<'_>> {
        mach_status(
            unsafe { IOSurfaceLock(self.0.as_ptr(), IOSURFACE_READ_ONLY, ptr::null_mut()) },
            "locking browser IOSurface",
        )?;
        Ok(ReadLock { surface: self })
    }
}

impl Drop for SurfaceRef {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0.as_ptr()) };
    }
}

struct ReadLock<'a> {
    surface: &'a SurfaceRef,
}

impl Drop for ReadLock<'_> {
    fn drop(&mut self) {
        unsafe {
            IOSurfaceUnlock(
                self.surface.0.as_ptr(),
                IOSURFACE_READ_ONLY,
                ptr::null_mut(),
            );
        }
    }
}

pub(super) fn check_bundle(bundle: &Path) -> Result<()> {
    ensure!(
        fs::symlink_metadata(bundle)?.is_dir(),
        "invalid browser engine bundle: {}",
        bundle.display()
    );
    let root = bundle.canonicalize()?;
    check_file(&root, Path::new("Contents/Info.plist"), false)?;
    check_file(&root, Path::new(EXECUTABLE), true)?;
    let frameworks = Path::new(FRAMEWORKS);
    let framework = frameworks.join(format!("{FRAMEWORK}.framework"));
    check_file(&root, &framework.join(FRAMEWORK), true)?;
    check_file(
        &root,
        &framework.join("Libraries/libcef_sandbox.dylib"),
        true,
    )?;
    for suffix in ["", " (Alerts)", " (GPU)", " (Plugin)", " (Renderer)"] {
        let name = format!("opencode-browser-engine Helper{suffix}");
        let helper = frameworks.join(format!("{name}.app/Contents"));
        check_file(&root, &helper.join("Info.plist"), false)?;
        check_file(&root, &helper.join("MacOS").join(name), true)?;
    }
    Ok(())
}

fn check_file(bundle: &Path, path: &Path, executable: bool) -> Result<()> {
    let path = bundle.join(path);
    let resolved = path
        .canonicalize()
        .with_context(|| format!("missing browser engine file {}", path.display()))?;
    let metadata = fs::metadata(&resolved)?;
    ensure!(
        resolved.starts_with(bundle)
            && metadata.is_file()
            && (!executable || metadata.permissions().mode() & 0o111 != 0),
        "invalid browser engine file: {}",
        path.display()
    );
    Ok(())
}

pub(super) fn command(bundle: &Path, profile: &Path, socket: &Path) -> Command {
    let mut command = Command::new(bundle.join(EXECUTABLE));
    // The signed helpers enable CEF's native Seatbelt sandbox; don't pass user switches or DYLD settings.
    command
        .env_clear()
        .env("OPENCODE_BROWSER_PROFILE", profile.join("chromium"))
        .env("TMPDIR", profile)
        .env("MallocNanoZone", "0")
        .current_dir(profile)
        .arg("--socket")
        .arg(socket)
        .args(["--lang", "en-US"]);
    if let Some(home) = std::env::var_os("HOME") {
        command.env("HOME", home);
    }
    command
}

pub(super) fn unpack(
    source: File,
    destination: &Path,
    commands: &Receiver<Outbound>,
) -> Result<()> {
    let mut archive = zip::ZipArchive::new(BufReader::new(source))?;
    ensure!(
        archive.len() <= MAX_ENTRIES,
        "browser engine archive has too many entries"
    );
    let mut remaining = MAX_EXTRACTED;
    let mut links = Vec::new();
    let mut buffer = [0; 64 * 1024];
    for index in 0..archive.len() {
        ensure!(!commands.is_closed(), "browser closed during installation");
        let mut entry = archive.by_index(index)?;
        let path = entry
            .enclosed_name()
            .context("unsafe browser archive path")?;
        let mut components = path.components();
        ensure!(
            components.next() == Some(Component::Normal(BUNDLE.as_ref()))
                && components.all(|component| matches!(component, Component::Normal(_))),
            "unsafe browser archive path: {}",
            path.display()
        );
        let size = entry.size();
        remaining = remaining
            .checked_sub(size)
            .context("browser engine archive is too large")?;
        let mode = entry.unix_mode().unwrap_or_default();
        let kind = mode & 0o170000;
        if kind == 0o040000 || (kind == 0 && entry.is_dir()) {
            ensure!(size == 0, "invalid browser archive directory entry");
            fs::create_dir_all(destination.join(path))?;
            continue;
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .context("missing browser archive parent")?;
        fs::create_dir_all(destination.join(parent))?;
        match kind {
            0 | 0o100000 => {
                let mut output = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(destination.join(path))?;
                let mut left = size;
                while left != 0 {
                    ensure!(!commands.is_closed(), "browser closed during installation");
                    let chunk = left.min(buffer.len() as u64) as usize;
                    entry.read_exact(&mut buffer[..chunk])?;
                    output.write_all(&buffer[..chunk])?;
                    left -= chunk as u64;
                }
                ensure!(
                    entry.read(&mut buffer[..1])? == 0,
                    "incorrect browser archive entry length"
                );
                output.set_permissions(Permissions::from_mode(0o644 | (mode & 0o111)))?;
            }
            0o120000 => {
                ensure!(
                    (1..=libc::PATH_MAX as u64).contains(&size),
                    "invalid browser archive symlink size"
                );
                let target_bytes = &mut buffer[..size as usize];
                entry.read_exact(target_bytes)?;
                let target = PathBuf::from(OsString::from_vec(target_bytes.to_vec()));
                ensure!(
                    entry.read(&mut buffer[..1])? == 0,
                    "incorrect browser archive symlink length"
                );
                check_link(parent, &target)?;
                links.push((destination.join(path), target));
            }
            _ => bail!("unsupported browser archive entry type"),
        }
    }
    // All output paths and link parents exist before exposing any symlink.
    for (path, target) in &links {
        ensure!(!commands.is_closed(), "browser closed during installation");
        symlink(target, path)?;
    }
    if !links.is_empty() {
        let root = destination.join(BUNDLE).canonicalize()?;
        for (path, _) in links {
            ensure!(
                path.canonicalize()?.starts_with(&root),
                "browser archive symlink escapes bundle: {}",
                path.display()
            );
        }
    }
    Ok(())
}

fn check_link(parent: &Path, target: &Path) -> Result<()> {
    let mut depth = parent.components().count();
    for component in target.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 1 => depth -= 1,
            _ => bail!(
                "unsafe browser archive symlink target: {}",
                target.display()
            ),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    #[test]
    fn zip_resolves_framework_symlinks_without_leaving_the_bundle() -> Result<()> {
        for escapes in [false, true] {
            let stage = tempfile::tempdir()?;
            fs::write(stage.path().join("outside"), b"outside")?;
            let options = SimpleFileOptions::default();
            let mut zip = ZipWriter::new(tempfile::tempfile()?);
            zip.add_symlink(
                format!("{BUNDLE}/Library"),
                "Versions/Current/Library",
                options,
            )?;
            zip.add_symlink(format!("{BUNDLE}/Versions/Current"), "A", options)?;
            zip.start_file(format!("{BUNDLE}/Versions/A/Library"), options)?;
            zip.write_all(b"framework")?;
            if escapes {
                zip.add_symlink(format!("{BUNDLE}/Versions/A/pivot"), "../..", options)?;
                zip.add_symlink(
                    format!("{BUNDLE}/Versions/A/escape"),
                    "pivot/../outside",
                    options,
                )?;
            }
            let (_commands, incoming) = smol::channel::bounded(1);
            let result = unpack(zip.finish()?, stage.path(), &incoming);
            if escapes {
                let Err(error) = result else {
                    panic!("archive accepted a symlink that escapes the bundle");
                };
                assert!(error.to_string().contains("symlink escapes bundle"));
            } else {
                result?;
                let library = stage.path().join(BUNDLE).join("Library");
                assert_eq!(
                    fs::read_link(&library)?,
                    Path::new("Versions/Current/Library")
                );
                assert_eq!(fs::read(library)?, b"framework");
            }
        }
        Ok(())
    }
}
