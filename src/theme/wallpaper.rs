use super::{ThemeTokens, overrides::contrast, readable};
use gpui::{Hsla, RenderImage, Rgba};

#[derive(Clone, Copy, Debug)]
pub(crate) struct WallpaperColors {
    surface: Hsla,
    accent: Option<Hsla>,
}

#[derive(Clone, Copy, Default)]
struct HueBin {
    count: u32,
    chroma: f32,
    sum: [f32; 3],
}

impl HueBin {
    fn add(&mut self, color: Rgba, chroma: f32) {
        self.count += 1;
        self.chroma += chroma;
        for (sum, component) in self.sum.iter_mut().zip([color.r, color.g, color.b]) {
            *sum += component;
        }
    }

    fn color(self) -> Hsla {
        let scale = 1.0 / self.count as f32;
        let [r, g, b] = self.sum.map(|sum| sum * scale);
        Rgba { r, g, b, a: 1.0 }.into()
    }
}

impl WallpaperColors {
    pub(crate) fn sample(image: &RenderImage) -> Option<Self> {
        let bytes = image.as_bytes(0)?;
        let size = image.size(0);
        let (width, height) = (size.width.0 as usize, size.height.0 as usize);
        let (columns, rows) = (width.min(32), height.min(32));
        let mut hues = [HueBin::default(); 12];
        let mut neutral = HueBin::default();
        for row in 0..rows {
            let y = (2 * row + 1) * height / (2 * rows);
            for col in 0..columns {
                let x = (2 * col + 1) * width / (2 * columns);
                let offset = (y * width + x) * 4;
                let b = bytes[offset];
                let g = bytes[offset + 1];
                let r = bytes[offset + 2];
                if bytes[offset + 3] < 128 {
                    continue;
                }
                let chroma = f32::from(r.max(g).max(b) - r.min(g).min(b)) / 255.0;
                let color = Rgba {
                    r: f32::from(r) / 255.0,
                    g: f32::from(g) / 255.0,
                    b: f32::from(b) / 255.0,
                    a: 1.0,
                };
                if chroma < 0.08 {
                    neutral.add(color, 0.0);
                } else {
                    let h = Hsla::from(color).h;
                    let bin = ((h * hues.len() as f32 + 0.5) as usize) % hues.len();
                    hues[bin].add(color, chroma);
                }
            }
        }
        let dominant = hues.iter().max_by_key(|bin| bin.count)?;
        if dominant.count == 0 {
            return (neutral.count > 0).then(|| Self {
                surface: neutral.color(),
                accent: None,
            });
        }
        let accent = hues
            .iter()
            .filter(|bin| bin.count * 4 >= dominant.count)
            .max_by(|a, b| a.chroma.total_cmp(&b.chroma))?;
        Some(Self {
            surface: dominant.color(),
            accent: Some(accent.color()),
        })
    }

    pub(crate) fn chrome(self, mut tokens: ThemeTokens) -> ThemeTokens {
        let surface = Hsla {
            s: self.surface.s.min(0.38),
            l: if tokens.is_dark {
                0.10 + self.surface.l * 0.12
            } else {
                0.83 + self.surface.l * 0.10
            },
            ..self.surface
        };
        let tint = |base: Hsla, amount| base.blend(surface.opacity(amount));
        let on_editor = |base: Hsla, amount| {
            let candidate = tint(base, amount);
            // The editor component still paints text with the global theme.
            if [tokens.text_primary, tokens.text_secondary]
                .into_iter()
                .all(|ink| contrast(ink, candidate) >= 4.5_f32.min(contrast(ink, base)))
            {
                candidate
            } else {
                base
            }
        };
        tokens.titlebar_bg = tint(tokens.titlebar_bg, 0.30);
        tokens.titlebar_border = tint(tokens.titlebar_border, 0.20);
        tokens.titlebar_btn_hover = tint(tokens.titlebar_btn_hover, 0.28);
        tokens.titlebar_fg = readable(tokens.titlebar_fg, tokens.titlebar_bg);

        tokens.sidebar_bg = tint(tokens.sidebar_bg, 0.36);
        tokens.sidebar_border = tint(tokens.sidebar_border, 0.20);
        tokens.sidebar_item_hover = tint(tokens.sidebar_item_hover, 0.28);
        tokens.sidebar_icon_btn_hover = tint(tokens.sidebar_icon_btn_hover, 0.28);
        tokens.sidebar_item_active = tint(tokens.sidebar_item_active, 0.28);
        tokens.sidebar_fg = readable(tokens.sidebar_fg, tokens.sidebar_bg);
        tokens.sidebar_muted = readable(tokens.sidebar_muted, tokens.sidebar_bg);
        tokens.sidebar_section_header = readable(tokens.sidebar_section_header, tokens.sidebar_bg);
        tokens.sidebar_icon = readable(tokens.sidebar_icon, tokens.sidebar_bg);
        tokens.sidebar_icon_hover = readable(tokens.sidebar_icon_hover, tokens.sidebar_item_hover);

        tokens.editor_bar_bg = on_editor(tokens.editor_bar_bg, 0.32);
        tokens.editor_bar_border = tint(tokens.editor_bar_border, 0.20);
        tokens.card_bg = on_editor(tokens.card_bg, 0.32);
        tokens.card_hover = on_editor(tokens.card_hover, 0.28);
        tokens.card_border = tint(tokens.card_border, 0.20);
        tokens.pane_header_btn_hover = tint(tokens.pane_header_btn_hover, 0.28);

        if let Some(color) = self.accent {
            let accent = Hsla {
                s: color.s.clamp(0.22, 0.55),
                l: if tokens.is_dark { 0.67 } else { 0.34 },
                ..color
            };
            tokens.ring = readable(accent, tokens.editor_bar_bg);
            tokens.primary_btn_bg = tokens.ring;
            tokens.primary_btn_fg = super::on_color(tokens.primary_btn_bg);
            tokens.primary_btn_hover = tokens
                .primary_btn_bg
                .blend(super::on_color(tokens.primary_btn_fg).opacity(0.12));
            tokens.sidebar_item_active = tokens.sidebar_bg.blend(tokens.ring.opacity(0.12));
        }
        tokens.sidebar_item_active_fg =
            readable(tokens.sidebar_item_active_fg, tokens.sidebar_item_active);
        tokens
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::PaletteScheme;
    use gpui_component::ThemeMode;

    #[test]
    fn wallpaper_colors_ignore_transparency_and_keep_chrome_readable() {
        let sample = |pixels: &[[u8; 4]]| {
            let frame =
                image::RgbaImage::from_vec(pixels.len() as u32, 1, pixels.as_flattened().to_vec())
                    .unwrap();
            WallpaperColors::sample(&RenderImage::new([image::Frame::new(frame)]))
        };
        assert!(sample(&[[0, 255, 0, 0]]).is_none());
        assert!(sample(&[[128, 128, 128, 255]]).unwrap().accent.is_none());
        let red = sample(&[[24, 36, 224, 255], [255, 0, 0, 0]]).unwrap();
        let blue = sample(&[[224, 36, 24, 255]]).unwrap();
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let base = ThemeTokens::from_mode_with_scheme(mode, PaletteScheme::Shob);
            let red = red.chrome(base);
            let blue = blue.chrome(base);
            assert_ne!(red.titlebar_bg, blue.titlebar_bg);
            assert_ne!(red.sidebar_bg, blue.sidebar_bg);
            assert_ne!(red.editor_bar_bg, blue.editor_bar_bg);
            assert_ne!(red.ring, blue.ring);
            for theme in [red, blue] {
                for (ink, background) in [
                    (theme.titlebar_fg, theme.titlebar_bg),
                    (theme.sidebar_fg, theme.sidebar_bg),
                    (theme.sidebar_muted, theme.sidebar_bg),
                    (theme.sidebar_item_active_fg, theme.sidebar_item_active),
                    (theme.text_primary, theme.editor_bar_bg),
                    (theme.primary_btn_fg, theme.primary_btn_bg),
                    (theme.primary_btn_fg, theme.primary_btn_hover),
                    (theme.ring, theme.editor_bar_bg),
                ] {
                    assert!(
                        contrast(ink, background) >= 4.5,
                        "{mode:?}: {ink:?} on {background:?}"
                    );
                }
                assert_eq!(theme.block_success, base.block_success);
                assert_eq!(theme.block_warning, base.block_warning);
                assert_eq!(theme.block_failure, base.block_failure);
            }
        }
    }
}
