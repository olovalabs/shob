//! Only bgrep reads host files. Virtual paths must never reach its argv.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const MAX_EVENT: u64 = 4 * 1024 * 1024;
pub(super) const MAX_RETAINED: usize = 16 * 1024 * 1024;
const MAX_DIAGNOSTIC: u64 = 4096;
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

#[derive(Default)]
pub(super) struct Hits {
    lines: Vec<Line>,
    matches: u64,
    binary: bool,
}

struct Line {
    number: u64,
    text: Vec<u8>,
    matched: bool,
}

impl Page {
    pub(super) fn apply(
        &mut self,
        file: Candidate,
        first: &Path,
        search: &ContentSearch,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        check_cancel_file(cancel, None)?;
        let start = counters(&self.result);
        let label = search
            .label(root_at(first, search, file.root), &file.path)
            .to_string_lossy();
        let mut sink = SearchSink::new(&mut self.result, search, &label, cancel, self.round_start);
        let mut render = || -> io::Result<()> {
            if search.mode == ContentSearchMode::Content {
                for line in &file.hits.lines {
                    let more = if line.matched {
                        sink.matched(line.number, &line.text)?
                    } else {
                        sink.context(line.number, &line.text)?
                    };
                    if !more {
                        break;
                    }
                }
            } else if file.hits.matches > 0 && sink.matched(0, &[])? {
                sink.result.scanned_matches += file.hits.matches - 1;
                sink.file_matches = file.hits.matches;
            }
            sink.finish(file.hits.binary)
        };
        render().map_err(|e| io_to_file_error(e, Some(&label)))?;
        self.record(file, first, start, search)
    }
}

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    data: Data,
}

#[derive(Deserialize)]
struct Data {
    path: Option<Field>,
    lines: Option<Field>,
    line_number: Option<u64>,
    binary_offset: Option<u64>,
    stats: Option<Stats>,
}

#[derive(Deserialize)]
struct Stats {
    searches: usize,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Field {
    Text { text: String },
    Bytes { bytes: String },
}

impl Field {
    fn bytes(self) -> Result<Vec<u8>, FileError> {
        match self {
            Self::Text { text } => Ok(text.into_bytes()),
            Self::Bytes { bytes } => STANDARD.decode(bytes).map_err(|_| malformed()),
        }
    }

    fn path(self) -> Result<PathBuf, FileError> {
        let bytes = self.bytes()?;
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            Ok(std::ffi::OsString::from_vec(bytes).into())
        }
        #[cfg(not(unix))]
        Ok(String::from_utf8(bytes).map_err(|_| malformed())?.into())
    }
}

fn malformed() -> FileError {
    FileError::new(
        FileErrorCode::Unknown,
        "Invalid or incomplete bgrep JSON stream",
    )
}

#[derive(Default)]
struct Scan {
    files: Vec<(PathBuf, Hits)>,
    searched: usize,
    remaining: usize,
}

impl Scan {
    fn charge(&mut self, bytes: usize) -> Result<(), FileError> {
        self.remaining = self.remaining.checked_sub(bytes).ok_or_else(too_broad)?;
        Ok(())
    }

    async fn read(
        &mut self,
        stdout: tokio::process::ChildStdout,
        search: &ContentSearch,
        root: Option<&Path>,
    ) -> Result<bool, FileError> {
        let mut reader = BufReader::new(stdout);
        let mut buf = Vec::new();
        let mut current = None;
        let mut summary = false;
        let mut in_file = false;
        loop {
            buf.clear();
            let n = (&mut reader)
                .take(MAX_EVENT)
                .read_until(b'\n', &mut buf)
                .await
                .map_err(io_error)?;
            if n == 0 {
                return Ok(summary);
            }
            if n as u64 == MAX_EVENT {
                return Err(too_broad());
            }
            if summary {
                return Err(malformed());
            }
            let Event { kind, data } = serde_json::from_slice(&buf).map_err(|_| malformed())?;
            match kind.as_str() {
                "begin" if !in_file => {
                    in_file = true;
                    let path = data.path.ok_or_else(malformed)?.path()?;
                    if root.is_some_and(|root| !search.includes(root, &path)) {
                        current = None;
                        continue;
                    }
                    self.charge(path.capacity() + std::mem::size_of::<(PathBuf, Hits)>())?;
                    current = Some((path, Hits::default()));
                }
                "match" | "context" if in_file => {
                    let Some((_, hits)) = &mut current else {
                        continue;
                    };
                    let matched = kind == "match";
                    hits.matches += u64::from(matched);
                    if search.mode == ContentSearchMode::Content {
                        let text = data.lines.ok_or_else(malformed)?.bytes()?;
                        self.charge(text.capacity() + std::mem::size_of::<Line>())?;
                        hits.lines.push(Line {
                            number: data.line_number.ok_or_else(malformed)?,
                            text,
                            matched,
                        });
                    }
                }
                "end" if in_file => {
                    in_file = false;
                    if let Some((path, mut hits)) = current.take() {
                        hits.binary = data.binary_offset.is_some();
                        self.files.push((path, hits));
                    }
                }
                "summary" if !in_file => {
                    self.searched = data.stats.ok_or_else(malformed)?.searches;
                    summary = true;
                }
                _ => return Err(malformed()),
            }
        }
    }
}

fn io_error(error: io::Error) -> FileError {
    io_to_file_error(error, None)
}

// Resolve explicitly so Windows never probes the current project for bgrep.exe.
async fn executable() -> Result<PathBuf, FileError> {
    if let Some(path) = std::env::var_os("SHOB_BGREP_BIN") {
        if Path::new(&path).is_absolute() {
            return Ok(path.into());
        }
        return Err(FileError::new(
            FileErrorCode::Invalid,
            "SHOB_BGREP_BIN must be absolute",
        ));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let local = dirs::home_dir().map(|home| home.join(".local/bin"));
    let name = if cfg!(windows) { "bgrep.exe" } else { "bgrep" };
    for directory in local.into_iter().chain(std::env::split_paths(&path)) {
        let candidate = directory.join(name);
        if candidate.is_absolute()
            && tokio::fs::metadata(&candidate)
                .await
                .is_ok_and(|m| m.is_file())
        {
            return Ok(candidate);
        }
    }
    Err(FileError::new(
        FileErrorCode::NotFound,
        "bgrep not found. Install bgrep or set SHOB_BGREP_BIN to its absolute path.",
    ))
}

async fn run(
    search: &ContentSearch,
    root: Option<&Path>,
    bytes: &[u8],
    cancel: Option<&CancellationToken>,
    remaining: usize,
) -> Result<Scan, FileError> {
    let execute = async {
        let _permit = SLOTS.acquire().await.expect("search slots remain open");
        let mut cmd = tokio::process::Command::new(executable().await?);
        cmd.kill_on_drop(true)
            .stdin(if root.is_some() {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .args([
                "--no-config",
                "--json",
                "--crlf",
                "--hidden",
                "-g",
                "!**/.git/**",
            ]);
        #[cfg(windows)]
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        // Positive -g globs override ignore rules. A file type filters the
        // walk without reviving ignored files. Recheck every glob in Shob.
        if root.is_some() {
            if let Some((matcher, false)) = &search.glob {
                let glob = matcher.glob().glob();
                if glob.strip_prefix("*.").is_some_and(|ext| {
                    !ext.is_empty() && ext.bytes().all(|b| b.is_ascii_alphanumeric())
                }) {
                    cmd.arg("--type-add")
                        .arg(format!("shob:{glob}"))
                        .args(["-t", "shob"]);
                }
            }
        }
        if search.literal {
            cmd.arg("-F");
        }
        if search.ignore_case {
            cmd.arg("-i");
        }
        match search.mode {
            ContentSearchMode::Content => {
                let limit = search
                    .per_file_limit
                    .unwrap_or(search.limit as u64)
                    .min(search.limit as u64);
                let max = search
                    .offset
                    .saturating_add(limit)
                    .saturating_add(search.after_context as u64 + 1);
                cmd.arg("-m")
                    .arg(max.to_string())
                    .arg("-B")
                    .arg(search.before_context.to_string())
                    .arg("-A")
                    .arg(search.after_context.to_string());
            }
            ContentSearchMode::Files => {
                cmd.arg("-m1");
            }
            ContentSearchMode::Count => {}
        }
        for pattern in &search.patterns {
            cmd.arg("-e").arg(pattern);
        }
        cmd.arg("--").arg(root.unwrap_or(Path::new("-")));
        let mut child = cmd.spawn().map_err(|e| {
            FileError::new(
                FileErrorCode::Unknown,
                format!(
                "Cannot start bgrep: {e}. Install bgrep or set SHOB_BGREP_BIN to its absolute path."
            ),
            )
        })?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let mut scan = Scan {
            remaining,
            ..Default::default()
        };
        let mut diagnostic = Vec::new();
        let input = async move {
            if let Some(mut pipe) = stdin {
                if let Err(e) = pipe.write_all(bytes).await {
                    if e.kind() != io::ErrorKind::BrokenPipe {
                        return Err(io_error(e));
                    }
                }
            }
            Ok(())
        };
        let errors = async {
            let mut reader = BufReader::new(stderr);
            (&mut reader)
                .take(MAX_DIAGNOSTIC)
                .read_to_end(&mut diagnostic)
                .await
                .map_err(io_error)?;
            tokio::io::copy(&mut reader, &mut tokio::io::sink())
                .await
                .map_err(io_error)?;
            Ok(())
        };
        let (summary, (), (), status) =
            tokio::try_join!(scan.read(stdout, search, root), input, errors, async {
                child.wait().await.map_err(io_error)
            })?;
        if !matches!(status.code(), Some(0 | 1)) || !diagnostic.is_empty() {
            let reason = String::from_utf8_lossy(&diagnostic);
            let code = if reason.contains("regex:") {
                FileErrorCode::Invalid
            } else {
                FileErrorCode::Unknown
            };
            return Err(FileError::new(
                code,
                format!("bgrep {status}: {}", reason.trim()),
            ));
        }
        if !summary {
            return Err(malformed());
        }
        Ok(scan)
    };
    tokio::select! {
        biased;
        _ = async { match cancel { Some(token) => token.cancelled().await, None => std::future::pending().await } } => Err(FileError::aborted()),
        result = execute => result,
    }
}

pub(super) async fn search_bytes(
    search: &ContentSearch,
    bytes: &[u8],
    cancel: Option<&CancellationToken>,
    remaining: &mut usize,
) -> Result<Hits, FileError> {
    let mut scan = run(search, None, bytes, cancel, *remaining).await?;
    let hits = scan.files.pop().map(|(_, hits)| hits).unwrap_or_default();
    if search
        .per_file_limit
        .is_some_and(|limit| hits.matches > limit)
    {
        *remaining = scan.remaining;
    }
    Ok(hits)
}

pub(crate) async fn search_native(
    first: &Path,
    search: ContentSearch,
    cancel: Option<&CancellationToken>,
) -> Result<ContentSearchResult, FileError> {
    check_cancel_file(cancel, None)?;
    search.validate()?;
    let mut page = Page::default();
    let mut seen = HashSet::new();
    let mut remaining = MAX_RETAINED;
    let mut scanned = 0;
    for (root, path) in search.roots(first).enumerate() {
        let metadata = tokio::fs::metadata(path).await.map_err(io_error)?;
        if !metadata.is_file() && !metadata.is_dir() {
            return Err(invalid_root());
        }
        let mut scan = run(&search, Some(path), &[], cancel, remaining).await?;
        remaining = scan.remaining;
        scanned += scan.searched;
        // bgrep's parallel output order is not stable across page requests.
        scan.files.sort_by_cached_key(|(file, _)| {
            let rel = relative_file(path, file);
            (
                rel.components().count(),
                rel.to_string_lossy().to_lowercase(),
                rel.to_owned(),
            )
        });
        for (file, hits) in scan.files {
            if !search.include_once(path, &file, &mut seen)? {
                scanned = scanned.saturating_sub(1);
                continue;
            }
            page.apply(
                Candidate {
                    path: file,
                    root,
                    hits,
                },
                first,
                &search,
                cancel,
            )?;
            if page.result.stopped() {
                break;
            }
        }
        if page.result.stopped() {
            break;
        }
    }
    page.result.scanned_files = scanned;
    for file in page.continuation(&search) {
        page.apply(file, first, &search, cancel)?;
        if page.result.stopped() {
            break;
        }
    }
    check_cancel_file(cancel, None)?;
    Ok(page.finish())
}
