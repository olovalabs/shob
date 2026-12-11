use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use async_process::Child;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use smol::{
    Timer, future,
    io::{AsyncReadExt, AsyncWriteExt},
};

use super::protocol::{MAX_BYTES, READY};
use crate::speech_models::{self, DownloadProgress};

const DIGEST: Option<&str> = option_env!("SHOB_CLEANUP_DIGEST");
pub(super) const AVAILABLE: bool = DIGEST.is_some();
const FILENAME: &str = if cfg!(windows) {
    "cleanup.exe"
} else {
    "cleanup"
};
static WORKER: Mutex<Option<Worker>> = Mutex::new(None);

pub(super) fn size() -> Option<u64> {
    option_env!("SHOB_CLEANUP_BYTES")?.parse().ok()
}

pub(super) fn present(folder: &Path) -> bool {
    let Some(size) = size() else { return false };
    let Ok(meta) = fs::symlink_metadata(folder.join(FILENAME)) else {
        return false;
    };
    if !meta.is_file() || meta.len() != size {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o100 == 0 {
            return false;
        }
    }
    true
}

pub(super) fn verified(folder: &Path) -> bool {
    if !present(folder) {
        return false;
    }
    let Some(size) = size() else { return false };
    let Ok(file) = File::open(folder.join(FILENAME)) else {
        return false;
    };
    let mut hash = Sha256::new();
    io::copy(&mut file.take(size + 1), &mut hash).is_ok_and(|len| len == size)
        && DIGEST.is_some_and(|expected| format!("{:x}", hash.finalize()) == expected)
}

pub(super) fn stage(root: &Path, progress: &DownloadProgress) -> Result<tempfile::NamedTempFile> {
    let size = size().context("Build Shob with SHOB_CLEANUP_WORKER to install local cleanup")?;
    let digest = DIGEST.context("Missing cleanup engine checksum")?;
    let mut staged = tempfile::NamedTempFile::new_in(root)?;
    if let Some(path) = option_env!("SHOB_LOCAL_CLEANUP_PATH") {
        let source = File::open(path).context("Open locally built cleanup engine")?;
        speech_models::copy_verified(source, staged.as_file_mut(), size, digest, progress)?;
    } else {
        let target = option_env!("SHOB_CLEANUP_TARGET").context("Missing cleanup target")?;
        let version = env!("CARGO_PKG_VERSION");
        let url = format!(
            "https://github.com/olovalabs/shob/releases/download/v{version}/shob-{target}.cleanup.gz"
        );
        let response = speech_models::download_response(&url).context("Download cleanup engine")?;
        let source = flate2::read::GzDecoder::new(response.take(size + 1024 * 1024));
        speech_models::copy_verified(source, staged.as_file_mut(), size, digest, progress)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    staged.as_file().sync_all()?;
    Ok(staged)
}

pub(super) fn install(staged: tempfile::NamedTempFile, folder: &Path) -> Result<()> {
    let mut cached = WORKER.lock();
    stop(&mut cached, folder);
    staged
        .persist(folder.join(FILENAME))
        .context("Install cleanup engine")?;
    Ok(())
}

pub(super) fn remove(folder: &Path) -> Result<()> {
    let mut cached = WORKER.lock();
    stop(&mut cached, folder);
    match fs::remove_file(folder.join(FILENAME)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result.context("Remove cleanup engine"),
    }
}

fn stop(cached: &mut Option<Worker>, folder: &Path) {
    if cached
        .as_ref()
        .is_some_and(|worker| worker.folder == folder)
    {
        let mut worker = cached.take().unwrap();
        // Windows will not replace an executable until its process has exited.
        let _ = worker.child.kill();
        let _ = smol::block_on(worker.child.status());
    }
}

struct Worker {
    folder: PathBuf,
    child: Child,
}

impl Worker {
    fn start(folder: &Path, deadline: Instant) -> Result<Self> {
        ensure!(
            super::installed_folder(folder) && verified(folder),
            "Cleanup engine not installed"
        );
        ensure!(Instant::now() < deadline, "Cleanup deadline expired");
        let command = Command::new(folder.join(FILENAME));
        #[cfg(windows)]
        let command = {
            use std::os::windows::process::CommandExt;
            let mut command = command;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
            command
        };
        let mut child = async_process::Command::from(command)
            .arg(folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut ready = [0; 4];
        let stdout = child.stdout.as_mut().context("Missing cleanup output")?;
        smol::block_on(future::race(stdout.read_exact(&mut ready), async {
            Timer::at(deadline).await;
            Err(io::ErrorKind::TimedOut.into())
        }))?;
        ensure!(ready == READY, "Incompatible cleanup engine");
        Ok(Self {
            folder: folder.to_owned(),
            child,
        })
    }

    async fn request(&mut self, parakeet: bool, text: &str) -> Result<Option<String>> {
        let input = self.child.stdin.as_mut().context("Missing cleanup input")?;
        let output = self
            .child
            .stdout
            .as_mut()
            .context("Missing cleanup output")?;
        let mut header = [0; 5];
        header[0] = u8::from(parakeet);
        header[1..].copy_from_slice(&(text.len() as u32).to_le_bytes());
        input.write_all(&header).await?;
        input.write_all(text.as_bytes()).await?;
        input.flush().await?;
        let mut length = [0; 4];
        output.read_exact(&mut length).await?;
        let length = u32::from_le_bytes(length) as usize;
        ensure!(length <= MAX_BYTES, "Oversized cleanup response");
        if length == 0 {
            return Ok(None);
        }
        let mut bytes = vec![0; length];
        output.read_exact(&mut bytes).await?;
        Ok(Some(String::from_utf8(bytes)?))
    }
}

pub(super) fn warm(folder: &Path) {
    if let Some(mut cached) = WORKER.try_lock()
        && cached.as_ref().is_none_or(|worker| worker.folder != folder)
    {
        *cached = Worker::start(folder, Instant::now() + Duration::from_secs(30)).ok();
    }
}

pub(super) fn clean(
    folder: &Path,
    parakeet: bool,
    text: &str,
    deadline: Instant,
) -> Option<String> {
    if !(1..=MAX_BYTES).contains(&text.len()) || Instant::now() >= deadline {
        return None;
    }
    let mut cached = WORKER.try_lock_until(deadline)?;
    if cached.as_ref().is_none_or(|worker| worker.folder != folder) {
        *cached = Some(Worker::start(folder, deadline).ok()?);
    }
    let worker = cached.as_mut()?;
    let result = smol::block_on(future::race(worker.request(parakeet, text), async {
        Timer::at(deadline).await;
        anyhow::bail!("Cleanup deadline expired")
    }));
    // Never read a late response as the next dictation's transcript.
    if result.is_err() {
        *cached = None;
    }
    result.ok().flatten()
}
