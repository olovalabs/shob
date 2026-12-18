mod clouds;

use crate::settings::Beautify;
use gpui::{
    App, AppContext as _, Context, IntoElement, Render, RenderImage, StyleRefinement, Styled, Task,
    Window, canvas,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq)]
struct Spec {
    width: usize,
    height: usize,
    light: bool,
    animated: bool,
}

struct Clouds {
    spec: Spec,
    drawn: Option<Spec>,
    frame: Option<Arc<RenderImage>>,
    pending: Option<Task<()>>,
    start: Instant,
}

pub fn layer(
    mode: Beautify,
    light: bool,
    pane_id: Option<usize>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let size = window.viewport_size();
    let (width, height) = if pane_id.is_none() {
        (104, 44)
    } else {
        let w = f32::from(size.width);
        let h = f32::from(size.height);
        let cell = 2.5_f32.max(w.max(h) / 1024.);
        (
            (w / cell).round().max(1.) as usize,
            (h / cell).round().max(1.) as usize,
        )
    };
    let spec = Spec {
        width,
        height,
        light,
        animated: mode == Beautify::Animated,
    };
    let key = match pane_id {
        Some(id) => gpui::ElementId::from(("chat-clouds", id)),
        None => "cloud-preview".into(),
    };
    // use_keyed_state would notify the entire desktop on every animation tick.
    let view = window.with_global_id(key, |id, window| {
        window.with_element_state(id, |existing: Option<gpui::Entity<Clouds>>, window| {
            let layer = existing.unwrap_or_else(|| {
                cx.new(|cx: &mut Context<Clouds>| {
                    cx.observe_window_activation(window, |_, _, cx| cx.notify())
                        .detach();
                    cx.observe_window_visibility(window, |_, _, _, cx| cx.notify())
                        .detach();
                    cx.on_release(|view, cx| {
                        if let Some(image) = view.frame.take() {
                            cx.defer(move |cx| cx.drop_image(image, None));
                        }
                    })
                    .detach();
                    Clouds {
                        spec,
                        drawn: None,
                        frame: None,
                        pending: None,
                        start: Instant::now(),
                    }
                })
            });
            (layer.clone(), layer)
        })
    });
    if view.read(cx).spec != spec {
        view.update(cx, |view, cx| {
            view.spec = spec;
            cx.notify();
        });
    }
    view.cached(StyleRefinement::default().absolute().inset_0())
}

impl Render for Clouds {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let spec = self.spec;
        let changed = self.drawn != Some(spec);
        if self.pending.is_none()
            && window.is_visible()
            && (changed || (spec.animated && window.is_window_active()))
        {
            let start = self.start;
            self.pending = Some(cx.spawn_in(window, async move |this, cx| {
                if !changed {
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                }
                let seconds = if spec.animated {
                    start.elapsed().as_secs_f32()
                } else {
                    0.
                };
                let image = cx
                    .background_executor()
                    .spawn(async move {
                        let pixels = clouds::raster(spec.width, spec.height, seconds, spec.light);
                        let buffer = image::RgbaImage::from_raw(
                            spec.width as u32,
                            spec.height as u32,
                            pixels,
                        )
                        .unwrap();
                        Arc::new(RenderImage::new([image::Frame::new(buffer)]))
                    })
                    .await;
                let _ = this.update_in(cx, |view, window, cx| {
                    view.pending = None;
                    if view.spec == spec {
                        view.drawn = Some(spec);
                        if let Some(old) = view.frame.replace(image) {
                            let _ = window.drop_image(old);
                        }
                    }
                    cx.notify();
                });
            }));
        }
        let frame = self.frame.clone();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                if let Some(frame) = frame {
                    let _ = window.paint_image(bounds, bounds, Default::default(), frame, 0, false);
                }
            },
        )
        .size_full()
    }
}
