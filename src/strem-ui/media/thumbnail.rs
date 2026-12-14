use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, RenderImage, SharedString, Styled as _, Task, Window, canvas, div,
};
use reqwest::blocking::Client;
use tokio::sync::Semaphore;
use url::Url;

use crate::attachments::preview;

// At most 2.25 MiB of pixels per mounted tile, including for animated sources.
const SIDE: u32 = 768;

pub(super) fn tile(
    source: &SharedString,
    oembed: bool,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Thumbnail> {
    window.use_keyed_state(source.clone(), cx, |_, cx| {
        Thumbnail::start(source.clone(), oembed, SIDE, cx)
    })
}

pub(super) enum Thumbnail {
    Loading { _task: Task<()> },
    Ready(Arc<RenderImage>),
    Failed,
}

impl Thumbnail {
    pub(super) fn detail(
        tile: &Entity<Self>,
        source: &SharedString,
        available: gpui::Size<gpui::Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> (f32, AnyElement) {
        let thumbnail = tile.read(cx);
        let Self::Ready(image) = thumbnail else {
            return (4. / 3., thumbnail.render(false));
        };
        let size = image.size(0);
        let w = u32::from(size.width);
        let h = u32::from(size.height);
        let aspect = w as f32 / h as f32;
        let scale = window.scale_factor();
        if w.max(h) < SIDE
            || available.width * scale <= gpui::px(w as f32)
            || available.height * scale <= gpui::px(h as f32)
        {
            return (aspect, thumbnail.render(false));
        }
        // Use a stable decode size while resizing, not a request for every new width.
        let detail = window.with_id("chat-image-detail", |window| {
            window.use_keyed_state(source.clone(), cx, |_, cx| {
                Self::start(source.clone(), false, 2048, cx)
            })
        });
        let detail = detail.read(cx);
        let visible = if matches!(detail, Self::Ready(_)) {
            detail
        } else {
            tile.read(cx)
        };
        (aspect, visible.render(false))
    }

    pub(super) fn render(&self, poster: bool) -> AnyElement {
        let label = match self {
            Thumbnail::Ready(image) => {
                let image = image.clone();
                // The intrinsic aspect ratio of an img would resize the tile before object-fit.
                let fit = if poster {
                    ObjectFit::Cover
                } else {
                    ObjectFit::Contain
                };
                return div()
                    .debug_selector(move || {
                        if poster {
                            "chat-video-poster"
                        } else {
                            "chat-image-loaded"
                        }
                        .into()
                    })
                    .size_full()
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, (), window, _| {
                                let fit = fit.get_bounds(bounds, image.size(0));
                                let _ = window.paint_image(
                                    bounds,
                                    fit,
                                    Default::default(),
                                    image,
                                    0,
                                    false,
                                );
                            },
                        )
                        .size_full(),
                    )
                    .into_any_element();
            }
            _ if poster => return div().size_full().into_any_element(),
            Thumbnail::Loading { .. } => "Loading image…",
            Thumbnail::Failed => "Image unavailable",
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(div().min_w_0().truncate().child(label))
            .into_any_element()
    }

    fn start(source: SharedString, oembed: bool, side: u32, cx: &mut Context<Self>) -> Self {
        let task = cx.spawn(async move |state, cx| {
            static LOADS: Semaphore = Semaphore::const_new(2);
            let permit = LOADS.acquire().await.expect("thumbnail gate never closes");
            // Unmounting cancels queued work. If a blocking read has already
            // started, keep its permit until the worker really finishes.
            let image = smol::unblock(move || {
                let _permit = permit;
                load(&source, oembed, side)
            })
            .await;
            let _ = state.update(cx, |state, cx| {
                *state = image.map_or(Self::Failed, Self::Ready);
                cx.notify();
            });
        });
        cx.on_release(|state, cx| {
            if let Self::Ready(image) = state {
                let image = image.clone();
                cx.defer(move |cx| cx.drop_image(image, None));
            }
        })
        .detach();
        Self::Loading { _task: task }
    }
}

fn vimeo_poster(input: impl std::io::Read) -> Option<Url> {
    use std::io::Read;
    #[derive(serde::Deserialize)]
    struct Metadata {
        thumbnail_url: String,
    }
    let mut bytes = Vec::new();
    input.take(64 * 1024).read_to_end(&mut bytes).ok()?;
    let metadata: Metadata = serde_json::from_slice(&bytes).ok()?;
    let url = super::origin::media_url(&metadata.thumbnail_url)?;
    (url.scheme() == "https" && url.host_str() == Some("i.vimeocdn.com")).then_some(url)
}

fn load(source: &str, oembed: bool, side: u32) -> Option<Arc<RenderImage>> {
    let url = Url::parse(source).ok()?;
    match url.scheme() {
        "file" => preview::decode(&url.to_file_path().ok()?, side),
        "http" | "https" => {
            static CLIENT: LazyLock<Option<Client>> = LazyLock::new(|| {
                Client::builder()
                    .connect_timeout(Duration::from_secs(5))
                    .redirect(reqwest::redirect::Policy::limited(5))
                    .referer(false)
                    .build()
                    .ok()
            });
            let client = CLIENT.as_ref()?;
            let get = |url: Url| {
                let response = client
                    .get(url)
                    .timeout(Duration::from_secs(12))
                    .send()
                    .ok()?;
                response.status().is_success().then_some(response)
            };
            let response = if oembed {
                get(vimeo_poster(get(url)?)?)?
            } else {
                get(url)?
            };
            let length = response.content_length();
            preview::decode_reader(response, length, side)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{DevicePixels, size};
    use image::{Frame, Rgba, RgbaImage};

    #[test]
    fn file_urls_preserve_escaped_names_and_bound_wide_images() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plot #1 50%.data");
        RgbaImage::from_pixel(SIDE * 2, 4, Rgba([17, 45, 89, 255]))
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
        let url = Url::from_file_path(&path).unwrap();
        let image = load(url.as_str(), false, SIDE).unwrap();
        assert_eq!(
            image.size(0),
            size(DevicePixels(SIDE as i32), DevicePixels(2))
        );
        assert_eq!(&image.as_bytes(0).unwrap()[..4], &[89, 45, 17, 255]);
        let detail = load(url.as_str(), false, 2048).unwrap();
        assert_eq!(
            detail.size(0),
            size(DevicePixels((SIDE * 2) as i32), DevicePixels(4))
        );
        std::fs::write(&path, b"<html>not an image</html>").unwrap();
        assert!(load(url.as_str(), false, SIDE).is_none());
    }

    #[test]
    fn vimeo_metadata_cannot_redirect_a_preview_to_local_files_or_other_hosts() {
        let poster = |url: &str| vimeo_poster(format!(r#"{{"thumbnail_url":"{url}"}}"#).as_bytes());
        let image = "https://i.vimeocdn.com/video/123.jpg?quality=80";
        assert_eq!(poster(image).unwrap().as_str(), image);
        assert!(poster("file:///etc/passwd").is_none());
        assert!(poster("https://i.vimeocdn.com.example.org/x").is_none());
        assert!(poster("http://i.vimeocdn.com/x").is_none());
        assert!(poster(&format!("{image}{}", "a".repeat(65536))).is_none());
    }

    #[test]
    fn unknown_length_animation_uses_only_its_first_frame() {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            for color in [[255, 0, 0, 255], [0, 0, 255, 255]] {
                let frame = Frame::new(RgbaImage::from_pixel(1, 1, Rgba(color)));
                encoder.encode_frame(frame).unwrap();
            }
        }
        let image = preview::decode_reader(bytes.as_slice(), None, SIDE).unwrap();
        assert_eq!(image.frame_count(), 1);
        assert_eq!(image.as_bytes(0).unwrap(), &[0, 0, 255, 255]);
        assert!(preview::decode_reader(bytes.as_slice(), Some(u64::MAX), SIDE).is_none());
    }
}
