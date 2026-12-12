use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::Command,
};

use sha2::{Digest, Sha256};

static ARCHIVE: &[u8] = include_bytes!(env!("SHOB_PI_ARCHIVE_PATH"));
const RELEASE: &str = env!("SHOB_PI_RELEASE");
const BINARY: &str = match (cfg!(bundled_node_pi), cfg!(windows)) {
    (true, true) => "node.exe",
    (true, false) => "node",
    (false, true) => "pi.exe",
    (false, false) => "pi",
};
type FileSpec = (u64, bool, [u8; 32]);
static MANIFEST: &[(&str, Option<FileSpec>)] =
    include!(concat!(env!("OUT_DIR"), "/pi_manifest.rs"));

/// Blocking: verify the runtime before each launch, never on the GPUI thread.
pub(crate) fn command() -> Result<Command, String> {
    let cache = std::path::absolute(crate::paths::data_dir().join("cache/pi"))
        .map_err(|e| format!("Locate Pi cache: {e}"))?;
    let path = install(&cache).map_err(|e| format!("Prepare Pi in {}: {e}", cache.display()))?;
    crate::agent_auth::prepare_pi_config()?;
    Ok(command_at(&path))
}

fn command_at(path: &Path) -> Command {
    let mut command = Command::new(path);
    if cfg!(bundled_node_pi) {
        command
            .env_remove("NODE_OPTIONS")
            .env_remove("NODE_PATH")
            .arg(
                path.with_file_name("node_modules")
                    .join("@earendil-works/pi-coding-agent/dist/bundle/cli.js"),
            );
    }
    command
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
    if cfg!(bundled_node_pi) {
        let decoder = lzma_rust2::XzReader::new_mem_limit(ARCHIVE, false, 65536);
        tar::Archive::new(decoder).unpack(staging.path())?;
    } else {
        #[cfg(unix)]
        tar::Archive::new(flate2::read::GzDecoder::new(ARCHIVE)).unpack(staging.path())?;
        #[cfg(windows)]
        zip::ZipArchive::new(io::Cursor::new(ARCHIVE))?.extract(&payload)?;
    }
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

    #[cfg(bundled_node_pi)]
    #[test]
    fn bundled_node_runs_pi_without_inherited_node_options() {
        let cache = tempfile::tempdir().unwrap();
        let binary = install(&cache.path().join("pi")).unwrap();
        let mut command = command_at(&binary);
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == "NODE_OPTIONS" && value.is_none())
        );
        let output = command
            .env("PI_CODING_AGENT_DIR", cache.path().join("home"))
            .env("PI_SKIP_VERSION_CHECK", "1")
            .arg("--version")
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            RELEASE.split('-').next().unwrap()
        );
    }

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
