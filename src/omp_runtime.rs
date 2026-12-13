use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};

use sha2::{Digest, Sha256};

static ARCHIVE: &[u8] = include_bytes!(env!("SHOB_OMP_ARCHIVE"));
const RELEASE: &str = concat!(env!("SHOB_OMP_VERSION"), "-", env!("SHOB_OMP_DIGEST"));
const BINARY: &str = if cfg!(windows) {
    "shob-worker.exe"
} else {
    "shob-worker"
};
const LICENSE: &[u8] = include_bytes!("../assets/omp-LICENSE");

/// Blocking: verify the runtime before each launch, never on the GPUI thread.
pub(crate) fn command() -> Result<Command, String> {
    let cache = std::path::absolute(crate::paths::data_dir().join("cache/omp"))
        .map_err(|e| format!("Locate Oh My Pi cache: {e}"))?;
    let binary =
        install(&cache).map_err(|e| format!("Prepare Oh My Pi in {}: {e}", cache.display()))?;
    let mut command = Command::new(binary);
    // An inherited Bun override must not turn the worker into a JS interpreter.
    command.env_remove("BUN_BE_BUN");
    command.env("PI_NATIVES_DIR", cache.join("natives"));
    Ok(command)
}

fn install(cache: &Path) -> io::Result<PathBuf> {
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

    let root = cache.join(RELEASE);
    let binary = root.join("bin").join(BINARY);
    let size = env!("SHOB_OMP_BYTES").parse::<u64>().unwrap();
    if verify(&root, size).is_ok() {
        return Ok(binary);
    }

    let staging = tempfile::tempdir_in(cache)?;
    let payload = staging.path().join("runtime");
    dirs.create(payload.join("bin"))?;
    files.create_new(true);
    files.open(payload.join("LICENSE"))?.write_all(LICENSE)?;
    {
        let mut file = files.open(payload.join("bin").join(BINARY))?;
        let decoder = zstd::Decoder::with_buffer(ARCHIVE)?;
        io::copy(&mut decoder.take(size + 1), &mut file)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o700))?;
        }
    }
    verify(&payload, size)?;
    if let Err(error) = fs::rename(&root, staging.path().join("invalid"))
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(error);
    }
    fs::rename(payload, root)?;
    Ok(binary)
}

fn check_private(metadata: &fs::Metadata) -> io::Result<()> {
    let invalid = || io::Error::other("Oh My Pi cache must be private to this user");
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
        return Err(io::Error::other("Expected an Oh My Pi directory"));
    }
    Ok(())
}

fn check_file(path: &Path, size: u64) -> io::Result<fs::Metadata> {
    let metadata = path.symlink_metadata()?;
    check_private(&metadata)?;
    if !metadata.is_file() || metadata.len() != size {
        return Err(io::Error::other("Invalid Oh My Pi file"));
    }
    Ok(metadata)
}

fn verify(root: &Path, size: u64) -> io::Result<()> {
    let bin = root.join("bin");
    // Reject links before descent and extra files (notably DLLs next to the executable).
    for (dir, expected) in [(root, 2), (bin.as_path(), 1)] {
        check_dir(dir)?;
        for (index, entry) in fs::read_dir(dir)?.enumerate() {
            entry?;
            if index >= expected {
                return Err(io::Error::other("Unexpected Oh My Pi installation entry"));
            }
        }
    }
    let license = root.join("LICENSE");
    check_file(&license, LICENSE.len() as u64)?;
    if fs::read(license)? != LICENSE {
        return Err(io::Error::other("Invalid desktop runtime license"));
    }
    let binary = bin.join(BINARY);
    let _metadata = check_file(&binary, size)?;
    // Avoid rehashing hundreds of MiB on every pane or model lookup. Unix
    // changes ctime on writes (including ones that restore the old mtime).
    #[cfg(unix)]
    static VERIFIED: std::sync::Mutex<Option<(u64, u64, i64, i64)>> = std::sync::Mutex::new(None);
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if _metadata.permissions().mode() & 0o100 == 0 {
            return Err(io::Error::other("Oh My Pi is not executable"));
        }
        let identity = (
            _metadata.dev(),
            _metadata.ino(),
            _metadata.ctime(),
            _metadata.ctime_nsec(),
        );
        if *VERIFIED.lock().unwrap() == Some(identity) {
            return Ok(());
        }
        identity
    };
    let mut hash = Sha256::new();
    io::copy(&mut File::open(binary)?, &mut hash)?;
    if format!("{:x}", hash.finalize()) != env!("SHOB_OMP_DIGEST") {
        return Err(io::Error::other("Oh My Pi SHA-256 mismatch"));
    }
    #[cfg(unix)]
    {
        *VERIFIED.lock().unwrap() = Some(identity);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_omp_runs_without_path_and_rejects_cache_substitutions() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        let cache = home.join("omp");
        let binary = install(&cache).unwrap();
        let mut command = Command::new(&binary);
        command.env_clear();
        #[cfg(windows)]
        command.env("SYSTEMROOT", std::env::var_os("SYSTEMROOT").unwrap());
        let output = command
            .current_dir(home)
            .env("PATH", "")
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env("TMPDIR", home)
            .env("PI_CODING_AGENT_DIR", home.join("agent"))
            .env("PI_CONFIG_DIR", home.join("config"))
            .arg("version")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            concat!("omp/", env!("SHOB_OMP_VERSION"))
        );

        let root = cache.join(RELEASE);
        let size = binary.metadata().unwrap().len();
        let extra = root.join("bin/unexpected.dll");
        fs::write(&extra, []).unwrap();
        assert!(verify(&root, size).is_err());
        fs::remove_file(extra).unwrap();
        // Keep the length and mode intact: only a digest check catches this.
        let mut first = [0];
        File::open(&binary).unwrap().read_exact(&mut first).unwrap();
        File::options()
            .write(true)
            .open(binary)
            .unwrap()
            .write_all(&[!first[0]])
            .unwrap();
        assert!(verify(&root, size).is_err());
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
