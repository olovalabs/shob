use gpui::{HighlightStyle, SharedString};
use gpui_component::Rope;
use gpui_component::highlighter::{HighlightTheme, SyntaxHighlighter};
use std::io::{BufRead, BufReader};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use unicode_width::UnicodeWidthChar as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileGroup {
    Tracked,
    Untracked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffFile {
    pub group: FileGroup,
    pub path: String,
    pub additions: Option<usize>,
    pub deletions: Option<usize>,
    pub patch: SharedString,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectDiff {
    pub root: PathBuf,
    pub files: Vec<DiffFile>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeSummary {
    pub files: usize,
    pub additions: usize,
    pub deletions: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Added,
    Removed,
}

impl DiffLineKind {
    pub(crate) fn sign(self) -> &'static str {
        match self {
            Self::Context => "",
            Self::Added => "+",
            Self::Removed => "-",
        }
    }
}

pub(crate) fn patch_changes(patch: &str) -> Vec<gpui_component::input::LineChange> {
    let mut in_hunk = false;
    patch
        .lines()
        .map(|line| {
            let mut change = gpui_component::input::LineChange::default();
            if in_hunk
                && !line.is_empty()
                && let Some((kind, _)) = split_line(line)
            {
                change.added = kind == DiffLineKind::Added;
                change.deleted = kind == DiffLineKind::Removed;
            } else if !line.starts_with('\\') {
                in_hunk = line.starts_with("@@ ");
            }
            change
        })
        .collect()
}

pub struct DiffLine {
    pub kind: DiffLineKind,
    pub text: SharedString,
    pub highlights: Vec<(Range<usize>, HighlightStyle)>,
}

#[derive(Default)]
pub struct InlineDiff {
    pub hunks: Vec<Vec<DiffLine>>,
    // One number per displayed row in hunk order. Deletions refer to the old file.
    pub line_numbers: Vec<Option<usize>>,
    pub truncated: bool,
}

pub(crate) fn hunk_start(header: &str) -> Option<(usize, usize)> {
    let (old, rest) = header.strip_prefix("@@ -")?.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let start = |s: &str| s.split(',').next()?.parse().ok();
    Some((start(old)?, start(new)?))
}

impl InlineDiff {
    pub fn from_patch(path: &str, patch: &str, theme: &HighlightTheme) -> Self {
        const MAX_LINES: usize = 1500;
        const MAX_BYTES: usize = 512 * 1024;

        let mut diff = Self::default();
        let mut lines = 0;
        let mut bytes = 0;
        let (mut old, mut new) = (None, None);
        for line in patch.lines() {
            if line.starts_with("@@ ") {
                (old, new) = hunk_start(line).unzip();
                diff.hunks.push(Vec::new());
                continue;
            }
            let Some(hunk) = diff.hunks.last_mut() else {
                continue;
            };
            let Some((kind, text)) = split_line(line) else {
                continue;
            };
            if lines == MAX_LINES || bytes + text.len() > MAX_BYTES {
                diff.truncated = true;
                break;
            }
            lines += 1;
            bytes += text.len();
            diff.line_numbers.push(if kind == DiffLineKind::Removed {
                old
            } else {
                new
            });
            if kind != DiffLineKind::Added {
                old = old.and_then(|n| n.checked_add(1));
            }
            if kind != DiffLineKind::Removed {
                new = new.and_then(|n| n.checked_add(1));
            }
            hunk.push(DiffLine {
                kind,
                text: text.into(),
                highlights: Vec::new(),
            });
        }

        diff.hunks.retain(|hunk| !hunk.is_empty());
        if !diff.hunks.is_empty() {
            let language = (patch.len() <= SyntaxHighlighter::MAX_BYTES)
                .then(|| crate::file_preview::language(path));
            for hunk in &mut diff.hunks {
                if let Some(language) = &language {
                    // Parse each side separately so deleted code cannot disrupt the new syntax tree.
                    highlight_hunk(hunk, DiffLineKind::Added, language, theme);
                    highlight_hunk(hunk, DiffLineKind::Removed, language, theme);
                }
                for line in hunk {
                    if let Some((text, offsets)) = expand_tabs(&line.text, ' ') {
                        offsets.apply(&mut line.highlights);
                        line.text = text;
                    }
                }
            }
        }
        diff
    }
}

pub(crate) fn split_line(line: &str) -> Option<(DiffLineKind, &str)> {
    match line.as_bytes().first() {
        Some(b' ') => Some((DiffLineKind::Context, &line[1..])),
        Some(b'+') => Some((DiffLineKind::Added, &line[1..])),
        Some(b'-') => Some((DiffLineKind::Removed, &line[1..])),
        None => Some((DiffLineKind::Context, "")),
        _ => None, // Includes Git's missing-final-newline notice.
    }
}

pub(crate) struct TabOffsets(Vec<(usize, usize)>);

impl TabOffsets {
    pub(crate) fn apply(&self, highlights: &mut [(Range<usize>, HighlightStyle)]) {
        let offset = |index: usize| {
            let prior = self.0.partition_point(|(end, _)| *end <= index);
            index + prior.checked_sub(1).map_or(0, |prior| self.0[prior].1)
        };
        for (range, _) in highlights {
            *range = offset(range.start)..offset(range.end);
        }
    }
}

pub(crate) fn expand_tabs(source: &str, marker: char) -> Option<(SharedString, TabOffsets)> {
    if !source.contains('\t') {
        return None;
    }
    let mut text = String::with_capacity(source.len());
    let mut column = 0;
    let mut offsets = Vec::new();
    let mut extra_bytes = 0;
    for (index, ch) in source.char_indices() {
        if ch == '\t' {
            let width = 4 - column % 4;
            text.push(marker);
            text.extend(std::iter::repeat_n(' ', width - 1));
            column += width;
            extra_bytes += marker.len_utf8() + width - 2;
            offsets.push((index + 1, extra_bytes));
        } else {
            text.push(ch);
            column += ch.width().unwrap_or_default();
        }
    }
    Some((text.into(), TabOffsets(offsets)))
}

pub(crate) fn highlight_hunk(
    lines: &mut [DiffLine],
    side: DiffLineKind,
    language: &str,
    theme: &HighlightTheme,
) {
    if !lines.iter().any(|line| line.kind == side) {
        return;
    }
    // Chat styles only context, but needs the added lines for accurate syntax.
    let excluded = if side == DiffLineKind::Removed {
        DiffLineKind::Added
    } else {
        DiffLineKind::Removed
    };
    let mut source = String::new();
    let ranges: Vec<_> = lines
        .iter()
        .map(|line| {
            if line.kind == excluded {
                return None;
            }
            let start = source.len();
            source.push_str(&line.text);
            let range = start..source.len();
            source.push('\n');
            Some(range)
        })
        .collect();

    let mut highlighter = SyntaxHighlighter::new(language);
    highlighter.update(None, &Rope::from_str(&source));
    for (line, range) in lines.iter_mut().zip(ranges) {
        let Some(range) = range else { continue };
        // Context has the same text on both sides. Prefer the working tree's styles.
        if range.is_empty()
            || range.len() > 4096
            || (side == DiffLineKind::Context && line.kind != side)
            || (side == DiffLineKind::Removed && !line.highlights.is_empty())
        {
            continue;
        }
        line.highlights = highlighter
            .styles(&range, theme)
            .into_iter()
            .filter_map(|(style_range, style)| {
                let start = style_range.start - range.start;
                let end = style_range.end - range.start;
                (start < end
                    && line.text.is_char_boundary(start)
                    && line.text.is_char_boundary(end))
                .then_some((start..end, style))
            })
            .collect();
    }
}

pub fn summary(directory: PathBuf) -> Result<ChangeSummary, String> {
    let diff = load_impl(directory, false)?;
    Ok(ChangeSummary {
        files: diff.files.len(),
        additions: diff.files.iter().filter_map(|file| file.additions).sum(),
        deletions: diff.files.iter().filter_map(|file| file.deletions).sum(),
    })
}

fn git_command(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(root)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0");
    cmd
}

fn git(root: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    git_command(root, args)
        .output()
        .map_err(|e| format!("Could not run Git: {e}"))
}

fn checked(root: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    let output = git(root, args)?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

const TRACKED_PATCH: &[&str] = &[
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-renames",
    "--no-color",
    "--unified=3",
    "HEAD",
    "--",
];

fn tracked_patch(root: &Path, path: &str) -> Result<SharedString, String> {
    let mut args = TRACKED_PATCH.to_vec();
    args.push(path);
    let output = checked(root, &args)?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned().into())
}

// Trust the NUL-delimited numstat paths, not a parser for Git's quoted filenames.
// Require an exact header for every file in order. A config override, submodule
// log, type change or concurrent edit can invalidate the batch; discard it whole.
fn read_tracked_patches(mut reader: impl BufRead, files: &[DiffFile]) -> Option<Vec<SharedString>> {
    let mut patches = Vec::with_capacity(files.len());
    let mut patch = Vec::new();
    reader.read_until(b'\n', &mut patch).ok()?;
    for file in files {
        if patch != format!("diff --git a/{0} b/{0}\n", file.path).as_bytes() {
            return None;
        }
        loop {
            let start = patch.len();
            let count = reader.read_until(b'\n', &mut patch).ok()?;
            let line = &patch[start..];
            if line.starts_with(b"Submodule ") {
                return None;
            }
            if count == 0 || line.starts_with(b"diff ") {
                let next = patch.split_off(start);
                let text = String::from_utf8(patch)
                    .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
                patches.push(text.into());
                patch = next;
                break;
            }
        }
    }
    patch.is_empty().then_some(patches)
}

fn batched_tracked_patches(root: &Path, files: &[DiffFile]) -> Option<Vec<SharedString>> {
    let mut child = git_command(root, TRACKED_PATCH)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let patches = child
        .stdout
        .take()
        .and_then(|out| read_tracked_patches(BufReader::new(out), files));
    // Reap even on malformed output; the per-path fallback reports Git errors.
    if !child.wait().ok()?.success() {
        return None;
    }
    patches
}

fn no_index(root: &Path, path: &str, numstat: bool) -> Result<std::process::Output, String> {
    let mut args = vec!["diff", "--no-index", "--no-ext-diff", "--no-textconv"];
    if numstat {
        args.extend(["--numstat", "-z"]);
    } else {
        args.extend(["--no-color", "--unified=3", "--"]);
    }
    if numstat {
        args.push("--");
    }
    args.extend(["/dev/null", path]);
    let out = git(root, &args)?;
    if matches!(out.status.code(), Some(0 | 1)) {
        Ok(out)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

fn counts(record: &[u8]) -> Option<(Option<usize>, Option<usize>, String)> {
    let mut fields = record.splitn(3, |b| *b == b'\t');
    let added = std::str::from_utf8(fields.next()?).ok()?.parse().ok();
    let deleted = std::str::from_utf8(fields.next()?).ok()?.parse().ok();
    let path = String::from_utf8_lossy(fields.next()?).into_owned();
    Some((added, deleted, path))
}

pub fn load(directory: PathBuf) -> Result<ProjectDiff, String> {
    load_impl(directory, true)
}

fn load_impl(directory: PathBuf, with_patches: bool) -> Result<ProjectDiff, String> {
    let root_output = checked(&directory, &["rev-parse", "--show-toplevel"])
        .map_err(|e| format!("Not a Git repository: {e}"))?;
    let root = PathBuf::from(
        String::from_utf8_lossy(&root_output.stdout)
            .trim_end_matches(['\n', '\r'])
            .to_string(),
    );
    let has_head = git(&root, &["rev-parse", "--verify", "HEAD"])?
        .status
        .success();
    let mut files = Vec::new();
    if has_head {
        let stats = checked(
            &root,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--numstat",
                "-z",
                "HEAD",
                "--",
            ],
        )?;
        for record in stats.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()) {
            if let Some((additions, deletions, path)) = counts(record) {
                files.push(DiffFile {
                    group: FileGroup::Tracked,
                    path,
                    additions,
                    deletions,
                    patch: SharedString::default(),
                });
            }
        }
        if with_patches {
            if files.len() > 1
                && let Some(patches) = batched_tracked_patches(&root, &files)
            {
                for (file, patch) in files.iter_mut().zip(patches) {
                    file.patch = patch;
                }
            } else {
                for file in &mut files {
                    file.patch = tracked_patch(&root, &file.path)?;
                }
            }
        }
    }
    // In a new repository, compare every present tracked file to an empty tree.
    // Untracked files are included separately for both new and existing repos.
    let mut paths = Vec::new();
    if !has_head {
        let tracked = checked(&root, &["ls-files", "-z"])?;
        paths.extend(
            tracked
                .stdout
                .split(|b| *b == 0)
                .filter(|p| !p.is_empty())
                .map(|p| (String::from_utf8_lossy(p).into_owned(), FileGroup::Tracked)),
        );
    }
    let untracked = checked(&root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    paths.extend(
        untracked
            .stdout
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| {
                (
                    String::from_utf8_lossy(p).into_owned(),
                    FileGroup::Untracked,
                )
            }),
    );
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    paths.dedup_by(|a, b| a.0 == b.0);
    for (path, group) in paths {
        if !root.join(&path).is_file() {
            continue;
        }
        let stat = no_index(&root, &path, true)?;
        let Some((additions, deletions, _)) =
            counts(stat.stdout.split(|b| *b == 0).next().unwrap_or_default())
        else {
            continue;
        };
        let patch = if with_patches {
            SharedString::from(
                String::from_utf8_lossy(&no_index(&root, &path, false)?.stdout).into_owned(),
            )
        } else {
            SharedString::default()
        };
        files.push(DiffFile {
            group,
            path,
            additions,
            deletions,
            patch,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(ProjectDiff { root, files })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Repo(PathBuf);
    impl Repo {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "shob-diff-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            let repo = Self(path);
            repo.run(&["init", "-q"]);
            repo.run(&["config", "user.name", "Test"]);
            repo.run(&["config", "user.email", "test@example.com"]);
            repo
        }
        fn run(&self, args: &[&str]) {
            let result = git(&self.0, args).unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        fn write(&self, path: &str, text: &[u8]) {
            std::fs::write(self.0.join(path), text).unwrap();
        }
    }
    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn combines_index_worktree_and_untracked_against_head() {
        let repo = Repo::new();
        repo.write("file with space.txt", b"one\ntwo\n");
        repo.run(&["add", "."]);
        repo.run(&["commit", "-qm", "base"]);
        repo.write("file with space.txt", b"one\nstaged\n");
        repo.run(&["add", "."]);
        repo.write("file with space.txt", b"one\nstaged\nworktree\n");
        repo.write("new.txt", b"new\nfile\n");
        let diff = load(repo.0.clone()).unwrap();
        assert_eq!(
            summary(repo.0.clone()).unwrap(),
            ChangeSummary {
                files: 2,
                additions: 4,
                deletions: 1
            }
        );
        assert_eq!(diff.files.len(), 2);
        let tracked = &diff.files[0];
        assert_eq!(tracked.path, "file with space.txt");
        assert_eq!(tracked.group, FileGroup::Tracked);
        assert_eq!(diff.files[1].group, FileGroup::Untracked);
        assert_eq!((tracked.additions, tracked.deletions), (Some(2), Some(1)));
        assert!(tracked.patch.contains("+worktree"));
        let inline = InlineDiff::from_patch(
            &tracked.path,
            &tracked.patch,
            &HighlightTheme::default_light(),
        );
        assert_eq!(
            inline.hunks[0]
                .iter()
                .map(|line| (line.kind, line.text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (DiffLineKind::Context, "one"),
                (DiffLineKind::Removed, "two"),
                (DiffLineKind::Added, "staged"),
                (DiffLineKind::Added, "worktree"),
            ],
        );
        assert_eq!(
            (diff.files[1].additions, diff.files[1].deletions),
            (Some(2), Some(0))
        );
    }

    #[test]
    fn batched_patches_match_git_for_each_tracked_file_and_fall_back_on_custom_headers() {
        let repo = Repo::new();
        repo.run(&["config", "diff.noprefix", "false"]);
        repo.run(&["config", "diff.mnemonicPrefix", "false"]);
        repo.run(&["config", "core.filemode", "false"]);
        repo.write("a file", b"old\n");
        repo.write("binary", b"\0old");
        repo.write("deleted", b"deleted\n");
        repo.write("mode", b"unchanged\n");
        repo.run(&["add", "."]);
        repo.run(&["commit", "-qm", "base"]);
        repo.write("a file", b"staged\n");
        repo.write("added", b"new\n");
        repo.run(&["add", "."]);
        repo.run(&["update-index", "--chmod=+x", "mode"]);
        repo.write("a file", b"staged\ndiff --git a/binary b/binary\nworktree");
        repo.write("binary", b"\0new");
        std::fs::remove_file(repo.0.join("deleted")).unwrap();
        repo.write("untracked", b"untracked\n");

        let diff = load(repo.0.clone()).unwrap();
        assert_eq!(diff.files.len(), 6);
        let tracked = &diff.files[..5];
        let patches = batched_tracked_patches(&repo.0, tracked).expect("ordinary Git headers");
        for (file, patch) in tracked.iter().zip(patches) {
            assert_eq!(file.group, FileGroup::Tracked);
            assert_eq!(patch, tracked_patch(&repo.0, &file.path).unwrap());
            assert_eq!(file.patch, patch);
        }
        assert!(tracked[0].patch.contains("+diff --git a/binary b/binary"));
        assert!(tracked[4].patch.contains("new mode 100755"));
        assert_eq!(diff.files[5].group, FileGroup::Untracked);

        repo.run(&["config", "diff.noprefix", "true"]);
        assert!(batched_tracked_patches(&repo.0, tracked).is_none());
        let fallback = load(repo.0.clone()).unwrap();
        for file in &fallback.files[..5] {
            assert_eq!(file.patch, tracked_patch(&repo.0, &file.path).unwrap());
        }
    }

    #[test]
    fn annotation_lines_track_each_side_across_hunks_and_missing_newlines() {
        let patch = "@@ -7,4 +10,3 @@\n unchanged\n-old\n-removed\n\\ No newline at end of file\n+new\n context\n@@ -99 +101 @@\n-a\n+b";
        let diff = InlineDiff::from_patch("x", patch, &HighlightTheme::default_light());
        assert_eq!(diff.line_numbers, [10, 8, 9, 11, 12, 99, 101].map(Some));
    }

    #[test]
    fn inline_diff_preserves_code_prefixes_and_highlights_each_side() {
        let patch = "diff --git a/example.rs b/example.rs\n--- a/example.rs\n+++ b/example.rs\n\
                     @@ -1,3 +1,3 @@\n fn example() {\n-\tlet value = \"旧\";\n+\tlet value = \"新\";\n }\n\
                     @@ -9 +9 @@\n-/// Old comment\n+/// New comment\n\\ No newline at end of file\n";
        let diff = InlineDiff::from_patch("example.rs", patch, &HighlightTheme::default_light());
        assert_eq!(diff.hunks.len(), 2);
        assert_eq!(diff.hunks[0].len(), 4);
        assert_eq!(diff.hunks[1].len(), 2);
        for line in &diff.hunks[0][1..3] {
            assert!(line.text.starts_with("    let value"));
            assert!(line.highlights.iter().any(|(range, style)| {
                style.color.is_some() && &line.text[range.clone()] == "let"
            }));
        }
        assert_eq!(diff.hunks[1][1].text, "/// New comment");

        // File headers aren't markers; identical prefixes inside a hunk are source.
        let raw = format!(
            "{patch}Working tree changes\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n--- old\n+++ new\n"
        );
        let changes = patch_changes(&raw);
        let marked: Vec<_> = raw
            .lines()
            .zip(changes)
            .filter_map(|(line, change)| {
                (change.added || change.deleted).then_some((line, change.added))
            })
            .collect();
        assert_eq!(
            marked,
            [
                ("-\tlet value = \"旧\";", false),
                ("+\tlet value = \"新\";", true),
                ("-/// Old comment", false),
                ("+/// New comment", true),
                ("--- old", false),
                ("+++ new", true),
            ]
        );

        let large = format!("{patch}+{}", "x".repeat(SyntaxHighlighter::MAX_BYTES));
        let diff = InlineDiff::from_patch("example.rs", &large, &HighlightTheme::default_light());
        assert!(diff.hunks[0][1].text.starts_with("    let value"));
        assert!(
            diff.hunks
                .iter()
                .flatten()
                .all(|line| line.highlights.is_empty())
        );
    }

    #[test]
    fn preserves_dotfiles_and_lockfiles_and_respects_gitignore() {
        let repo = Repo::new();
        repo.write(".gitignore", b"ignored.log\ntracked.lock\n");
        repo.write("tracked.lock", b"old\n");
        repo.run(&["add", ".gitignore"]);
        repo.run(&["add", "-f", "tracked.lock"]);
        repo.run(&["commit", "-qm", "base"]);
        repo.write(".gitignore", b"ignored.log\ntracked.lock\nmore\n");
        repo.write("tracked.lock", b"new\n");
        repo.write(".new-config", b"visible\n");
        repo.write("ignored.log", b"ignored\n");
        let diff = load(repo.0.clone()).unwrap();
        assert_eq!(
            diff.files
                .iter()
                .map(|file| (file.path.as_str(), file.group))
                .collect::<Vec<_>>(),
            vec![
                (".gitignore", FileGroup::Tracked),
                (".new-config", FileGroup::Untracked),
                ("tracked.lock", FileGroup::Tracked)
            ]
        );
    }

    #[test]
    fn shows_unborn_repository_and_binary_files() {
        let repo = Repo::new();
        repo.write("staged.txt", b"one\ntwo\n");
        repo.run(&["add", "staged.txt"]);
        repo.write("binary.dat", b"\0\x01\x02");
        let diff = load(repo.0.clone()).unwrap();
        assert_eq!(diff.files.len(), 2);
        assert_eq!(diff.files[0].group, FileGroup::Untracked);
        assert_eq!(diff.files[1].group, FileGroup::Tracked);
        assert_eq!(
            (diff.files[0].additions, diff.files[0].deletions),
            (None, None)
        );
        assert_eq!(
            (diff.files[1].additions, diff.files[1].deletions),
            (Some(2), Some(0))
        );
    }
}
