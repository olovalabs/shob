pub const MAX_PCM_BYTES: usize = 320_000;
pub(super) const MAX_TEXT_BYTES: usize = 64 * 1024;
pub(super) const ERROR: u32 = 1 << 31;

#[cfg(not(all(windows, target_arch = "aarch64")))]
pub use native::worker_main;

#[cfg(not(all(windows, target_arch = "aarch64")))]
mod native {
    use std::{
        ffi::{CStr, CString, c_char, c_int, c_void},
        io::{self, BufReader, Read, Write},
        mem::MaybeUninit,
        path::Path,
    };

    #[cfg(unix)]
    use std::os::unix::ffi::OsStrExt;

    use anyhow::{Context as _, Result, ensure};

    use super::{ERROR, MAX_PCM_BYTES, MAX_TEXT_BYTES};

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

    #[cfg(target_os = "macos")]
    fn address_limit(budget: u64) -> Result<u64> {
        let mut info = MaybeUninit::<libc::proc_taskinfo>::uninit();
        let len = std::mem::size_of::<libc::proc_taskinfo>() as c_int;
        // SAFETY: proc_pidinfo writes at most len bytes into the provided buffer.
        let read = unsafe {
            libc::proc_pidinfo(
                libc::getpid(),
                libc::PROC_PIDTASKINFO,
                0,
                info.as_mut_ptr().cast(),
                len,
            )
        };
        ensure!(read == len, "Measure voice worker address space");
        // Include the already-mapped dyld shared cache in the address space cap.
        Ok(budget.saturating_add(unsafe { info.assume_init() }.pti_virtual_size))
    }

    #[cfg(unix)]
    fn limit_memory(budget: u64) -> Result<()> {
        #[cfg(target_os = "macos")]
        let budget = address_limit(budget)?;
        let limits = libc::rlimit {
            rlim_cur: budget,
            rlim_max: budget,
        };
        // SAFETY: setrlimit reads an initialized rlimit in this isolated worker only.
        if unsafe { libc::setrlimit(libc::RLIMIT_AS, &limits) } != 0 {
            return Err(io::Error::last_os_error()).context("Set voice worker memory limit");
        }
        Ok(())
    }

    #[cfg(windows)]
    fn limit_memory(budget: u64) -> Result<()> {
        use std::os::windows::io::{FromRawHandle as _, OwnedHandle};

        use windows_sys::Win32::System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject,
            },
            Threading::GetCurrentProcess,
        };

        // SAFETY: This Windows info struct contains only integer fields.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        limits.ProcessMemoryLimit = budget.try_into()?;
        // SAFETY: Null arguments request a new unnamed, non-inheritable job handle.
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error()).context("Create voice worker memory limit");
        }
        // SAFETY: raw is a valid, owned job handle returned by CreateJobObjectW.
        let _job = unsafe { OwnedHandle::from_raw_handle(raw) };
        // The job persists as long as the worker belongs to it, even after _job closes.
        // SAFETY: The job handle and info buffer are valid for both calls.
        if unsafe {
            SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
                || AssignProcessToJobObject(raw, GetCurrentProcess()) == 0
        } {
            return Err(io::Error::last_os_error()).context("Set voice worker memory limit");
        }
        Ok(())
    }

    #[cfg(windows)]
    fn set_library_search_path(library: &Path) -> Result<()> {
        use std::os::windows::ffi::OsStrExt as _;

        use windows_sys::Win32::System::LibraryLoader::{
            AddDllDirectory, LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_LIBRARY_SEARCH_USER_DIRS,
            SetDefaultDllDirectories,
        };

        let directory = library
            .parent()
            .context("Missing speech engine directory")?;
        let wide: Vec<u16> = directory
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: This worker owns its process-wide search path; wide is NUL-terminated.
        if unsafe {
            SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_USER_DIRS)
                == 0
                || AddDllDirectory(wide.as_ptr()).is_null()
        } {
            return Err(io::Error::last_os_error()).context("Set voice worker DLL search path");
        }
        Ok(())
    }

    pub fn worker_main(library: &Path, model: &Path, budget: u64) -> Result<()> {
        let mut output = io::BufWriter::new(io::stdout().lock());
        if let Err(error) = serve(library, model, budget, &mut output) {
            respond(&mut output, &format!("{error:#}"), true)?;
        }
        Ok(())
    }

    fn serve(library: &Path, model: &Path, budget: u64, output: &mut impl Write) -> Result<()> {
        limit_memory(budget)?;
        #[cfg(unix)]
        let model = CString::new(model.as_os_str().as_bytes())?;
        #[cfg(windows)]
        let model = CString::new(model.to_str().context("Speech model path is not UTF-8")?)?;
        #[cfg(windows)]
        let absolute = std::path::absolute(library)?;
        #[cfg(windows)]
        let library = {
            set_library_search_path(&absolute)?;
            absolute.as_path()
        };
        // SAFETY: The parent installs a pinned transcribe.cpp v0.4.1 bundle. These signatures match that release.
        let lib = unsafe { libloading::Library::new(library) };
        #[cfg(windows)]
        let lib = lib.context(
            "Open the local GGUF speech engine. Install the Microsoft Visual C++ x64 Redistributable if it is missing",
        )?;
        #[cfg(unix)]
        let lib = lib.context("Open the local GGUF speech engine")?;
        unsafe {
            let init =
                lib.get::<unsafe extern "C" fn() -> c_int>(b"transcribe_init_backends_default")?;
            let status = init();
            ensure!(
                status == 0,
                "Could not initialize the local speech backend (engine status {status})"
            );
            let load_init = lib.get::<unsafe extern "C" fn(*mut LoadParams)>(
                b"transcribe_model_load_params_init",
            )?;
            let session_init = lib.get::<unsafe extern "C" fn(*mut SessionParams)>(
                b"transcribe_session_params_init",
            )?;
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
            let text = lib.get::<unsafe extern "C" fn(*const c_void) -> *const c_char>(
                b"transcribe_full_text",
            )?;
            let mut load = MaybeUninit::uninit();
            load_init(load.as_mut_ptr());
            let mut load = load.assume_init();
            load.backend = 1; // TRANSCRIBE_BACKEND_CPU
            let mut config = MaybeUninit::uninit();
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
}
