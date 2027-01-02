//! Session files owned by Shob's native conversations.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

fn valid_id(id: &str) -> bool {
    !matches!(id, "" | "." | "..")
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}

fn project_dir(cwd: &Path) -> String {
    let cwd = cwd.to_string_lossy();
    let stripped = cwd
        .strip_prefix('/')
        .or_else(|| cwd.strip_prefix('\\'))
        .unwrap_or(&cwd);
    format!("--{}--", stripped.replace(['/', '\\', ':'], "-"))
}

fn session_file(name: &str, id: &str) -> bool {
    name.split_once('_')
        .and_then(|(_, suffix)| suffix.strip_suffix(".jsonl"))
        == Some(id)
}

/// Never open another engine's log. The desktop supplies bounded history instead.
pub(crate) fn rpc_session(
    cwd: &Path,
    id: Option<&str>,
    installed_pi: bool,
) -> io::Result<(PathBuf, Option<PathBuf>)> {
    let engine = if installed_pi { "pi" } else { "shob" };
    rpc_session_in(&crate::paths::shob_sessions_dir(), cwd, id, engine, true)
}

/// Locate a native transcript without migrating any files before a real turn.
pub(crate) fn parked_rpc_session(
    cwd: &Path,
    id: Option<&str>,
) -> io::Result<(PathBuf, Option<PathBuf>)> {
    let session = rpc_session_in(&crate::paths::shob_sessions_dir(), cwd, id, "shob", false)?;
    if id.is_some() && session.1.is_none() {
        // Defer a missing or legacy session to normal startup on send.
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(session)
}

const RUST_SESSIONS: &str = "rust-runtime";

pub(crate) struct RustSession {
    pub root: PathBuf,
    pub saved: Option<PathBuf>,
    pub import: bool,
}

/// The Rust engine only opens v4 files under its own root.
pub(crate) fn rust_rpc_session(cwd: &Path, id: Option<&str>) -> io::Result<RustSession> {
    let sessions = crate::paths::shob_sessions_dir();
    let root = sessions.join(RUST_SESSIONS);
    let (_, saved) = rpc_session_in(&root, &cwd.canonicalize()?, id, "", false)?;
    if saved.is_some() || id.is_none() {
        return Ok(RustSession {
            root,
            saved,
            import: false,
        });
    }
    let (_, saved) = rpc_session_in(&sessions, cwd, id, "shob", false)?;
    let import = saved.is_some();
    Ok(RustSession {
        root,
        saved,
        import,
    })
}

fn rpc_session_in(
    root: &Path,
    cwd: &Path,
    id: Option<&str>,
    engine: &str,
    import_legacy: bool,
) -> io::Result<(PathBuf, Option<PathBuf>)> {
    let dir = root.join(format!("{engine}{}", project_dir(cwd)));
    let Some(id) = id else { return Ok((dir, None)) };
    if !valid_id(id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid agent session id",
        ));
    }
    let legacy = (engine == "shob").then(|| root.join(format!("omp{}", project_dir(cwd))));
    for candidate in std::iter::once(dir.clone()).chain(legacy) {
        match fs::read_dir(&candidate) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    if entry
                        .file_name()
                        .to_str()
                        .is_some_and(|name| session_file(name, id))
                        && entry.file_type()?.is_file()
                    {
                        return Ok((candidate, Some(entry.path())));
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    if import_legacy {
        copy_legacy_session_to(cwd, id, root)?;
    }
    Ok((dir, None))
}

fn copy_legacy_session_to(cwd: &Path, id: &str, root: &Path) -> io::Result<()> {
    if !valid_id(id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid SHOB session id",
        ));
    }
    let project = project_dir(cwd);
    let source = cwd.join(".shob/sessions").join(&project);
    let destination = root.join(project);
    let entries = match fs::read_dir(&source) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !session_file(name, id) || !entry.file_type()?.is_file() {
            continue;
        }
        let target = destination.join(name);
        if target.exists() {
            return Ok(());
        }
        fs::create_dir_all(&destination)?;
        // Copy auxiliary progress before the transcript, which acts as the commit marker.
        let progress = format!("{name}.progress.jsonl");
        let progress_source = source.join(&progress);
        if progress_source.is_file() {
            fs::copy(progress_source, destination.join(progress))?;
        }
        let temp = destination.join(format!(".{name}.{}", crate::paths::uid("copy")));
        fs::copy(entry.path(), &temp)?;
        let result = fs::hard_link(&temp, &target);
        let _ = fs::remove_file(temp);
        match result {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        return Ok(());
    }
    Ok(())
}

/// Delete only files whose exact session id was recorded as owned by a pane.
pub fn delete_sessions(ids: &[String]) -> io::Result<()> {
    let root = crate::paths::shob_sessions_dir();
    delete_sessions_in(&root.join(RUST_SESSIONS), ids)?;
    delete_sessions_in(&root, ids)
}

fn delete_sessions_in(root: &Path, ids: &[String]) -> io::Result<()> {
    if ids.iter().any(|id| !valid_id(id)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid SHOB session id",
        ));
    }
    let dirs = match fs::read_dir(root) {
        Ok(dirs) => dirs,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for dir in dirs {
        let dir = dir?;
        if !dir.file_type()?.is_dir() {
            continue;
        }
        let entries: Vec<PathBuf> = fs::read_dir(dir.path())?
            .map(|e| e.map(|e| e.path()))
            .collect::<io::Result<_>>()?;
        for path in entries {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if ids.iter().any(|id| {
                let base = name
                    .strip_suffix(".progress.jsonl")
                    .or_else(|| name.strip_suffix(".lock"))
                    .unwrap_or(name);
                session_file(base, id)
            }) {
                if name.ends_with(".jsonl")
                    && ["shob--", "omp--"]
                        .iter()
                        .any(|prefix| dir.file_name().to_string_lossy().starts_with(prefix))
                {
                    match fs::remove_dir_all(path.with_extension("")) {
                        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                        _ => {}
                    }
                }
                match fs::remove_file(&path) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
            }
        }
    }
    let subagents = root.join("subagents");
    for id in ids {
        match fs::remove_dir_all(subagents.join(id)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_copy_and_owned_deletion_leave_other_sessions_untouched() {
        let base = std::env::temp_dir().join(format!("shob-storage-{}", crate::paths::uid("test")));
        let project = base.join("project");
        let root = base.join("data/shob/sessions");
        let old = project.join(".shob/sessions").join(project_dir(&project));
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("date_abc.jsonl"), "old").unwrap();
        fs::write(old.join("date_abc.jsonl.progress.jsonl"), "progress").unwrap();
        let probe = |id| rpc_session_in(&root, &project, Some(id), "shob", false);
        assert!(probe("abc").unwrap().1.is_none());
        assert!(!root.exists(), "prewarming must never import legacy files");
        let session = |id, engine| rpc_session_in(&root, &project, Some(id), engine, true);
        let (pi_dir, saved) = session("abc", "pi").unwrap();
        assert!(saved.is_none());
        fs::create_dir_all(&pi_dir).unwrap();
        let pi_file = pi_dir.join("timestamp_pi-id.jsonl");
        fs::write(&pi_file, "pi").unwrap();
        assert_eq!(session("pi-id", "pi").unwrap().1, Some(pi_file.clone()));
        assert!(session("pi", "pi").unwrap().1.is_none());
        assert!(session("..", "omp").is_err());
        let (omp_dir, saved) = session("pi-id", "omp").unwrap();
        assert!(saved.is_none());
        fs::create_dir_all(&omp_dir).unwrap();
        let omp_file = omp_dir.join("timestamp_omp-id.jsonl");
        fs::write(&omp_file, "omp").unwrap();
        let workers = omp_file.with_extension("");
        fs::create_dir(&workers).unwrap();
        fs::write(workers.join("worker.jsonl"), "child").unwrap();
        assert_eq!(probe("omp-id").unwrap().1, Some(omp_file.clone()));
        assert!(probe("pi-id").unwrap().1.is_none());
        assert!(
            session("new", "shob")
                .unwrap()
                .0
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("shob--")
        );
        assert_eq!(session("omp-id", "omp").unwrap().1, Some(omp_file.clone()));
        assert!(session("omp-id", "pi").unwrap().1.is_none());
        delete_sessions_in(&root, &["pi-id".into()]).unwrap();
        assert!(!pi_file.exists());
        assert!(omp_file.exists());
        delete_sessions_in(&root, &["omp-id".into()]).unwrap();
        assert!(!omp_file.exists());
        assert!(!workers.exists());
        let new = root.join(project_dir(&project));
        assert_eq!(
            fs::read_to_string(new.join("date_abc.jsonl")).unwrap(),
            "old"
        );
        fs::write(new.join("date_other.jsonl"), "unrelated").unwrap();
        fs::write(new.join("date_other_abc.jsonl"), "unrelated").unwrap();
        let subagent_abc = root.join("subagents/abc");
        let subagent_other = root.join("subagents/other");
        fs::create_dir_all(&subagent_abc).unwrap();
        fs::create_dir_all(&subagent_other).unwrap();
        fs::write(subagent_abc.join("child.jsonl"), "child").unwrap();
        fs::write(subagent_other.join("child.jsonl"), "other-child").unwrap();
        fs::write(new.join("date_abc.jsonl"), "updated").unwrap();
        copy_legacy_session_to(&project, "abc", &root).unwrap();
        assert_eq!(
            fs::read_to_string(new.join("date_abc.jsonl")).unwrap(),
            "updated"
        );
        delete_sessions_in(&root, &["abc".into()]).unwrap();
        assert!(!new.join("date_abc.jsonl").exists());
        assert!(!new.join("date_abc.jsonl.progress.jsonl").exists());
        assert!(!subagent_abc.exists());
        assert!(subagent_other.join("child.jsonl").exists());
        assert!(new.join("date_other.jsonl").exists());
        assert!(new.join("date_other_abc.jsonl").exists());
        assert_eq!(
            fs::read_to_string(old.join("date_abc.jsonl")).unwrap(),
            "old"
        );
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn project_local_sessions_are_read_from_the_shob_directory() {
        let base = std::env::temp_dir().join(format!("shob-storage-{}", crate::paths::uid("test")));
        let project = base.join("project");
        let root = base.join("data/shob/sessions");
        let dir = project
            .join(".shob")
            .join("sessions")
            .join(project_dir(&project));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("date_abc.jsonl"), ".shob").unwrap();
        copy_legacy_session_to(&project, "abc", &root).unwrap();
        let copied = root.join(project_dir(&project)).join("date_abc.jsonl");
        assert_eq!(fs::read_to_string(copied).unwrap(), ".shob");
        fs::remove_dir_all(base).unwrap();
    }
}
