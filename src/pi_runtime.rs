use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

static ARCHIVE: &[u8] = include_bytes!(env!("SHOB_PI_ARCHIVE_PATH"));
const RELEASE: &str = env!("SHOB_PI_RELEASE");
const BINARY: &str = if cfg!(windows) { "pi.exe" } else { "pi" };
type FileSpec = (u64, bool, [u8; 32]);
static MANIFEST: &[(&str, Option<FileSpec>)] =
    include!(concat!(env!("OUT_DIR"), "/pi_manifest.rs"));

/// Blocking: verify the runtime before each launch, never on the GPUI thread.
pub(crate) fn binary() -> Result<PathBuf, String> {
    let cache = std::path::absolute(crate::paths::data_dir().join("cache/pi"))
        .map_err(|e| format!("Locate Pi cache: {e}"))?;
    let path = install(&cache).map_err(|e| format!("Prepare Pi in {}: {e}", cache.display()))?;
    crate::agent_auth::prepare_pi_config()?;
    Ok(path)
}

fn install(cache: &Path) -> io::Result<PathBuf> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(cache)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = cache.symlink_metadata()?;
        if !metadata.is_dir()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o022 != 0
        {
            return Err(io::Error::other("Pi cache must be private to this user"));
        }
    }
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(cache.join("install.lock"))?;
    lock.lock()?;
    let root = cache.join(RELEASE);
    let binary = root.join(BINARY);
    if verify(&root).is_ok() {
        return Ok(binary);
    }

    let staging = tempfile::tempdir_in(cache)?;
    let payload = staging.path().join("pi");
    #[cfg(unix)]
    tar::Archive::new(flate2::read::GzDecoder::new(ARCHIVE)).unpack(staging.path())?;
    #[cfg(windows)]
    zip::ZipArchive::new(io::Cursor::new(ARCHIVE))?.extract(&payload)?;
    fs::write(
        payload.join("LICENSE"),
        include_bytes!("../assets/pi-LICENSE"),
    )?;
    verify(&payload)?;
    if let Err(error) = fs::rename(&root, staging.path().join("invalid"))
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(error);
    }
    fs::rename(payload, root)?;
    Ok(binary)
}

fn verify(root: &Path) -> io::Result<()> {
    let mut remaining = MANIFEST.len();
    // Sorted paths put each directory before its children. Reject symlinks before descent.
    for &(name, spec) in std::iter::once(&("", None)).chain(MANIFEST) {
        let path = if name.is_empty() {
            root.to_owned()
        } else {
            root.join(name)
        };
        let metadata = path.symlink_metadata()?;
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, path.display().to_string());
        let Some((len, _executable, expected)) = spec else {
            if !metadata.is_dir() {
                return Err(invalid());
            }
            for entry in fs::read_dir(&path)? {
                entry?;
                remaining = remaining.checked_sub(1).ok_or_else(invalid)?;
            }
            continue;
        };
        if !metadata.is_file() || metadata.len() != len {
            return Err(invalid());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if (metadata.permissions().mode() & 0o100 != 0) != _executable {
                return Err(invalid());
            }
        }
        let mut hash = Sha256::new();
        io::copy(&mut File::open(&path)?, &mut hash)?;
        if <[u8; 32]>::from(hash.finalize()) != expected {
            return Err(invalid());
        }
    }
    if remaining != 0 {
        return Err(io::Error::other("Incomplete Pi installation"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_payload_rejects_substituted_and_extra_files() {
        let cache = tempfile::tempdir().unwrap();
        let binary = install(&cache.path().join("pi")).unwrap();
        let root = binary.parent().unwrap();
        let package = root.join("package.json");
        let mut bytes = fs::read(&package).unwrap();
        bytes[0] ^= 1;
        fs::write(&package, &bytes).unwrap();
        assert!(verify(root).is_err());
        bytes[0] ^= 1;
        fs::write(package, bytes).unwrap();
        fs::write(root.join("unexpected.js"), b"").unwrap();
        assert!(verify(root).is_err());
    }
}
