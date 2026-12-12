//! Optional native fast paths. Never pass virtual paths.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

const MAX_DIAGNOSTIC: u64 = 4096;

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
    #[serde(default)]
    submatches: Vec<Span>,
}

#[derive(Deserialize)]
struct Span {
    start: usize,
    end: usize,
}

#[derive(Deserialize)]
struct Stats {
    searches: usize,
    searches_with_match: Option<usize>,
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

fn feed(
    sink: &mut SearchSink<'_>,
    kind: &str,
    data: Data,
    binary: &mut bool,
) -> Result<bool, FileError> {
    let bytes = data.lines.ok_or_else(malformed)?.bytes()?;
    let number = data.line_number.ok_or_else(malformed)?;
    if bytes.contains(&0) {
        *binary = true;
        return Ok(false);
    }
    if kind == "match" {
        let span = data
            .submatches
            .first()
            .filter(|s| s.start <= s.end && s.end <= bytes.len())
            .ok_or_else(malformed)?;
        sink.matched(number, &bytes, span.start..span.end)
    } else {
        sink.context(number, &bytes)
    }
    .map_err(io_error)
}

async fn read(
    stdout: tokio::process::ChildStdout,
    path: &Path,
    sink: &mut SearchSink<'_>,
) -> Result<bool, FileError> {
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    let mut summary = false;
    let mut in_file = false;
    let mut done = false;
    let mut more = true;
    let mut binary = false;
    loop {
        buf.clear();
        let n = (&mut reader)
            .take(MAX_EVENT)
            .read_until(b'\n', &mut buf)
            .await
            .map_err(io_error)?;
        if n == 0 {
            if summary {
                sink.finish(binary).map_err(io_error)?;
            }
            return Ok(summary);
        }
        if n as u64 == MAX_EVENT {
            return Err(FileError::new(
                FileErrorCode::NotSupported,
                "bgrep event too large",
            ));
        }
        if summary {
            return Err(malformed());
        }
        let Event { kind, data } = serde_json::from_slice(&buf).map_err(|_| malformed())?;
        match kind.as_str() {
            "begin" if !in_file && !done => {
                if data.path.ok_or_else(malformed)?.path()? != path {
                    return Err(malformed());
                }
                in_file = true;
            }
            "match" | "context" if in_file => {
                if !more {
                    continue;
                }
                more = feed(sink, &kind, data, &mut binary)?;
            }
            "end" if in_file => {
                in_file = false;
                done = true;
                binary |= data.binary_offset.is_some();
            }
            "summary" if !in_file => {
                if data.stats.ok_or_else(malformed)?.searches != 1 {
                    return Err(malformed());
                }
                summary = true;
            }
            _ => return Err(malformed()),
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

fn command(executable: &Path, search: &ContentSearch) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(executable);
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .args(["--no-config", "--json", "--crlf"]);
    #[cfg(windows)]
    cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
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
    cmd
}

async fn run(executable: &Path, path: &Path, sink: &mut SearchSink<'_>) -> Result<(), FileError> {
    let mut child = command(executable, sink.search)
        .arg("--")
        .arg(path)
        .spawn()
        .map_err(io_error)?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let mut diagnostic = Vec::new();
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
    let (summary, (), status) = tokio::try_join!(read(stdout, path, sink), errors, async {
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
    Ok(())
}

pub(super) async fn search_file(
    path: &Path,
    search: &ContentSearch,
    cancel: Option<&CancellationToken>,
) -> Result<ContentSearchResult, FileError> {
    let executable = executable().await?;
    let label = search.label(path, path).to_string_lossy();
    let mut page = Page::default();
    let mut current = Some(Candidate {
        path: path.to_owned(),
        root: 0,
    });
    while let Some(file) = current {
        let start = counters(&page.result);
        let mut sink = SearchSink::new(&mut page.result, search, &label, cancel, page.round_start);
        run(&executable, path, &mut sink).await?;
        page.record(file, path, start, search)?;
        current = page.continuation(search).next();
    }
    Ok(page.finish())
}

// A broad page with sparse hits often fits in one small batch. On overflow
// discard the probe entirely; the ordered walker starts fresh. For small
// literal pages accept only an empty summary and stop at the first hit.
pub(super) async fn sparse_page(
    path: &Path,
    search: &ContentSearch,
    cancel: Option<&CancellationToken>,
    empty_only: bool,
) -> Result<Option<ContentSearchResult>, FileError> {
    const MAX_BATCH: u64 = 1024 * 1024;
    let executable = match executable().await {
        Ok(path) => path,
        Err(e) if e.code == FileErrorCode::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut cmd = command(&executable, search);
    cmd.args(["--hidden", "-g", "!**/.git/**"]);
    if empty_only {
        cmd.arg("--line-buffered");
    }
    if let Some((matcher, false)) = &search.glob {
        let glob = matcher.glob().glob();
        if glob
            .strip_prefix("*.")
            .is_some_and(|ext| !ext.is_empty() && ext.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            cmd.arg("--type-add")
                .arg(format!("shob:{glob}"))
                .args(["-t", "shob"]);
        }
    }
    let mut child = match cmd.arg("--").arg(path).spawn() {
        Ok(child) => child,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(e)),
    };
    let max = if empty_only {
        MAX_DIAGNOSTIC
    } else {
        MAX_BATCH
    };
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).take(max);
    let mut stderr = child.stderr.take().unwrap();
    let read_batch = async {
        let mut files = Vec::new();
        let mut current: Option<(PathBuf, Vec<Event>)> = None;
        let mut summary = None;
        let mut line = Vec::new();
        for _ in 0..8192 {
            check_cancel_file(cancel, None).map_err(|_| ())?;
            line.clear();
            let len = stdout.read_until(b'\n', &mut line).await.map_err(|_| ())?;
            if stdout.limit() == 0 {
                return Err(());
            }
            if len == 0 {
                return Ok((files, summary.ok_or(())?));
            }
            if summary.is_some() {
                return Err(());
            }
            let event: Event = serde_json::from_slice(&line).map_err(|_| ())?;
            match event.kind.as_str() {
                "begin" if !empty_only && current.is_none() => {
                    let file = event.data.path.ok_or(())?.path().map_err(|_| ())?;
                    if !file.starts_with(path) {
                        return Err(());
                    }
                    current = Some((file, Vec::new()));
                }
                "match" | "context" => current.as_mut().ok_or(())?.1.push(event),
                "end" => {
                    let (file, lines) = current.take().ok_or(())?;
                    files.push((file, lines, event.data.binary_offset.is_some()));
                }
                "summary" if current.is_none() => {
                    let stats = event.data.stats.ok_or(())?;
                    if stats.searches_with_match != Some(files.len()) {
                        return Err(());
                    }
                    summary = Some(stats.searches);
                }
                _ => return Err(()),
            }
        }
        Err(())
    };
    let quiet = async {
        if stderr.read(&mut [0]).await.map_err(|_| ())? == 0 {
            Ok(())
        } else {
            Err(())
        }
    };
    let status = async { child.wait().await.map_err(|_| ())?.code().ok_or(()) };
    let Ok(((mut files, searched), (), code)) = tokio::try_join!(read_batch, quiet, status) else {
        return Ok(None);
    };
    if code != i32::from(files.is_empty()) {
        return Ok(None);
    }
    files.sort_by_cached_key(|(file, _, _)| {
        let parts: Vec<_> = relative_file(path, file)
            .iter()
            .map(|p| (p.to_string_lossy().to_lowercase(), p.to_owned()))
            .collect();
        (parts.len(), parts)
    });
    let mut page = Page::default();
    for (file, lines, mut binary) in files {
        check_cancel_file(cancel, None)?;
        if !search.includes(path, &file) {
            continue;
        }
        let start = counters(&page.result);
        let label = search.label(path, &file).to_string_lossy();
        let mut sink = SearchSink::new(&mut page.result, search, &label, cancel, 0);
        for event in lines {
            if !feed(&mut sink, &event.kind, event.data, &mut binary)? {
                break;
            }
        }
        sink.finish(binary).map_err(io_error)?;
        page.record(
            Candidate {
                path: file,
                root: 0,
            },
            path,
            start,
            search,
        )?;
        if page.result.stopped() {
            break;
        }
    }
    page.result.scanned_files = searched;
    Ok(Some(page.finish()))
}
