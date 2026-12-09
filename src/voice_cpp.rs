use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::{Command as StdCommand, Stdio},
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use async_process::{Child, ChildStdin, ChildStdout, Command};
use smol::{
    Timer, future,
    io::{AsyncReadExt, AsyncWriteExt},
};

mod worker;

pub use worker::MAX_PCM_BYTES;
#[cfg(not(all(windows, target_arch = "aarch64")))]
pub use worker::worker_main;
use worker::{ERROR, MAX_TEXT_BYTES};

const MIB: u64 = 1024 * 1024;

pub fn install_runtime() -> Result<PathBuf> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let (flavor, size, checksum) = (
        "linux-x86_64-cpu-vulkan",
        22_561_707,
        "4b58e80c63d7f2b531b4e844b94c0703593f48a5be6afd829389cdda14a13edf",
    );
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    let (flavor, size, checksum) = (
        "linux-aarch64-cpu-vulkan",
        18_137_415,
        "3671d8a07e256642d6bb38cc05ad8bbe88c76f814aeb704d1f8b57c61010db02",
    );
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    let (flavor, size, checksum) = (
        "macos-x86_64-cpu",
        1_619_231,
        "513a3976a2f0ebc0666c9670551e96c226e39ed14090a51f2efa0874f41258d8",
    );
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let (flavor, size, checksum) = (
        "macos-arm64-metal",
        2_491_746,
        "7369e36dc2a5fc5d52eee5766fa03ad22d3f533c8688bf1deccf3ffdc202ea24",
    );
    #[cfg(windows)]
    let (flavor, size, checksum) = (
        "windows-x86_64-cpu-vulkan",
        18_052_295,
        "272eb97795048ccb557c85bb9dd44c9e530e1c928443114c39816a8a5f76269d",
    );
    #[cfg(target_os = "linux")]
    let library_name = "libtranscribe.so";
    #[cfg(target_os = "macos")]
    let library_name = "libtranscribe.dylib";
    #[cfg(windows)]
    let library_name = "transcribe.dll";

    let root = crate::paths::data_dir().join("speech-runtime");
    let unpacked = format!("transcribe-native-{flavor}");
    let key = if cfg!(target_os = "linux") {
        std::env::consts::ARCH
    } else {
        flavor
    };
    let install = root.join(format!("transcribe-0.4.1-{key}-{checksum}"));
    let library = install.join(library_name);
    if library.is_file() {
        return Ok(library);
    }
    fs::create_dir_all(&root)?;
    let staging = tempfile::tempdir_in(&root)?;
    let archive = staging.path().join("runtime.tgz");
    let url = format!(
        "https://github.com/handy-computer/transcribe.cpp/releases/download/v0.4.1/transcribe-native-0.4.1-{flavor}.tar.gz"
    );
    crate::speech_models::download_verified_asset(
        &url,
        &archive,
        size,
        checksum,
        &Default::default(),
    )
    .context("Download the local GGUF speech engine")?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(File::open(archive)?));
    let mut unpacked_size = 0u64;
    for (index, entry) in tar.entries()?.enumerate() {
        let mut entry = entry?;
        unpacked_size = unpacked_size.saturating_add(entry.size());
        let kind = entry.header().entry_type();
        ensure!(
            index < 128
                && unpacked_size <= 512 * MIB
                && (kind.is_file() || kind.is_dir())
                && entry.path()?.starts_with(&unpacked),
            "Unexpected GGUF runtime archive contents"
        );
        ensure!(
            entry.unpack_in(staging.path())?,
            "Unsafe GGUF runtime archive path"
        );
    }
    let extracted = staging.path().join(unpacked);
    ensure!(
        extracted.join(library_name).is_file(),
        "Missing GGUF runtime library"
    );
    if let Err(error) = fs::rename(extracted, &install)
        && !library.is_file()
    {
        return Err(error).context("Install GGUF runtime");
    }
    Ok(library)
}

pub fn memory_budget(model_size: u64) -> Result<u64> {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    let available = system.available_memory();
    #[cfg(target_os = "linux")]
    let available = system
        .cgroup_limits()
        .map_or(available, |limits| available.min(limits.free_memory));
    let budget = available.saturating_sub(512 * MIB);
    let minimum = model_size.saturating_add((model_size / 2).max(512 * MIB));
    ensure!(
        budget >= minimum,
        "Not enough available RAM for this voice model. Try a smaller model."
    );
    Ok(budget)
}

pub struct Worker {
    input: ChildStdin,
    output: ChildStdout,
    _process: Child,
}

impl Worker {
    pub async fn start(library: &Path, model: &Path, budget: u64) -> Result<Self> {
        #[cfg(all(windows, target_arch = "aarch64"))]
        let executable = smol::unblock(install_x64_worker).await?;
        #[cfg(not(all(windows, target_arch = "aarch64")))]
        let executable = std::env::current_exe()?;
        let command = StdCommand::new(executable);
        #[cfg(windows)]
        let command = {
            use std::os::windows::process::CommandExt as _;
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

            let mut command = command;
            command.creation_flags(CREATE_NO_WINDOW);
            command
        };
        let mut process = Command::from(command)
            .arg("--voice-worker")
            .arg(library)
            .arg(model)
            .arg(budget.to_string())
            .env("TRANSCRIBE_BACKENDS", "cpu")
            .env_remove("TRANSCRIBE_NO_MMAP")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("Start local GGUF speech engine")?;
        let mut worker = Self {
            input: process
                .stdin
                .take()
                .context("Missing speech worker input")?,
            output: process
                .stdout
                .take()
                .context("Missing speech worker output")?,
            _process: process,
        };
        future::race(worker.response(), async {
            Timer::after(Duration::from_secs(90)).await;
            bail!("Could not load the voice model in time. Try a smaller model.")
        })
        .await?;
        Ok(worker)
    }

    pub async fn transcribe(&mut self, bytes: &[u8]) -> Result<String> {
        ensure!(
            bytes.len() <= MAX_PCM_BYTES,
            "Dictation audio segment exceeds its limit"
        );
        future::race(
            async {
                self.input
                    .write_all(&(bytes.len() as u32).to_le_bytes())
                    .await?;
                self.input.write_all(bytes).await?;
                self.input.flush().await?;
                self.response().await
            },
            async {
                Timer::after(Duration::from_secs(30)).await;
                bail!("The voice model could not keep up. Try a smaller model.")
            },
        )
        .await
    }

    async fn response(&mut self) -> Result<String> {
        let mut header = [0; 4];
        self.output
            .read_exact(&mut header)
            .await
            .context("The local voice engine exited unexpectedly. Try a smaller voice model.")?;
        let header = u32::from_le_bytes(header);
        let length = (header & !ERROR) as usize;
        ensure!(
            length <= MAX_TEXT_BYTES,
            "Voice engine output exceeds its limit"
        );
        let mut text = vec![0; length];
        self.output.read_exact(&mut text).await?;
        let text = String::from_utf8(text)?;
        ensure!(header & ERROR == 0, "{text}");
        Ok(text)
    }
}

#[cfg(all(windows, target_arch = "aarch64"))]
fn install_x64_worker() -> Result<PathBuf> {
    use std::{
        io::{Read as _, Write as _},
        sync::LazyLock,
    };

    use sha2::{Digest as _, Sha256};

    const IMAGE: &[u8] = include_bytes!(env!("SHOB_VOICE_WORKER_X64"));
    static FILENAME: LazyLock<String> =
        LazyLock::new(|| format!("voice-worker-x64-{:x}.exe", Sha256::digest(IMAGE)));

    let root = crate::paths::data_dir().join("speech-runtime");
    let path = root.join(FILENAME.as_str());
    let matches_image = || -> std::io::Result<bool> {
        if !fs::symlink_metadata(&path)
            .is_ok_and(|meta| meta.is_file() && meta.len() == IMAGE.len() as u64)
        {
            return Ok(false);
        }
        let mut file = File::open(&path)?;
        let mut buffer = [0; 8 * 1024];
        for chunk in IMAGE.chunks(buffer.len()) {
            let read = &mut buffer[..chunk.len()];
            file.read_exact(read)?;
            if read != chunk {
                return Ok(false);
            }
        }
        Ok(true)
    };
    if !matches_image()? {
        let mut staging = tempfile::NamedTempFile::new_in(root)?;
        staging.write_all(IMAGE)?;
        if let Err(error) = staging.persist(&path)
            && !matches_image()?
        {
            return Err(error).context("Install x64 voice worker");
        }
    }
    Ok(path)
}
