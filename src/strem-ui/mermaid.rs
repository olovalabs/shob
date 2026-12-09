use std::sync::{
    Arc, LazyLock,
    atomic::{AtomicUsize, Ordering},
};

use gpui::{
    AnyElement, App, ClipboardItem, Hsla, InteractiveElement, IntoElement, ParentElement,
    RenderImage, SharedString, StatefulInteractiveElement, Styled, Task, Window, div, img,
    prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    text::{FencedBlock, TextViewStyle},
};
use resvg::{tiny_skia, usvg};

pub(super) const LANGUAGE: &str = "mermaid";
const MAX_SOURCE_BYTES: usize = 8 * 1024;
const MAX_SVG_BYTES: usize = 256 * 1024;
const MAX_IMAGE_SIDE: f32 = 1280.0;
const PREVIEW_HEIGHT: f32 = 208.0;

#[derive(Debug)]
struct Diagram {
    id: usize,
    source: SharedString,
    svg: Arc<str>,
}

struct Preview {
    image: Option<Arc<RenderImage>>,
    finished: bool,
    show_source: bool,
    _load: Task<()>,
}

pub(super) fn parse(source: &str, style: &TextViewStyle) -> Option<Arc<dyn FencedBlock>> {
    let svg = render_svg(source, style)?;
    static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
    Some(Arc::new(Diagram {
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        source: source.into(),
        svg: svg.into(),
    }))
}

fn hex(color: Hsla) -> String {
    let rgb = color.to_rgb();
    let byte = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(rgb.r), byte(rgb.g), byte(rgb.b))
}

fn render_svg(source: &str, style: &TextViewStyle) -> Option<String> {
    if source.len() > MAX_SOURCE_BYTES
        || source.lines().count() > 96
        || source.trim_start().starts_with("---")
        || source.contains("%%{")
    {
        return None;
    }
    let theme_name = if style.is_dark { "dark" } else { "default" };
    let mut options = oxmaid::RenderOptions {
        max_text_size: MAX_SOURCE_BYTES,
        max_edges: 96,
        font_family: "IBM Plex Sans".to_owned(),
        ..Default::default()
    };
    let mut config = format!(
        "---\nconfig:\n  theme: {theme_name}\n  htmlLabels: false\n  fontFamily: IBM Plex Sans\n"
    );
    if let Some(colors) = &style.colors {
        use std::fmt::Write as _;
        let surface = hex(colors.code_bg);
        let accent = hex(colors.link);
        let text = hex(colors.text_base);
        let muted = hex(colors.text_muted);
        let background = hex(colors.table_body_bg);
        let border = hex(colors.border_base);
        options.theme = oxmaid::Theme {
            node_fill: surface.clone(),
            node_stroke: accent.clone(),
            line: muted.clone(),
            text: text.clone(),
            edge_label_background: background.clone(),
            cluster_fill: background.clone(),
            cluster_stroke: border,
        };
        let _ = write!(
            config,
            "  themeVariables:\n    primaryColor: '{surface}'\n    primaryTextColor: '{text}'\n    primaryBorderColor: '{accent}'\n    lineColor: '{muted}'\n    textColor: '{text}'\n    background: '{background}'\n    actorBkg: '{surface}'\n    actorTextColor: '{text}'\n    actorBorder: '{accent}'\n    signalColor: '{muted}'\n    signalTextColor: '{text}'\n"
        );
    }
    config.push_str("---\n");
    config.push_str(source);
    let svg = oxmaid::render_with(&config, &options).ok()?;
    (svg.len() <= MAX_SVG_BYTES).then_some(svg)
}

fn rasterize(svg: &str) -> Option<Arc<RenderImage>> {
    static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_font_data(include_bytes!("../../assets/fonts/IBMPlexSans-Regular.ttf").to_vec());
        db.set_sans_serif_family("IBM Plex Sans");
        Arc::new(db)
    });
    let options = usvg::Options {
        font_family: "IBM Plex Sans".into(),
        fontdb: FONTS.clone(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(svg, &options).ok()?;
    let natural = tree.size();
    let scale = (MAX_IMAGE_SIDE / natural.width().max(natural.height())).min(2.0);
    let width = (natural.width() * scale).ceil() as u32;
    let height = (natural.height() * scale).ceil() as u32;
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
    let frame = image::Frame::new(image::RgbaImage::from_raw(width, height, pixels)?);
    Some(Arc::new(RenderImage::new([frame])))
}

impl FencedBlock for Diagram {
    fn estimated_height(&self) -> f32 {
        PREVIEW_HEIGHT + 55.0
    }

    fn render(&self, style: &TextViewStyle, window: &mut Window, cx: &mut App) -> AnyElement {
        let state = window.use_keyed_state(("mermaid-preview", self.id), cx, |_, cx| {
            let svg = self.svg.clone();
            let load = cx
                .background_executor()
                .spawn(async move { rasterize(&svg) });
            let task = cx.spawn(async move |state, cx| {
                let result = load.await;
                let _ = state.update(cx, |preview: &mut Preview, cx| {
                    preview.image = result;
                    preview.finished = true;
                    cx.notify();
                });
            });
            Preview {
                image: None,
                finished: false,
                show_source: false,
                _load: task,
            }
        });
        let theme = cx.theme();
        let surface = style
            .colors
            .as_ref()
            .map_or(theme.background, |c| c.code_bg);
        let muted = style
            .colors
            .as_ref()
            .map_or(theme.muted_foreground, |c| c.text_muted);
        let border = style
            .colors
            .as_ref()
            .map_or(theme.border, |c| c.border_base);
        let preview = state.read(cx);
        let show_source = preview.show_source;
        let finished = preview.finished;
        let image = preview.image.clone().filter(|_| !show_source);
        let source = self.source.clone();
        let mono = theme.mono_font_family.clone();
        div()
            .debug_selector(|| "mermaid-artifact".into())
            .w_full()
            .min_w_0()
            .rounded(px(8.0))
            .border_1()
            .border_color(border)
            .bg(surface)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.0))
                            .text_color(muted)
                            .child("Mermaid"),
                    )
                    .child(
                        div()
                            .debug_selector(|| "mermaid-toggle-source".into())
                            .child(
                                Button::new("mermaid-toggle-source")
                                    .small()
                                    .ghost()
                                    .label(if show_source {
                                        "Show diagram"
                                    } else {
                                        "Show code"
                                    })
                                    .on_click(move |_, _, cx| {
                                        state.update(cx, |preview, cx| {
                                            preview.show_source = !preview.show_source;
                                            cx.notify();
                                        })
                                    }),
                            ),
                    )
                    .when_some(image.clone(), |header, image| {
                        header.child(
                            div().debug_selector(|| "mermaid-expand".into()).child(
                                Button::new("mermaid-expand")
                                    .small()
                                    .ghost()
                                    .label("Expand diagram")
                                    .on_click(move |_, window, cx| {
                                        let image = image.clone();
                                        window.open_dialog(cx, move |dialog, window, _| {
                                            let viewport = window.viewport_size();
                                            dialog
                                                .title("Mermaid diagram")
                                                .width(
                                                    (viewport.width - px(64.0))
                                                        .clamp(px(240.0), px(1200.0)),
                                                )
                                                .child(
                                                    div()
                                                        .debug_selector(|| {
                                                            "mermaid-expanded".into()
                                                        })
                                                        .child(
                                                            img(image.clone())
                                                                .w_full()
                                                                .h((viewport.height - px(160.0))
                                                                    .max(px(100.0))),
                                                        ),
                                                )
                                        });
                                    }),
                            ),
                        )
                    })
                    .child(
                        Button::new("mermaid-copy")
                            .small()
                            .ghost()
                            .label("Copy source")
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(source.to_string()))
                            }),
                    ),
            )
            .child(div().w_full().h(px(PREVIEW_HEIGHT)).child(if show_source {
                div()
                    .id("mermaid-source")
                    .debug_selector(|| "mermaid-source".into())
                    .size_full()
                    .p(px(8.0))
                    .overflow_scroll()
                    .font_family(mono)
                    .whitespace_nowrap()
                    .text_size(px(12.0))
                    .child(self.source.clone())
                    .into_any_element()
            } else {
                let body = div()
                    .size_full()
                    .p(px(8.0))
                    .flex()
                    .items_center()
                    .justify_center();
                match image {
                    Some(image) => body.child(img(image).size_full()),
                    None => body
                        .text_color(muted)
                        .text_size(px(12.0))
                        .child(if finished {
                            "Diagram preview unavailable. Show code to see the source."
                        } else {
                            "Rendering diagram…"
                        }),
                }
                .into_any_element()
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mermaid_layout_produces_a_native_preview_with_svg_text() {
        for source in [
            "flowchart LR\n  A[Build] --> B[Check]",
            "sequenceDiagram\n  A->>B: Run checks",
        ] {
            let svg = render_svg(source, &TextViewStyle::default()).expect("supported diagram");
            assert!(svg.contains("<text"), "SVG needs native text labels");
            assert!(rasterize(&svg).is_some());
        }
    }

    #[test]
    fn mermaid_rejects_unbounded_source_and_source_configuration() {
        for source in [
            "not a diagram".to_owned(),
            "flowchart LR\n".to_owned() + &" ".repeat(MAX_SOURCE_BYTES),
            "---\nconfig:\n  htmlLabels: true\n---\ngraph LR\n A --> B".to_owned(),
            "%%{init: {}}%%\ngraph LR\n A --> B".to_owned(),
        ] {
            assert!(render_svg(&source, &TextViewStyle::default()).is_none());
        }
    }
}
