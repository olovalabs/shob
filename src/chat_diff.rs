use crate::project_diff::{self, DiffLine, DiffLineKind, TabOffsets};
use gpui::{HighlightStyle, SharedString};
use gpui_component::highlighter::HighlightTheme;
use serde_json::Value;
use std::ops::Range;

use DiffLineKind::{Added, Context, Removed};

pub(crate) const MAX_FILES: usize = 8;
pub(crate) const MAX_BYTES: usize = 64 * 1024;
pub(crate) const MAX_PATH: usize = 4096;
const MAX_ROWS: usize = 80;
const MAX_DETAIL_ROWS: usize = 1500;
pub(crate) const DRAFT_ROWS: usize = 12;
const MAX_LINE: usize = 4096;
const CONTEXT: usize = 3;

#[derive(Default)]
pub(crate) struct Preview {
    pub files: Vec<File>,
    pub truncated: bool,
    pub replace_all: bool,
    pub applied: bool,
}

pub(crate) struct File {
    pub path: String,
    pub patch: SharedString,
    pub rows: Vec<Row>,
    pub counts: Option<(usize, usize)>,
    format: Format,
    incomplete: bool,
    // Parse actual tabs, not the visible arrows, then shift the style ranges.
    tabs: Vec<(usize, SharedString, Option<TabOffsets>)>,
}

pub(crate) struct Row {
    pub number: Option<usize>,
    pub old_number: Option<usize>,
    pub kind: DiffLineKind,
    pub text: SharedString,
    pub gap: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Applied,
    Patch,
    Write,
    HashlineDraft,
}

impl Preview {
    pub(crate) fn applied(files: Vec<(String, String)>) -> Option<Self> {
        let mut preview = Self {
            truncated: files.len() > MAX_FILES,
            applied: true,
            ..Self::default()
        };
        let mut remaining = MAX_BYTES;
        for (path, mut patch) in files.into_iter().take(MAX_FILES) {
            let cut = patch.len() > remaining;
            if cut {
                patch = prefix(&patch, remaining).to_owned();
            }
            remaining -= patch.len();
            preview.add(&path, patch, Format::Applied, cut);
            if cut {
                break;
            }
        }
        preview.finish()
    }

    pub(crate) fn acp_proposal(call: &Value) -> Option<Self> {
        let mut preview = Self::default();
        let mut remaining = MAX_BYTES;
        if let Some(items) = call["content"].as_array() {
            for item in items
                .iter()
                .take(MAX_ROWS)
                .filter(|item| item["type"] == "diff")
            {
                if preview.files.len() == MAX_FILES {
                    preview.truncated = true;
                    break;
                }
                let path = item["path"].as_str()?;
                let old = item["oldText"].as_str().unwrap_or_default();
                let new = item["newText"].as_str()?;
                if old.len() > remaining || new.len() > remaining - old.len() {
                    preview.truncated = true;
                    break;
                }
                let mut patch = String::new();
                append_edit(&mut patch, old, new);
                if patch.len() > remaining {
                    preview.truncated = true;
                    break;
                }
                remaining -= patch.len().max(old.len() + new.len());
                preview.add(path, patch, Format::Patch, false);
            }
            preview.truncated |= items.len() > MAX_ROWS;
        }
        if !preview.files.is_empty() {
            return Some(preview);
        }
        if call["kind"] == "edit" {
            return Self::input("edit", &call["rawInput"]);
        }
        None
    }

    pub(crate) fn input(name: &str, input: &Value) -> Option<Self> {
        let write = match name.to_ascii_lowercase().as_str() {
            "write" | "write_file" | "create_file" => true,
            "edit" | "multiedit" | "multi_edit" | "str_replace" | "str_replace_editor"
            | "patch" | "apply_patch" => false,
            _ => return None,
        };
        let path = field(input, &["path", "file_path", "filePath"]).unwrap_or_default();
        let mut preview = Self::default();
        let patch = field(
            input,
            &[
                "patch",
                "patchText",
                "patch_text",
                "diff",
                "input",
                "_input",
            ],
        )
        .or_else(|| {
            input
                .as_str()
                .filter(|s| !prefix(s, MAX_BYTES).trim_start().starts_with(['[', '{']))
        });
        if !write && let Some(text) = patch {
            let source = prefix(text, MAX_BYTES).trim_start();
            if source.starts_with("@@:") {
                if text.len() > MAX_BYTES {
                    return None;
                }
                preview.find_replace(source)?;
            } else {
                // Hashline PUT/CUT bodies have no old text. A leading '+' is
                // not an addition there: it can replace or move a whole block.
                if source.starts_with("# ")
                    || source.lines().any(|line| {
                        line.starts_with("PUT ")
                            || line.starts_with("CUT ")
                            || line.starts_with('¶')
                    })
                {
                    return None;
                }
                preview.patch(path, prefix(text, MAX_BYTES), text.len() > MAX_BYTES);
            }
        } else if write
            || (input.is_object() && input.get("edits").is_none() && field(input, OLD).is_none())
        {
            let text = field(input, &["content", "text", "file_text"])
                .or_else(|| field(input, NEW))
                .or_else(|| input.as_str())?;
            preview.add(
                path,
                prefix(text, MAX_BYTES).to_owned(),
                Format::Write,
                text.len() > MAX_BYTES,
            );
        } else {
            let (patch, cut, replace_all) = edit_patch(input.get("edits").unwrap_or(input))?;
            preview.replace_all = replace_all;
            preview.add(path, patch, Format::Patch, cut);
        }
        preview.finish()
    }

    /// Pre-execution projection. Favor the most recent Write lines. For
    /// hashlines, only show the requested operations and provided text: no
    /// working-copy reads or guessed deletion/addition counts.
    pub(crate) fn draft_input(name: &str, input: &Value) -> Option<Self> {
        if matches!(name, "write" | "write_file" | "create_file") {
            let path = field(input, &["path", "file_path", "filePath"])?;
            let contents =
                field(input, &["content", "text", "file_text"]).or_else(|| field(input, NEW))?;
            let lines: Vec<_> = contents.lines().rev().take(DRAFT_ROWS).collect();
            let skipped = contents.lines().count().saturating_sub(lines.len());
            let mut body = lines.into_iter().rev().collect::<Vec<_>>().join("\n");
            if contents.ends_with('\n') {
                body.push('\n');
            }
            let mut preview = Self::default();
            preview.add(path, body, Format::Write, false);
            for file in &mut preview.files {
                for (i, row) in file.rows.iter_mut().enumerate() {
                    row.number = Some(skipped + i + 1);
                }
            }
            preview.truncated |= skipped != 0;
            return preview.finish();
        }
        if let Some(payload) = field(input, &["input", "_input", "patch", "diff"])
            && let Some(preview) = Self::hashline_draft(payload)
        {
            return Some(preview);
        }
        Self::input(name, input)
    }

    fn hashline_draft(payload: &str) -> Option<Self> {
        let payload = payload.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        let payload = payload
            .strip_prefix("*** Begin Patch")
            .unwrap_or(payload)
            .trim_start();
        if !payload.starts_with('[') {
            return None;
        }
        let mut preview = Self::default();
        let mut latest: Option<String> = None;
        let mut body = String::new();
        let mut line_edit = false;
        let path_from = |line: &str| -> Option<String> {
            let header = line.trim_end().strip_prefix('[')?.strip_suffix(']')?.trim();
            let path = header
                .rsplit_once('#')
                .filter(|(_, tag)| tag.len() == 4 && tag.bytes().all(|b| b.is_ascii_hexdigit()))
                .map_or(header, |(path, _)| path)
                .trim()
                .trim_matches(['"', '\'']);
            (!path.is_empty() && path.len() <= MAX_PATH).then(|| path.to_owned())
        };
        for line in payload.lines() {
            if let Some(path) = path_from(line) {
                if let Some(path) = latest.take() {
                    preview.add(
                        &path,
                        std::mem::take(&mut body),
                        Format::HashlineDraft,
                        false,
                    );
                    if preview.files.len() == MAX_FILES {
                        preview.truncated = true;
                        return preview.finish();
                    }
                }
                latest = Some(path);
                line_edit = false;
                continue;
            }
            if latest.is_none() {
                continue;
            }
            if matches!(
                line.split_ascii_whitespace().next(),
                Some("PUT" | "CUT" | "MV" | "REM")
            ) {
                line_edit = true;
            } else if !line_edit || (!line.starts_with('+') && !line.is_empty()) {
                continue;
            }
            body.push_str(line);
            body.push('\n');
        }
        if let Some(path) = latest {
            preview.add(&path, body, Format::HashlineDraft, false);
        }
        preview.finish()
    }

    fn finish(self) -> Option<Self> {
        (!self.files.is_empty()).then_some(self)
    }

    // Show the requested text, not a guess at fuzzy matches on disk.
    fn find_replace(&mut self, source: &str) -> Option<()> {
        let mut lines = source.lines().peekable();
        lines.next_if_eq(&"@@:begin");
        let mut remaining = MAX_BYTES;
        while let Some(header) = lines.next() {
            if matches!(header, "@@:end" | "*** End Patch") && lines.peek().is_none() {
                break;
            }
            let path = header.strip_prefix("@@:open ")?.trim();
            let decoded;
            let path = if path.starts_with('"') {
                decoded = serde_json::from_str::<String>(path).ok()?;
                &decoded
            } else {
                path
            };
            if path.is_empty() || path.len() > MAX_PATH {
                return None;
            }
            if self.files.len() == MAX_FILES {
                self.truncated = true;
                break;
            }
            let mut patch = String::new();
            while lines.next_if_eq(&"@@:find").is_some() {
                let old = edit_rows(&mut lines);
                if old.is_empty() {
                    return None;
                }
                let action = lines.next()?;
                let mut new = edit_rows(&mut lines);
                match action {
                    "@@:rep" => {}
                    "@@:repn" => self.replace_all = true,
                    "@@:before" => new.push_str(&old),
                    "@@:after" => new.insert_str(0, &old),
                    _ => return None,
                }
                append_edit(&mut patch, &old, &new);
                if patch.len() > remaining {
                    return None;
                }
            }
            remaining -= patch.len();
            self.add(path, patch, Format::Patch, false);
        }
        Some(())
    }

    fn patch(&mut self, fallback: &str, patch: &str, cut: bool) {
        let mut path = fallback;
        let mut start = 0;
        let mut found = false;
        let mut git = false;
        let mut in_hunk = false;
        let mut lines = patch.split_inclusive('\n').peekable();
        let mut offset = 0;
        while let Some(raw) = lines.next() {
            let pos = offset;
            offset += raw.len();
            let line = raw.trim_end();
            let header = if line.starts_with("diff --git ") {
                git = true;
                in_hunk = false;
                fallback
            } else if line.starts_with("@@") {
                in_hunk = true;
                continue;
            } else if let Some(old) = line.strip_prefix("--- ")
                && let Some(next) = lines.peek()
                && let Some(new) = next.strip_prefix("+++ ")
                && (!in_hunk || (!git && found && patch[offset + next.len()..].starts_with("@@")))
            {
                let old = old.split('\t').next().unwrap_or_default();
                let new = new.split('\t').next().unwrap_or_default().trim_end();
                let name = if new == "/dev/null" {
                    old.strip_prefix("a/").unwrap_or(old)
                } else {
                    new.strip_prefix("b/").unwrap_or(new)
                };
                if git {
                    path = name;
                    continue;
                }
                name
            } else if let Some(name) = line
                .strip_prefix("*** Update File:")
                .or_else(|| line.strip_prefix("*** Add File:"))
                .or_else(|| line.strip_prefix("*** Delete File:"))
            {
                name.trim()
            } else if let Some(name) = line.strip_prefix("*** Move to:") {
                path = name.trim();
                continue;
            } else {
                continue;
            };
            if found {
                self.add(path, patch[start..pos].to_owned(), Format::Patch, false);
                if self.files.len() == MAX_FILES {
                    self.truncated = true;
                    return;
                }
            }
            start = pos;
            path = header;
            found = true;
        }
        let section = if self.files.is_empty() {
            patch
        } else {
            patch[start..]
                .strip_suffix("*** End Patch\n")
                .or_else(|| patch[start..].strip_suffix("*** End Patch"))
                .unwrap_or(&patch[start..])
        };
        self.add(path, section.to_owned(), Format::Patch, cut);
    }

    fn add(&mut self, path: &str, patch: String, format: Format, cut: bool) {
        let limit = MAX_ROWS - self.files.iter().map(|file| file.rows.len()).sum::<usize>();
        let incomplete =
            cut || (format != Format::Write && patch.trim_end().ends_with("\n… (truncated)"));
        self.truncated |= incomplete;
        if limit == 0 || path.len() > MAX_PATH {
            self.truncated = true;
            return;
        }
        let mut file = File::new(path.into(), patch.into(), format, incomplete);
        let (counts, truncated) = file.populate(limit, true);
        self.truncated |= truncated;
        if !file.rows.is_empty()
            && (counts != (0, 0)
                || format == Format::HashlineDraft
                || file.patch.lines().any(|line| {
                    line.starts_with("*** Delete File:") || line.starts_with("*** Move to:")
                }))
        {
            self.files.push(file);
        }
    }

    /// The side panel reads the same captured patch with a larger display
    /// budget, not a diff against the file currently on disk.
    pub(crate) fn detail(&self, index: usize) -> Self {
        let source = &self.files[index];
        let mut file = File::new(
            source.path.clone(),
            source.patch.clone(),
            source.format,
            source.incomplete,
        );
        let (_, truncated) = file.populate(MAX_DETAIL_ROWS, false);
        Self {
            files: vec![file],
            truncated,
            replace_all: self.replace_all,
            applied: self.applied,
        }
    }
}

impl File {
    fn new(path: String, patch: SharedString, format: Format, incomplete: bool) -> Self {
        Self {
            path,
            patch,
            rows: Vec::new(),
            counts: None,
            format,
            incomplete,
            tabs: Vec::new(),
        }
    }

    pub(crate) fn contents_only(&self) -> bool {
        self.format == Format::Write
    }

    fn populate(&mut self, limit: usize, fold: bool) -> ((usize, usize), bool) {
        let mut truncated = self.incomplete;
        let lines = parse(&self.patch, self.format);
        let push = |line: Line<'_>| {
            if line.gap && self.rows.last().is_none_or(|row| row.gap) {
                return;
            }
            if self.rows.len() == limit {
                truncated = true;
                return;
            }
            let source = prefix(line.text, MAX_LINE);
            truncated |= source.len() != line.text.len();
            let text = if let Some((text, offsets)) = project_diff::expand_tabs(source, '→') {
                if self.format != Format::Write && line.kind != Removed {
                    let offsets = (line.kind == Context).then_some(offsets);
                    self.tabs.push((self.rows.len(), source.into(), offsets));
                }
                text
            } else {
                source.into()
            };
            self.rows.push(Row {
                number: line.number,
                old_number: line.old_number,
                kind: line.kind,
                text,
                gap: line.gap,
            });
        };
        let counts = if fold {
            fold_context(lines, push)
        } else {
            let mut counts = (0, 0);
            let mut push = push;
            for line in lines {
                counts.0 += usize::from(line.kind == Added);
                counts.1 += usize::from(line.kind == Removed);
                push(line);
            }
            counts
        };
        if !self.incomplete
            && !self.contents_only()
            && self.format != Format::HashlineDraft
            && counts != (0, 0)
        {
            self.counts = Some(counts);
        }
        (counts, truncated)
    }

    pub(crate) fn highlight(
        &self,
        theme: &HighlightTheme,
    ) -> Vec<Vec<(Range<usize>, HighlightStyle)>> {
        if !self.rows.iter().any(|row| row.kind == Context && !row.gap) {
            return vec![Vec::new(); self.rows.len()];
        }
        let mut lines: Vec<_> = self
            .rows
            .iter()
            .map(|row| DiffLine {
                kind: row.kind,
                text: row.text.clone(),
                highlights: Vec::new(),
            })
            .collect();
        for (index, source, _) in &self.tabs {
            lines[*index].text = source.clone();
        }
        let language = crate::file_preview::language(&self.path);
        let mut start = 0;
        for (i, row) in self.rows.iter().enumerate() {
            if row.gap {
                project_diff::highlight_hunk(&mut lines[start..i], Context, &language, theme);
                start = i + 1;
            }
        }
        project_diff::highlight_hunk(&mut lines[start..], Context, &language, theme);
        for (index, _, offsets) in &self.tabs {
            if let Some(offsets) = offsets {
                offsets.apply(&mut lines[*index].highlights);
            }
        }
        lines.into_iter().map(|line| line.highlights).collect()
    }
}

fn prefix(text: &str, bytes: usize) -> &str {
    &text[..text.floor_char_boundary(bytes)]
}

fn field<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| input.get(*key)?.as_str())
}

const OLD: &[&str] = &[
    "oldString",
    "old_string",
    "oldText",
    "old_text",
    "old_str",
    "old",
];
const NEW: &[&str] = &[
    "newString",
    "new_string",
    "newText",
    "new_text",
    "new_str",
    "new",
];

fn edit_rows(lines: &mut std::iter::Peekable<std::str::Lines<'_>>) -> String {
    let control = |row: &str| {
        row.starts_with("@@:open ")
            || matches!(
                row,
                "@@:find"
                    | "@@:rep"
                    | "@@:repn"
                    | "@@:before"
                    | "@@:after"
                    | "@@:end"
                    | "@@:begin"
                    | "*** End Patch"
            )
    };
    let mut text = String::new();
    while let Some(line) = lines.next_if(|line| !control(line)) {
        let line = match line.strip_prefix('\\') {
            Some(rest) if control(rest.trim_start_matches('\\')) => rest,
            _ => line,
        };
        text.push_str(line);
        text.push('\n');
    }
    text
}

fn edit_patch(edits: &Value) -> Option<(String, bool, bool)> {
    let decoded;
    let edits = if let Some(json) = edits.as_str() {
        if json.len() > MAX_BYTES {
            return None;
        }
        decoded = serde_json::from_str::<Value>(json).ok()?;
        &decoded
    } else {
        edits
    };
    let edits = edits
        .as_array()
        .map_or(std::slice::from_ref(edits), Vec::as_slice);
    let mut patch = String::new();
    let mut remaining = MAX_BYTES;
    let mut cut = edits.len() > MAX_ROWS;
    let mut replace_all = false;
    for (index, edit) in edits.iter().take(MAX_ROWS).enumerate() {
        if edit.get("rename").is_some() || edit["op"] == "delete" {
            return None;
        }
        replace_all |= edit["replace_all"] == true || edit["replaceAll"] == true;
        if edit["op"] == "create" {
            let contents = field(edit, &["diff", "patch"])?;
            let new = prefix(contents, remaining);
            append_edit(&mut patch, "", new);
            remaining -= new.len();
            cut |= new.len() != contents.len();
        } else if let Some(diff) = field(edit, &["diff", "patch"]) {
            let text = prefix(diff, remaining);
            patch.push_str(text);
            if !text.ends_with('\n') {
                patch.push('\n');
            }
            remaining -= text.len();
            cut |= text.len() != diff.len();
        } else if let (Some(old), Some(new)) = (field(edit, OLD), field(edit, NEW)) {
            let before = prefix(old, remaining);
            remaining -= before.len();
            let after = prefix(new, remaining);
            remaining -= after.len();
            cut |= before.len() != old.len() || after.len() != new.len();
            append_edit(&mut patch, before, after);
        } else {
            return None;
        }
        if remaining == 0 || patch.len() >= MAX_BYTES {
            cut |= patch.len() > MAX_BYTES || index + 1 < edits.len();
            patch.truncate(patch.floor_char_boundary(MAX_BYTES));
            break;
        }
    }
    Some((patch, cut, replace_all))
}

fn append_edit(patch: &mut String, old: &str, new: &str) {
    if old == new {
        return;
    }
    let head: usize = old
        .split_inclusive('\n')
        .zip(new.split_inclusive('\n'))
        .take_while(|(a, b)| a == b)
        .map(|(line, _)| line.len())
        .sum();
    let tail: usize = old[head..]
        .split_inclusive('\n')
        .rev()
        .zip(new[head..].split_inclusive('\n').rev())
        .take_while(|(a, b)| a == b)
        .map(|(line, _)| line.len())
        .sum();
    patch.push_str("@@\n");
    for (sign, text) in [
        (' ', &old[..head]),
        ('-', &old[head..old.len() - tail]),
        ('+', &new[head..new.len() - tail]),
        (' ', &old[old.len() - tail..]),
    ] {
        for line in text.lines() {
            patch.push(sign);
            patch.push_str(line);
            patch.push('\n');
        }
    }
}

#[derive(Clone, Copy)]
struct Line<'a> {
    number: Option<usize>,
    old_number: Option<usize>,
    kind: DiffLineKind,
    text: &'a str,
    gap: bool,
}

impl Line<'_> {
    const GAP: Self = Self {
        number: None,
        old_number: None,
        kind: Context,
        text: "…",
        gap: true,
    };
}

// Keep at most three lines on either side of a change, without buffering
// large unchanged runs or counting display gaps as changes.
fn fold_context<'a>(
    lines: impl Iterator<Item = Line<'a>>,
    mut push: impl FnMut(Line<'a>),
) -> (usize, usize) {
    let mut counts = (0, 0);
    let mut lines = lines.peekable();
    let mut leading = true;
    let mut after = None;
    while let Some(line) = lines.next() {
        if line.gap {
            if !leading {
                push(line);
            }
            after = None;
            continue;
        }
        leading = false;
        match line.kind {
            Added => counts.0 += 1,
            Removed => counts.1 += 1,
            Context => {
                let mut pending = [Line::GAP; CONTEXT];
                let mut count = 0;
                let mut current = line;
                loop {
                    if let Some(n @ 1..) = &mut after {
                        push(current);
                        *n -= 1;
                    } else {
                        pending[count % CONTEXT] = current;
                        count += 1;
                    }
                    let Some(next) = lines.next_if(|next| next.kind == Context && !next.gap) else {
                        break;
                    };
                    current = next;
                }
                let keep = if after.is_some() && lines.peek().is_none_or(|next| next.gap) {
                    0
                } else {
                    CONTEXT
                };
                if count > keep {
                    push(Line::GAP);
                }
                for i in count.saturating_sub(keep)..count {
                    push(pending[i % CONTEXT]);
                }
                continue;
            }
        }
        after = Some(CONTEXT);
        push(line);
    }
    counts
}

fn numbered(text: &str) -> Option<(usize, &str)> {
    let (n, text) = text.split_once('|')?;
    Some((n.parse().ok()?, text))
}

fn hunk_start(header: &str) -> Option<(usize, usize)> {
    let (old, rest) = header.strip_prefix("@@ -")?.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let start = |s: &str| s.split(',').next()?.parse().ok();
    Some((start(old)?, start(new)?))
}

fn parse(patch: &str, format: Format) -> impl Iterator<Item = Line<'_>> {
    // The runtime also emits numbered rows *inside* unified hunk headers.
    // A literal `1|` in ordinary source must not switch just one row's format.
    let native = format == Format::Applied
        && !patch.starts_with("--- ")
        && !patch.starts_with("diff --git ")
        && patch
            .lines()
            .filter(|line| !line.is_empty())
            .find_map(project_diff::split_line)
            .is_some_and(|(_, body)| numbered(body).is_some());
    let mut old = None;
    let mut new = None;
    let mut in_hunk = false;
    let mut source_number: Option<usize> = None;
    let mut shift = 0isize;
    patch
        .lines()
        .filter_map(move |line| {
            if format == Format::Write {
                return Some(Line {
                    number: None,
                    old_number: None,
                    kind: Added,
                    text: line,
                    gap: false,
                });
            }
            if format == Format::HashlineDraft {
                let (kind, text) = line
                    .strip_prefix('+')
                    .map_or((Context, line), |text| (Added, text));
                return Some(Line {
                    number: None,
                    old_number: None,
                    kind,
                    text,
                    gap: false,
                });
            }
            if line.starts_with("@@") {
                (old, new) = hunk_start(line).unzip();
                in_hunk = true;
                return Some(Line::GAP);
            }
            if line.starts_with("*** Delete File:") || line.starts_with("*** Move to:") {
                return Some(Line {
                    number: None,
                    old_number: None,
                    kind: Context,
                    text: line,
                    gap: false,
                });
            }
            if line.starts_with("*** Add File:") || line.starts_with("*** Update File:") {
                in_hunk = true;
                return None;
            }
            if !in_hunk && (line.starts_with("--- ") || line.starts_with("+++ ")) {
                return None;
            }
            if line == "…" || (native && line.is_empty()) {
                return Some(Line::GAP);
            }
            let (kind, mut text) = project_diff::split_line(line)?;
            let (old_number, number) = if native {
                let (n, body) = numbered(text)?;
                text = body;
                match kind {
                    Added => {
                        shift += 1;
                        (None, Some(n))
                    }
                    Removed => {
                        shift -= 1;
                        (Some(n), Some(n))
                    }
                    Context => (Some(n), n.checked_add_signed(shift)),
                }
            } else {
                let n = if kind == Removed { old } else { new };
                let before = old;
                if kind != Added {
                    old = old.and_then(|n| n.checked_add(1));
                }
                if kind != Removed {
                    new = new.and_then(|n| n.checked_add(1));
                }
                (before, n)
            };
            Some(Line {
                number,
                old_number,
                kind,
                text,
                gap: false,
            })
        })
        .flat_map(move |line| {
            // Runtime context and removals use old-file numbers. A jump can
            // mark an omitted region even without an explicit blank gap row.
            let mut gap = false;
            if native && line.kind != Added {
                if let (Some(prev), Some(n)) = (source_number, line.old_number) {
                    gap = n > prev.saturating_add(1);
                }
                source_number = line.old_number;
            }
            gap.then_some(Line::GAP).into_iter().chain([line])
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn detailed_patch_recovers_rows_without_reinterpreting_the_source() {
        let patch = (1..=160)
            .map(|n| format!("+{n}|added {n}\n"))
            .collect::<String>();
        let preview = Preview::applied(vec![
            ("first.rs".into(), "+1|first".into()),
            ("second.rs".into(), patch.clone()),
        ])
        .unwrap();
        assert!(preview.truncated);
        assert_eq!(preview.files[1].rows.len(), MAX_ROWS - 1);
        let detail = preview.detail(1);
        let file = &detail.files[0];
        assert!(detail.applied && !detail.truncated);
        assert_eq!(file.path, "second.rs");
        assert_eq!(file.patch.as_str(), patch);
        assert_eq!(file.counts, Some((160, 0)));
        assert_eq!(file.rows.last().unwrap().text.as_str(), "added 160");

        let big = (1..=2000)
            .map(|n| format!("+{n}|added\n"))
            .collect::<String>();
        let detail = Preview::applied(vec![("large.rs".into(), big)])
            .unwrap()
            .detail(0);
        assert!(detail.truncated);
        assert_eq!(detail.files[0].rows.len(), MAX_DETAIL_ROWS);
        assert_eq!(detail.files[0].counts, Some((2000, 0)));

        let patch = "-6|old\n+6|new\n… (truncated)";
        let detail = Preview::applied(vec![("partial.rs".into(), patch.into())])
            .unwrap()
            .detail(0);
        assert!(detail.truncated);
        assert_eq!(detail.files[0].counts, None);
        assert_eq!(detail.files[0].rows.len(), 2);
    }

    #[test]
    fn detailed_patch_preserves_context_and_distinguishes_write_requests() {
        let old = (1..=20)
            .map(|n| format!("context {n}\n"))
            .collect::<String>();
        let new = format!("{old}new\n");
        let edit =
            Preview::input("edit", &json!({"path":"notes.md", "old":old, "new":new})).unwrap();
        assert!(edit.files[0].rows.len() < 21);
        let detail = edit.detail(0);
        assert!(!detail.applied);
        assert!(!detail.files[0].contents_only());
        assert_eq!(detail.files[0].rows.len(), 21);
        let write = Preview::input("write", &json!({"path":"notes.md", "content":new}))
            .unwrap()
            .detail(0);
        assert!(!write.applied);
        assert!(write.files[0].contents_only());
        assert_eq!(write.files[0].rows.len(), 21);
    }

    #[test]
    fn native_numbers_gaps_and_tabbed_context_keep_byte_aligned_styles() {
        let patch = " 3|fn f() {\n 4|\tlet x = \"界\";\t// note\n-5|old\n+5|new\n 13|}\n\n+20|end";
        let preview = Preview::applied(vec![("f.rs".into(), patch.into())]).unwrap();
        let file = &preview.files[0];
        assert_eq!(file.patch.as_str(), patch);
        assert_eq!(file.counts, Some((2, 1)));
        assert_eq!(file.rows[1].text.as_str(), "→   let x = \"界\";→  // note");
        assert_eq!(file.rows[2].number, Some(5));
        assert_eq!(file.rows[3].number, Some(5));
        assert!(file.rows[4].gap && file.rows[6].gap);
        assert_eq!(file.rows[7].number, Some(20));
        let styles = file.highlight(&HighlightTheme::default_light());
        assert_eq!(styles.len(), file.rows.len());
        assert!(styles[1].iter().any(|(range, style)| {
            style.color.is_some() && &file.rows[1].text[range.clone()] == "let"
        }));
        assert!(styles[2..5].iter().all(Vec::is_empty));
    }

    #[test]
    fn unified_headers_do_not_consume_source_prefixes() {
        let patch = "--- a/f\n+++ b/f\n@@ -7,3 +9,2 @@ function\n--- old\n-1|two\n+++ new\n end\n\
                     @@ -25 +30 @@\n-more\n+done\n\\ No newline at end of file";
        let preview = Preview::applied(vec![("f".into(), patch.into())]).unwrap();
        let file = &preview.files[0];
        assert_eq!(file.counts, Some((2, 3)));
        assert_eq!(file.rows[0].text.as_str(), "-- old");
        assert_eq!(file.rows[1].text.as_str(), "1|two");
        assert_eq!(file.rows[2].text.as_str(), "++ new");
        assert_eq!(file.rows[3].old_number, Some(9));
        assert_eq!(
            file.rows.iter().map(|row| row.number).collect::<Vec<_>>(),
            [
                Some(7),
                Some(8),
                Some(9),
                Some(10),
                None,
                Some(25),
                Some(30)
            ]
        );
    }

    #[test]
    fn proposed_replacements_decode_escaped_headers_and_keep_adjacent_insertions_in_context() {
        let input = json!({"input": concat!(
            "@@:open one.rs\n@@:find\nold\n@@:repn\nnew\n",
            "@@:find\nanchor\n@@:after\nadded\n",
            "@@:open \"two file\"\n@@:find\n\\@@:find\n@@:before\nfirst\n"
        )});
        let preview = Preview::input("edit", &input).unwrap();
        assert!(preview.replace_all);
        assert_eq!(preview.files[0].counts, Some((2, 1)));
        let second = &preview.files[1];
        assert_eq!(second.path, "two file");
        assert_eq!(second.rows[0].kind, Added);
        assert_eq!(second.rows[1].kind, Context);
        assert_eq!(second.rows[1].text.as_str(), "@@:find");
        for input in [
            "@@:open x\n@@:find\nold\n@@:rep\nnew\n@@:find\nunfinished",
            "*** Begin Patch\n[f#1234]\nPUT 1.=1:\n+replacement\n*** End Patch",
            "# f.rs\n- replace x with y",
        ] {
            assert!(Preview::input("edit", &json!({"input": input})).is_none());
        }
    }

    #[test]
    fn replacement_batches_keep_shared_context_without_fictitious_positions() {
        let edits = json!([
            {"oldText": "common\nold\nline", "newText": "common\nnew\nline"},
            {"old_string": "gone", "new_string": ""}
        ]);
        let mixed = json!({"path":"a", "edits":[edits[0], {"op":"delete"}]});
        assert!(Preview::input("edit", &mixed).is_none());
        for input in [
            json!(edits.to_string()),
            json!({"edits": edits.to_string()}),
            json!({"edits": edits}),
        ] {
            let preview = Preview::input("Edit", &input).unwrap();
            let file = &preview.files[0];
            assert_eq!(file.counts, Some((1, 2)));
            assert!(file.rows.iter().all(|row| row.number.is_none()));
            assert_eq!(file.rows[0].kind, Context);
            assert_eq!(file.rows[3].text.as_str(), "line");
            assert!(file.rows[4].gap);
            assert_eq!(file.rows[5].kind, Removed);
        }
    }

    #[test]
    fn write_content_is_not_a_patch_or_an_overwrite_count() {
        let text = "+1|not a number\n@@\n-old";
        let input = json!({"file_path": "x", "content": text});
        let preview = Preview::input("write_file", &input).unwrap();
        let file = &preview.files[0];
        assert_eq!(file.patch.as_str(), text);
        assert_eq!(file.rows[0].text.as_str(), "+1|not a number");
        assert!(
            file.rows
                .iter()
                .all(|row| row.kind == Added && row.number.is_none())
        );
        assert_eq!(file.counts, None);
    }

    #[test]
    fn splits_patch_operations_and_unified_files() {
        let patch = "*** Begin Patch\n*** Update File: old.rs\n@@\n-b\n+c\n\
                     *** Add File: new.rs\n+added\n*** Delete File: gone\n*** End Patch\n";
        let preview = Preview::input("apply_patch", &json!({"input": patch})).unwrap();
        assert_eq!(preview.files[0].counts, Some((1, 1)));
        assert_eq!(preview.files[1].path, "new.rs");
        assert_eq!(preview.files[1].counts, Some((1, 0)));
        assert!(!preview.files[1].patch.contains("old.rs"));
        assert_eq!(preview.files[2].path, "gone");
        assert_eq!(preview.files[2].counts, None);

        let unified = "--- a/one\n+++ b/one\n@@ -1 +1 @@\n-a\n+b\n\
                       --- a/two\n+++ /dev/null\n@@ -5 +0,0 @@\n-c\n";
        let preview = Preview::input("patch", &json!({"diff": unified})).unwrap();
        assert_eq!(preview.files[0].path, "one");
        assert_eq!(preview.files[1].path, "two");
        assert_eq!(preview.files[1].rows[0].number, Some(5));
        assert_eq!(preview.files[1].counts, Some((0, 1)));
    }

    #[test]
    fn folds_long_context_before_applying_row_limit() {
        let patch = format!("@@ -1 +1 @@\n-a\n+b\n{}-c\n+d", " context\n".repeat(100));
        let preview = Preview::input("patch", &json!({"patch": patch})).unwrap();
        assert!(!preview.truncated);
        let rows = &preview.files[0].rows;
        assert_eq!(rows.len(), 11);
        assert!(rows[5].gap);
        assert_eq!(rows[4].number, Some(4));
        assert_eq!(rows[6].number, Some(99));
        assert_eq!(rows[10].number, Some(102));
    }

    #[test]
    fn clips_display_but_only_suppresses_counts_for_incomplete_patches() {
        let patch = "+added\n".repeat(MAX_ROWS + 1);
        let preview = Preview::applied(vec![("f".into(), patch.clone())]).unwrap();
        assert!(preview.truncated);
        let file = &preview.files[0];
        assert_eq!(file.rows.len(), MAX_ROWS);
        assert_eq!(file.counts, Some((MAX_ROWS + 1, 0)));
        assert_eq!(file.patch.as_str(), patch);
        for patch in [
            "+1|x\n… (truncated)".into(),
            format!("+1|{}", "界".repeat(MAX_BYTES)),
        ] {
            let preview = Preview::applied(vec![("f".into(), patch)]).unwrap();
            assert!(preview.truncated);
            let file = &preview.files[0];
            assert_eq!(file.counts, None);
            assert!(file.patch.len() <= MAX_BYTES);
            assert!(file.rows[0].text.len() <= MAX_LINE);
        }
    }
}
