use std::fs::File;
use std::io;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use smol::io::{AsyncReadExt, AsyncWriteExt};
use smol::net::{TcpListener, TcpStream};
use url::Url;

pub(super) struct Player {
    pub(super) url: String,
    // Dropping these tasks cancels both accept and in-flight transfers. No detached connections.
    _workers: [smol::Task<()>; 3],
}

enum Source<'a> {
    Remote(&'a str),
    Local(PathBuf, &'static str),
    Embed(String, Preview),
}

#[derive(Debug)]
pub(super) struct Preview {
    pub(super) label: &'static str,
    pub(super) poster: Option<gpui::SharedString>,
    pub(super) oembed: bool,
}

impl Preview {
    fn new(label: &'static str, poster: Option<String>) -> Self {
        Self {
            label,
            poster: poster.map(Into::into),
            oembed: false,
        }
    }
}

pub(super) fn media_url(raw: &str) -> Option<Url> {
    // URL parsing collapses repeated leading file slashes before we can check them.
    if raw.len() > 8192
        || raw
            .get(..9)
            .is_some_and(|s| s.eq_ignore_ascii_case("file:////"))
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    match url.scheme() {
        "http" | "https" if url.host().is_some() => Some(url),
        "file" if url.host().is_none() && url.to_file_path().is_ok() => Some(url),
        _ => None,
    }
}

pub(super) fn preview(source: &Url) -> Option<Preview> {
    Some(match classify(source)? {
        Source::Remote(_) => Preview::new("Video", None),
        Source::Local(..) => Preview::new("Local video", None),
        Source::Embed(_, preview) => preview,
    })
}

fn mime(extension: &str) -> Option<&'static str> {
    match extension {
        ext if ext.eq_ignore_ascii_case("mp4") || ext.eq_ignore_ascii_case("m4v") => {
            Some("video/mp4")
        }
        ext if ext.eq_ignore_ascii_case("webm") => Some("video/webm"),
        ext if ext.eq_ignore_ascii_case("ogv") || ext.eq_ignore_ascii_case("ogg") => {
            Some("video/ogg")
        }
        ext if ext.eq_ignore_ascii_case("mov") => Some("video/quicktime"),
        ext if ext.eq_ignore_ascii_case("mkv") => Some("video/x-matroska"),
        _ => None,
    }
}

fn classify(source: &Url) -> Option<Source<'_>> {
    if source.as_str().len() > 16 * 1024
        || !source.username().is_empty()
        || source.password().is_some()
    {
        return None;
    }
    if source.scheme() == "file" {
        if source.host().is_some() || source.path().starts_with("//") {
            return None;
        }
        let path = source.to_file_path().ok()?;
        #[cfg(windows)]
        {
            use std::path::{Component, Prefix};
            if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            {
                return None;
            }
        }
        let mime = mime(path.extension()?.to_str()?)?;
        return Some(Source::Local(path, mime));
    }
    if !matches!(source.scheme(), "http" | "https") {
        return None;
    }
    let host = source.host_str()?;
    let host = host.strip_prefix("www.").unwrap_or(host);
    let path = source.path().strip_suffix('/').unwrap_or(source.path());
    let query = |key: &str| {
        source
            .query_pairs()
            .find_map(|(k, v)| (k == key).then_some(v))
    };
    let alphanumeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric());

    // Rebuild embeds from IDs, never accepting an arbitrary frame URL or passing on query strings.
    let embed = match host {
        "youtube.com"
        | "m.youtube.com"
        | "music.youtube.com"
        | "youtube-nocookie.com"
        | "youtu.be" => {
            let id = if host == "youtu.be" {
                path.strip_prefix('/')?.into()
            } else if path == "/watch" {
                query("v")?
            } else {
                ["/embed/", "/shorts/", "/live/", "/v/"]
                    .iter()
                    .find_map(|prefix| path.strip_prefix(*prefix))?
                    .into()
            };
            if id.len() != 11
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return None;
            }
            (
                format!("https://www.youtube-nocookie.com/embed/{id}?autoplay=1&playsinline=1"),
                Preview::new(
                    "YouTube",
                    Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")),
                ),
            )
        }
        "vimeo.com" | "player.vimeo.com" => {
            let path = path.strip_prefix(if host == "vimeo.com" { "/" } else { "/video/" })?;
            let (id, hash) = match path.split_once('/') {
                Some((id, hash)) => (id, Some(hash.into())),
                None => (path, query("h")),
            };
            if id.is_empty() || id.len() > 16 || !id.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let mut url = format!("https://player.vimeo.com/video/{id}?autoplay=1");
            let mut canonical = format!("https://vimeo.com/{id}");
            if let Some(hash) = hash {
                if hash.len() > 64 || !alphanumeric(&hash) {
                    return None;
                }
                url.push_str("&h=");
                url.push_str(&hash);
                canonical.push('/');
                canonical.push_str(&hash);
            }
            let mut metadata = Url::parse("https://vimeo.com/api/oembed.json").ok()?;
            metadata
                .query_pairs_mut()
                .append_pair("url", &canonical)
                .append_pair("width", "640");
            (
                url,
                Preview {
                    label: "Vimeo",
                    poster: Some(metadata.to_string().into()),
                    oembed: true,
                },
            )
        }
        "dailymotion.com" | "geo.dailymotion.com" | "dai.ly" => {
            let id = match host {
                "dai.ly" => path.strip_prefix('/')?.into(),
                "geo.dailymotion.com" if path == "/player.html" => query("video")?,
                "dailymotion.com" => {
                    let slug = path
                        .strip_prefix("/video/")
                        .or_else(|| path.strip_prefix("/embed/video/"))?;
                    if slug.contains('/') {
                        return None;
                    }
                    slug.split('_').next()?.into()
                }
                _ => return None,
            };
            if !(2..=32).contains(&id.len()) || !alphanumeric(&id) {
                return None;
            }
            (
                format!("https://geo.dailymotion.com/player.html?video={id}&autoplay=1"),
                Preview::new(
                    "Dailymotion",
                    Some(format!("https://www.dailymotion.com/thumbnail/video/{id}")),
                ),
            )
        }
        _ => {
            mime(source.path().rsplit_once('.')?.1)?;
            return Some(Source::Remote(source.as_str()));
        }
    };
    source
        .port()
        .is_none()
        .then_some(Source::Embed(embed.0, embed.1))
}

struct Origin {
    host: String,
    path: String,
    html: String,
    policy: &'static str,
    local: Option<Video>,
}

struct Video {
    file: Arc<File>,
    len: u64,
    mime: &'static str,
}

impl Video {
    fn open(path: PathBuf, mime: &'static str) -> anyhow::Result<Self> {
        let mut options = File::options();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
        }
        let file = options.open(path).context("Could not open video")?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file() && metadata.len() > 0,
            "Expected a nonempty video file"
        );
        Ok(Self {
            file: Arc::new(file),
            len: metadata.len(),
            mime,
        })
    }

    async fn send(&self, stream: &mut TcpStream, range: Range<u64>) -> io::Result<()> {
        // Pin the opened file and use positional reads: concurrent seeks must not share a cursor
        // or reopen a path that may have been replaced since playback started.
        let mut offset = range.start;
        let mut buf = vec![0; (range.end - offset).min(128 * 1024) as usize];
        while offset < range.end {
            let file = self.file.clone();
            let count = (range.end - offset).min(buf.len() as u64) as usize;
            let (returned, n) = smol::unblock(move || {
                #[cfg(unix)]
                let n = std::os::unix::fs::FileExt::read_at(&*file, &mut buf[..count], offset);
                #[cfg(windows)]
                let n = std::os::windows::fs::FileExt::seek_read(&*file, &mut buf[..count], offset);
                (buf, n)
            })
            .await;
            buf = returned;
            let n = n?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            timeout(stream.write_all(&buf[..n])).await?;
            offset += n as u64;
        }
        Ok(())
    }
}

impl Player {
    pub(super) fn start(source: Url) -> anyhow::Result<Self> {
        let source = classify(&source).context("Unsupported video URL")?;
        let mut token = [0; 32];
        getrandom::fill(&mut token).map_err(|error| anyhow::anyhow!(error))?;
        let path = format!("/{}", URL_SAFE_NO_PAD.encode(token));
        let listener = Arc::new(smol::block_on(TcpListener::bind("127.0.0.1:0"))?);
        let host = listener.local_addr()?.to_string();
        let url = format!("http://{host}{path}");
        let video =
            |src: &str| format!(r#"<video controls autoplay playsinline src="{src}"></video>"#);
        let (element, policy, local) = match source {
            Source::Local(file, mime) => (
                video(&format!("{path}/video")),
                "media-src 'self'",
                Some(Video::open(file, mime)?),
            ),
            Source::Remote(src) => (video(&attribute(src)), "media-src https: http:", None),
            Source::Embed(src, _) => (
                format!(
                    "<iframe sandbox=\"allow-scripts allow-same-origin\" \
                     allow=\"autoplay; encrypted-media; picture-in-picture; fullscreen\" \
                     allowfullscreen src=\"{}\"></iframe>",
                    attribute(&src)
                ),
                "frame-src https://www.youtube-nocookie.com https://player.vimeo.com https://geo.dailymotion.com",
                None,
            ),
        };
        let html = format!(
            "<!doctype html><meta charset=utf-8><style>html,body,video,iframe{{width:100%;height:100%;\
             margin:0;border:0;display:block;background:#000;overflow:hidden}}</style>{element}"
        );
        let origin = Arc::new(Origin {
            host,
            path,
            html,
            policy,
            local,
        });
        let workers = std::array::from_fn(|_| {
            let (listener, origin) = (listener.clone(), origin.clone());
            smol::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let _ = origin.serve(stream).await;
                }
            })
        });
        Ok(Self {
            url,
            _workers: workers,
        })
    }
}

fn attribute(src: &str) -> String {
    let mut escaped = String::with_capacity(src.len());
    for c in src.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '"' => escaped.push_str("&quot;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            _ => escaped.push(c),
        }
    }
    escaped
}

async fn timeout<T>(work: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    smol::future::or(work, async {
        smol::Timer::after(Duration::from_secs(10)).await;
        Err(io::ErrorKind::TimedOut.into())
    })
    .await
}

struct Request<'a> {
    path: &'a str,
    head: bool,
    range: Option<&'a [u8]>,
}

fn request<'a>(bytes: &'a [u8], host: &str) -> Option<Request<'a>> {
    let mut fields = [httparse::EMPTY_HEADER; 32];
    let mut req = httparse::Request::new(&mut fields);
    if req.parse(bytes).ok()? != httparse::Status::Complete(bytes.len()) {
        return None;
    }
    let head = match req.method? {
        "GET" => false,
        "HEAD" => true,
        _ => return None,
    };
    let mut host_seen = false;
    let mut range = None;
    for field in req.headers {
        if field.name.eq_ignore_ascii_case("host") {
            if host_seen || field.value != host.as_bytes() {
                return None;
            }
            host_seen = true;
        } else if field.name.eq_ignore_ascii_case("range") {
            if range.replace(field.value).is_some() {
                return None;
            }
        } else if field.name.eq_ignore_ascii_case("origin")
            || field.name.eq_ignore_ascii_case("transfer-encoding")
            || (field.name.eq_ignore_ascii_case("sec-fetch-site")
                && !matches!(field.value, b"none" | b"same-origin"))
        {
            return None;
        }
    }
    host_seen.then_some(Request {
        path: req.path?,
        head,
        range,
    })
}

// HTTP uses inclusive end offsets. Internally all ranges are nonempty and half-open.
fn byte_range(header: &[u8], len: u64) -> Option<Range<u64>> {
    let (unit, range) = std::str::from_utf8(header).ok()?.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (first, last) = range.split_once('-')?;
    fn number(s: &str) -> Option<u64> {
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    }
    let start = if first.is_empty() {
        len.saturating_sub(number(last)?)
    } else {
        number(first)?
    };
    let end = if first.is_empty() || last.is_empty() {
        len
    } else {
        number(last)?.saturating_add(1).min(len)
    };
    (start < end).then_some(start..end)
}

impl Origin {
    async fn serve(&self, mut stream: TcpStream) -> io::Result<()> {
        let mut bytes = [0; 8192];
        let n = timeout(async {
            let mut n = 0;
            while n < bytes.len() && !bytes[..n].ends_with(b"\r\n\r\n") {
                let read = stream.read(&mut bytes[n..]).await?;
                if read == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                n += read;
            }
            Ok(n)
        })
        .await?;
        let Some(req) = request(&bytes[..n], &self.host) else {
            return empty(&mut stream, "403 Forbidden", "").await;
        };
        if req.path == self.path {
            // YouTube requires a Referer. Only the origin, never the capability path, may leave.
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
                 Content-Security-Policy: default-src 'none'; frame-ancestors 'none'; base-uri 'none'; \
                 style-src 'unsafe-inline'; {}\r\nReferrer-Policy: origin\r\n{COMMON}\r\n",
                self.html.len(),
                self.policy
            );
            timeout(stream.write_all(headers.as_bytes())).await?;
            if !req.head {
                timeout(stream.write_all(self.html.as_bytes())).await?;
            }
            return Ok(());
        }
        let Some(video) = self
            .local
            .as_ref()
            .filter(|_| req.path.strip_suffix("/video") == Some(self.path.as_str()))
        else {
            return empty(&mut stream, "404 Not Found", "").await;
        };
        let len = video.len;
        let (status, range, content_range) = if let Some(header) = req.range {
            let Some(range) = byte_range(header, len) else {
                return empty(
                    &mut stream,
                    "416 Range Not Satisfiable",
                    &format!("Content-Range: bytes */{len}\r\n"),
                )
                .await;
            };
            let content_range = format!(
                "Content-Range: bytes {}-{}/{len}\r\n",
                range.start,
                range.end - 1
            );
            ("206 Partial Content", range, content_range)
        } else {
            ("200 OK", 0..len, String::new())
        };
        let headers = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{content_range}\
             Accept-Ranges: bytes\r\nContent-Security-Policy: default-src 'none'; frame-ancestors 'none'\r\n{COMMON}\r\n",
            video.mime,
            range.end - range.start
        );
        timeout(stream.write_all(headers.as_bytes())).await?;
        if !req.head {
            video.send(&mut stream, range).await?;
        }
        Ok(())
    }
}

const COMMON: &str = "Connection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\
                      Cross-Origin-Resource-Policy: same-origin\r\n";

async fn empty(stream: &mut TcpStream, status: &str, extra: &str) -> io::Result<()> {
    let headers = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\n{extra}{COMMON}\r\n");
    timeout(stream.write_all(headers.as_bytes())).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn embeds_only_carry_validated_ids_and_private_vimeo_hashes() {
        for (input, expected) in [
            (
                "https://www.youtube.com/watch?v=a-12345678_&origin=https://evil.test",
                "https://www.youtube-nocookie.com/embed/a-12345678_?",
            ),
            (
                "https://youtu.be/a-12345678_?si=xxx",
                "https://www.youtube-nocookie.com/embed/a-12345678_?",
            ),
            (
                "https://vimeo.com/123456/ab1234",
                "https://player.vimeo.com/video/123456?autoplay=1&h=ab1234",
            ),
            (
                "https://www.dailymotion.com/embed/video/x8ab12",
                "https://geo.dailymotion.com/player.html?video=x8ab12&",
            ),
        ] {
            let url = Url::parse(input).unwrap();
            let Some(Source::Embed(src, preview)) = classify(&url) else {
                panic!("{input}")
            };
            assert!(src.starts_with(expected) && !src.contains("evil.test"));
            let poster = preview.poster.unwrap();
            match preview.label {
                "YouTube" => assert_eq!(
                    poster.as_str(),
                    "https://i.ytimg.com/vi/a-12345678_/hqdefault.jpg"
                ),
                "Vimeo" => {
                    assert!(preview.oembed);
                    assert_eq!(
                        Url::parse(&poster).unwrap().query_pairs().next().unwrap().1,
                        "https://vimeo.com/123456/ab1234"
                    );
                }
                "Dailymotion" => assert_eq!(
                    poster.as_str(),
                    "https://www.dailymotion.com/thumbnail/video/x8ab12"
                ),
                _ => panic!("missing embed provider"),
            }
        }
        for input in [
            "https://www.youtube.com.evil.test/watch?v=a-12345678_",
            "https://youtube.com/watch?v=a%2212345678_",
            "https://player.vimeo.com/video/123?h=%22onload",
            "https://dai.ly/xabc/other",
            "https://u:p@host.test/video.mp4",
            "https://u@youtu.be/a-12345678_",
            "file://server/share/video.webm",
            "file:////server/share/video.mp4",
            "data:text/html,video.mp4",
        ] {
            assert!(
                media_url(input).as_ref().and_then(preview).is_none(),
                "{input}"
            );
        }
    }

    #[test]
    fn signed_video_urls_survive_html_attribute_encoding() {
        let url = Url::parse("https://cdn.example/clip.MP4?sig=one&copy;=two&quot;=three").unwrap();
        let Some(Source::Remote(src)) = classify(&url) else {
            panic!("expected a direct video");
        };
        assert_eq!(
            attribute(src),
            "https://cdn.example/clip.MP4?sig=one&amp;copy;=two&amp;quot;=three"
        );
    }

    #[test]
    fn seek_ranges_are_clipped_and_cannot_wrap() {
        assert_eq!(byte_range(b"bytes=3-", 9), Some(3..9));
        assert_eq!(byte_range(b"bytes=-4", 9), Some(5..9));
        assert_eq!(byte_range(b"bytes=0-18446744073709551615", 9), Some(0..9));
        for range in [
            "bytes=9-",
            "bytes=4-3",
            "bytes=-0",
            "bytes=0-1,3-4",
            "bytes=+1-2",
        ] {
            assert_eq!(byte_range(range.as_bytes(), 9), None);
        }
    }

    #[test]
    fn local_player_serves_only_the_selected_file_to_its_own_origin() {
        let mut file = tempfile::Builder::new().suffix(".WebM").tempfile().unwrap();
        file.write_all(b"abcdefg").unwrap();
        let player = Player::start(Url::from_file_path(file.path()).unwrap()).unwrap();
        let url = Url::parse(&player.url).unwrap();
        let host = format!("127.0.0.1:{}", url.port().unwrap());
        let get = |path: &str, headers: &str| {
            let mut stream = std::net::TcpStream::connect(&host).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            write!(
                stream,
                "GET {path} HTTP/1.1\r\nHost: {host}\r\n{headers}\r\n"
            )
            .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            response
        };
        let path = format!("{}/video", url.path());
        let page = get(url.path(), "");
        assert!(page.contains(&path) && !page.contains("file://"));
        assert!(get("/wrong/video", "").starts_with("HTTP/1.1 404"));
        assert!(get(&path, "Sec-Fetch-Site: cross-site\r\n").starts_with("HTTP/1.1 403"));
        assert!(get(&path, "Host: evil.test\r\n").starts_with("HTTP/1.1 403"));
        let partial = get(&path, "Range: bytes=2-4\r\n");
        assert!(partial.contains("Content-Range: bytes 2-4/7\r\n"));
        assert!(partial.ends_with("\r\n\r\ncde"));
        assert!(get(&path, "Range: bytes=7-\r\n").contains("Content-Range: bytes */7\r\n"));
    }
}
