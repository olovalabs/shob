use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    fs::{self, File},
    io::{self, BufReader, Read, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use async_process::{Child, ChildStdin, ChildStdout, Command};
use smol::{
    Timer, future,
    io::{AsyncReadExt, AsyncWriteExt},
};

pub const MAX_PCM_BYTES: usize = 320_000;
const MAX_TEXT_BYTES: usize = 64 * 1024;
const ERROR: u32 = 1 << 31;
const MIB: u64 = 1024 * 1024;

pub fn install_runtime() -> Result<PathBuf> {
    #[cfg(target_arch = "x86_64")]
    let (arch, size, checksum) = (
        "x86_64",
        22_561_707,
        "4b58e80c63d7f2b531b4e844b94c0703593f48a5be6afd829389cdda14a13edf",
    );
    #[cfg(target_arch = "aarch64")]
    let (arch, size, checksum) = (
        "aarch64",
        18_137_415,
        "3671d8a07e256642d6bb38cc05ad8bbe88c76f814aeb704d1f8b57c61010db02",
    );

    let root = crate::paths::data_dir().join("speech-runtime");
    let unpacked = format!("transcribe-native-linux-{arch}-cpu-vulkan");
    let install = root.join(format!("transcribe-0.4.1-{arch}-{checksum}"));
    let library = install.join("libtranscribe.so");
    if library.is_file() {
        return Ok(library);
    }
    fs::create_dir_all(&root)?;
    let staging = tempfile::tempdir_in(&root)?;
    let archive = staging.path().join("runtime.tgz");
    let url = format!(
        "https://github.com/handy-computer/transcribe.cpp/releases/download/v0.4.1/transcribe-native-0.4.1-linux-{arch}-cpu-vulkan.tar.gz"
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
        extracted.join("libtranscribe.so").is_file(),
        "Missing GGUF runtime library"
    );
    if let Err(error) = fs::rename(extracted, &install) {
        if !library.is_file() {
            return Err(error).context("Install GGUF runtime");
        }
    }
    Ok(library)
}

pub fn memory_budget(model_size: u64) -> Result<u64> {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    let available = system.available_memory();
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
        let mut process = Command::new(std::env::current_exe()?)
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

#[repr(C)]
struct LoadParams {
    size: u64,
    backend: c_int,
    device: *mut c_void,
    no_mmap: bool,
}

#[repr(C)]
struct SessionParams {
    size: u64,
    threads: c_int,
    kv_type: c_int,
    n_ctx: i32,
}

struct Session {
    raw: *mut c_void,
    close: unsafe extern "C" fn(*mut c_void),
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: The pointer is owned by this session, and its library outlives it.
        unsafe { (self.close)(self.raw) };
    }
}

pub fn worker_main(library: &Path, model: &Path, budget: u64) -> Result<()> {
    let mut output = io::BufWriter::new(io::stdout().lock());
    if let Err(error) = serve(library, model, budget, &mut output) {
        respond(&mut output, &error.to_string(), true)?;
    }
    Ok(())
}

fn serve(library: &Path, model: &Path, budget: u64, output: &mut impl Write) -> Result<()> {
    let limits = libc::rlimit {
        rlim_cur: budget,
        rlim_max: budget,
    };
    // SAFETY: setrlimit reads an initialized rlimit in this isolated worker only.
    if unsafe { libc::setrlimit(libc::RLIMIT_AS, &limits) } != 0 {
        return Err(io::Error::last_os_error()).context("Set voice worker memory limit");
    }
    let model = CString::new(model.as_os_str().as_bytes())?;
    // SAFETY: The parent installs a pinned transcribe.cpp v0.4.1 bundle. These signatures match that release.
    let lib = unsafe { libloading::Library::new(library) }
        .context("Open the local GGUF speech engine")?;
    unsafe {
        let init =
            lib.get::<unsafe extern "C" fn() -> c_int>(b"transcribe_init_backends_default")?;
        let status = init();
        ensure!(
            status == 0,
            "Could not initialize the local speech backend (engine status {status})"
        );
        let load_init =
            lib.get::<unsafe extern "C" fn(*mut LoadParams)>(b"transcribe_model_load_params_init")?;
        let session_init =
            lib.get::<unsafe extern "C" fn(*mut SessionParams)>(b"transcribe_session_params_init")?;
        let open = lib.get::<unsafe extern "C" fn(
            *const c_char,
            *const LoadParams,
            *const SessionParams,
            *mut *mut c_void,
        ) -> c_int>(b"transcribe_open")?;
        let close = *lib.get::<unsafe extern "C" fn(*mut c_void)>(b"transcribe_close")?;
        let run = lib.get::<unsafe extern "C" fn(
            *mut c_void,
            *const f32,
            c_int,
            *const c_void,
        ) -> c_int>(b"transcribe_run")?;
        let text = lib
            .get::<unsafe extern "C" fn(*const c_void) -> *const c_char>(b"transcribe_full_text")?;
        let mut load = std::mem::MaybeUninit::uninit();
        load_init(load.as_mut_ptr());
        let mut load = load.assume_init();
        load.backend = 1; // TRANSCRIBE_BACKEND_CPU
        let mut config = std::mem::MaybeUninit::uninit();
        session_init(config.as_mut_ptr());
        let mut config = config.assume_init();
        config.threads = 2;
        let mut raw = std::ptr::null_mut();
        let status = open(model.as_ptr(), &load, &config, &mut raw);
        ensure!(
            status == 0 && !raw.is_null(),
            "Could not load this GGUF model (engine status {status})"
        );
        let session = Session { raw, close };
        respond(output, "", false)?;
        let mut input = BufReader::new(io::stdin().lock());
        let mut pcm = Vec::with_capacity(MAX_PCM_BYTES);
        let mut samples = Vec::with_capacity(MAX_PCM_BYTES / 2);
        loop {
            let mut header = [0; 4];
            match input.read_exact(&mut header) {
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                result => result?,
            }
            let length = u32::from_le_bytes(header) as usize;
            ensure!(
                length > 0 && length <= MAX_PCM_BYTES && length.is_multiple_of(2),
                "Invalid dictation audio packet"
            );
            pcm.resize(length, 0);
            input.read_exact(&mut pcm)?;
            samples.clear();
            samples.extend(
                pcm.as_slice()
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&s| f32::from(i16::from_le_bytes(s)) / 32768.0),
            );
            let status = run(
                session.raw,
                samples.as_ptr(),
                samples.len() as c_int,
                std::ptr::null(),
            );
            if status == 21 {
                // TRANSCRIBE_ERR_INPUT_TOO_SHORT can occur with an early preview.
                respond(output, "", false)?;
                continue;
            }
            ensure!(
                matches!(status, 0 | 18 | 19),
                "Voice model could not transcribe this audio (engine status {status})"
            );
            let ptr = text(session.raw);
            let result = if ptr.is_null() {
                "".into()
            } else {
                CStr::from_ptr(ptr).to_string_lossy()
            };
            respond(output, result.trim(), false)?;
        }
    }
}

fn respond(output: &mut impl Write, text: &str, error: bool) -> Result<()> {
    ensure!(
        text.len() <= MAX_TEXT_BYTES,
        "Voice engine output exceeds its limit"
    );
    let header = text.len() as u32 | if error { ERROR } else { 0 };
    output.write_all(&header.to_le_bytes())?;
    output.write_all(text.as_bytes())?;
    output.flush()?;
    Ok(())
}
