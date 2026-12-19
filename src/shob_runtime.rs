use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};

use sha2::{Digest, Sha256};

pub(crate) mod local_desktop;

struct Worker {
    archive: &'static [u8],
    release: &'static str,
    digest: &'static str,
    size: u64,
}

fn bundled_worker() -> io::Result<Worker> {
    #[cfg(shob_check_only)]
    {
        Err(io::Error::other(
            "SHOB_CHECK_ONLY excludes the desktop worker",
        ))
    }

    #[cfg(not(shob_check_only))]
    Ok(Worker {
        archive: include_bytes!(env!("SHOB_RUNTIME_ARCHIVE")),
        release: concat!(
            env!("SHOB_RUNTIME_VERSION"),
            "-",
            env!("SHOB_RUNTIME_DIGEST")
        ),
        digest: env!("SHOB_RUNTIME_DIGEST"),
        size: env!("SHOB_RUNTIME_BYTES").parse().unwrap(),
    })
}

const BINARY: &str = if cfg!(windows) {
    "shob-worker.exe"
} else {
    "shob-worker"
};
const LICENSE: &[u8] = include_bytes!("../assets/THIRD-PARTY-RUNTIME-LICENSE");

/// Blocking: verify the runtime before each launch, never on the GPUI thread.
pub(crate) fn command() -> Result<Command, String> {
    let cache = std::path::absolute(crate::paths::data_dir().join("cache/runtime"))
        .map_err(|e| format!("Locate Shob runtime cache: {e}"))?;
    let binary = install(&cache)
        .map_err(|e| format!("Prepare the Shob runtime in {}: {e}", cache.display()))?;
    let mut command = Command::new(binary);
    // An inherited Bun override must not turn the worker into a JS interpreter.
    command.env_remove("BUN_BE_BUN");
    command.env("SHOB_NATIVES_DIR", cache.join("natives"));
    Ok(command)
}

/// Provider discovery must not inherit project settings.
pub(crate) fn start_providers() -> Result<(async_process::Child, tempfile::TempDir), String> {
    let mut command = command()?;
    if let Some(dir) = std::env::var_os("SHOB_CODING_AGENT_DIR")
        .or_else(|| std::env::var_os("PI_CODING_AGENT_DIR"))
        .filter(|dir| !dir.is_empty())
    {
        let dir = std::path::absolute(dir).map_err(|error| error.to_string())?;
        command.env("SHOB_CODING_AGENT_DIR", dir);
    } else if cfg!(test) {
        return Err("Set SHOB_CODING_AGENT_DIR to a scratch directory for tests.".into());
    }
    start_isolated(command, "providers")
}

pub(super) fn start_isolated(
    mut command: Command,
    selector: &'static str,
) -> Result<(async_process::Child, tempfile::TempDir), String> {
    use std::process::Stdio;

    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir().map_err(|error| error.to_string())?;
    if selector == "local-desktop" {
        command
            .env("SHOB_CODING_AGENT_DIR", dir.path())
            .env("SHOB_OFFLINE", "1");
    }
    command.current_dir(dir.path()).arg(selector);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let child = async_process::Command::from(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("Cannot start Shob {selector}: {error}"))?;
    Ok((child, dir))
}

fn install(cache: &Path) -> io::Result<PathBuf> {
    let worker = bundled_worker()?;
    let mut dirs = fs::DirBuilder::new();
    let mut files = File::options();
    files.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        dirs.mode(0o700);
        files
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        files.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    dirs.recursive(true).create(cache)?;
    check_dir(cache)?;
    let lock = files
        .create(true)
        .truncate(false)
        .open(cache.join("install.lock"))?;
    check_private(&lock.metadata()?)?;
    lock.lock()?;

    let root = cache.join(worker.release);
    let binary = root.join("bin").join(BINARY);
    let size = worker.size;
    if verify(&root, size, worker.digest).is_ok() {
        return Ok(binary);
    }

    let staging = tempfile::tempdir_in(cache)?;
    let payload = staging.path().join("runtime");
    dirs.create(payload.join("bin"))?;
    files.create_new(true);
    files.open(payload.join("LICENSE"))?.write_all(LICENSE)?;
    {
        let mut file = files.open(payload.join("bin").join(BINARY))?;
        let decoder = zstd::Decoder::with_buffer(worker.archive)?;
        // Verify the bytes while writing instead of rereading the new executable.
        copy_verified(decoder, &mut file, size, worker.digest)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o700))?;
        }
    }
    let metadata = verify_layout(&payload, size)?;
    if let Err(error) = fs::rename(&root, staging.path().join("invalid"))
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(error);
    }
    fs::rename(payload, root)?;
    #[cfg(unix)]
    remember_verified(&metadata);
    #[cfg(not(unix))]
    let _ = metadata;
    Ok(binary)
}

// A failed digest or a truncated/oversized frame leaves the staged
// executable unpublished.
fn copy_verified(
    reader: impl Read,
    output: &mut impl Write,
    size: u64,
    expected_digest: &str,
) -> io::Result<()> {
    let mut reader = reader.take(size + 1);
    let mut hash = Sha256::new();
    let mut copied = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = match reader.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            other => other?,
        };
        if count == 0 {
            break;
        }
        let chunk = &buffer[..count];
        output.write_all(chunk)?;
        hash.update(chunk);
        copied += count as u64;
    }
    if copied != size || format!("{:x}", hash.finalize()) != expected_digest {
        return Err(io::Error::other("Shob runtime size or SHA-256 mismatch"));
    }
    Ok(())
}

fn check_private(metadata: &fs::Metadata) -> io::Result<()> {
    let invalid = || io::Error::other("Shob runtime cache must be private to this user");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o7077 != 0 {
            return Err(invalid());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid());
        }
    }
    if !metadata.is_dir() && !metadata.is_file() {
        return Err(invalid());
    }
    Ok(())
}

fn check_dir(path: &Path) -> io::Result<()> {
    let metadata = path.symlink_metadata()?;
    check_private(&metadata)?;
    if !metadata.is_dir() {
        return Err(io::Error::other("Expected a Shob runtime directory"));
    }
    Ok(())
}

fn check_file(path: &Path, size: u64) -> io::Result<fs::Metadata> {
    let metadata = path.symlink_metadata()?;
    check_private(&metadata)?;
    if !metadata.is_file() || metadata.len() != size {
        return Err(io::Error::other("Invalid Shob runtime file"));
    }
    Ok(metadata)
}

fn verify_layout(root: &Path, size: u64) -> io::Result<fs::Metadata> {
    let bin = root.join("bin");
    // Reject links before descent and extra files (notably DLLs next to the executable).
    for (dir, expected) in [(root, 2), (bin.as_path(), 1)] {
        check_dir(dir)?;
        for (index, entry) in fs::read_dir(dir)?.enumerate() {
            entry?;
            if index >= expected {
                return Err(io::Error::other(
                    "Unexpected Shob runtime installation entry",
                ));
            }
        }
    }
    let license = root.join("LICENSE");
    check_file(&license, LICENSE.len() as u64)?;
    if fs::read(license)? != LICENSE {
        return Err(io::Error::other("Invalid desktop runtime license"));
    }
    let metadata = check_file(&bin.join(BINARY), size)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o100 == 0 {
            return Err(io::Error::other("The Shob runtime is not executable"));
        }
    }
    Ok(metadata)
}

#[cfg(unix)]
type FileIdentity = (u64, u64, i64, i64);

#[cfg(unix)]
static VERIFIED: std::sync::Mutex<Option<FileIdentity>> = std::sync::Mutex::new(None);

// Unix changes ctime on writes, including those that restore the old mtime.
#[cfg(unix)]
fn identity(metadata: &fs::Metadata) -> FileIdentity {
    use std::os::unix::fs::MetadataExt;
    (
        metadata.dev(),
        metadata.ino(),
        metadata.ctime(),
        metadata.ctime_nsec(),
    )
}

#[cfg(unix)]
fn remember_verified(metadata: &fs::Metadata) {
    *VERIFIED.lock().unwrap() = Some(identity(metadata));
}

fn verify(root: &Path, size: u64, digest: &str) -> io::Result<()> {
    let _metadata = verify_layout(root, size)?;
    #[cfg(unix)]
    if *VERIFIED.lock().unwrap() == Some(identity(&_metadata)) {
        return Ok(());
    }
    let binary = root.join("bin").join(BINARY);
    let mut hash = Sha256::new();
    io::copy(&mut File::open(binary)?, &mut hash)?;
    if format!("{:x}", hash.finalize()) != digest {
        return Err(io::Error::other("Shob runtime SHA-256 mismatch"));
    }
    #[cfg(unix)]
    remember_verified(&_metadata);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extraction_checks_size_and_digest_as_it_writes() {
        let data = b"runtime";
        let expected = format!("{:x}", Sha256::digest(data));
        let mut output = Vec::new();
        assert!(copy_verified(&data[..], &mut output, 7, &expected).is_ok());
        assert_eq!(output, data);
        for (size, digest) in [(6, expected.as_str()), (8, expected.as_str()), (7, "bad")] {
            assert!(copy_verified(&data[..], &mut io::sink(), size, digest).is_err());
        }
    }

    #[test]
    fn bundled_omp_runs_without_path_and_rejects_cache_substitutions() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        let cache = home.join("runtime");
        let binary = install(&cache).unwrap();
        let worker = bundled_worker().unwrap();
        let root = cache.join(worker.release);
        let size = binary.metadata().unwrap().len();
        let extra = root.join("bin/unexpected.dll");
        fs::write(&extra, []).unwrap();
        assert!(verify(&root, size, worker.digest).is_err());
        fs::remove_file(extra).unwrap();

        // Tamper before execution: the OS may still hold the image after the worker exits.
        let mut first = [0];
        File::open(&binary).unwrap().read_exact(&mut first).unwrap();
        File::options()
            .write(true)
            .open(&binary)
            .unwrap()
            .write_all(&[!first[0]])
            .unwrap();
        assert!(verify(&root, size, worker.digest).is_err());

        let repaired = install(&cache).unwrap();
        let mut command = Command::new(repaired);
        command.env_clear();
        #[cfg(windows)]
        command.env("SYSTEMROOT", std::env::var_os("SYSTEMROOT").unwrap());
        let output = command
            .current_dir(home)
            .env("PATH", "")
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env("TMPDIR", home)
            .env("SHOB_CODING_AGENT_DIR", home.join("agent"))
            .env("SHOB_CONFIG_DIR", home.join("config"))
            .arg("version")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            concat!("shob/", env!("SHOB_RUNTIME_VERSION"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_link_or_shared_directory_as_the_runtime_cache() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let scratch = tempfile::tempdir().unwrap();
        let cache = scratch.path().join("cache");
        let link = scratch.path().join("link");
        fs::create_dir(&cache).unwrap();
        fs::set_permissions(&cache, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&cache, &link).unwrap();
        assert!(install(&link).is_err());
        fs::set_permissions(&cache, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(install(&cache).is_err());
        assert!(fs::read_dir(cache).unwrap().next().is_none());
    }
}
