use super::{
    BUNDLE, Outbound, installed_bundle,
    release::{Artifact, PARTS, VERSION},
    transfer,
};
use anyhow::{Context as _, Result, ensure};
use smol::channel::{Receiver, Sender};
use std::fs::{self, File};
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
const RUNTIME: &str = "Chromium Embedded Framework.framework";
#[cfg(not(target_os = "macos"))]
const RUNTIME: &str = BUNDLE;

pub(super) struct Installed {
    pub bundle: PathBuf,
    _lease: File,
}

pub(super) fn install(
    tools: &Path,
    commands: &Receiver<Outbound>,
    progress: Option<&Sender<String>>,
) -> Result<Installed> {
    let mut report = |message: String| {
        if let Some(sender) = progress {
            let _ = sender.force_send(message);
        } else if !message.is_empty() {
            eprintln!("{message}");
        }
    };
    let root = tools.join("rune").join(std::env::consts::ARCH);
    let result = (|| -> Result<Installed> {
        fs::create_dir_all(&root)?;
        ensure!(
            fs::symlink_metadata(&root)?.is_dir(),
            "invalid browser cache"
        );
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join("install.lock"))?;
        lock.lock().context("locking browser installation")?;
        ensure!(!commands.is_closed(), "browser closed during installation");
        let installed = provision(&root, commands, &mut report)?;
        // Never remove files until the replacement is complete and pinned.
        cleanup(&root);
        Ok(installed)
    })();
    match &result {
        Ok(_) => report(String::new()),
        Err(error) => report(format!(
            "Chromium setup failed: {error:#}. Open a page to retry."
        )),
    }
    result
}

fn provision(
    root: &Path,
    commands: &Receiver<Outbound>,
    report: &mut dyn FnMut(String),
) -> Result<Installed> {
    let destination = root.join(VERSION);
    if !destination.try_exists()? {
        let [cef, wrapper] = &PARTS;
        let runtime = root.join(format!("cef-{}", cef.sha));
        if !runtime.try_exists()? {
            let stage = extract(root, cef, "Chromium", RUNTIME, commands, report)?;
            fs::rename(stage.path().join(RUNTIME), &runtime)
                .context("publishing Chromium runtime")?;
            transfer::discard(root, cef);
        }
        let stage = extract(root, wrapper, "browser wrapper", BUNDLE, commands, report)?;
        let bundle = stage.path().join(BUNDLE);
        #[cfg(target_os = "macos")]
        let target = bundle.join("Contents/Frameworks").join(RUNTIME);
        #[cfg(not(target_os = "macos"))]
        let target = bundle;
        link_runtime(&runtime, &target).context("assembling browser engine")?;
        let bundle = installed_bundle(stage.path())?;
        #[cfg(windows)]
        super::windows::prepare_bundle(&bundle)?;
        #[cfg(not(windows))]
        let _ = bundle;
        File::create_new(stage.path().join("lease"))?;
        ensure!(!commands.is_closed(), "browser closed during installation");
        fs::rename(stage.path(), &destination).context("publishing browser engine")?;
        transfer::discard(root, wrapper);
    }
    let bundle = installed_bundle(&destination)?;
    let lease = File::open(destination.join("lease"))?;
    lease.lock_shared()?;
    Ok(Installed {
        bundle,
        _lease: lease,
    })
}

fn extract(
    root: &Path,
    artifact: &Artifact,
    name: &str,
    archive_root: &str,
    commands: &Receiver<Outbound>,
    report: &mut dyn FnMut(String),
) -> Result<tempfile::TempDir> {
    report(format!("Downloading {name}…"));
    let file = transfer::download(root, artifact, commands, &mut |status| {
        report(format!("Downloading {name} · {status}"))
    })?;
    report(format!("Installing {name}…"));
    let stage = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(root)?;
    #[cfg(target_os = "macos")]
    super::macos::unpack(file, stage.path(), archive_root, commands)?;
    #[cfg(not(target_os = "macos"))]
    {
        let mut decoder = zstd::stream::read::Decoder::with_buffer(std::io::BufReader::new(file))?;
        decoder.window_log_max(27)?;
        super::unpack(decoder, stage.path(), commands)?;
    }
    ensure!(
        fs::symlink_metadata(stage.path().join(archive_root))?.is_dir(),
        "invalid browser component"
    );
    Ok(stage)
}

fn link_runtime(source: &Path, target: &Path) -> Result<()> {
    ensure!(
        fs::symlink_metadata(source)?.is_dir(),
        "invalid Chromium cache"
    );
    if target.try_exists()? {
        ensure!(
            fs::symlink_metadata(target)?.is_dir(),
            "invalid Chromium destination"
        );
    } else {
        fs::create_dir(target)?;
    }
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let path = target.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            link_runtime(&entry.path(), &path)?;
        } else {
            ensure!(kind.is_file(), "unexpected Chromium runtime link");
            fs::hard_link(entry.path(), path)?;
        }
    }
    Ok(())
}

fn version(name: &str) -> Option<[u32; 4]> {
    let mut parts = name.split(['.', '-']);
    let mut result = [0; 4];
    for part in &mut result {
        *part = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(result)
}

fn cleanup(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let current = version(VERSION).unwrap();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_file() {
            if name.strip_suffix(".part").is_some_and(is_hash) {
                let _ = fs::remove_file(path);
            }
        } else if kind.is_dir() {
            if version(name).is_some_and(|v| v < current) {
                // The launcher holds the shared lease until the engine exits.
                if let Ok(lease) = File::open(path.join("lease"))
                    && lease.try_lock().is_ok()
                {
                    let _ = fs::remove_dir_all(&path);
                }
            } else if name
                .strip_prefix("cef-")
                .is_some_and(|hash| is_hash(hash) && hash != PARTS[0].sha)
                || name.starts_with(".install-")
            {
                // Installed versions own hard links, independent of the cache directory.
                let _ = fs::remove_dir_all(path);
            }
        }
    }
}

fn is_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapper_update_reuses_runtime_and_protects_active_versions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let runtime = root.join(format!("cef-{}", "a".repeat(64)));
        fs::create_dir_all(runtime.join("resources"))?;
        fs::write(runtime.join("resources/data"), b"runtime")?;
        let old = root.join("156.0.26-28");
        let new = root.join(VERSION);
        let future = root.join("999.0.0-1");
        for path in [&old, &new, &future] {
            link_runtime(&runtime, path)?;
            File::create_new(path.join("lease"))?;
        }
        let lease = File::open(old.join("lease"))?;
        lease.lock_shared()?;
        cleanup(root);
        assert!(!runtime.exists());
        assert_eq!(fs::read(old.join("resources/data"))?, b"runtime");
        drop(lease);
        cleanup(root);
        assert!(!old.exists());
        for path in [&new, &future] {
            assert_eq!(fs::read(path.join("resources/data"))?, b"runtime");
        }
        Ok(())
    }
}
