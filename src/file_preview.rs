use gpui::{App, AppContext as _, Entity, Pixels, Styled, px};
use gpui_component::input::{Input, InputState, LineChange, LineChangeStyle};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) mod media;

pub(crate) fn media_viewer(root: &Path, path: &str, cx: &mut App) -> Option<Entity<media::Viewer>> {
    let source = media::Source::parse(path)?;
    Some(cx.new(|cx| media::Viewer::new(root.to_owned(), source, cx)))
}

const MAX_BYTES: u64 = 4 * 1024 * 1024;

pub(super) fn code_line_height(size: u8) -> Pixels {
    px((f32::from(size) * 1.5).ceil())
}

pub(super) fn style_code<T: Styled>(
    element: T,
    prefs: crate::appearance::Preferences,
    cx: &App,
) -> T {
    let element = element
        .font_family(prefs.code_family(cx))
        .font_weight(prefs.code_style.weight())
        .text_size(px(f32::from(prefs.code_size)))
        .line_height(code_line_height(prefs.code_size));
    if prefs.code_style.italic() {
        element.italic()
    } else {
        element.not_italic()
    }
}

pub(super) fn code_editor(input: &Entity<InputState>, patch: bool, cx: &App) -> Input {
    let prefs = crate::appearance::current(cx);
    let markers = match (patch, prefs.diff_markers) {
        (false, false) => LineChangeStyle::Color,
        (false, true) => LineChangeStyle::Signs,
        (true, false) => LineChangeStyle::PatchColor,
        (true, true) => LineChangeStyle::PatchSigns,
    };
    style_code(Input::new(input), prefs, cx)
        .line_change_style(markers)
        .appearance(false)
        .bordered(false)
        .size_full()
}

pub(super) fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["md", "markdown", "mdown"]
                .iter()
                .any(|markdown| ext.eq_ignore_ascii_case(markdown))
        })
}

pub fn read_markdown(path: &Path) -> Result<String, &'static str> {
    let file = std::fs::File::open(path).map_err(|_| "Could not open Markdown file.")?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read Markdown file.")?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("File is larger than the 4 MiB preview limit.");
    }
    let content = String::from_utf8(bytes).map_err(|_| "File is not valid UTF-8 text.")?;
    let mut html = String::new();
    let options = pulldown_cmark::Options::ENABLE_TABLES
        | pulldown_cmark::Options::ENABLE_STRIKETHROUGH
        | pulldown_cmark::Options::ENABLE_TASKLISTS
        | pulldown_cmark::Options::ENABLE_FOOTNOTES;
    pulldown_cmark::html::push_html(
        &mut html,
        pulldown_cmark::Parser::new_ext(&content, options),
    );
    Ok(html)
}

pub struct FileContent {
    pub text: String,
    pub deleted: bool,
    pub changes: Vec<LineChange>,
}

pub fn read(root: PathBuf, path: String) -> Result<FileContent, String> {
    let full_path = root.join(&path);
    let (bytes, deleted) = match std::fs::File::open(&full_path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(MAX_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| format!("Could not read file: {e}"))?;
            (bytes, false)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let object = format!("HEAD:{path}");
            let size = Command::new("git")
                .current_dir(&root)
                .args(["cat-file", "-s", &object])
                .output()
                .map_err(|e| format!("Could not read deleted file: {e}"))?;
            if !size.status.success() {
                return Err("File no longer exists in the working tree or HEAD.".into());
            }
            let size: u64 = String::from_utf8_lossy(&size.stdout)
                .trim()
                .parse()
                .map_err(|_| "Could not determine file size.")?;
            if size > MAX_BYTES {
                return Err("File is larger than the 4 MiB preview limit.".into());
            }
            let output = Command::new("git")
                .current_dir(&root)
                .args(["show", "--no-ext-diff", &object])
                .output()
                .map_err(|e| format!("Could not read deleted file: {e}"))?;
            if !output.status.success() {
                return Err("Could not read the file from HEAD.".into());
            }
            (output.stdout, true)
        }
        Err(error) => return Err(format!("Could not open file: {error}")),
    };
    if bytes.len() as u64 > MAX_BYTES {
        return Err("File is larger than the 4 MiB preview limit.".into());
    }
    if bytes.contains(&0) {
        return Err("Binary files cannot be shown in the text editor.".into());
    }
    let text = String::from_utf8(bytes).map_err(|_| "File is not valid UTF-8 text.")?;
    let changes = line_changes(&root, &path, &text, deleted);
    Ok(FileContent {
        text,
        deleted,
        changes,
    })
}

// The preview is a snapshot, so compute markers alongside the file read rather
// than on the UI thread. A missing repository or Git failure leaves no markers.
fn line_changes(root: &Path, path: &str, text: &str, deleted: bool) -> Vec<LineChange> {
    let line_count = text.lines().count().max(1);
    let output = match Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "--show-toplevel"])
        .output()
    {
        Ok(output) if output.status.success() => output,
        _ => return Vec::new(),
    };
    let repo = PathBuf::from(
        String::from_utf8_lossy(&output.stdout)
            .trim_end_matches(['\r', '\n'])
            .to_string(),
    );
    let full_path = root.join(path);
    let Ok(relative) = full_path.strip_prefix(&repo) else {
        return Vec::new();
    };
    let Some(relative) = relative.to_str() else {
        return Vec::new();
    };
    if deleted {
        return vec![
            LineChange {
                deleted: true,
                ..Default::default()
            };
            line_count
        ];
    }
    let run = |args: &[&str]| {
        Command::new("git")
            .current_dir(&repo)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .arg("--literal-pathspecs")
            .args(args)
            .output()
    };
    let has_head = run(&["rev-parse", "--verify", "HEAD"]).is_ok_and(|out| out.status.success());
    let tracked =
        run(&["ls-files", "--error-unmatch", "--", relative]).is_ok_and(|out| out.status.success());
    if !has_head || !tracked {
        return vec![
            LineChange {
                added: true,
                ..Default::default()
            };
            line_count
        ];
    }
    let Ok(diff) = run(&[
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-renames",
        "--unified=0",
        "HEAD",
        "--",
        relative,
    ]) else {
        return Vec::new();
    };
    if !diff.status.success() {
        return Vec::new();
    }
    parse_diff_markers(&String::from_utf8_lossy(&diff.stdout), line_count)
}

fn parse_diff_markers(patch: &str, line_count: usize) -> Vec<LineChange> {
    let mut changes = vec![LineChange::default(); line_count];
    for header in patch.lines().filter(|line| line.starts_with("@@ -")) {
        let mut parts = header.split_whitespace();
        let (_, Some(old), Some(new)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let parse = |part: &str| -> Option<(usize, usize)> {
            let mut numbers = part.get(1..)?.split(',');
            let start = numbers.next()?.parse().ok()?;
            let count = numbers.next().map_or(Some(1), |n| n.parse().ok())?;
            Some((start, count))
        };
        let (Some((_, old_count)), Some((start, new_count))) = (parse(old), parse(new)) else {
            continue;
        };
        let first = start.saturating_sub(1);
        for change in changes
            .iter_mut()
            .take(first.saturating_add(new_count).min(line_count))
            .skip(first)
        {
            if old_count == 0 {
                change.added = true;
            } else {
                change.modified = true;
            }
        }
        if old_count > new_count && line_count > 0 {
            // A zero-length new range is positioned after `start`; otherwise
            // mark the line after the replacement, clamped at the file end.
            let boundary = if new_count == 0 {
                start
            } else {
                first.saturating_add(new_count)
            };
            changes[boundary.min(line_count - 1)].deleted = true;
        }
    }
    changes
}

/// Resolve local paths and file URLs without routing network URLs into the editor.
pub fn local_link_path(target: &str, base: &Path) -> Option<PathBuf> {
    if target.is_empty() || target.starts_with('#') {
        return None;
    }
    let (target, _, _) = terminal::hyperlink::parse_path_with_position(target);
    let url = match url::Url::parse(&target) {
        Ok(url) => url,
        Err(url::ParseError::RelativeUrlWithoutBase) => url::Url::from_directory_path(base)
            .ok()?
            .join(&target)
            .ok()?,
        Err(_) => return None,
    };
    if url.scheme() != "file" {
        return None;
    }
    url.to_file_path().ok()
}

pub fn language(path: &str) -> String {
    let name = Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "makefile" | "gnumakefile" | "bsdmakefile" => return "make".into(),
        "cmakelists.txt" => return "cmake".into(),
        "gemfile" | "rakefile" | "guardfile" | "podfile" | "vagrantfile" => return "ruby".into(),
        ".bashrc" | ".bash_profile" | ".profile" | ".zshrc" | ".zprofile" => return "bash".into(),
        _ => {}
    }
    match Path::new(&lower)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
    {
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "h" => "c",
        "hh" | "hpp" | "hxx" | "cxx" | "cc" | "c++" => "cpp",
        "sh" | "bash" | "zsh" => "bash",
        "cs" => "csharp",
        "py" | "pyi" | "pyw" => "python",
        "rb" | "gemspec" => "ruby",
        "rs" => "rust",
        "md" | "markdown" | "mdown" => "markdown",
        "yml" => "yaml",
        "ex" | "exs" => "elixir",
        "graphql" | "gql" => "graphql",
        "patch" => "diff",
        "htm" => "html",
        "jsonc" => "json",
        extension => extension,
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    #[test]
    fn markdown_preview_limits_input_and_reports_read_errors() {
        let path = std::env::temp_dir().join(format!(
            "shob-markdown-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, "# Hello").unwrap();
        assert!(read_markdown(&path).unwrap().contains("<h1>Hello</h1>"));
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        assert_eq!(
            read_markdown(&path),
            Err("File is larger than the 4 MiB preview limit.")
        );
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read_markdown(&path), Err("Could not open Markdown file."));
    }

    #[test]
    fn registered_highlight_queries_compile() {
        use gpui_component::highlighter::LanguageRegistry;
        let registry = LanguageRegistry::singleton();
        for name in registry.languages() {
            let config = registry.language(&name).unwrap();
            if name == "text" {
                continue;
            }
            assert!(
                !config.highlights.is_empty(),
                "{name} has no highlight query"
            );
            tree_sitter::Query::new(&config.language, &config.highlights)
                .unwrap_or_else(|error| panic!("{name}: {error}"));
        }
    }

    #[test]
    fn preview_highlighters_produce_styles_for_code() {
        use gpui_component::highlighter::{HighlightTheme, SyntaxHighlighter};
        for (path, source) in [
            ("main.rs", "fn main() { let n = 1; }"),
            ("main.py", "def main():\n    return 42\n"),
            ("app.tsx", "const App = () => <div>Hello</div>;"),
            ("main.go", "package main\nfunc main() {}"),
            ("query.graphql", "query { viewer { name } } # comment"),
            (
                "schema.proto",
                "syntax = \"proto3\"; message User { string name = 1; }",
            ),
        ] {
            let text = gpui_component::Rope::from_str(source);
            let mut highlighter = SyntaxHighlighter::new(&language(path));
            highlighter.update(None, &text);
            assert!(
                highlighter
                    .styles(&(0..source.len()), &HighlightTheme::default_dark())
                    .iter()
                    .any(|(_, style)| style.color.is_some()),
                "{path} produced no styles"
            );
        }
    }

    #[test]
    fn jsx_and_tsx_highlight_code_and_markup_together() {
        use gpui_component::highlighter::{HighlightTheme, SyntaxHighlighter};
        let source = "const page = <section title=\"Hello\">{render(42)}</section>;";
        for path in ["page.jsx", "page.tsx"] {
            let mut syntax = SyntaxHighlighter::new(&language(path));
            syntax.update(None, &gpui_component::Rope::from_str(source));
            let theme = HighlightTheme::default_dark();
            let styles = syntax.styles(&(0..source.len()), &theme);
            for (token, capture) in [
                ("const", "keyword"),
                ("section", "tag"),
                ("title", "attribute"),
                ("Hello", "string"),
                ("render", "function"),
                ("42", "number"),
            ] {
                let offset = source.find(token).unwrap();
                let color = styles
                    .iter()
                    .find(|(range, _)| range.contains(&offset))
                    .and_then(|(_, style)| style.color);
                assert_eq!(
                    color,
                    theme.style(capture).unwrap().color,
                    "{path}: {token}"
                );
            }
        }
    }

    #[test]
    fn large_grammars_highlight_or_fall_back_to_plain_text() {
        use gpui_component::highlighter::{HighlightTheme, SyntaxHighlighter};
        for (path, source) in [
            ("main.cpp", "namespace example { class Sample {}; }"),
            ("main.cs", "class Example { int value = 42; }"),
            ("main.scala", "object Main { val n = 1 }"),
            ("query.sql", "SELECT id FROM users;"),
            ("main.swift", "let greeting = \"hello\""),
        ] {
            let mut highlighter = SyntaxHighlighter::new(&language(path));
            highlighter.update(None, &gpui_component::Rope::from_str(source));
            let styles = highlighter.styles(&(0..source.len()), &HighlightTheme::default_dark());
            assert_eq!(
                styles.iter().any(|(_, style)| style.color.is_some()),
                cfg!(feature = "full-highlighting"),
                "{path}"
            );
        }
    }

    #[test]
    fn detects_languages_from_common_filenames_and_extensions() {
        for (path, expected) in [
            ("src/main.rs", "rust"),
            ("src/App.tsx", "tsx"),
            ("src/App.jsx", "javascript"),
            ("script.py", "python"),
            ("Makefile", "make"),
            ("CMakeLists.txt", "cmake"),
            ("Gemfile", "ruby"),
            (".bashrc", "bash"),
            ("settings.YML", "yaml"),
            ("change.patch", "diff"),
            ("unknown.filetype", "filetype"),
        ] {
            assert_eq!(language(path), expected, "{path}");
        }
    }

    #[test]
    fn resolves_local_links_without_intercepting_web_urls() {
        let base = Path::new("/tmp/my-project");
        assert_eq!(
            local_link_path("src/App.svelte", base),
            Some(base.join("src/App.svelte"))
        );
        assert_eq!(
            local_link_path("file:///tmp/hello%20world.rs", base),
            Some(PathBuf::from("/tmp/hello world.rs"))
        );
        assert_eq!(
            local_link_path("src/main.rs:12:3", base),
            Some(base.join("src/main.rs"))
        );
        assert_eq!(local_link_path("https://example.com/a.md", base), None);
        assert_eq!(local_link_path("#section", base), None);
    }

    #[test]
    fn marks_staged_unstaged_added_and_deleted_lines_against_head() {
        let dir = std::env::temp_dir().join(format!(
            "shob-markers-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(&dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        std::fs::write(dir.join("sample.txt"), "one\ntwo\nthree\nfour\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "base"]);
        std::fs::write(dir.join("sample.txt"), "one\nchanged\nthree\nfour\n").unwrap();
        git(&["add", "sample.txt"]);
        std::fs::write(dir.join("sample.txt"), "one\nchanged\nthree\nfour\nnew\n").unwrap();
        let file = read(dir.clone(), "sample.txt".into()).unwrap();
        assert!(file.changes[1].modified);
        assert!(file.changes[4].added);
        assert_eq!(file.changes[0], LineChange::default());
        std::fs::write(dir.join("new.txt"), "new\nfile\n").unwrap();
        assert!(
            read(dir.clone(), "new.txt".into())
                .unwrap()
                .changes
                .iter()
                .all(|line| line.added)
        );
        std::fs::write(dir.join("sample.txt"), "one\nthree\nfour\n").unwrap();
        assert!(read(dir.clone(), "sample.txt".into()).unwrap().changes[1].deleted);
        std::fs::remove_file(dir.join("sample.txt")).unwrap();
        assert!(
            read(dir.clone(), "sample.txt".into())
                .unwrap()
                .changes
                .iter()
                .all(|line| line.deleted)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reads_text_rejects_binary_and_loads_deleted_from_head() {
        let dir = std::env::temp_dir().join(format!(
            "shob-file-preview-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(&dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        std::fs::write(dir.join("file.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.join("binary.bin"), [0, 1, 2]).unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "base"]);
        let live = read(dir.clone(), "file.rs".into()).unwrap();
        assert_eq!(live.text, "fn main() {}\n");
        assert!(!live.deleted);
        assert!(
            read(dir.clone(), "binary.bin".into())
                .err()
                .unwrap()
                .contains("Binary")
        );
        std::fs::remove_file(dir.join("file.rs")).unwrap();
        let deleted = read(dir.clone(), "file.rs".into()).unwrap();
        assert_eq!(deleted.text, "fn main() {}\n");
        assert!(deleted.deleted);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
