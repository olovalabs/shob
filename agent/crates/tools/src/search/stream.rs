//! Directories are walked in page order, never in the order workers finish.
//! Keep only paths (not matching text) for subsequent per-file rounds.
use super::*;
use regex_automata::{meta::Regex, util::syntax};
use std::io::{BufRead, BufReader, Read};
use std::sync::Arc;

const PROBE_BYTES: usize = 8 * 1024;
const BROAD_PAGE: usize = 256;

pub(super) struct Matcher {
    pub(super) search: ContentSearch,
    regex: Regex,
}

impl Matcher {
    pub(super) fn compile(search: ContentSearch) -> Result<Arc<Self>, FileError> {
        let mut escaped = Vec::new();
        if search.patterns.is_empty() || search.patterns.iter().any(|p| p.contains(['\n', '\0'])) {
            return Err(FileError::new(
                FileErrorCode::Invalid,
                "Expected line-oriented grep patterns",
            ));
        }
        let patterns = if search.literal {
            escaped.extend(search.patterns.iter().map(|p| regex::escape(p)));
            &escaped
        } else {
            &search.patterns
        };
        let regex = Regex::builder()
            .syntax(
                syntax::Config::new()
                    .case_insensitive(search.ignore_case)
                    .utf8(false),
            )
            .build_many(patterns)
            .map_err(|err| {
                let detail = err
                    .syntax_error()
                    .map_or_else(|| err.to_string(), ToString::to_string);
                FileError::new(
                    FileErrorCode::Invalid,
                    format!("Invalid grep regex: {detail}"),
                )
            })?;
        Ok(Arc::new(Self { search, regex }))
    }

    fn scan(
        &self,
        page: &mut Page,
        file: Candidate,
        first: &Path,
        cancel: Option<&CancellationToken>,
        mut reader: impl BufRead,
    ) -> Result<(), FileError> {
        let start = counters(&page.result);
        let rel = self
            .search
            .label(root_at(first, &self.search, file.root), &file.path)
            .to_string_lossy();
        let mut sink = SearchSink::new(
            &mut page.result,
            &self.search,
            &rel,
            cancel,
            page.round_start,
        );
        let io_error = |e| io_to_file_error(e, Some(&rel));
        let mut line = Vec::new();
        let mut number = 0;
        let probe = reader.fill_buf().map_err(io_error)?;
        let mut binary = memchr::memchr(0, &probe[..probe.len().min(PROBE_BYTES)]).is_some();
        while !binary {
            check_cancel_file(cancel, None)?;
            line.clear();
            let n = (&mut reader)
                .take(MAX_EVENT + 1)
                .read_until(b'\n', &mut line)
                .map_err(io_error)?;
            if n == 0 {
                break;
            }
            if n as u64 > MAX_EVENT {
                return Err(too_broad());
            }
            if memchr::memchr(0, &line).is_some() {
                binary = true;
                break;
            }
            number += 1;
            let bytes = line.strip_suffix(b"\n").unwrap_or(&line);
            let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
            let bytes = if number == 1 {
                bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)
            } else {
                bytes
            };
            let more = if let Some(hit) = self.regex.find(bytes) {
                sink.matched(number, bytes, hit.start()..hit.end())
            } else if self.search.mode == ContentSearchMode::Content
                && (self.search.before_context > 0 || self.search.after_context > 0)
            {
                sink.context(number, bytes)
            } else {
                continue;
            };
            if !more.map_err(io_error)? {
                break;
            }
        }
        sink.finish(binary).map_err(io_error)?;
        page.record(file, first, start, &self.search)
    }

    pub(super) async fn scan_virtual<E: FileSystem + ?Sized>(
        self: &Arc<Self>,
        env: &E,
        mut page: Page,
        file: Candidate,
        first: &Path,
        cancel: Option<&CancellationToken>,
    ) -> Result<Page, FileError> {
        let bytes = match env
            .read_binary_file(&file.path.to_string_lossy(), cancel)
            .await
        {
            Ok(bytes) => bytes,
            Err(error) if error.code == FileErrorCode::Aborted => return Err(error),
            Err(_) => {
                page.result.skipped_errors += 1;
                return Ok(page);
            }
        };
        if bytes.len() < 64 * 1024 {
            self.scan(&mut page, file, first, cancel, bytes.as_slice())?;
            return Ok(page);
        }
        let matcher = Arc::clone(self);
        let first = first.to_owned();
        let cancel = cancel.cloned();
        tokio::task::spawn_blocking(move || {
            matcher.scan(&mut page, file, &first, cancel.as_ref(), bytes.as_slice())?;
            Ok(page)
        })
        .await
        .map_err(worker_error)?
    }

    fn scan_file(
        &self,
        page: &mut Page,
        file: Candidate,
        first: &Path,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        check_cancel_file(cancel, None)?;
        let reader = match std::fs::File::open(&file.path) {
            Ok(reader) => BufReader::with_capacity(PROBE_BYTES, reader),
            Err(error) if self.search.roots(first).any(|p| p == file.path) => {
                return Err(io_to_file_error(error, Some(&file.path.to_string_lossy())));
            }
            Err(_) => {
                page.result.skipped_errors += 1;
                return Ok(());
            }
        };
        self.scan(page, file, first, cancel, reader)
    }

    fn walk(
        &self,
        first: &Path,
        directories: &[bool],
        cancel: Option<&CancellationToken>,
    ) -> Result<ContentSearchResult, FileError> {
        let search = &self.search;
        let mut page = Page::default();
        let mut seen = HashSet::new();
        for (root, base) in search.roots(first).enumerate() {
            let mut pending = VecDeque::from([(base.to_owned(), directories[root])]);
            while let Some((path, directory)) = pending.pop_front() {
                check_cancel_file(cancel, None)?;
                if directory {
                    let mut children = Vec::new();
                    let mut walk = ignore::WalkBuilder::new(&path);
                    walk.hidden(false)
                        .max_depth(Some(1))
                        .add_custom_ignore_filename(".rgignore");
                    for item in walk.build() {
                        check_cancel_file(cancel, None)?;
                        let Ok(entry) = item else {
                            page.result.skipped_errors += 1;
                            continue;
                        };
                        if entry.error().is_some() {
                            page.result.skipped_errors += 1;
                        }
                        if entry.depth() == 0 || entry.file_name() == ".git" {
                            continue;
                        }
                        let Some(kind) = entry.file_type() else {
                            continue;
                        };
                        if !kind.is_dir() && !kind.is_file() {
                            continue;
                        }
                        if pending.len() + children.len() >= MAX_PENDING {
                            return Err(too_broad());
                        }
                        children.push((entry.into_path(), kind.is_dir()));
                    }
                    children.sort_by_cached_key(|(p, _)| {
                        let name = p.file_name().unwrap_or_default();
                        (name.to_string_lossy().to_lowercase(), name.to_owned())
                    });
                    for (path, dir) in children.iter().filter(|(_, d)| !d).rev() {
                        pending.push_front((path.clone(), *dir));
                    }
                    pending.extend(children.into_iter().filter(|(_, d)| *d));
                } else if search.include_once(base, &path, &mut seen)? {
                    self.scan_file(&mut page, Candidate { path, root }, first, cancel)?;
                    if page.result.stopped() {
                        return Ok(page.finish());
                    }
                }
            }
        }
        for file in page.continuation(search) {
            self.scan_file(&mut page, file, first, cancel)?;
            if page.result.stopped() {
                break;
            }
        }
        check_cancel_file(cancel, None)?;
        Ok(page.finish())
    }
}

fn worker_error(e: tokio::task::JoinError) -> FileError {
    io_to_file_error(io::Error::other(e), None)
}

pub(crate) async fn search_native(
    first: &Path,
    search: ContentSearch,
    cancel: Option<&CancellationToken>,
) -> Result<ContentSearchResult, FileError> {
    check_cancel_file(cancel, None)?;
    search.validate()?;
    let mut directories = Vec::new();
    for path in search.roots(first) {
        check_cancel_file(cancel, None)?;
        let metadata = tokio::fs::metadata(path)
            .await
            .map_err(|e| io_to_file_error(e, Some(&path.to_string_lossy())))?;
        if !metadata.is_file() && !metadata.is_dir() {
            return Err(invalid_root());
        }
        directories.push(metadata.is_dir());
    }
    let matcher = Matcher::compile(search)?;
    let execute = async {
        let permit = SLOTS.acquire().await.expect("search slots remain open");
        let search = &matcher.search;
        let broad = search.limit >= BROAD_PAGE && search.per_file_limit.is_none();
        let literal = search.literal && !search.ignore_case && search.glob.is_none();
        if directories == [true] && (broad || literal) {
            if let Some(page) = bgrep::sparse_page(first, search, cancel, !broad).await? {
                check_cancel_file(cancel, None)?;
                return Ok(page);
            }
        }
        if directories == [false] && matcher.search.includes(first, first) {
            match bgrep::search_file(first, &matcher.search, cancel).await {
                Err(error)
                    if matches!(
                        error.code,
                        FileErrorCode::NotFound | FileErrorCode::NotSupported
                    ) => {}
                result => return result,
            }
        }
        let first = first.to_owned();
        let cancel = cancel.cloned();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            matcher.walk(&first, &directories, cancel.as_ref())
        })
        .await
        .map_err(worker_error)?
    };
    tokio::select! {
        biased;
        _ = async { match cancel { Some(token) => token.cancelled().await, None => std::future::pending().await } } => Err(FileError::aborted()),
        result = execute => result,
    }
}
