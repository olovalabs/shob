use super::files::{Change, Image, MAX_FILE, checked_path, current, valid_path};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::Stdio,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const MAX_FILES: usize = 8192;
const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_NAMES: usize = 2 * 1024 * 1024;
const MAX_SAVED: usize = 8;

#[derive(Clone)]
pub(super) struct Checkpoint {
    path: PathBuf,
    pub date: String,
    pub files: usize,
    pub skipped: usize,
}

impl Checkpoint {
    fn parse(path: PathBuf) -> Option<Self> {
        let mut parts = path.file_name()?.to_str()?.strip_suffix(".zip")?.split('-');
        let at = chrono::DateTime::from_timestamp_millis(parts.next()?.parse().ok()?)?;
        let date = at
            .with_timezone(&chrono::Local)
            .format("%b %e, %Y · %H:%M:%S")
            .to_string();
        let files = parts.next()?.parse().ok()?;
        let skipped = parts.next()?.parse().ok()?;
        let hash = parts.next()?;
        (parts.next().is_none() && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then_some(Self {
                path,
                date,
                files,
                skipped,
            })
    }

    pub fn delete(&self, store: &Path) -> Result<()> {
        ensure!(
            self.path.parent() == Some(store) && self.path.symlink_metadata()?.is_file(),
            "Checkpoint no longer available"
        );
        fs::remove_file(&self.path)?;
        Ok(())
    }

    pub fn review(&self, root: &Path, store: &Path) -> Result<Vec<Change>> {
        ensure!(
            self.path.parent() == Some(store) && self.path.symlink_metadata()?.is_file(),
            "Checkpoint no longer available"
        );
        let mut file = File::open(&self.path)?;
        let hash = digest(&mut file)?;
        ensure!(
            self.path
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .ends_with(&hash),
            "Damaged checkpoint"
        );
        let mut archive = ZipArchive::new(file)?;
        ensure!(
            archive.len() == self.files && self.files <= MAX_FILES,
            "Invalid checkpoint inventory"
        );
        let mut changes = Vec::new();
        let (mut paths, _) = inventory(root)?;
        let mut saved = 0;
        let mut live = 0;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            let path = PathBuf::from(entry.name());
            let target = checked_path(root, &path)?;
            paths.remove(&path);
            ensure!(
                entry.is_file() && entry.size() <= MAX_FILE as u64,
                "Invalid checkpoint file"
            );
            saved += entry.size() as usize;
            ensure!(saved <= MAX_BYTES, "Checkpoint exceeds size limit");
            let mut bytes = Vec::with_capacity(entry.size() as usize);
            entry
                .by_ref()
                .take(MAX_FILE as u64 + 1)
                .read_to_end(&mut bytes)?;
            ensure!(
                bytes.len() as u64 == entry.size(),
                "Damaged checkpoint file"
            );
            let to = Image {
                bytes,
                mode: entry.unix_mode().unwrap_or(0o600) & 0o777,
            };
            let from = current(&target)?;
            live += from.as_ref().map_or(0, |f| f.bytes.len());
            ensure!(
                live <= MAX_BYTES,
                "Current files exceed the 64 MiB review limit"
            );
            if from.as_ref() != Some(&to) {
                changes.push(Change::new(path, from, Some(to)));
            }
        }
        for path in paths {
            if let Some(from) = current(&checked_path(root, &path)?)? {
                live += from.bytes.len();
                ensure!(
                    live <= MAX_BYTES,
                    "Current files exceed the 64 MiB review limit"
                );
                changes.push(Change::new(path, Some(from), None));
            }
        }
        Ok(changes)
    }
}

fn digest(file: &mut File) -> Result<String> {
    file.seek(SeekFrom::Start(0))?;
    let mut hash = Sha256::new();
    let limit = (MAX_BYTES + 3 * MAX_NAMES) as u64;
    ensure!(
        std::io::copy(&mut file.take(limit + 1), &mut hash)? <= limit,
        "Checkpoint exceeds storage limit"
    );
    Ok(format!("{:x}", hash.finalize()))
}

pub(super) fn directory(root: &Path, uid: &str, key: &str) -> Result<PathBuf> {
    ensure!(
        valid_path(Path::new(uid)) && Path::new(uid).components().count() == 1,
        "Invalid pane ID"
    );
    let mut hash = Sha256::new();
    hash.update(root.as_os_str().as_encoded_bytes());
    hash.update([0]);
    hash.update(key);
    let mut dir = crate::paths::conversations_dir();
    for component in [uid, "checkpoints", &format!("{:x}", hash.finalize())] {
        dir.push(component);
        if dir.try_exists()? {
            ensure!(
                dir.symlink_metadata()?.is_dir(),
                "Invalid checkpoint folder"
            );
        }
    }
    Ok(dir)
}

pub(super) fn list(store: &Path) -> Result<Vec<Checkpoint>> {
    if !store.try_exists()? {
        return Ok(Vec::new());
    }
    let mut saved = Vec::new();
    for (i, entry) in fs::read_dir(store)?.enumerate() {
        ensure!(i < 64, "Too many checkpoint directory entries");
        let entry = entry?;
        if entry.file_type()?.is_file()
            && let Some(checkpoint) = Checkpoint::parse(entry.path())
        {
            saved.push(checkpoint);
        }
    }
    saved.sort_unstable_by(|a, b| b.path.cmp(&a.path));
    Ok(saved)
}

pub(super) fn save(root: &Path, store: &Path) -> Result<Checkpoint> {
    static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = LOCK
        .try_lock()
        .context("Another checkpoint is being saved")?;
    ensure!(
        list(store)?.len() < MAX_SAVED,
        "Delete a checkpoint before saving another (limit: 8)"
    );
    let (paths, skipped) = inventory(root)?;
    fs::create_dir_all(store)?;
    let mut temp = tempfile::NamedTempFile::new_in(store)?;
    let mut archive = ZipWriter::new(temp.as_file_mut());
    let mut size = 0;
    for path in &paths {
        let file = current(&checked_path(root, path)?)?.context("File removed during capture")?;
        size += file.bytes.len();
        ensure!(
            size <= MAX_BYTES,
            "Project exceeds the 64 MiB checkpoint limit"
        );
        archive.start_file(
            path.to_str().unwrap().replace('\\', "/"),
            SimpleFileOptions::default().unix_permissions(file.mode),
        )?;
        archive.write_all(&file.bytes)?;
    }
    let file = archive.finish()?;
    file.sync_all()?;
    let hash = digest(file)?;
    let now = chrono::Utc::now().timestamp_millis();
    let path = store.join(format!("{now}-{}-{skipped}-{hash}.zip", paths.len()));
    temp.persist_noclobber(&path)?;
    Checkpoint::parse(path).context("Failed to save checkpoint")
}

fn inventory(root: &Path) -> Result<(BTreeSet<PathBuf>, usize)> {
    let mut paths = BTreeSet::new();
    let mut skipped = 0;
    let mut bytes = 0;
    let mut add = |path: &Path| -> Result<()> {
        bytes += path.as_os_str().len();
        ensure!(bytes <= MAX_NAMES, "File list exceeds the 2 MiB limit");
        if !valid_path(path)
            || path.components().any(|part| {
                let name = part.as_os_str().to_string_lossy();
                name == ".env" || name.starts_with(".env.") || name.starts_with(".shob-restore-")
            })
        {
            skipped += 1;
            return Ok(());
        }
        let full = checked_path(root, path)?;
        let meta = match full.symlink_metadata() {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        };
        if !meta.is_file() || meta.len() > MAX_FILE as u64 {
            skipped += 1;
        } else {
            paths.insert(path.to_owned());
            ensure!(
                paths.len() <= MAX_FILES,
                "Project exceeds the 8,192 file checkpoint limit"
            );
        }
        Ok(())
    };
    if root.ancestors().any(|p| p.join(".git").exists()) {
        let mut git = crate::git_workspace::git_cmd(root)
            .args([
                "-c",
                "core.fsmonitor=false",
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
                "-z",
                "--",
                ".",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut output = Vec::new();
        let read = git
            .stdout
            .take()
            .unwrap()
            .take(MAX_NAMES as u64 + 1)
            .read_to_end(&mut output);
        if read.is_err() || output.len() > MAX_NAMES {
            let _ = git.kill();
        }
        let status = git.wait()?;
        read?;
        ensure!(
            output.len() <= MAX_NAMES && status.success(),
            "Could not enumerate Git files within 2 MiB"
        );
        for file in output.split(|b| *b == 0).filter(|s| !s.is_empty()) {
            add(Path::new(std::str::from_utf8(file)?))?;
        }
    } else {
        let mut folders = vec![root.to_owned()];
        let mut entries = 0;
        while let Some(dir) = folders.pop() {
            for entry in fs::read_dir(dir)? {
                entries += 1;
                ensure!(entries <= 32_768, "Project contains too many entries");
                let entry = entry?;
                let path = entry.path();
                if entry.file_type()?.is_dir() {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if !name.starts_with('.')
                        && !matches!(&*name, "node_modules" | "target" | "__pycache__")
                        && !path.join(".git").exists()
                    {
                        folders.push(path);
                    }
                } else {
                    add(path.strip_prefix(root)?)?;
                }
            }
        }
    }
    Ok((paths, skipped))
}

#[cfg(test)]
mod tests {
    use super::super::{Review, files::apply};
    use super::*;

    #[test]
    fn reloaded_checkpoint_restores_binary_and_deleted_files_without_removing_extras_by_default() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("project");
        let store = tmp.path().join("saved");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/a"), b"a\0b").unwrap();
        fs::write(root.join(".env"), "secret").unwrap();
        fs::write(root.join("b"), "old").unwrap();
        save(&root, &store).unwrap();
        fs::remove_dir_all(root.join("src")).unwrap();
        fs::write(root.join("b"), "working").unwrap();
        fs::write(root.join("new"), "keep").unwrap();
        let point = list(&store).unwrap().pop().unwrap();
        assert_eq!(point.files, 2);
        let review = || {
            let changes = point.review(&root, &store).unwrap();
            Review::new(String::new(), root.clone(), changes, false, false)
        };
        let first = review();
        fs::write(root.join("b"), "intervening").unwrap();
        assert!(apply(&root, &first.changes, Some(&first.picks)).is_err());
        assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "intervening");
        let next = review();
        apply(&root, &next.changes, Some(&next.picks)).unwrap();
        assert_eq!(fs::read(root.join("src/a")).unwrap(), b"a\0b");
        assert_eq!(fs::read(root.join("b")).unwrap(), b"old");
        assert_eq!(fs::read(root.join("new")).unwrap(), b"keep");
        let changes = point.review(&root, &store).unwrap();
        apply(&root, &changes, None).unwrap();
        assert!(!root.join("new").exists());
        assert_eq!(fs::read(root.join(".env")).unwrap(), b"secret");
    }
}
