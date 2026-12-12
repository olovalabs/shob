//! Ripgrep-backed content search shared by native and virtual filesystems.
//! Pages rescan file contents. Directory listings never cache matches.
//! Ordering is breadth-first, case-folded filename order with an exact-name tie
//! break. Content offsets count matching lines; compact offsets count files.

use std::collections::{HashSet, VecDeque};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};

use grep_matcher::LineTerminator;
use grep_regex::RegexMatcher;
use grep_searcher::{
    BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkFinish, SinkMatch,
};
use tokio_util::sync::CancellationToken;

use crate::env::{check_cancel_file, FileKind, FileSystem};
use crate::error::{io_to_file_error, FileError, FileErrorCode};
use crate::truncate::{truncate_line_default, DEFAULT_MAX_BYTES};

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

/// Compiled once per tool call, not once per file.
pub struct ContentSearch {
    pub matcher: RegexMatcher,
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
    pub fresh: bool,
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
    /// Observed callbacks, including offset skips and a possible lookahead.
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

    fn searcher(&self) -> Searcher {
        let (before, after) = if self.mode == ContentSearchMode::Content {
            (self.before_context, self.after_context)
        } else {
            (0, 0)
        };
        SearcherBuilder::new()
            .line_number(self.mode == ContentSearchMode::Content)
            .line_terminator(LineTerminator::crlf())
            .before_context(before)
            .after_context(after)
            .binary_detection(BinaryDetection::quit(b'\0'))
            .heap_limit(Some(16 * 1024 * 1024))
            .build()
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
    pending_context: VecDeque<(u64, String)>,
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
            pending_bytes: 0,
        }
    }

    fn render(&mut self, number: u64, bytes: &[u8], separator: char) -> String {
        let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
        let text = String::from_utf8_lossy(bytes);
        let line = truncate_line_default(&text);
        self.result.lines_truncated |= line.was_truncated;
        format!("{}{separator}{number}{separator} {}", self.rel, line.text)
    }

    fn omit(&mut self) -> bool {
        self.result.next_offset = Some(self.result.position);
        false
    }

    fn past_trailing_context(&self, number: u64) -> bool {
        !self.started || number.saturating_sub(self.last_match) > self.search.after_context as u64
    }

    fn content_match(&mut self, mat: &SinkMatch<'_>) -> io::Result<bool> {
        let number = mat.line_number().unwrap_or(1);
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
            // Count only skipped dense files, and only far enough to locate
            // the page's round. Never walk a dense tail just to fill page one.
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
        let output = self.render(number, mat.bytes(), if at_limit { '-' } else { ':' });
        if !self.started {
            // Only the first selected match's before-context belongs here,
            // not a distant skipped match's after-context.
            while self.pending_context.front().is_some_and(|(line, _)| {
                line.saturating_add(self.search.before_context as u64) < number
            }) {
                if let Some((_, line)) = self.pending_context.pop_front() {
                    self.pending_bytes -= line.len() + 1;
                }
            }
            // Context must not consume the space needed for its actual match.
            let available = MAX_RESULT_BYTES
                .saturating_sub(self.result.bytes)
                .saturating_sub(output.len() + 1);
            while self.pending_bytes > available {
                if let Some((_, line)) = self.pending_context.pop_front() {
                    self.pending_bytes -= line.len() + 1;
                    self.result.byte_limit_reached = true;
                } else {
                    break;
                }
            }
            for (_, line) in self.pending_context.drain(..) {
                self.result.push(line)?;
            }
            self.pending_bytes = 0;
        }
        if !self.result.push(output)? {
            return Ok(self.omit());
        }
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
}

impl Sink for SearchSink<'_> {
    type Error = io::Error;

    fn matched(&mut self, _: &Searcher, mat: &SinkMatch<'_>) -> io::Result<bool> {
        check_cancel_io(self.cancel)?;
        self.result.scanned_matches = self
            .result
            .scanned_matches
            .checked_add(1)
            .ok_or_else(counter_overflow)?;
        if self.search.mode == ContentSearchMode::Content {
            return self.content_match(mat);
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

    fn context(&mut self, _: &Searcher, context: &SinkContext<'_>) -> io::Result<bool> {
        check_cancel_io(self.cancel)?;
        if self.result.position < self.search.offset
            || self.file_matches < self.round_start
            || self.result.file_overflow
        {
            return Ok(true);
        }
        let number = context.line_number().unwrap_or(1);
        let round_full = self
            .search
            .per_file_limit
            .is_some_and(|k| self.file_matches.saturating_sub(self.round_start) >= k);
        if (self.result.returned_results >= self.search.limit || round_full)
            && self.past_trailing_context(number)
        {
            return Ok(true);
        }
        let line = self.render(number, context.bytes(), '-');
        if self.started {
            // Omitted context is not a logical result; the next actual match
            // establishes continuation if it cannot fit.
            self.result.push(line)?;
        } else {
            self.pending_bytes += line.len() + 1;
            self.pending_context.push_back((number, line));
            while self.pending_bytes > MAX_RESULT_BYTES {
                if let Some((_, line)) = self.pending_context.pop_front() {
                    self.pending_bytes -= line.len() + 1;
                    self.result.byte_limit_reached = true;
                }
            }
        }
        Ok(true)
    }

    fn finish(&mut self, _: &Searcher, finish: &SinkFinish) -> io::Result<()> {
        check_cancel_io(self.cancel)?;
        if finish.binary_byte_offset().is_some() && self.round_start == 0 {
            self.result.binary_files += 1;
        }
        if self.search.mode == ContentSearchMode::Count && self.file_matches != 0 {
            let partial = finish.binary_byte_offset().is_some();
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
        Err(io::Error::other("operation aborted"))
    } else {
        Ok(())
    }
}

struct CancelReader<'a, R> {
    inner: R,
    cancel: Option<&'a CancellationToken>,
}

impl<R: Read> Read for CancelReader<'_, R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        check_cancel_io(self.cancel)?;
        self.inner.read(bytes)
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
                if self.deferred.len() >= MAX_PENDING {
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

fn scan_native(
    file: &Candidate,
    first: &Path,
    search: &ContentSearch,
    cancel: Option<&CancellationToken>,
    searcher: &mut Searcher,
    result: &mut ContentSearchResult,
    round_start: u64,
) -> Result<(), FileError> {
    check_cancel_file(cancel, None)?;
    let rel = search
        .label(root_at(first, search, file.root), &file.path)
        .to_string_lossy();
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let flags = if file.path == root_at(first, search, file.root) {
            nix::libc::O_NONBLOCK
        } else {
            nix::libc::O_NONBLOCK | nix::libc::O_NOFOLLOW
        };
        options.custom_flags(flags);
    }
    let Ok(inner) = options.open(&file.path) else {
        result.skipped_errors += 1;
        return Ok(());
    };
    if !inner.metadata().is_ok_and(|meta| meta.is_file()) {
        result.skipped_errors += 1;
        return Ok(());
    }
    let reader = CancelReader { inner, cancel };
    let sink = SearchSink::new(result, search, &rel, cancel, round_start);
    let scan = searcher.search_reader(&search.matcher, reader, sink);
    check_cancel_file(cancel, None)?;
    if let Err(error) = scan {
        if error.kind() == io::ErrorKind::InvalidInput {
            return Err(io_to_file_error(error, Some(&rel)));
        }
        result.skipped_errors += 1;
    }
    Ok(())
}

type Scanned = Result<ContentSearchResult, FileError>;
struct Worker {
    send: mpsc::SyncSender<Candidate>,
    receive: mpsc::Receiver<(Candidate, Scanned)>,
}

struct NativeScan<'a> {
    first: &'a Path,
    search: &'a ContentSearch,
    cancel: Option<&'a CancellationToken>,
    searcher: Searcher,
    page: Page,
    workers: Vec<Worker>,
    next: usize,
    inflight: usize,
}

impl NativeScan<'_> {
    fn submit(&mut self, file: Candidate) -> Result<(), FileError> {
        if self.workers.is_empty() {
            return self.commit(file, None);
        }
        if self.inflight == self.workers.len() {
            self.receive()?;
            if self.page.result.stopped() {
                return Ok(());
            }
        }
        let slot = (self.next + self.inflight) % self.workers.len();
        self.workers[slot]
            .send
            .send(file)
            .map_err(|_| worker_error())?;
        self.inflight += 1;
        Ok(())
    }

    fn receive(&mut self) -> Result<(), FileError> {
        let (file, scanned) = self.workers[self.next]
            .receive
            .recv()
            .map_err(|_| worker_error())?;
        self.next = (self.next + 1) % self.workers.len();
        self.inflight -= 1;
        self.commit(file, Some(scanned?))
    }

    fn commit(
        &mut self,
        file: Candidate,
        scanned: Option<ContentSearchResult>,
    ) -> Result<(), FileError> {
        let search = self.search;
        let result = &mut self.page.result;
        let start = counters(result);
        // Workers format independent bounded groups. Re-stream only a group
        // crossing the cursor or output boundary to preserve context semantics.
        if let Some(group) = scanned.filter(|g| {
            g.scanned_matches == 0
                || (result.position >= search.offset
                    && result.groups.len() < search.file_limit
                    && result.returned_results + g.returned_results <= search.limit
                    && result.bytes + g.bytes + usize::from(!result.lines.is_empty())
                        <= MAX_RESULT_BYTES)
        }) {
            result.bytes +=
                group.bytes + usize::from(!result.lines.is_empty() && !group.lines.is_empty());
            result.lines.extend(group.lines);
            result.lines_truncated |= group.lines_truncated;
            result.byte_limit_reached |= group.byte_limit_reached;
            result.partial_counts |= group.partial_counts;
            result.returned_results += group.returned_results;
            result.matches += group.matches;
            result.scanned_matches += group.scanned_matches;
            result.position += group.position - search.offset;
            result.binary_files += group.binary_files;
            result.skipped_errors += group.skipped_errors;
            result.file_overflow = group.file_overflow;
            if group.next_offset.is_some() {
                result.next_offset = Some(result.position);
            }
        } else {
            scan_native(
                &file,
                self.first,
                search,
                self.cancel,
                &mut self.searcher,
                result,
                self.page.round_start,
            )?;
        }
        self.page.record(file, self.first, start, search)
    }
}

fn worker_error() -> FileError {
    FileError::new(FileErrorCode::Unknown, "grep worker disconnected")
}

type Entries = Arc<Vec<(PathBuf, bool)>>;
const MAX_CACHED_DIRS: usize = 256;
const MAX_LISTING_BYTES: usize = 32 * 1024;
const MAX_PENDING: usize = 100_000;

struct Listing {
    directory: PathBuf,
    stamp: u64,
    entries: Entries,
}

static LISTINGS: Mutex<VecDeque<Listing>> = Mutex::new(VecDeque::new());

/// A listing depends on ignore rules all the way to the filesystem root.
/// Bypass on uncertain identity, coarse timestamps, links or Git worktrees
/// whose common exclude file lives outside that chain.
#[cfg(unix)]
fn listing_stamp(directory: &Path, global: Option<&Path>) -> Option<u64> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::os::unix::fs::MetadataExt;
    use std::time::{Duration, SystemTime};

    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()?;
    let mut hash = DefaultHasher::new();
    let mut add = |path: &Path, directory: bool| -> Option<()> {
        match std::fs::symlink_metadata(path) {
            Ok(m) => {
                if (directory && !m.is_dir()) || (!directory && !m.is_file()) || m.ctime_nsec() == 0
                {
                    return None;
                }
                let changed =
                    Duration::new(m.ctime().try_into().ok()?, m.ctime_nsec().try_into().ok()?);
                if now.checked_sub(changed)? < Duration::from_millis(20) {
                    return None;
                }
                (
                    path,
                    m.dev(),
                    m.ino(),
                    m.len(),
                    changed,
                    m.mtime(),
                    m.mtime_nsec(),
                )
                    .hash(&mut hash);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        Some(())
    };
    add(directory, true)?;
    if let Some(path) = global {
        add(path, false)?;
    }
    for parent in directory.ancestors() {
        add(&parent.join(".ignore"), false)?;
        add(&parent.join(".gitignore"), false)?;
        add(&parent.join(".git"), true)?;
        add(&parent.join(".git/info/exclude"), false)?;
    }
    Some(hash.finish())
}

#[cfg(not(unix))]
fn listing_stamp(_: &Path, _: Option<&Path>) -> Option<u64> {
    None
}

fn listing(
    directory: &Path,
    cancel: Option<&CancellationToken>,
    global: Option<&Path>,
    cacheable: bool,
    errors: &mut usize,
) -> Result<Entries, FileError> {
    check_cancel_file(cancel, None)?;
    let stamp = if cacheable {
        listing_stamp(directory, global)
    } else {
        None
    };
    if let Some(stamp) = stamp {
        let cache = LISTINGS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = cache
            .iter()
            .find(|e| e.directory == directory && e.stamp == stamp)
        {
            return Ok(hit.entries.clone());
        }
    }
    let initial_errors = *errors;
    let mut entries = Vec::new();
    let mut bytes = directory.as_os_str().len();
    let walker = ignore::WalkBuilder::new(directory)
        .hidden(false)
        .max_depth(Some(1))
        .filter_entry(|entry| entry.depth() == 0 || entry.file_name() != ".git")
        .build();
    for item in walker {
        check_cancel_file(cancel, None)?;
        let Ok(entry) = item else {
            *errors += 1;
            continue;
        };
        if entry.error().is_some() {
            *errors += 1;
        }
        if entry.depth() == 0 {
            continue;
        }
        if let Some(kind) = entry
            .file_type()
            .filter(|kind| kind.is_file() || kind.is_dir())
        {
            if entries.len() >= MAX_PENDING {
                return Err(too_broad());
            }
            let path = entry.into_path();
            bytes += path.capacity() + std::mem::size_of::<(PathBuf, bool)>();
            entries.push((path, kind.is_dir()));
        }
    }
    entries.sort_by_cached_key(|(path, _)| {
        let name = path.file_name().unwrap_or_default();
        (name.to_string_lossy().to_lowercase(), name.to_owned())
    });
    let entries = Arc::new(entries);
    if let Some(stamp) = stamp.filter(|stamp| {
        *errors == initial_errors
            && bytes <= MAX_LISTING_BYTES
            && Some(*stamp) == listing_stamp(directory, global)
    }) {
        let mut cache = LISTINGS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = cache.iter().position(|e| e.directory == directory) {
            cache.remove(index);
        } else if cache.len() >= MAX_CACHED_DIRS {
            cache.pop_front();
        }
        cache.push_back(Listing {
            directory: directory.to_owned(),
            stamp,
            entries: entries.clone(),
        });
    }
    Ok(entries)
}

fn too_broad() -> FileError {
    FileError::new(
        FileErrorCode::Invalid,
        "Grep working set exceeded; narrow the search paths or glob",
    )
}

const MAX_WORKERS: usize = 4;
static WORKER_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(MAX_WORKERS);

pub(crate) fn search_native(
    path: &Path,
    search: ContentSearch,
    cancel: Option<&CancellationToken>,
) -> Result<ContentSearchResult, FileError> {
    check_cancel_file(cancel, None)?;
    search.validate()?;
    let mut directories = Vec::new();
    for root in search.roots(path) {
        let meta = std::fs::metadata(root)
            .map_err(|e| io_to_file_error(e, Some(&root.to_string_lossy())))?;
        if !meta.is_file() && !meta.is_dir() {
            return Err(invalid_root());
        }
        directories.push(meta.is_dir());
    }
    std::thread::scope(|scope| {
        let search = &search;
        let stop = cancel
            .map(CancellationToken::child_token)
            .unwrap_or_default();
        let _guard = stop.clone().drop_guard();
        let mut workers = Vec::new();
        if directories.len() > 1 || directories[0] {
            let count = std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(MAX_WORKERS);
            for _ in 0..count {
                let Ok(permit) = WORKER_SLOTS.try_acquire() else {
                    break;
                };
                let (send, jobs) = mpsc::sync_channel(1);
                let (results, receive) = mpsc::sync_channel(1);
                let token = stop.clone();
                let worker = std::thread::Builder::new().spawn_scoped(scope, move || {
                    let _permit = permit;
                    let mut searcher = search.searcher();
                    for file in jobs {
                        let mut group = ContentSearchResult {
                            position: search.offset,
                            ..Default::default()
                        };
                        let scanned = scan_native(
                            &file,
                            path,
                            search,
                            Some(&token),
                            &mut searcher,
                            &mut group,
                            0,
                        )
                        .map(|_| group);
                        if results.send((file, scanned)).is_err() {
                            break;
                        }
                    }
                });
                if worker.is_err() {
                    break;
                }
                workers.push(Worker { send, receive });
            }
        }
        let mut scan = NativeScan {
            first: path,
            search,
            cancel,
            searcher: search.searcher(),
            page: Page::default(),
            workers,
            next: 0,
            inflight: 0,
        };
        let mut seen = HashSet::new();
        let global = if !search.fresh && directories.contains(&true) {
            ignore::gitignore::gitconfig_excludes_path()
        } else {
            None
        };
        for (root, directory) in directories.into_iter().enumerate() {
            let base = root_at(path, search, root);
            let cacheable =
                directory && !search.fresh && base.canonicalize().is_ok_and(|p| p == base);
            let mut queue = VecDeque::new();
            if directory {
                queue.push_back(base.to_path_buf());
            } else if search.include_once(base, base, &mut seen)? {
                scan.submit(Candidate {
                    path: base.to_path_buf(),
                    root,
                })?;
            }
            while let Some(directory) = queue.pop_front() {
                if scan.page.result.stopped() {
                    break;
                }
                let entries = listing(
                    &directory,
                    cancel,
                    global.as_deref(),
                    cacheable,
                    &mut scan.page.result.skipped_errors,
                )?;
                for (entry, is_dir) in entries.iter() {
                    check_cancel_file(cancel, None)?;
                    if *is_dir {
                        if queue.len() >= MAX_PENDING {
                            return Err(too_broad());
                        }
                        queue.push_back(entry.clone());
                    } else if search.include_once(base, entry, &mut seen)? {
                        scan.submit(Candidate {
                            path: entry.clone(),
                            root,
                        })?;
                        if scan.page.result.stopped() {
                            break;
                        }
                    }
                }
            }
            if scan.page.result.stopped() {
                break;
            }
        }
        while scan.inflight != 0 && !scan.page.result.stopped() {
            scan.receive()?;
        }
        for file in scan.page.continuation(search) {
            scan.commit(file, None)?;
            if scan.page.result.stopped() {
                break;
            }
        }
        check_cancel_file(cancel, None)?;
        Ok(scan.page.finish())
    })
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
    let mut searcher = search.searcher();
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
        let base = root_at(first, &search, root);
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
                scan_env(
                    env,
                    Candidate { path, root },
                    first,
                    &search,
                    cancel,
                    &mut searcher,
                    &mut page,
                )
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
    for file in page.continuation(&search) {
        scan_env(env, file, first, &search, cancel, &mut searcher, &mut page).await?;
        if page.result.stopped() {
            break;
        }
    }
    check_cancel_file(cancel, Some(path))?;
    Ok(page.finish())
}

async fn scan_env<E: FileSystem + ?Sized>(
    env: &E,
    file: Candidate,
    first: &Path,
    search: &ContentSearch,
    cancel: Option<&CancellationToken>,
    searcher: &mut Searcher,
    page: &mut Page,
) -> Result<(), FileError> {
    let start = counters(&page.result);
    let rel = search
        .label(root_at(first, search, file.root), &file.path)
        .to_string_lossy();
    match env
        .read_binary_file(&file.path.to_string_lossy(), cancel)
        .await
    {
        Ok(bytes) => {
            let sink = SearchSink::new(&mut page.result, search, &rel, cancel, page.round_start);
            searcher
                .search_slice(&search.matcher, &bytes, sink)
                .map_err(|error| io_to_file_error(error, Some(&rel)))?;
        }
        Err(error) if error.code == FileErrorCode::Aborted => return Err(error),
        Err(_) => page.result.skipped_errors += 1,
    }
    page.record(file, first, start, search)
}
