mod simple;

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
    ActiveTheme, IconName, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    text::{FencedBlock, TextViewStyle},
};
use resvg::{tiny_skia, usvg};

pub(super) const LANGUAGE: &str = "mermaid";
const MAX_SOURCE_BYTES: usize = 8 * 1024;
const MAX_SVG_BYTES: usize = 256 * 1024;
const MAX_IMAGE_SIDE: f32 = 1280.0;

#[derive(Debug)]
struct Diagram {
    id: usize,
    source: SharedString,
    svg: Arc<str>,
    height: f32,
}

#[derive(Clone, Copy, PartialEq)]
struct DiagramColors {
    fill: Hsla,
    border: Hsla,
    line: Hsla,
    ink: Hsla,
}

impl DiagramColors {
    fn style_sheet(self) -> String {
        fn rgb(color: Hsla) -> u32 {
            let rgb = color.to_rgb();
            let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
            (byte(rgb.r) << 16) | (byte(rgb.g) << 8) | byte(rgb.b)
        }

        format!(
            ".node, .label {{ fill: #{:06x}; fill-opacity: {}; }}
             .node {{ stroke: #{:06x}; stroke-opacity: {}; }}
             .line {{ stroke: #{line:06x}; stroke-opacity: {opacity}; }}
             .arrow {{ fill: #{:06x}; fill-opacity: {}; }}
             text {{ fill: #{:06x}; fill-opacity: {}; }}",
            rgb(self.fill),
            self.fill.a,
            rgb(self.border),
            self.border.a,
            rgb(self.border),
            self.border.a,
            rgb(self.ink),
            self.ink.a,
            line = rgb(self.line),
            opacity = self.line.a,
        )
    }
}

struct Preview {
    colors: DiagramColors,
    image: Option<Arc<RenderImage>>,
    finished: bool,
    show_source: bool,
    _load: Task<()>,
}

impl Preview {
    fn load(
        svg: Arc<str>,
        colors: DiagramColors,
        show_source: bool,
        previous_image: Option<Arc<RenderImage>>,
        cx: &mut gpui::Context<Self>,
    ) -> Self {
        let load = cx
            .background_executor()
            .spawn(async move { rasterize(&svg, colors) });
        let task = cx.spawn(async move |state, cx| {
            let result = load.await;
            let _ = state.update(cx, |preview, cx| {
                if preview.colors != colors {
                    return;
                }
                preview.image = result;
                preview.finished = true;
                cx.notify();
            });
        });
        Self {
            colors,
            image: previous_image,
            finished: false,
            show_source,
            _load: task,
        }
    }
}

pub(super) fn parse(source: &str) -> Option<Arc<dyn FencedBlock>> {
    let (svg, height) = render_svg(source)?;
    static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
    Some(Arc::new(Diagram {
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        source: source.into(),
        svg: svg.into(),
        height: (height as f32 + 16.0).clamp(144.0, 400.0),
    }))
}

fn render_svg(source: &str) -> Option<(String, i32)> {
    if source.len() > MAX_SOURCE_BYTES
        || source.lines().count() > 96
        || source.trim_start().starts_with("---")
        || source.contains("%%{")
    {
        return None;
    }
    simple::render(source)
}

fn rasterize(svg: &str, colors: DiagramColors) -> Option<Arc<RenderImage>> {
    static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_font_data(include_bytes!("../../assets/fonts/Lilex-Regular.ttf").to_vec());
        Arc::new(db)
    });
    let options = usvg::Options {
        style_sheet: Some(colors.style_sheet()),
        font_family: "Lilex".into(),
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

fn open_diagram(image: Arc<RenderImage>, window: &mut Window, cx: &mut App) {
    let size = image.size(0);
    let aspect = u32::from(size.width) as f32 / u32::from(size.height) as f32;
    window.open_dialog(cx, move |dialog, window, _| {
        let viewport = window.viewport_size();
        let padding = px(12.);
        let frame = padding * 2. + px(2.);
        let header = px(28.);
        let gap = px(6.);
        let chrome = frame + header + gap;
        // The dialog slides down 30 px from its initial margin.
        let slide = px(30.);
        let max_width = (viewport.width - px(48.) - frame).clamp(px(1.), px(1174.));
        let max_height = (viewport.height - slide * 2. - chrome).max(px(1.));
        let width = max_width.min((max_height * aspect).max(px(240.)));
        let height = max_height.min((width / aspect).max(px(80.)));
        dialog
            .close_button(false)
            .p(padding)
            .gap(gap)
            .width(width + frame)
            .margin_top(((viewport.height - height - chrome) / 2. - slide).max(px(0.)))
            .title(
                div()
                    .debug_selector(|| "mermaid-header".into())
                    .h(header)
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_sm()
                    .child("Mermaid diagram")
                    .child(
                        Button::new("close-diagram")
                            .small()
                            .ghost()
                            .size(header)
                            .icon(IconName::Close)
                            .tooltip("Close (Esc)")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "mermaid-expanded".into())
                    .w_full()
                    .h(height)
                    .child(img(image.clone()).size_full()),
            )
    });
}

impl FencedBlock for Diagram {
    fn estimated_height(&self) -> f32 {
        self.height + 55.0
    }

    fn render(&self, style: &TextViewStyle, window: &mut Window, cx: &mut App) -> AnyElement {
        let markdown = style.resolved_colors(cx);
        let colors = DiagramColors {
            fill: markdown.table_body_bg,
            border: markdown.link,
            line: markdown.text_muted,
            ink: markdown.text_base,
        };
        let state = window.use_keyed_state(("mermaid-preview", self.id), cx, |_, cx| {
            Preview::load(self.svg.clone(), colors, false, None, cx)
        });
        if state.read(cx).colors != colors {
            state.update(cx, |preview, cx| {
                *preview = Preview::load(
                    self.svg.clone(),
                    colors,
                    preview.show_source,
                    preview.image.clone(),
                    cx,
                );
            });
        }
        let preview = state.read(cx);
        let show_source = preview.show_source;
        let finished = preview.finished;
        let image = preview.image.as_ref().filter(|_| !show_source).cloned();
        let expand = image.clone();
        let source = self.source.clone();
        let mono = cx.theme().mono_font_family.clone();
        div()
            .debug_selector(|| "mermaid-artifact".into())
            .w_full()
            .min_w_0()
            .rounded(px(8.0))
            .border_1()
            .border_color(markdown.border_base)
            .bg(markdown.code_bg)
            .text_color(markdown.text_base)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .border_b_1()
                    .border_color(markdown.border_base)
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.0))
                            .text_color(markdown.text_muted)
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
                    .when_some(expand, |header, image| {
                        header.child(
                            div().debug_selector(|| "mermaid-expand".into()).child(
                                Button::new("mermaid-expand")
                                    .small()
                                    .ghost()
                                    .label("Expand diagram")
                                    .on_click(move |_, window, cx| {
                                        open_diagram(image.clone(), window, cx);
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
            .child(div().w_full().h(px(self.height)).child(if show_source {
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
                        .text_color(markdown.text_muted)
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

    fn colors() -> DiagramColors {
        DiagramColors {
            fill: gpui::rgb(0x00ff00).into(),
            border: gpui::rgb(0xff00ff).into(),
            line: gpui::rgb(0x0000ff).into(),
            ink: gpui::rgb(0x000000).into(),
        }
    }

    #[test]
    fn mermaid_layout_produces_a_native_preview_with_svg_text() {
        for source in [
            "flowchart LR\n  A[Build] --> B[Check]",
            "sequenceDiagram\n  A->>B: Run checks",
        ] {
            let (svg, _) = render_svg(source).expect("supported diagram");
            assert!(svg.contains("<text"), "SVG needs native text labels");
            let mut palette = colors();
            let borders = [(0xff00ff, [255, 0, 255, 255]), (0xff0000, [0, 0, 255, 255])];
            for (border, bgra) in borders {
                palette.border = gpui::rgb(border).into();
                let image = rasterize(&svg, palette).unwrap();
                let pixels = image.as_bytes(0).unwrap().as_chunks::<4>().0;
                assert!(pixels.contains(&bgra));
                assert!(pixels.contains(&[0, 255, 0, 255]));
                assert!(pixels.contains(&[255, 0, 0, 255]));
            }
        }
    }

    #[test]
    fn mermaid_preserves_branch_labels_aliases_and_literal_text() {
        let (flow, _) = render_svg(
            "graph TD; A[Build & check]-->B{Ready?}; B -->|yes| C([Ship]); B -.->|no| D[<Retry>]",
        )
        .unwrap();
        for expected in ["Build &amp; check", "Ready?", "yes", "no", "&lt;Retry&gt;"] {
            assert!(flow.contains(expected), "{expected}");
        }
        assert_eq!(flow.matches("Ready?").count(), 1);
        assert!(rasterize(&flow, colors()).is_some());
        let (sequence, _) = render_svg(
            "sequenceDiagram\nparticipant A as Client\nA->>B: Send <request>\nB-->>A: OK",
        )
        .unwrap();
        assert!(sequence.contains("Client") && sequence.contains("Send &lt;request&gt;"));
        assert!(sequence.contains("OK"));
        assert!(rasterize(&sequence, colors()).is_some());
    }

    #[test]
    fn mermaid_grouped_branches_match_individual_connections() {
        for direction in ["TD", "BT", "LR", "RL"] {
            let grouped = format!("graph {direction}; A & B & C --> Hub --> D & E & F & G");
            let separate = format!(
                "graph {direction}; A; B; C; A --> Hub; B --> Hub; C --> Hub; Hub --> D; Hub --> E; Hub --> F; Hub --> G"
            );
            assert_eq!(
                render_svg(&grouped).unwrap(),
                render_svg(&separate).unwrap()
            );
        }
    }

    #[test]
    fn mermaid_rejects_unbounded_source_and_source_configuration() {
        for source in [
            "not a diagram".to_owned(),
            "flowchart TD\nA --> B\nB --> A".to_owned(),
            "flowchart LR\nA --> B\nsubgraph Other\nC --> D\nend".to_owned(),
            "flowchart LR\nA --> B[unfinished".to_owned(),
            "flowchart TD\nA & --> B".to_owned(),
            "flowchart TD\nA --> B &".to_owned(),
            "sequenceDiagram\nA->>B: hello\nloop again\nend".to_owned(),
            "graph LR\nA".to_owned() + &"-->B-->A".repeat(50),
            "pie\n\"Work\" : 1".to_owned(),
            "flowchart LR\n".to_owned() + &" ".repeat(MAX_SOURCE_BYTES),
            "---\nconfig:\n  htmlLabels: true\n---\ngraph LR\n A --> B".to_owned(),
            "%%{init: {}}%%\ngraph LR\n A --> B".to_owned(),
        ] {
            assert!(render_svg(&source).is_none());
        }
    }
}
