use super::{Outbound, Receiver, release::Artifact};
use anyhow::{Context as _, Result, bail, ensure};
use reqwest::{Client, StatusCode, header};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::Path;
use std::time::Duration;

const ATTEMPTS: u32 = 4;
const STALL: Duration = Duration::from_secs(30);

pub(super) fn download(
    root: &Path,
    artifact: &Artifact<'_>,
    commands: &Receiver<Outbound>,
    report: &mut dyn FnMut(String),
) -> Result<File> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let client = Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(STALL)
        .timeout(Duration::from_secs(1800))
        .build()?;
    let path = root.join(format!("{}.part", artifact.sha));
    let mut file = partial(&path)?;
    runtime.block_on(fetch(
        &client,
        artifact,
        &mut file,
        commands,
        report,
        Duration::from_secs(1),
    ))?;
    file.rewind()?;
    Ok(file)
}

fn partial(path: &Path) -> Result<File> {
    let mut options = File::options();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "invalid browser partial file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        ensure!(meta.nlink() == 1, "linked browser partial file");
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "redirected browser partial file"
        );
    }
    Ok(file)
}

async fn fetch(
    client: &Client,
    artifact: &Artifact<'_>,
    file: &mut File,
    commands: &Receiver<Outbound>,
    report: &mut dyn FnMut(String),
    backoff: Duration,
) -> Result<()> {
    let size = artifact.size;
    if file.metadata()?.len() > size {
        file.set_len(0)?;
    }
    let mut hash = Sha256::new();
    file.rewind()?;
    let mut offset = std::io::copy(&mut file.take(size), &mut hash)?;
    let mut last_percent = None;
    for attempt in 0..ATTEMPTS {
        ensure!(!commands.is_closed(), "browser closed during installation");
        let result = async {
            if offset < size {
                let mut request = client
                    .get(artifact.url)
                    .header(header::ACCEPT_ENCODING, "identity");
                if offset != 0 {
                    request = request.header(header::RANGE, format!("bytes={offset}-"));
                }
                let mut response = request.send().await?;
                let status = response.status();
                if status == StatusCode::PARTIAL_CONTENT {
                    let expected = format!("bytes {offset}-{}/{size}", size - 1);
                    ensure!(
                        response
                            .headers()
                            .get(header::CONTENT_RANGE)
                            .is_some_and(|h| h == expected.as_str()),
                        "invalid browser download range"
                    );
                } else if status == StatusCode::OK {
                    if offset != 0 {
                        file.set_len(0)?;
                        file.rewind()?;
                        hash = Sha256::new();
                        offset = 0;
                    }
                } else {
                    response.error_for_status_ref()?;
                    bail!("unexpected browser download status {status}");
                }
                if let Some(len) = response.content_length() {
                    ensure!(len == size - offset, "incorrect browser download length");
                }
                while let Some(chunk) = response.chunk().await? {
                    ensure!(!commands.is_closed(), "browser closed during installation");
                    ensure!(
                        chunk.len() as u64 <= size - offset,
                        "browser download is too large"
                    );
                    file.write_all(&chunk)?;
                    hash.update(&chunk);
                    offset += chunk.len() as u64;
                    let percent = 100 * offset / size;
                    if last_percent != Some(percent) {
                        report(format!("{percent}% of {} MB", size.div_ceil(1_000_000)));
                        last_percent = Some(percent);
                    }
                }
            }
            if offset != size {
                return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(error) = result {
            let retry = error.downcast_ref::<reqwest::Error>().is_some_and(|e| {
                e.status().map_or_else(
                    || {
                        e.is_timeout()
                            || e.is_connect()
                            || e.is_body()
                            || e.is_decode()
                            || e.is_request()
                    },
                    |s| s.is_server_error() || matches!(s.as_u16(), 408 | 429),
                )
            }) || error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::UnexpectedEof);
            if !retry || attempt + 1 == ATTEMPTS {
                return Err(error).context("downloading browser component");
            }
        } else if format!("{:x}", hash.clone().finalize()) == artifact.sha {
            return Ok(());
        } else {
            file.set_len(0)?;
            file.rewind()?;
            hash = Sha256::new();
            offset = 0;
            ensure!(attempt == 0, "incorrect browser download SHA-256");
        }
        report(format!("Retrying download ({}/{ATTEMPTS})…", attempt + 2));
        last_percent = None;
        tokio::time::sleep(backoff * (1 << attempt)).await;
    }
    unreachable!()
}

pub(super) fn discard(root: &Path, artifact: &Artifact) {
    let _ = fs::remove_file(root.join(format!("{}.part", artifact.sha)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader};
    use std::net::TcpListener;

    fn transfer(prefix: &[u8], responses: &[&'static str]) -> Result<Vec<u8>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}/archive", listener.local_addr()?);
        let artifact = Artifact {
            url: &url,
            sha: "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
            size: 5,
        };
        let mut file = tempfile::tempfile()?;
        file.write_all(prefix)?;
        let (_sender, commands) = smol::channel::bounded(1);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let client = Client::builder().no_proxy().build()?;
        let responses = responses.to_vec();
        let server = std::thread::spawn(move || {
            let mut ranges = Vec::new();
            for response in responses {
                let Ok((mut socket, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(&socket);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                    if line.to_lowercase().starts_with("range:") {
                        ranges.push(line.trim().to_lowercase());
                    }
                    line.clear();
                }
                socket.write_all(response.as_bytes()).unwrap();
            }
            ranges
        });
        runtime.block_on(fetch(
            &client,
            &artifact,
            &mut file,
            &commands,
            &mut |_| {},
            Duration::ZERO,
        ))?;
        let ranges = server.join().unwrap();
        if !prefix.is_empty() {
            assert_eq!(ranges[0], format!("range: bytes={}-", prefix.len()));
        }
        file.rewind()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    #[test]
    fn resumes_existing_and_interrupted_transfers() -> Result<()> {
        let suffix = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-4/5\r\nContent-Length: 3\r\n\r\nllo";
        let interrupted = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhe";
        let full = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
        assert_eq!(transfer(b"he", &[suffix])?, b"hello");
        assert_eq!(transfer(b"", &[interrupted, suffix])?, b"hello");
        assert_eq!(transfer(b"xx", &[full])?, b"hello");
        assert_eq!(transfer(b"xx", &[suffix, full])?, b"hello");
        assert_eq!(
            transfer(
                b"",
                &[
                    "HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\n\r\n",
                    full
                ]
            )?,
            b"hello"
        );
        Ok(())
    }

    #[test]
    fn rejects_wrong_offsets_and_corrupt_replacements() {
        let wrong = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 1-3/5\r\nContent-Length: 3\r\n\r\nllo";
        let corrupt = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nwrong";
        assert!(
            transfer(b"he", &[wrong])
                .unwrap_err()
                .root_cause()
                .to_string()
                .contains("range")
        );
        assert!(
            transfer(b"", &[corrupt, corrupt])
                .unwrap_err()
                .to_string()
                .contains("SHA-256")
        );
    }
}
