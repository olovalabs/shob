#[cfg_attr(not(embedded_browser), allow(dead_code))]
mod origin;
mod thumbnail;

use std::sync::Arc;

use gpui::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, Icon, IconName, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    text::{FencedBlock, TextViewStyle},
};
use url::Url;

pub(super) const INSTRUCTIONS: &str = r#"Shob chat: embed each image or video on its own line as ![caption](source). Use local paths, HTTP(S) media URLs, or YouTube, Vimeo and Dailymotion links (automatic thumbnails). For direct videos include a real still when available: ![caption](clip.webm "poster:cover.jpg"). Consecutive lines form a two-column grid; separate with blank lines for full width. Repeat as needed. Use real sources only, not HTML."#;

#[derive(Debug)]
struct Media {
    id: usize,
    source: SharedString,
    caption: SharedString,
    compact: bool,
    video: Option<origin::Preview>,
    valid: bool,
}

pub(crate) fn parse(
    id: usize,
    source: &str,
    alt: &str,
    compact: bool,
    poster: Option<&str>,
) -> Arc<dyn FencedBlock> {
    let url = origin::media_url(source);
    let mut video = url.as_ref().and_then(origin::preview);
    if let Some(video) = &mut video
        && let Some(poster) = poster.and_then(origin::media_url)
    {
        video.poster = Some(poster.as_str().into());
        video.oembed = false;
    }
    let alt = alt.trim();
    let caption = if alt.is_empty() {
        if video.is_some() { "Video" } else { "Image" }
    } else {
        &alt[..alt.floor_char_boundary(256)]
    };
    Arc::new(Media {
        id,
        source: url.as_ref().map_or("", Url::as_str).into(),
        caption: caption.into(),
        compact,
        video,
        valid: url.is_some(),
    })
}

impl FencedBlock for Media {
    fn estimated_height(&self) -> f32 {
        if !self.valid {
            40.
        } else if self.compact {
            184.
        } else {
            286.
        }
    }

    fn render(&self, style: &TextViewStyle, window: &mut Window, cx: &mut App) -> AnyElement {
        let colors = style.resolved_colors(cx);
        let card = div()
            .id(("chat-media", self.id))
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(9.))
            .border_1()
            .border_color(colors.border_base)
            .bg(colors.code_bg)
            .text_size(px(12.))
            .text_color(colors.text_muted);
        if !self.valid {
            return card
                .p_2()
                .truncate()
                .child("Unsupported media: ")
                .child(self.caption.clone())
                .into_any_element();
        }
        let caption = self.caption.clone();
        let source = self.source.clone();
        let footer = div()
            .h(px(32.))
            .px_2()
            .flex()
            .gap_2()
            .items_center()
            .child(div().flex_1().min_w_0().truncate().child(caption.clone()))
            .child(Icon::new(IconName::Maximize).small());
        let body = div()
            .w_full()
            .h(px(self.estimated_height() - 42.))
            .overflow_hidden();
        let card = card
            .cursor_pointer()
            .hover(move |card| card.border_color(colors.link));
        let Some(video) = &self.video else {
            let tile = window.with_id(("chat-image", self.id), |window| {
                thumbnail::tile(&source, false, window, cx)
            });
            let image = tile.read(cx).render(false);
            let selector = if self.compact {
                "chat-image-tile"
            } else {
                "chat-image-single"
            };
            return card
                .debug_selector(move || selector.into())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    Preview::Image(tile.clone()).open(caption.clone(), source.clone(), window, cx);
                })
                .child(body.child(image))
                .child(footer)
                .into_any_element();
        };
        let poster = video.poster.as_ref().map(|url| {
            window.with_id(("chat-poster", self.id), |window| {
                thumbnail::tile(url, video.oembed, window, cx)
                    .read(cx)
                    .render(true)
            })
        });
        let theme = cx.theme();
        let (bg, ink) = (theme.background, theme.foreground);
        let selector = if source.starts_with("file:") {
            "chat-video-local"
        } else {
            "chat-video-remote"
        };
        let body = body
            .debug_selector(move || selector.into())
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .when_some(poster, |body, poster| {
                body.child(div().absolute().inset_0().child(poster))
            })
            .child(
                div()
                    .absolute()
                    .top_2()
                    .left_2()
                    .rounded_md()
                    .px_2()
                    .py(px(2.))
                    .bg(bg.opacity(0.9))
                    .text_color(ink)
                    .text_xs()
                    .child(video.label),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(bg.opacity(0.94))
                    .border_1()
                    .border_color(colors.border_base)
                    .size(px(44.))
                    .child(play_icon(ink)),
            );
        card.debug_selector(|| "chat-video".into())
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                #[cfg(embedded_browser)]
                let preview =
                    Preview::Video(cx.new(|cx| Playback::start(source.clone(), window, cx)));
                #[cfg(not(embedded_browser))]
                let preview = Preview::Video;
                preview.open(caption.clone(), source.clone(), window, cx);
            })
            .child(body)
            .child(footer)
            .into_any_element()
    }
}

enum Preview {
    Image(Entity<thumbnail::Thumbnail>),
    #[cfg(embedded_browser)]
    Video(Entity<Playback>),
    #[cfg(not(embedded_browser))]
    Video,
}

impl Preview {
    fn open(self, caption: SharedString, source: SharedString, window: &mut Window, cx: &mut App) {
        let external = !matches!(self, Self::Image(_)) || !source.starts_with("file:");
        window.open_dialog(cx, move |dialog, window, cx| {
            let viewport = window.viewport_size();
            let max_w = (viewport.width - px(64.)).clamp(px(1.), px(820.));
            let max_h = (viewport.height - px(136.)).clamp(px(1.), px(560.));
            let (aspect, content) = match &self {
                Self::Image(tile) => thumbnail::Thumbnail::detail(
                    tile,
                    &source,
                    gpui::size(max_w, max_h),
                    window,
                    cx,
                ),
                #[cfg(embedded_browser)]
                Self::Video(player) => (16. / 9., player.clone().into_any_element()),
                #[cfg(not(embedded_browser))]
                Self::Video => (
                    16. / 9.,
                    div()
                        .child("Use the external player to watch this video.")
                        .into_any_element(),
                ),
            };
            let width = max_w.min((max_h * aspect).max(px(300.)));
            let height = max_h.min((width / aspect).max(px(130.)));
            let action = |id: &'static str, icon: IconName, tooltip: &'static str| {
                Button::new(id)
                    .small()
                    .ghost()
                    .size(px(28.))
                    .icon(icon)
                    .tooltip(tooltip)
            };
            let header = div()
                .h(px(28.))
                .w_full()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .child(caption.clone()),
                )
                .when(external, |header| {
                    let url = source.clone();
                    header.child(
                        action(
                            "open-media-original",
                            IconName::ExternalLink,
                            "Open original",
                        )
                        .debug_selector(|| "chat-media-open".into())
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                    )
                })
                .child(
                    action("close-media", IconName::Close, "Close (Esc)")
                        .debug_selector(|| "chat-media-close".into())
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                );
            dialog
                .close_button(false)
                .p(px(12.))
                .gap(px(6.))
                .width(width + px(26.))
                .margin_top(((viewport.height - height - px(60.)) / 2. - px(30.)).max(px(0.)))
                .title(header)
                .child(
                    div()
                        .debug_selector(|| "chat-media-preview".into())
                        .w_full()
                        .h(height)
                        .rounded_md()
                        .overflow_hidden()
                        .bg(cx.theme().muted)
                        .child(content),
                )
        });
    }
}

fn play_icon(color: gpui::Hsla) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let at = |x, y| bounds.origin + gpui::point(px(x), px(y));
            let mut path = gpui::PathBuilder::fill();
            path.move_to(at(4., 1.));
            path.line_to(at(18., 10.));
            path.line_to(at(4., 19.));
            path.line_to(at(4., 1.));
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(20.))
}

#[cfg(embedded_browser)]
use gpui::{AppContext, Context, Render};

#[cfg(embedded_browser)]
enum Playback {
    Starting {
        _task: gpui::Task<()>,
    },
    Playing {
        view: Entity<crate::browser_surface::BrowserSurface>,
        _origin: origin::Player,
    },
    Failed(SharedString),
}

#[cfg(embedded_browser)]
impl Playback {
    fn start(source: SharedString, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let task = cx.spawn_in(window, async move |state, cx| {
            let url = source.clone();
            let result = cx
                .background_executor()
                .spawn(async move { origin::Player::start(Url::parse(&url)?) })
                .await;
            let _ = state.update_in(cx, |this, window, cx| {
                *this = match result {
                    Ok(player) => {
                        let view = cx.new(|cx| {
                            crate::browser_surface::BrowserSurface::player(
                                player.url.clone(),
                                window,
                                cx,
                            )
                        });
                        Self::Playing {
                            view,
                            _origin: player,
                        }
                    }
                    Err(_) => Self::Failed(source),
                };
                cx.notify();
            });
        });
        Self::Starting { _task: task }
    }
}

#[cfg(embedded_browser)]
impl Render for Playback {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .items_center()
            .justify_center();
        match self {
            Self::Playing { view, .. } => body.child(view.clone()),
            Self::Starting { .. } => body.child("Starting player…"),
            Self::Failed(source) => {
                let source = source.clone();
                body.debug_selector(|| "chat-video-error".into())
                    .child("Video unavailable")
                    .child(
                        Button::new("retry-video")
                            .small()
                            .label("Retry")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                *this = Self::start(source.clone(), window, cx);
                                cx.notify();
                            })),
                    )
            }
        }
    }
}
