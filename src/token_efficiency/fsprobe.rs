//! Only anchor expansion needs file contents. Reads and searches are stamped
//! from the tool output, never from a second snapshot of the filesystem.

use std::io::Read;
use std::path::{Path, PathBuf};

pub trait FileProbe: Send + Sync {
    fn canonicalize(&self, path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    /// Refuse to load a file that has grown since the delivered read.
    fn read(&self, path: &Path, expected: u64) -> Option<Vec<u8>>;
}

pub struct OsFileProbe;

impl FileProbe for OsFileProbe {
    fn read(&self, path: &Path, expected: u64) -> Option<Vec<u8>> {
        let file = std::fs::File::open(path).ok()?;
        let mut bytes = Vec::with_capacity(expected as usize + 1);
        file.take(expected + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 == expected).then_some(bytes)
    }
}

/// Resolve tool arguments against the pane's project, never the GUI process cwd.
pub struct WorkspaceProbe(pub PathBuf);

impl FileProbe for WorkspaceProbe {
    fn canonicalize(&self, path: &Path) -> PathBuf {
        OsFileProbe.canonicalize(&self.0.join(path))
    }

    fn read(&self, path: &Path, expected: u64) -> Option<Vec<u8>> {
        OsFileProbe.read(&self.0.join(path), expected)
    }
}

/// Shared by replay fixtures and tests; neither should access the real project.
pub(crate) mod testing {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct FakeFs {
        files: Mutex<BTreeMap<PathBuf, Vec<u8>>>,
    }

    impl FakeFs {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn write(&self, path: &str, content: &str) {
            self.files
                .lock()
                .unwrap()
                .insert(path.into(), content.as_bytes().to_vec());
        }

        pub fn read(&self, path: &Path) -> Option<Vec<u8>> {
            self.files.lock().unwrap().get(path).cloned()
        }
    }

    impl FileProbe for FakeFs {
        fn canonicalize(&self, path: &Path) -> PathBuf {
            path.to_path_buf()
        }

        fn read(&self, path: &Path, expected: u64) -> Option<Vec<u8>> {
            self.read(path)
                .filter(|bytes| bytes.len() as u64 == expected)
        }
    }
}

#[test]
fn workspace_probe_isolates_relative_paths_across_panes() {
    let root = tempfile::tempdir().unwrap();
    let path = Path::new("same.rs");
    for name in ["left", "right"] {
        let dir = root.path().join(name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join(path), name).unwrap();
        let probe = WorkspaceProbe(dir);
        let absolute = probe.canonicalize(path);
        let length = name.len() as u64;
        assert!(absolute.is_absolute());
        assert_eq!(probe.read(path, length).unwrap(), name.as_bytes());
        assert_eq!(probe.read(&absolute, length).unwrap(), name.as_bytes());
        assert_eq!(probe.read(path, length - 1), None);
        assert_eq!(probe.read(path, length + 1), None);
    }
}
