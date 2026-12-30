use super::hunks::Pick;
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
};

pub(super) const MAX_FILE: usize = 4 * 1024 * 1024;

#[derive(PartialEq, Eq)]
pub(super) struct Image {
    pub bytes: Vec<u8>,
    pub mode: u32,
}

pub(super) struct Change {
    pub path: PathBuf,
    pub from: Option<Image>,
    pub to: Option<Image>,
}

impl Change {
    pub fn new(path: PathBuf, from: Option<Image>, to: Option<Image>) -> Self {
        Self { path, from, to }
    }

    pub fn action(&self) -> &'static str {
        match (&self.from, &self.to) {
            (None, _) => "Create",
            (_, None) => "Remove",
            _ => "Replace",
        }
    }
}

pub(super) fn valid_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path.as_os_str().len() <= 4096
        && path.components().all(|c| {
            let Component::Normal(name) = c else {
                return false;
            };
            let Some(name) = name.to_str() else {
                return false;
            };
            !name.eq_ignore_ascii_case(".git")
                && !name.contains([':', '\\'])
                && !name.chars().any(char::is_control)
                && !name.ends_with(['.', ' '])
        })
}

fn missing(path: &Path) -> std::io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn checked_path(root: &Path, path: &Path) -> Result<PathBuf> {
    ensure!(valid_path(path), "Unsafe filename: {}", path.display());
    let mut parent = root.to_owned();
    for part in path.parent().unwrap().components() {
        parent.push(part);
        match missing(&parent)? {
            None => break,
            Some(meta) => ensure!(
                meta.is_dir() && parent.canonicalize()?.starts_with(root),
                "Unsafe folder: {}",
                parent.display()
            ),
        }
    }
    Ok(root.join(path))
}

fn regular(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 || meta.mode() & 0o7000 != 0 {
            return false;
        }
    }
    meta.is_file()
}

pub(super) fn read_limited(path: &Path, max: usize) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    ensure!(
        regular(&meta) && meta.len() <= max as u64,
        "Not a supported regular file or too large: {}",
        path.display()
    );
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    ensure!(
        regular(&file.metadata()?),
        "File type changed: {}",
        path.display()
    );
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(max as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() == meta.len() as usize,
        "File size changed: {}",
        path.display()
    );
    Ok(bytes)
}

pub(super) fn current(path: &Path) -> Result<Option<Image>> {
    let Some(meta) = missing(path)? else {
        return Ok(None);
    };
    #[cfg(unix)]
    let mode = std::os::unix::fs::MetadataExt::mode(&meta) & 0o777;
    #[cfg(not(unix))]
    let mode = if meta.permissions().readonly() {
        0o444
    } else {
        0o644
    };
    Ok(Some(Image {
        bytes: read_limited(path, MAX_FILE)?,
        mode,
    }))
}

fn check(root: &Path, path: &Path, expected: Option<&Image>) -> Result<PathBuf> {
    let file = checked_path(root, path)?;
    ensure!(
        current(&file)?.as_ref() == expected,
        "{} changed since review. Refresh before continuing.",
        path.display()
    );
    if expected.is_some() {
        ensure!(
            !file.metadata()?.permissions().readonly(),
            "{} is read-only",
            path.display()
        );
    }
    Ok(file)
}

fn replace(root: &Path, path: &Path, from: Option<&Image>, to: Option<&Image>) -> Result<()> {
    let file = check(root, path, from)?;
    let parent = file.parent().unwrap();
    if from.is_none() {
        fs::create_dir_all(parent)?;
        checked_path(root, path)?;
    }
    let temp = tempfile::Builder::new()
        .prefix(".shob-restore-")
        .tempdir_in(parent)?;
    let new = temp.path().join("new");
    if let Some(image) = to {
        let mut f = File::create_new(&new)?;
        f.write_all(&image.bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(image.mode & 0o777))?;
        }
        f.sync_all()?;
    }
    // A normal rename over the target loses a save that raced the last check. Move the
    // incumbent aside, verify the actual bytes moved, then install without replacement.
    let old = temp.path().join("old");
    checked_path(root, path)?;
    if from.is_some() {
        fs::rename(&file, &old)?;
    }
    let result = (|| -> Result<()> {
        if from.is_some() {
            ensure!(
                current(&old)?.as_ref() == from,
                "{} changed during restore",
                path.display()
            );
        }
        if to.is_some() {
            fs::hard_link(&new, &file)?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        if from.is_some() && fs::hard_link(&old, &file).is_err() {
            let original = temp.keep().join("old");
            bail!("{error:#}. Original preserved at {}", original.display());
        }
        return Err(error);
    }
    Ok(())
}

pub(super) fn apply(root: &Path, changes: &[Change], picks: Option<&[Pick]>) -> Result<usize> {
    static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = LOCK.lock();
    ensure!(root.canonicalize()? == root, "The project folder changed");
    let mut selected = Vec::new();
    for (i, change) in changes.iter().enumerate() {
        let pick = picks.map_or(&Pick::Whole, |p| &p[i]);
        if matches!(pick, Pick::Keep) {
            continue;
        }
        check(root, &change.path, change.from.as_ref())?;
        selected.push((change, pick.partial(change)?));
    }
    for (i, (change, partial)) in selected.iter().enumerate() {
        let target = partial.as_ref().or(change.to.as_ref());
        if let Err(error) = replace(root, &change.path, change.from.as_ref(), target) {
            let mut conflicts = Vec::new();
            for (prior, partial) in selected[..i].iter().rev() {
                let target = partial.as_ref().or(prior.to.as_ref());
                if let Err(err) = replace(root, &prior.path, target, prior.from.as_ref()) {
                    conflicts.push(format!("{}: {err:#}", prior.path.display()));
                }
            }
            ensure!(
                conflicts.is_empty(),
                "{error:#}. Could not roll back: {}",
                conflicts.join("; ")
            );
            return Err(error)
                .with_context(|| format!("Could not restore {}", change.path.display()));
        }
    }
    Ok(selected.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(text: &str) -> Option<Image> {
        Some(Image {
            bytes: text.as_bytes().to_vec(),
            mode: 0o644,
        })
    }

    #[test]
    fn intervening_creation_rejects_entire_restore_and_undo_handles_absence() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let a = root.join("a");
        let b = root.join("b");
        fs::write(&a, "work").unwrap();
        let changes = [
            Change::new("a".into(), current(&a).unwrap(), None),
            Change::new("b".into(), None, image("")),
        ];
        fs::write(&b, "mine").unwrap();
        assert!(apply(&root, &changes, None).is_err());
        assert_eq!(fs::read(&a).unwrap(), b"work");
        assert_eq!(fs::read(&b).unwrap(), b"mine");
        fs::remove_file(&b).unwrap();
        apply(&root, &changes, None).unwrap();
        assert!(!a.exists());
        assert_eq!(fs::read(b).unwrap(), b"");
    }

    #[cfg(unix)]
    #[test]
    fn never_restore_through_links_or_outside_project() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("link")).unwrap();
        for path in ["../other", "link/new", ".git/config", "link"] {
            let change = Change::new(path.into(), None, image("bad"));
            assert!(apply(&root, &[change], None).is_err());
        }
        assert!(!outside.path().join("new").exists());
    }
}
