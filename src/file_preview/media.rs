use gpui::{
    Context, IntoElement, ObjectFit, ParentElement as _, Render, RenderImage, Styled as _,
    StyledImage as _, Task, Window, div, img, px,
};
use gpui_component::button::Button;
use gpui_component::{ActiveTheme as _, Disableable as _, Sizable as _};
use smol::io::{AsyncReadExt as _, AsyncWriteExt as _};
use std::{
    fs::File,
    io::{Read, Seek, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const MAX_PDF: u64 = 32 * 1024 * 1024;
const MAX_RASTER: u64 = 8 * 1024 * 1024;
const INVALID: &str = "Preview requires a regular file inside this project, without links.";
const PDF_ERROR: &str = "Could not render this page. The PDF may be damaged, encrypted or changed.";

#[derive(Debug, PartialEq)]
pub(super) struct Source {
    pub path: PathBuf,
    pub page: Option<u32>,
}

impl Source {
    pub fn parse(path: &str) -> Option<Self> {
        if path.len() > 4096
            || path.chars().any(char::is_control)
            || path.contains("://")
            || path.starts_with("//")
            || path.starts_with("\\\\")
        {
            return None;
        }
        let path = path.split_once("?q=").map_or(path, |(path, _)| path);
        let path = path.strip_suffix(":raw").unwrap_or(path);
        let mut page = None;
        let mut file = path;
        if let Some((pdf, member)) = path.rsplit_once(':')
            && pdf.to_ascii_lowercase().ends_with(".pdf")
        {
            let member = member.to_ascii_lowercase();
            let member = member.strip_suffix(".png")?;
            let number = member
                .strip_prefix("page")
                .or_else(|| member.strip_prefix('p'))?;
            let number = number.strip_prefix(['-', '_']).unwrap_or(number);
            let number = number.split(['-', '_']).next()?.parse::<u32>().ok()?;
            if number == 0 {
                return None;
            }
            page = Some(number);
            file = pdf;
        }
        let path = Path::new(file);
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "pdf" => page = Some(page.unwrap_or(1)),
            "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "tif" | "tiff" => {}
            _ => return None,
        }
        Some(Self {
            path: path.into(),
            page,
        })
    }
}

fn open(root: &Path, source: &Source) -> Result<File, &'static str> {
    let relative = if source.path.is_absolute() {
        source.path.strip_prefix(root).map_err(|_| INVALID)?
    } else {
        &source.path
    };
    let names = relative
        .components()
        .filter_map(|component| match component {
            Component::CurDir => None,
            Component::Normal(name) if !name.to_string_lossy().contains(':') => Some(Ok(name)),
            _ => Some(Err(INVALID)),
        })
        .collect::<Result<Vec<_>, _>>()?;
    if names.is_empty() {
        return Err(INVALID);
    }
    let file = open_beneath(root, &names)?;
    let metadata = file.metadata().map_err(|_| INVALID)?;
    if !metadata.is_file() {
        return Err(INVALID);
    }
    if metadata.len()
        > if source.page.is_some() {
            MAX_PDF
        } else {
            MAX_RASTER
        }
    {
        return Err("Preview limit: 32 MiB for PDFs, 8 MiB for images.");
    }
    Ok(file)
}

#[cfg(unix)]
fn open_beneath(root: &Path, names: &[&std::ffi::OsStr]) -> Result<File, &'static str> {
    use std::{
        ffi::CString,
        os::{
            fd::{AsRawFd as _, FromRawFd as _},
            unix::ffi::OsStrExt as _,
        },
    };
    let mut file = File::open(root).map_err(|_| INVALID)?;
    let mut names = names.iter().peekable();
    while let Some(name) = names.next() {
        let name = CString::new(name.as_bytes()).map_err(|_| INVALID)?;
        let mut options = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        if names.peek().is_some() {
            options |= libc::O_DIRECTORY;
        }
        // The parent handle keeps each lookup pinned even if a directory is replaced.
        let fd = unsafe { libc::openat(file.as_raw_fd(), name.as_ptr(), options) };
        if fd < 0 {
            return Err(INVALID);
        }
        file = unsafe { File::from_raw_fd(fd) };
    }
    Ok(file)
}

#[cfg(windows)]
fn open_beneath(root: &Path, names: &[&std::ffi::OsStr]) -> Result<File, &'static str> {
    use std::{
        ffi::OsString,
        os::windows::{ffi::OsStringExt as _, fs::MetadataExt as _, io::AsRawHandle as _},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, GetFinalPathNameByHandleW,
    };
    let root = root.canonicalize().map_err(|_| INVALID)?;
    let mut path = root.clone();
    for name in names {
        path.push(name);
        let metadata = path.symlink_metadata().map_err(|_| INVALID)?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(INVALID);
        }
    }
    let expected = path.canonicalize().map_err(|_| INVALID)?;
    if !expected.starts_with(&root) {
        return Err(INVALID);
    }
    let (file, _) = crate::attachments::open_image_file(&path).map_err(|_| INVALID)?;
    let mut buffer = vec![0u16; 32768];
    let len = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            0,
        )
    } as usize;
    if len == 0
        || len >= buffer.len()
        || PathBuf::from(OsString::from_wide(&buffer[..len])) != expected
    {
        return Err(INVALID);
    }
    Ok(file)
}

fn raster(file: File) -> Result<Arc<RenderImage>, &'static str> {
    let mut bytes = Vec::new();
    file.take(MAX_RASTER + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.len() as u64 > MAX_RASTER {
        return Err("Image is larger than 8 MiB.");
    }
    crate::attachments::preview::decode_raster(&bytes, 2048).ok_or("Unsupported or damaged image.")
}

fn snapshot(mut file: File) -> Result<File, &'static str> {
    let mut header = [0; 5];
    file.read_exact(&mut header).map_err(|_| PDF_ERROR)?;
    if &header != b"%PDF-" {
        return Err(PDF_ERROR);
    }
    file.rewind().map_err(|_| PDF_ERROR)?;
    let mut snapshot = tempfile::tempfile().map_err(|_| PDF_ERROR)?;
    if std::io::copy(&mut file.take(MAX_PDF + 1), &mut snapshot).map_err(|_| PDF_ERROR)? > MAX_PDF {
        return Err("PDF is larger than 32 MiB.");
    }
    Ok(snapshot)
}

pub(crate) fn pdf_worker() -> anyhow::Result<()> {
    let mut input = std::io::stdin().lock();
    let mut page = [0; 4];
    input.read_exact(&mut page)?;
    let page = u32::from_be_bytes(page);
    anyhow::ensure!(page > 0, "Invalid PDF page request");
    let mut bytes = Vec::new();
    input.take(MAX_PDF + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_PDF && bytes.starts_with(b"%PDF-"),
        "Invalid PDF snapshot"
    );
    let image = shob_pdf_renderer::render_page(bytes, page, 1280)?;
    anyhow::ensure!(image.png.len() as u64 <= MAX_RASTER, "Invalid page image");
    let mut output = std::io::stdout().lock();
    output.write_all(&image.page_count.to_be_bytes())?;
    output.write_all(&image.png)?;
    output.flush()?;
    Ok(())
}

async fn pdf(snapshot: &File, page: u32) -> Result<(Arc<RenderImage>, u32), &'static str> {
    let binary = std::env::current_exe().map_err(|_| "PDF renderer unavailable.")?;
    let (mut worker, _scratch) =
        crate::shob_runtime::start_isolated(std::process::Command::new(binary), "--pdf-worker")
            .map_err(|_| "Could not start the PDF renderer.")?;
    let mut input = snapshot.try_clone().map_err(|_| PDF_ERROR)?;
    input.rewind().map_err(|_| PDF_ERROR)?;
    let mut stdin = worker.stdin.take().ok_or(PDF_ERROR)?;
    stdin
        .write_all(&page.to_be_bytes())
        .await
        .map_err(|_| PDF_ERROR)?;
    smol::io::copy(smol::fs::File::from(input), &mut stdin)
        .await
        .map_err(|_| PDF_ERROR)?;
    drop(stdin);
    let mut bytes = Vec::new();
    worker
        .stdout
        .take()
        .ok_or(PDF_ERROR)?
        .take(MAX_RASTER + 5)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| PDF_ERROR)?;
    if bytes.len() as u64 > MAX_RASTER + 4
        || !worker.status().await.map_err(|_| PDF_ERROR)?.success()
    {
        return Err(PDF_ERROR);
    }
    let (count, png) = bytes.split_first_chunk::<4>().ok_or(PDF_ERROR)?;
    let count = u32::from_be_bytes(*count);
    if count < page || !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(PDF_ERROR);
    }
    let image = crate::attachments::preview::decode_raster(png, 1280).ok_or(PDF_ERROR)?;
    Ok((image, count))
}

pub(crate) struct Viewer {
    snapshot: Option<Arc<File>>,
    image: Option<Arc<RenderImage>>,
    page: u32,
    count: u32,
    error: Option<&'static str>,
    pending: Option<Task<()>>,
}

impl Viewer {
    pub(in crate::file_preview) fn new(
        root: PathBuf,
        source: Source,
        cx: &mut Context<Self>,
    ) -> Self {
        let page = source.page.unwrap_or(1);
        cx.on_release(|this, cx| {
            if let Some(image) = this.image.take() {
                cx.defer(move |cx| cx.drop_image(image, None));
            }
        })
        .detach();
        let mut view = Self {
            snapshot: None,
            image: None,
            page,
            count: 0,
            error: None,
            pending: None,
        };
        view.load(Some((root, source)), page, cx);
        view
    }

    fn load(&mut self, source: Option<(PathBuf, Source)>, page: u32, cx: &mut Context<Self>) {
        if self.pending.is_some() {
            return;
        }
        let snapshot_file = self.snapshot.clone();
        self.error = None;
        let work = cx.background_executor().spawn(async move {
            static GATE: smol::lock::Mutex<()> = smol::lock::Mutex::new(());
            let _permit = GATE.lock().await;
            let snapshot_file = if let Some((root, source)) = source {
                let file = open(&root, &source)?;
                if source.page.is_none() {
                    return raster(file).map(|image| (None, image, 0));
                }
                Arc::new(snapshot(file)?)
            } else {
                snapshot_file.expect("page navigation requires an opened PDF")
            };
            let (image, count) = smol::future::race(pdf(&snapshot_file, page), async {
                smol::Timer::after(Duration::from_secs(20)).await;
                Err("PDF preview timed out.")
            })
            .await?;
            Ok((Some(snapshot_file), image, count))
        });
        self.pending = Some(cx.spawn(async move |viewer, cx| {
            let result = work.await;
            let _ = viewer.update(cx, |viewer, cx| {
                viewer.pending = None;
                match result {
                    Ok((snapshot, image, count)) => {
                        if let Some(old) = viewer.image.replace(image) {
                            cx.defer(move |cx| cx.drop_image(old, None));
                        }
                        viewer.snapshot = snapshot;
                        viewer.page = page;
                        viewer.count = count;
                    }
                    Err(error) => viewer.error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for Viewer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.pending.is_some();
        let page = self.page;
        let mut view = div().size_full().flex().flex_col().gap(px(8.)).p(px(12.));
        if self.count > 0 {
            let buttons = div()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .text_size(px(12.))
                .child(
                    Button::new("pdf-previous-page")
                        .small()
                        .outline()
                        .label("Previous")
                        .disabled(busy || page <= 1)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.load(None, page.saturating_sub(1), cx)
                        })),
                )
                .child(format!("Page {page} of {}", self.count))
                .child(
                    Button::new("pdf-next-page")
                        .small()
                        .outline()
                        .label("Next")
                        .disabled(busy || page >= self.count)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.load(None, page.saturating_add(1), cx)
                        })),
                );
            view = view.child(buttons);
        }
        if let Some(message) = self.error.or_else(|| busy.then_some("Loading preview…")) {
            view = view.child(div().text_color(cx.theme().muted_foreground).child(message));
        }
        if let Some(image) = &self.image {
            view = view.child(
                div().flex_1().min_h_0().min_w_0().overflow_hidden().child(
                    img(image.clone())
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                ),
            );
        }
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_preview_rejects_remote_targets_and_preserves_pdf_member_page() {
        for path in [
            "https://example.org/a.pdf",
            "//server/share/test.png",
            "file:///tmp/test.jpg",
            "foo.svg",
            "a.pdf:p0.png",
            "a.pdf:page9999999999999.png",
        ] {
            assert!(Source::parse(path).is_none(), "{path}");
        }
        for (path, n) in [
            ("manual.PDF", 1),
            ("manual.PDF:page-12.png", 12),
            ("manual.PDF:p3-img0.png?q=chart", 3),
        ] {
            let source = Source::parse(path).unwrap();
            assert_eq!(source.path, Path::new("manual.PDF"));
            assert_eq!(source.page, Some(n));
        }
    }

    #[test]
    fn preview_cannot_follow_links_or_open_files_outside_its_project() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("pane");
        std::fs::create_dir(&root).unwrap();
        let outside = dir.path().join("outside.png");
        std::fs::write(&outside, b"private").unwrap();
        for target in [outside.to_str().unwrap(), "../outside.png"] {
            assert!(open(&root, &Source::parse(target).unwrap()).is_err());
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("leaf.png")).unwrap();
            std::os::unix::fs::symlink(dir.path(), root.join("link")).unwrap();
            for path in ["leaf.png", "link/outside.png"] {
                assert!(open(&root, &Source::parse(path).unwrap()).is_err());
            }
        }
    }

    #[test]
    fn pdf_snapshot_keeps_the_original_bytes_when_the_source_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("document.pdf");
        std::fs::write(&path, b"%PDF-original").unwrap();
        let mut copy =
            snapshot(open(dir.path(), &Source::parse("document.pdf").unwrap()).unwrap()).unwrap();
        std::fs::write(&path, b"%PDF-replaced").unwrap();
        let mut bytes = Vec::new();
        copy.rewind().unwrap();
        copy.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"%PDF-original");
    }
}
