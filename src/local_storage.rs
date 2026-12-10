use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::paths;

pub const FILE_LIMIT: usize = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Workspace,
    Scrollback,
    AgentHistory,
    Voice,
    Worktrees,
    Scratch,
    Settings,
    Skills,
    Backups,
    Logs,
    Other,
}

impl Category {
    const ALL: [Self; 11] = [
        Self::Workspace,
        Self::Scrollback,
        Self::AgentHistory,
        Self::Voice,
        Self::Worktrees,
        Self::Scratch,
        Self::Settings,
        Self::Skills,
        Self::Backups,
        Self::Logs,
        Self::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Workspace => "Workspace layout",
            Self::Scrollback => "Terminal scrollback",
            Self::AgentHistory => "Agent conversations",
            Self::Voice => "Voice models & runtime",
            Self::Worktrees => "Git worktrees",
            Self::Scratch => "Scratch workspaces",
            Self::Settings => "Settings",
            Self::Skills => "Skills",
            Self::Backups => "Workspace backups",
            Self::Logs => "Logs",
            Self::Other => "Other app data",
        }
    }

    fn can_remove(self, path: &Path) -> bool {
        matches!(
            (self, path.extension().and_then(|ext| ext.to_str())),
            (Self::Scrollback, Some("txt")) | (Self::Backups, Some("json")) | (Self::Logs, _)
        )
    }
}

#[derive(Clone, Debug)]
pub struct StoredFile {
    path: PathBuf,
    pub bytes: u64,
}

impl StoredFile {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    pub fn remove(&self) -> io::Result<()> {
        let parent = self.path.parent().expect("inventoried files have a parent");
        if !fs::symlink_metadata(parent)?.is_dir() || !fs::symlink_metadata(&self.path)?.is_file() {
            return Err(io::Error::other(
                "The selected file is no longer a regular file.",
            ));
        }
        fs::remove_file(&self.path)
    }
}

pub struct Usage {
    pub category: Category,
    pub bytes: u64,
    pub removable_count: usize,
    pub files: Vec<StoredFile>,
}

pub struct Report {
    pub usage: [Usage; Category::ALL.len()],
    pub incomplete: bool,
}

impl Report {
    pub fn scan() -> Self {
        use Category::*;
        let data = paths::data_dir();
        let config = paths::config_dir();
        let logs = paths::logs_dir();
        let state = paths::state_dir();
        Self::scan_roots(
            [&data, &config, &logs, &state],
            &[
                (paths::workspace_path(), Workspace),
                (paths::sessions_dir(), Scrollback),
                (paths::conversations_dir(), AgentHistory),
                (paths::shob_sessions_dir(), AgentHistory),
                (data.join("provider/agent/sessions"), AgentHistory),
                (data.join("speech-models"), Voice),
                (data.join("speech-runtime"), Voice),
                (paths::worktrees_dir(), Worktrees),
                (paths::scratch_dir(), Scratch),
                (config.clone(), Settings),
                (paths::skills_dir(), Skills),
                (paths::backups_dir(), Backups),
                (logs.clone(), Logs),
            ],
        )
    }

    pub(crate) fn scan_roots(mut roots: [&Path; 4], categories: &[(PathBuf, Category)]) -> Self {
        let mut report = Self {
            usage: Category::ALL.map(|category| Usage {
                category,
                bytes: 0,
                removable_count: 0,
                files: Vec::new(),
            }),
            incomplete: false,
        };
        roots.sort_by_key(|path| path.components().count());
        for (index, root) in roots.iter().enumerate() {
            if !roots[..index].iter().any(|parent| root.starts_with(parent)) {
                report.visit(root, Category::Other, false, 0, categories);
            }
        }
        report.usage.sort_by_key(|row| std::cmp::Reverse(row.bytes));
        report
    }

    pub fn total(&self) -> u64 {
        self.usage.iter().map(|row| row.bytes).sum()
    }

    fn visit(
        &mut self,
        path: &Path,
        inherited: Category,
        direct_child: bool,
        depth: usize,
        categories: &[(PathBuf, Category)],
    ) {
        let (category, category_root) = categories
            .iter()
            .find(|(root, _)| root == path)
            .map_or((inherited, false), |(_, category)| (*category, true));
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() => {
                let row = &mut self.usage[category as usize];
                row.bytes += metadata.len();
                if direct_child && !category_root && category.can_remove(path) {
                    row.removable_count += 1;
                    let index = row.files.partition_point(|file| {
                        file.bytes > metadata.len()
                            || (file.bytes == metadata.len() && file.path.as_path() < path)
                    });
                    if index < FILE_LIMIT {
                        if row.files.len() == FILE_LIMIT {
                            row.files.pop();
                        }
                        row.files.insert(
                            index,
                            StoredFile {
                                path: path.to_owned(),
                                bytes: metadata.len(),
                            },
                        );
                    }
                }
            }
            Ok(metadata) if metadata.is_dir() && depth < 128 => match fs::read_dir(path) {
                Ok(entries) => {
                    for entry in entries {
                        match entry {
                            Ok(entry) => self.visit(
                                &entry.path(),
                                category,
                                category_root,
                                depth + 1,
                                categories,
                            ),
                            Err(_) => self.incomplete = true,
                        }
                    }
                }
                Err(_) => self.incomplete = true,
            },
            Ok(metadata) if metadata.is_dir() => self.incomplete = true,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => self.incomplete = true,
        }
    }
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    for unit in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        value /= 1024.0;
        if value < 1024.0 {
            return format!("{value:.1} {unit}");
        }
    }
    unreachable!("a u64 fits in EiB")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_storage_counts_nested_roots_once_and_removes_only_the_selected_file() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let data = root.join("data");
        let logs = data.join("logs");
        let config = root.join("config");
        let sessions = data.join("sessions");
        let backups = data.join("backups");
        for dir in [&logs.join("nested"), &config, &sessions, &backups] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(data.join("workspace.json"), [0; 8]).unwrap();
        fs::write(config.join("settings.json"), [0; 15]).unwrap();
        fs::write(logs.join("nested/old.log"), [0; 25]).unwrap();
        fs::write(sessions.join("p-1.txt"), [0; 100]).unwrap();
        fs::write(sessions.join("p-1.txt.tmp"), [0; 50]).unwrap();
        fs::write(backups.join("workspace.json-v1-1.json"), [0; 5]).unwrap();
        for i in 1..=30 {
            fs::write(logs.join(format!("{i}.log")), vec![0; i]).unwrap();
        }
        let scan = || {
            Report::scan_roots(
                [&data, &config, &logs, &data],
                &[
                    (data.join("workspace.json"), Category::Workspace),
                    (config.clone(), Category::Settings),
                    (logs.clone(), Category::Logs),
                    (sessions.clone(), Category::Scrollback),
                    (backups.clone(), Category::Backups),
                ],
            )
        };
        let report = scan();
        assert!(!report.incomplete);
        assert_eq!(report.total(), 668);
        assert_eq!(report.usage[0].category, Category::Logs);
        let row = &report.usage[0];
        assert_eq!(row.bytes, 490);
        assert_eq!(row.removable_count, 30);
        assert_eq!(row.files.len(), FILE_LIMIT);
        assert_eq!(row.files[0].name(), "30.log");
        assert_eq!(row.files[24].name(), "6.log");
        assert_eq!(report.usage[1].files.len(), 1);
        assert_eq!(report.usage[1].files[0].name(), "p-1.txt");

        row.files[0].remove().unwrap();
        assert!(!logs.join("30.log").exists());
        assert_eq!(fs::metadata(logs.join("29.log")).unwrap().len(), 29);
        assert_eq!(fs::metadata(data.join("workspace.json")).unwrap().len(), 8);
        assert_eq!(scan().total(), 638);
    }

    #[cfg(unix)]
    #[test]
    fn local_storage_does_not_follow_file_or_directory_links() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let logs = data.join("logs");
        let outside = temp.path().join("outside");
        fs::create_dir_all(&logs).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep.log"), [0; 100]).unwrap();
        fs::write(logs.join("keep.log"), [0; 10]).unwrap();
        symlink(outside.join("keep.log"), logs.join("file-link")).unwrap();
        symlink(&outside, logs.join("directory-link")).unwrap();
        let scan = || {
            Report::scan_roots(
                [&data, &data, &logs, &data],
                &[(logs.clone(), Category::Logs)],
            )
        };
        let report = scan();
        assert_eq!(report.total(), 10);
        assert_eq!(report.usage[0].removable_count, 1);
        fs::rename(&logs, temp.path().join("moved")).unwrap();
        symlink(&outside, &logs).unwrap();
        assert!(report.usage[0].files[0].remove().is_err());
        assert_eq!(scan().total(), 0);
        assert_eq!(fs::metadata(outside.join("keep.log")).unwrap().len(), 100);
    }
}
