use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, Window,
    div, px,
};
use gpui_component::{
    ActiveTheme, Disableable, IconName, Sizable,
    button::{Button, ButtonVariants},
    text::{FencedBlock, TextView, TextViewStyle},
};

pub(super) const LANGUAGE: &str = "carousel";

#[derive(Debug)]
struct Carousel {
    id: usize,
    slides: Vec<SharedString>,
}

pub(super) fn parse(source: &str) -> Option<Arc<dyn FencedBlock>> {
    if source.len() > 32 * 1024 {
        return None;
    }
    let mut slides = Vec::new();
    let mut start = 0;
    let mut end = 0;
    let mut fence = None;
    for line in source.split_inclusive('\n') {
        let next = end + line.len();
        let trimmed = line.trim_start_matches(' ');
        if line.len() - trimmed.len() <= 3 {
            if let Some((marker, length)) = fence {
                if crate::fence_close(trimmed, marker, length) {
                    fence = None;
                }
            } else if trimmed.trim_end() == "<!-- slide -->" {
                push_slide(&mut slides, &source[start..end])?;
                start = next;
            } else {
                fence = crate::fence_open(trimmed);
            }
        }
        end = next;
    }
    push_slide(&mut slides, &source[start..])?;
    static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
    (!slides.is_empty()).then(|| {
        Arc::new(Carousel {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            slides,
        }) as Arc<dyn FencedBlock>
    })
}

fn push_slide(slides: &mut Vec<SharedString>, slide: &str) -> Option<()> {
    let slide = slide.trim();
    if !slide.is_empty() {
        if slides.len() == 24 || slide.len() > 8 * 1024 {
            return None;
        }
        slides.push(slide.into());
    }
    Some(())
}

impl FencedBlock for Carousel {
    fn estimated_height(&self) -> f32 {
        90.
    }

    fn render(&self, style: &TextViewStyle, window: &mut Window, cx: &mut App) -> AnyElement {
        let state = window.use_keyed_state(("carousel-selection", self.id), cx, |_, _| 0usize);
        let index = (*state.read(cx)).min(self.slides.len() - 1);
        let last = self.slides.len() - 1;
        let previous = state.clone();
        let theme = cx.theme();
        let border = style
            .colors
            .as_ref()
            .map_or(theme.border, |c| c.border_base);
        let background = style
            .colors
            .as_ref()
            .map_or(theme.background, |c| c.code_bg);
        let muted = style
            .colors
            .as_ref()
            .map_or(theme.muted_foreground, |c| c.text_muted);
        let mut slide_style = style.clone();
        slide_style.fenced_block = None;
        div()
            .debug_selector(|| "chat-carousel".into())
            .w_full()
            .min_w_0()
            .rounded(px(8.))
            .border_1()
            .border_color(border)
            .bg(background)
            .child(
                div()
                    .debug_selector(move || format!("chat-carousel-slide-{index}"))
                    .px(px(12.))
                    .py(px(10.))
                    .child(
                        TextView::markdown(
                            ("carousel-slide", self.id),
                            self.slides[index].clone(),
                            window,
                            cx,
                        )
                        .style(slide_style)
                        .selectable(true)
                        .w_full(),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(border)
                    .px(px(6.))
                    .py(px(3.))
                    .child(
                        div().debug_selector(|| "chat-carousel-prev".into()).child(
                            Button::new("carousel-prev")
                                .small()
                                .ghost()
                                .icon(IconName::ChevronLeft)
                                .label("Previous")
                                .disabled(index == 0)
                                .on_click(move |_, _, cx| {
                                    previous.update(cx, |index, cx| {
                                        *index = index.saturating_sub(1);
                                        cx.notify();
                                    })
                                }),
                        ),
                    )
                    .child(div().text_size(px(12.)).text_color(muted).child(format!(
                        "{} / {}",
                        index + 1,
                        last + 1
                    )))
                    .child(
                        div().debug_selector(|| "chat-carousel-next".into()).child(
                            Button::new("carousel-next")
                                .small()
                                .ghost()
                                .icon(IconName::ChevronRight)
                                .label("Next")
                                .disabled(index == last)
                                .on_click(move |_, _, cx| {
                                    state.update(cx, |index, cx| {
                                        *index = (*index + 1).min(last);
                                        cx.notify();
                                    })
                                }),
                        ),
                    ),
            )
            .into_any_element()
    }
}
