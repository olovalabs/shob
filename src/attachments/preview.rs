//! A mounted thumbnail or lightbox owns its pixels. GPUI's default path loader
//! would retain full-resolution images after removing or sending an attachment.

use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, ObjectFit, ParentElement as _, Render,
    RenderImage, RenderOnce, StyleRefinement, Styled as _, StyledImage as _, Task, Window, div,
    img,
};
use image::ImageDecoder as _;
use std::{
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

const THUMB_SIDE: u32 = 104; // 52 logical pixels at 2×
const VIEWER_SIDE: u32 = 4096;
pub(crate) const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_DECODE_BYTES: u64 = 128 * 1024 * 1024;
// Cap pixel data in a strip. Extra files stay individually viewable and sendable.
pub(crate) const MAX_THUMBNAILS: usize = 8 * 1024 * 1024 / (4 * THUMB_SIDE.pow(2) as usize);

#[derive(IntoElement)]
pub(crate) struct Preview {
    path: Arc<Path>,
    side: u32,
}

impl Preview {
    pub(crate) fn thumbnail(path: PathBuf) -> Self {
        Self {
            path: path.into(),
            side: THUMB_SIDE,
        }
    }

    pub(crate) fn viewer(path: PathBuf) -> Self {
        Self {
            path: path.into(),
            side: VIEWER_SIDE,
        }
    }
}

impl RenderOnce for Preview {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Scope identity to the mount (strip slot or viewer) AND the actual
        // path. Removing an earlier item must never reuse its pixels.
        let state = window.with_global_id(self.path.clone().into(), |id, window| {
            window.with_element_state(id, |old: Option<Entity<PreviewState>>, _| {
                let state = old.unwrap_or_else(|| cx.new(|cx| PreviewState::load(self, cx)));
                (state.clone(), state)
            })
        });
        state.cached(StyleRefinement::default().size_full())
    }
}

#[derive(IntoElement)]
pub(crate) struct ToolImage {
    data: Arc<String>,
    side: u32,
}

impl ToolImage {
    pub(crate) fn thumbnail(data: Arc<String>) -> Self {
        Self { data, side: 272 }
    }

    pub(crate) fn viewer(data: Arc<String>) -> Self {
        Self {
            data,
            side: VIEWER_SIDE,
        }
    }
}

impl RenderOnce for ToolImage {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let key = format!("tool-snapshot-{}-{:p}", self.side, Arc::as_ptr(&self.data));
        let view = window.use_keyed_state(key, cx, move |_, cx| {
            PreviewState::load_with(true, cx, move || {
                let input = base64::read::DecoderReader::new(
                    self.data.as_bytes(),
                    &base64::engine::general_purpose::STANDARD,
                );
                let mut bytes = Vec::new();
                input
                    .take(MAX_FILE_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .ok()?;
                if bytes.len() as u64 > MAX_FILE_BYTES {
                    return None;
                }
                decode_raster(&bytes, self.side)
            })
        });
        view.cached(StyleRefinement::default().size_full())
    }
}

#[derive(Default)]
struct DecodeGate(Arc<smol::lock::Mutex<()>>);
impl gpui::Global for DecodeGate {}

struct PreviewState {
    image: Option<Arc<RenderImage>>,
    viewer: bool,
    finished: bool,
    _load: Task<()>,
}

impl PreviewState {
    fn load(request: Preview, cx: &mut Context<Self>) -> Self {
        Self::load_with(request.side == VIEWER_SIDE, cx, move || {
            decode(&request.path, request.side)
        })
    }

    fn load_with(
        viewer: bool,
        cx: &mut Context<Self>,
        decode: impl FnOnce() -> Option<Arc<RenderImage>> + Send + 'static,
    ) -> Self {
        // Serialize large decodes off the UI thread. The weak completion and
        // owned task make a removed/replaced preview safe to cancel.
        let gate = cx.default_global::<DecodeGate>().0.clone();
        let work = cx.background_executor().spawn(async move {
            let _permit = gate.lock().await;
            decode()
        });
        let load = cx.spawn(async move |state, cx| {
            let image = work.await;
            let _ = state.update(cx, |state, cx| {
                state.image = image;
                state.finished = true;
                cx.notify();
            });
        });
        cx.on_release(|state, cx| {
            if let Some(image) = state.image.take() {
                cx.defer(move |cx| cx.drop_image(image, None));
            }
        })
        .detach();
        Self {
            image: None,
            viewer,
            finished: false,
            _load: load,
        }
    }
}

impl Render for PreviewState {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if let Some(image) = &self.image {
            let fit = if self.viewer {
                ObjectFit::Contain
            } else {
                ObjectFit::Cover
            };
            return img(image.clone())
                .size_full()
                .object_fit(fit)
                .into_any_element();
        }
        let label = match (self.finished, self.viewer) {
            (false, _) => "",
            (true, true) => "Preview unavailable",
            (true, false) => "—",
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(label)
            .into_any_element()
    }
}

pub(crate) fn decode(path: &Path, side: u32) -> Option<Arc<RenderImage>> {
    let (file, metadata) = super::open_image_file(path).ok()?;
    decode_reader(file, Some(metadata.len()), side)
}

/// Apply the same byte and pixel limits to files and HTTP bodies. A reported
/// length can rule out large inputs early, but never replaces the read limit.
pub(crate) fn decode_reader(
    mut input: impl Read,
    length: Option<u64>,
    side: u32,
) -> Option<Arc<RenderImage>> {
    if length.is_some_and(|length| length > MAX_FILE_BYTES) {
        return None;
    }
    let mut bytes = Vec::new();
    input
        .by_ref()
        .take(MAX_FILE_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    // Probe separately so a full-sized buffer need not double for one byte.
    if bytes.len() as u64 == MAX_FILE_BYTES && input.read(&mut [0]).ok()? != 0 {
        return None;
    }
    drop(input);
    if image::guess_format(&bytes).is_err() {
        return decode_svg(&bytes, side);
    }
    decode_raster(&bytes, side)
}

pub(crate) fn decode_raster(bytes: &[u8], side: u32) -> Option<Arc<RenderImage>> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    // Request a single still, including for GIF/WebP. Check actual decoder
    // dimensions, not potentially stale metadata from when it was staged.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if decoder.total_bytes() > MAX_DECODE_BYTES
        || u64::from(width) * u64::from(height) > MAX_DECODE_BYTES / 4
    {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut frame = image::DynamicImage::from_decoder(decoder).ok()?;
    if width.max(height) > side {
        frame = frame.thumbnail(side, side);
    }
    frame.apply_orientation(orientation);
    let mut pixels = frame.into_rgba8();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
}

// GPUI's built-in SVG renderer resolves file references. Rasterize the
// restricted tree directly instead; never reopen a path supplied by the SVG.
fn decode_svg(bytes: &[u8], side: u32) -> Option<Arc<RenderImage>> {
    use resvg::{tiny_skia, usvg};
    use std::sync::{
        LazyLock,
        atomic::{AtomicBool, Ordering},
    };
    if bytes.len() > 2 * 1024 * 1024 {
        return None;
    }
    let source = std::str::from_utf8(bytes).ok()?;
    static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_font_data(include_bytes!("../../assets/fonts/IBMPlexSans-Regular.ttf").to_vec());
        db.set_sans_serif_family("IBM Plex Sans");
        Arc::new(db)
    });
    let denied = Arc::new(AtomicBool::new(false));
    let data = denied.clone();
    let path = denied.clone();
    let options = usvg::Options {
        font_family: "IBM Plex Sans".into(),
        fontdb: FONTS.clone(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(move |_, _, _| {
                data.store(true, Ordering::Relaxed);
                None
            }),
            resolve_string: Box::new(move |_, _| {
                path.store(true, Ordering::Relaxed);
                None
            }),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(source, &options).ok()?;
    if denied.load(Ordering::Relaxed) {
        return None;
    }
    let natural = tree.size();
    let scale = (side as f32 / natural.width().max(natural.height())).min(2.0);
    let pixels = |n: f32| (n * scale).ceil().clamp(1.0, side as f32) as u32;
    let (width, height) = (pixels(natural.width()), pixels(natural.height()));
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let mut pixels = pixmap.take();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        gpui::swap_rgba_pa_to_bgra(pixel);
    }
    let frame = image::RgbaImage::from_raw(width, height, pixels)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(frame)])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{DevicePixels, size};

    #[test]
    fn attachment_previews_preserve_detail_and_limit_thumbnail_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview");
        let raster = image::RgbImage::from_pixel(640, 320, image::Rgb([17, 55, 89]));
        for format in [image::ImageFormat::Png, image::ImageFormat::Jpeg] {
            raster.save_with_format(&path, format).unwrap();
            let thumb = decode(&path, THUMB_SIDE).unwrap();
            let detail = decode(&path, VIEWER_SIDE).unwrap();
            assert_eq!(thumb.size(0), size(DevicePixels(104), DevicePixels(52)));
            assert_eq!(detail.size(0), size(DevicePixels(640), DevicePixels(320)));
            if format == image::ImageFormat::Png {
                assert_eq!(&thumb.as_bytes(0).unwrap()[..4], &[89, 55, 17, 255]);
            }
        }
        std::fs::write(&path, br#"<svg xmlns="http://www.w3.org/2000/svg" width="4000" height="8000"><rect width="4000" height="8000"/></svg>"#).unwrap();
        let thumb = decode(&path, THUMB_SIDE).unwrap();
        assert_eq!(thumb.size(0), size(DevicePixels(52), DevicePixels(104)));
        std::fs::write(&path, br#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="8" height="8"><image xlink:href="other.png" width="8" height="8"/></svg>"#).unwrap();
        assert!(decode(&path, THUMB_SIDE).is_none());
        std::fs::File::create(&path)
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        assert!(decode(&path, VIEWER_SIDE).is_none());
    }

    #[test]
    fn replaced_attachment_cannot_become_a_nonregular_preview() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("regular.png");
        image::RgbaImage::new(8, 8).save(&path).unwrap();
        let staged = super::super::from_path(&path).unwrap();
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd as _;
            // Check the flag without ever opening an unpaired FIFO in a test.
            let (file, _) = super::super::open_image_file(&staged.path).unwrap();
            // SAFETY: file owns this valid descriptor and F_GETFL takes no third argument.
            let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
            assert!(flags >= 0 && flags & libc::O_NONBLOCK != 0);
        }
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(decode(&staged.path, THUMB_SIDE).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn initial_link_is_resolved_but_replacement_is_not_followed() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("original.png");
        let link = dir.path().join("chosen.png");
        let other = dir.path().join("replacement.png");
        image::RgbaImage::new(8, 8).save(&path).unwrap();
        symlink(&path, &link).unwrap();
        let staged = super::super::from_path(&link).unwrap();
        assert!(decode(&staged.path, THUMB_SIDE).is_some());
        std::fs::rename(&path, &other).unwrap();
        symlink(&other, &path).unwrap();
        assert!(decode(&staged.path, THUMB_SIDE).is_none());
    }

    #[test]
    fn releasing_an_attachment_reclaims_its_atlas_tile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.png");
        image::RgbaImage::new(8, 8).save(&path).unwrap();
        let mut app = gpui::TestAppContext::single();
        let cx = app.add_empty_window();
        let state =
            cx.update(|_, cx| cx.new(|cx| PreviewState::load(Preview::thumbnail(path), cx)));
        cx.run_until_parked();
        let image = cx.update(|_, cx| state.read(cx).image.clone().unwrap());
        cx.draw(
            gpui::point(gpui::px(0.), gpui::px(0.)),
            size(gpui::px(52.), gpui::px(52.)),
            |_, _| img(image.clone()).size_full(),
        );
        // Present the thumbnail, then retire its frame after releasing the attachment.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.update(|window, _| window.has_image_atlas_entry(&image)));
        drop(state);
        cx.update(|_, _| {});
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(!cx.update(|window, _| window.has_image_atlas_entry(&image)));
    }
}
