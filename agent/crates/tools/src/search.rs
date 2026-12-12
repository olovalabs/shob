//! Ordered result paging shared by native and virtual filesystems.
//! Ordering is breadth-first, case-folded filename order with an exact-name tie
//! break. Content offsets count matching lines; compact offsets count files.

use std::collections::{HashSet, VecDeque};
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

mod bgrep;
mod stream;
pub(crate) use stream::search_native;
use stream::Matcher;
const MAX_EVENT: u64 = 4 * 1024 * 1024;
const MAX_RETAINED: usize = 16 * 1024 * 1024;
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
const MAX_PENDING: usize = 100_000;
use tokio_util::sync::CancellationToken;

use crate::env::{check_cancel_file, FileKind, FileSystem};
use crate::error::{io_to_file_error, FileError, FileErrorCode};
use crate::truncate::{DEFAULT_MAX_BYTES, GREP_MAX_LINE_LENGTH};

// Leave room for bounded tool notices within the public display byte cap.
const MAX_RESULT_BYTES: usize = DEFAULT_MAX_BYTES - 1024;
pub(crate) const MAX_SEARCH_LIMIT: usize = 10_000;
pub(crate) const MAX_SEARCH_CONTEXT: usize = 1_000;

#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    serde::Deserialize,
    serde::Serialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum ContentSearchMode {
    #[default]
    Content,
    Files,
    Count,
}

pub struct ContentSearch {
    pub patterns: Vec<String>,
    pub literal: bool,
    pub ignore_case: bool,
    pub glob: Option<(globset::GlobMatcher, bool)>,
    pub before_context: usize,
    pub after_context: usize,
    pub limit: usize,
    pub mode: ContentSearchMode,
    pub offset: u64,
    pub other_roots: Vec<PathBuf>,
    pub display_base: Option<PathBuf>,
    pub per_file_limit: Option<u64>,
    pub file_limit: usize,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SearchGroup {
    pub path: String,
    pub matches: u64,
    pub lines: usize,
}

#[derive(Default)]
pub struct ContentSearchResult {
    pub lines: Vec<String>,
    /// Matching lines actually displayed (files mode counts first-match witnesses).
    pub matches: u64,
    pub returned_results: usize,
    /// Observed matches during paging, including offset skips and a possible lookahead.
    /// This is not a total match count when a file or search stops early.
    pub scanned_matches: u64,
    pub next_offset: Option<u64>,
    pub lines_truncated: bool,
    pub byte_limit_reached: bool,
    pub partial_counts: bool,
    pub bytes: usize,
    pub groups: Vec<SearchGroup>,
    pub scanned_files: usize,
    pub skipped_errors: usize,
    pub binary_files: usize,
    pub file_limit_reached: bool,
    pub per_file_limit_reached: bool,
    file_overflow: bool,
    position: u64,
}

impl ContentSearchResult {
    fn stopped(&self) -> bool {
        self.next_offset.is_some()
    }

    fn push(&mut self, line: String) -> io::Result<bool> {
        let needed = line.len() + usize::from(!self.lines.is_empty());
        if needed > MAX_RESULT_BYTES.saturating_sub(self.bytes) {
            self.byte_limit_reached = true;
            if self.lines.is_empty() && line.len() > MAX_RESULT_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a grep result path exceeds the output byte limit",
                ));
            }
            return Ok(false);
        }
        self.bytes += needed;
        self.lines.push(line);
        Ok(true)
    }

    fn advance(&mut self) -> io::Result<()> {
        self.position = self.position.checked_add(1).ok_or_else(counter_overflow)?;
        Ok(())
    }
}

fn counter_overflow() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "grep result counter overflow")
}

impl ContentSearch {
    fn validate(&self) -> Result<(), FileError> {
        if self.limit == 0
            || self.limit > MAX_SEARCH_LIMIT
            || !(1..=MAX_SEARCH_LIMIT).contains(&self.file_limit)
            || self
                .per_file_limit
                .is_some_and(|k| k == 0 || k > MAX_SEARCH_LIMIT as u64)
            || self.before_context.max(self.after_context) > MAX_SEARCH_CONTEXT
            || self.offset.checked_add(self.limit as u64).is_none()
        {
            return Err(FileError::new(
                FileErrorCode::Invalid,
                "Invalid grep page bounds",
            ));
        }
        Ok(())
    }

    fn roots<'a>(&'a self, first: &'a Path) -> impl Iterator<Item = &'a Path> {
        std::iter::once(first).chain(self.other_roots.iter().map(PathBuf::as_path))
    }

    fn label<'a>(&self, root: &Path, file: &'a Path) -> &'a Path {
        match self.display_base.as_deref() {
            Some(base) => file.strip_prefix(base).unwrap_or(file),
            None => relative_file(root, file),
        }
    }

    fn include_once(
        &self,
        root: &Path,
        file: &Path,
        seen: &mut HashSet<PathBuf>,
    ) -> Result<bool, FileError> {
        if !self.includes(root, file) {
            return Ok(false);
        }
        if !self.other_roots.is_empty() {
            if seen.len() >= MAX_PENDING {
                return Err(too_broad());
            }
            return Ok(seen.insert(file.to_path_buf()));
        }
        Ok(true)
    }

    fn includes(&self, root: &Path, file: &Path) -> bool {
        match &self.glob {
            Some((matcher, true)) => {
                matcher.is_match(relative_file(root, file).to_string_lossy().as_ref())
            }
            Some((matcher, false)) => {
                matcher.is_match(file.file_name().unwrap_or(file.as_os_str()))
            }
            None => true,
        }
    }
}

fn relative_file<'a>(root: &Path, file: &'a Path) -> &'a Path {
    if file == root {
        Path::new(file.file_name().unwrap_or(file.as_os_str()))
    } else {
        file.strip_prefix(root).unwrap_or(file)
    }
}

struct SearchSink<'a> {
    result: &'a mut ContentSearchResult,
    search: &'a ContentSearch,
    rel: &'a str,
    cancel: Option<&'a CancellationToken>,
    last_match: u64,
    started: bool,
    file_matches: u64,
    round_start: u64,
    pending_context: VecDeque<(u64, String, bool)>,
    evicted_context: Option<u64>,
    pending_bytes: usize,
}

impl<'a> SearchSink<'a> {
    fn new(
        result: &'a mut ContentSearchResult,
        search: &'a ContentSearch,
        rel: &'a str,
        cancel: Option<&'a CancellationToken>,
        round_start: u64,
    ) -> Self {
        Self {
            result,
            search,
            rel,
            cancel,
            last_match: 0,
            started: false,
            file_matches: 0,
            round_start,
            pending_context: VecDeque::new(),
            evicted_context: None,
            pending_bytes: 0,
        }
    }

    fn render(
        &self,
        number: u64,
        bytes: &[u8],
        separator: char,
        hit: Option<Range<usize>>,
    ) -> (String, bool) {
        let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
        let text = String::from_utf8_lossy(bytes);
        let Some((end, _)) = text.char_indices().nth(GREP_MAX_LINE_LENGTH) else {
            return (
                format!("{}{separator}{number}{separator} {text}", self.rel),
                false,
            );
        };
        // Engine offsets refer to the original bytes, not the lossy UTF-8 display.
        if let Some(hit) = hit {
            let start = hit.start.min(bytes.len());
            let before = String::from_utf8_lossy(&bytes[..start]).chars().count();
            let width = String::from_utf8_lossy(&bytes[start..hit.end.min(bytes.len())])
                .chars()
                .take(GREP_MAX_LINE_LENGTH)
                .count();
            if before >= GREP_MAX_LINE_LENGTH || before + width > GREP_MAX_LINE_LENGTH {
                let length = text.chars().count();
                let left = before
                    .saturating_sub((GREP_MAX_LINE_LENGTH - width) / 2)
                    .min(length - GREP_MAX_LINE_LENGTH);
                let preview: String = text.chars().skip(left).take(GREP_MAX_LINE_LENGTH).collect();
                let tail = if left + GREP_MAX_LINE_LENGTH < length {
                    "..."
                } else {
                    ""
                };
                return (
                    format!(
                    "{}{separator}{number}{separator}{}{separator} ... [truncated] {preview}{tail}",
                    self.rel, before + 1,
                ),
                    true,
                );
            }
        }
        (
            format!(
                "{}{separator}{number}{separator} {}... [truncated]",
                self.rel,
                &text[..end]
            ),
            true,
        )
    }

    fn omit(&mut self) -> bool {
        self.result.next_offset = Some(self.result.position);
        false
    }

    fn past_trailing_context(&self, number: u64) -> bool {
        !self.started || number.saturating_sub(self.last_match) > self.search.after_context as u64
    }

    fn content_match(&mut self, number: u64, bytes: &[u8], hit: Range<usize>) -> io::Result<bool> {
        self.file_matches += 1;
        if self.file_matches <= self.round_start {
            return Ok(true);
        }
        if self
            .search
            .per_file_limit
            .is_some_and(|k| self.file_matches - self.round_start > k)
        {
            self.result.file_overflow = true;
            // Count only far enough to locate the page's round.
            return Ok(self.round_start == 0
                && self.result.position <= self.search.offset
                && self.file_matches <= self.search.offset);
        }
        if self.result.position < self.search.offset {
            self.result.advance()?;
            self.pending_context.clear();
            self.pending_bytes = 0;
            return Ok(true);
        }
        if self.result.groups.len() >= self.search.file_limit {
            self.result.file_limit_reached = true;
            return Ok(self.omit());
        }
        let at_limit = self.result.returned_results >= self.search.limit;
        if at_limit && self.past_trailing_context(number) {
            return Ok(self.omit());
        }
        // Preserve trailing context, including matching lines. Such displayed
        // matching lines advance the cursor too, so continuation never repeats
        // them as new matches on the next page.
        let (output, truncated) =
            self.render(number, bytes, if at_limit { '-' } else { ':' }, Some(hit));
        self.result.byte_limit_reached |= self
            .evicted_context
            .take()
            .is_some_and(|line| line.saturating_add(self.search.before_context as u64) >= number);
        if !self.pending_context.is_empty() {
            while self.pending_context.front().is_some_and(|(line, _, _)| {
                line.saturating_add(self.search.before_context as u64) < number
            }) {
                if let Some((_, line, _)) = self.pending_context.pop_front() {
                    self.pending_bytes -= line.len() + 1;
                }
            }
            // Context must not consume the space needed for its actual match.
            let available = MAX_RESULT_BYTES
                .saturating_sub(self.result.bytes)
                .saturating_sub(output.len() + 1);
            while self.pending_bytes > available {
                if let Some((_, line, _)) = self.pending_context.pop_front() {
                    self.pending_bytes -= line.len() + 1;
                    self.result.byte_limit_reached = true;
                } else {
                    break;
                }
            }
            for (_, line, truncated) in self.pending_context.drain(..) {
                if self.result.push(line)? {
                    self.result.lines_truncated |= truncated;
                }
            }
            self.pending_bytes = 0;
        }
        if !self.result.push(output)? {
            return Ok(self.omit());
        }
        self.result.lines_truncated |= truncated;
        self.started = true;
        self.result.matches = self
            .result
            .matches
            .checked_add(1)
            .ok_or_else(counter_overflow)?;
        self.result.advance()?;
        if !at_limit {
            self.result.returned_results += 1;
            self.last_match = number;
        }
        Ok(true)
    }

    fn matched(&mut self, number: u64, bytes: &[u8], hit: Range<usize>) -> io::Result<bool> {
        check_cancel_io(self.cancel)?;
        self.result.scanned_matches = self
            .result
            .scanned_matches
            .checked_add(1)
            .ok_or_else(counter_overflow)?;
        if self.search.mode == ContentSearchMode::Content {
            return self.content_match(number, bytes, hit);
        }
        if self.file_matches == 0 {
            if self.result.position < self.search.offset {
                self.result.advance()?;
                return Ok(false);
            }
            if self.result.groups.len() >= self.search.file_limit {
                self.result.file_limit_reached = true;
                return Ok(self.omit());
            }
            if self.result.returned_results >= self.search.limit {
                return Ok(self.omit());
            }
            if self.search.mode == ContentSearchMode::Files {
                if !self.result.push(self.rel.to_owned())? {
                    return Ok(self.omit());
                }
                self.result.matches = self
                    .result
                    .matches
                    .checked_add(1)
                    .ok_or_else(counter_overflow)?;
                self.result.returned_results += 1;
                self.result.advance()?;
                // Filename identity comes from the backend, never rendered text.
                return Ok(false);
            }
        }
        self.file_matches = self
            .file_matches
            .checked_add(1)
            .ok_or_else(counter_overflow)?;
        Ok(true)
    }

    fn context(&mut self, number: u64, bytes: &[u8]) -> io::Result<bool> {
        check_cancel_io(self.cancel)?;
        if self.result.position < self.search.offset
            || self.file_matches < self.round_start
            || self.result.file_overflow
        {
            return Ok(true);
        }
        let round_full = self
            .search
            .per_file_limit
            .is_some_and(|k| self.file_matches.saturating_sub(self.round_start) >= k);
        if (self.result.returned_results >= self.search.limit || round_full)
            && self.past_trailing_context(number)
        {
            return Ok(true);
        }
        let trailing = !self.past_trailing_context(number);
        if !trailing && self.search.before_context == 0 {
            return Ok(true);
        }
        let (line, truncated) = self.render(number, bytes, '-', None);
        if trailing {
            // Omitted context is not a logical result; the next actual match
            // establishes continuation if it cannot fit.
            if self.result.push(line)? {
                self.result.lines_truncated |= truncated;
            }
        } else {
            if self.pending_context.len() >= self.search.before_context {
                if let Some((_, old, _)) = self.pending_context.pop_front() {
                    self.pending_bytes -= old.len() + 1;
                }
            }
            self.pending_bytes += line.len() + 1;
            self.pending_context.push_back((number, line, truncated));
            while self.pending_bytes > MAX_RESULT_BYTES {
                if let Some((evicted, line, _)) = self.pending_context.pop_front() {
                    self.pending_bytes -= line.len() + 1;
                    self.evicted_context = Some(evicted);
                }
            }
        }
        Ok(true)
    }

    fn finish(&mut self, partial: bool) -> io::Result<()> {
        check_cancel_io(self.cancel)?;
        if partial && self.round_start == 0 {
            self.result.binary_files += 1;
        }
        if self.search.mode == ContentSearchMode::Count && self.file_matches != 0 {
            let suffix = if partial {
                " (partial: binary data)"
            } else {
                ""
            };
            let line = format!("{}: {}{suffix}", self.rel, self.file_matches);
            if !self.result.push(line)? {
                self.omit();
                return Ok(());
            }
            self.result.partial_counts |= partial;
            self.result.matches = self
                .result
                .matches
                .checked_add(self.file_matches)
                .ok_or_else(counter_overflow)?;
            self.result.returned_results += 1;
            self.result.advance()?;
        }
        Ok(())
    }
}

fn check_cancel_io(cancel: Option<&CancellationToken>) -> io::Result<()> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "operation aborted",
        ))
    } else {
        Ok(())
    }
}

struct Candidate {
    path: PathBuf,
    root: usize,
}

/// The cursor enumerates K matches from each file, then the next K from
/// each remaining file. An offset can jump directly to a later round.
#[derive(Default)]
struct Page {
    result: ContentSearchResult,
    deferred: Vec<(Candidate, u64)>,
    retained: usize,
    round_start: u64,
}

impl Page {
    fn record(
        &mut self,
        file: Candidate,
        first: &Path,
        start: (u64, usize, u64),
        search: &ContentSearch,
    ) -> Result<(), FileError> {
        let result = &mut self.result;
        if self.round_start == 0 {
            result.scanned_files += 1;
        }
        if result.matches > start.0 {
            result.groups.push(SearchGroup {
                path: search
                    .label(root_at(first, search, file.root), &file.path)
                    .to_string_lossy()
                    .into_owned(),
                matches: result.matches - start.0,
                lines: result.lines.len() - start.1,
            });
        }
        if std::mem::take(&mut result.file_overflow) {
            result.per_file_limit_reached = true;
            if self.round_start == 0 && result.position <= search.offset {
                self.retained += file.path.capacity() + std::mem::size_of::<(Candidate, u64)>();
                if self.deferred.len() >= MAX_PENDING || self.retained > MAX_RETAINED {
                    return Err(too_broad());
                }
                self.deferred.push((file, result.scanned_matches - start.2));
            }
        }
        Ok(())
    }

    fn continuation(&mut self, search: &ContentSearch) -> impl Iterator<Item = Candidate> {
        let mut pending = std::mem::take(&mut self.deferred);
        let result = &mut self.result;
        if result.stopped() || result.position > search.offset || pending.is_empty() {
            pending.clear();
        } else if let Some(k) = search.per_file_limit {
            let position = |round: u64| {
                pending.iter().fold(result.position, |sum, (_, count)| {
                    sum.saturating_add((*count).min(round.saturating_mul(k)) - k)
                })
            };
            let mut low = 1;
            let mut high = search.offset / k + 1;
            while low < high {
                let mid = low + (high - low) / 2;
                if position(mid) <= search.offset {
                    low = mid + 1;
                } else {
                    high = mid;
                }
            }
            self.round_start = (low - 1) * k;
            result.position = position(low - 1);
            result.per_file_limit_reached = false;
        }
        let start = self.round_start;
        pending
            .into_iter()
            .filter_map(move |(file, count)| (count > start).then_some(file))
    }

    fn finish(mut self) -> ContentSearchResult {
        if self.result.per_file_limit_reached {
            self.result.next_offset = Some(self.result.position);
        }
        self.result
    }
}

fn counters(result: &ContentSearchResult) -> (u64, usize, u64) {
    (result.matches, result.lines.len(), result.scanned_matches)
}

fn root_at<'a>(first: &'a Path, search: &'a ContentSearch, index: usize) -> &'a Path {
    if index == 0 {
        first
    } else {
        &search.other_roots[index - 1]
    }
}

fn too_broad() -> FileError {
    FileError::new(
        FileErrorCode::Invalid,
        "Grep working set exceeded; narrow the search paths or glob",
    )
}
fn invalid_root() -> FileError {
    FileError::new(
        FileErrorCode::Invalid,
        "Path is neither a file nor a directory",
    )
}

pub(crate) async fn search_env<E: FileSystem + ?Sized>(
    env: &E,
    path: &str,
    search: ContentSearch,
    cancel: Option<&CancellationToken>,
) -> Result<ContentSearchResult, FileError> {
    check_cancel_file(cancel, Some(path))?;
    search.validate()?;
    let mut page = Page::default();
    let matcher = Matcher::compile(search)?;
    let search = &matcher.search;
    let first = Path::new(path);
    let mut seen = HashSet::new();
    let mut roots = Vec::new();
    for base in search.roots(first) {
        let mut kind = env.file_info(&base.to_string_lossy(), cancel).await?.kind;
        if kind == FileKind::Symlink {
            let canonical = env.canonical_path(&base.to_string_lossy(), cancel).await?;
            kind = env
                .file_info(&canonical.to_string_lossy(), cancel)
                .await?
                .kind;
        }
        if !matches!(kind, FileKind::File | FileKind::Directory) {
            return Err(invalid_root());
        }
        roots.push((base.to_path_buf(), kind));
    }
    for (root, entry) in roots.into_iter().enumerate() {
        let base = root_at(first, search, root);
        let mut queue = VecDeque::from([entry]);
        while let Some((path, kind)) = queue.pop_front() {
            check_cancel_file(cancel, None)?;
            if kind == FileKind::Directory {
                let mut entries = match env.list_dir(&path.to_string_lossy(), cancel).await {
                    Ok(entries) => entries,
                    Err(error) if error.code == FileErrorCode::Aborted => return Err(error),
                    Err(_) => {
                        page.result.skipped_errors += 1;
                        continue;
                    }
                };
                entries.sort_by_cached_key(|e| (e.name.to_lowercase(), e.name.clone()));
                if queue.len() + entries.len() > MAX_PENDING {
                    return Err(too_broad());
                }
                for entry in entries
                    .iter()
                    .filter(|entry| entry.kind == FileKind::File)
                    .rev()
                {
                    queue.push_front((entry.path.clone(), entry.kind));
                }
                for entry in entries
                    .into_iter()
                    .filter(|entry| entry.kind == FileKind::Directory && entry.name != ".git")
                {
                    queue.push_back((entry.path, entry.kind));
                }
            } else if search.include_once(base, &path, &mut seen)? {
                page = matcher
                    .scan_virtual(env, page, Candidate { path, root }, first, cancel)
                    .await?;
                if page.result.stopped() {
                    break;
                }
            }
        }
        if page.result.stopped() {
            break;
        }
    }
    for file in page.continuation(search) {
        page = matcher.scan_virtual(env, page, file, first, cancel).await?;
        if page.result.stopped() {
            break;
        }
    }
    check_cancel_file(cancel, Some(path))?;
    Ok(page.finish())
}
