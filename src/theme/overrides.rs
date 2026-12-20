use super::{AppearanceColors, PaletteScheme, ThemeColors, ThemeTokens, load_palette, parse_hex};
use gpui::{Hsla, rgba};
use gpui_component::ThemeMode;
use terminal::{ColorPalette, ColorPaletteBuilder, hsla_to_rgb};

fn packed(color: Hsla) -> u32 {
    let rgb = hsla_to_rgb(color);
    u32::from_be_bytes([rgb.r, rgb.g, rgb.b, (color.a * 255.).round() as u8])
}

fn hex(color: Hsla) -> String {
    format!("#{:08x}", packed(color))
}

// Settings used to contain a snapshot of every leaf. An untouched snapshot is
// not an override. A six-digit value can explicitly pin even the original RGB.
fn custom(value: &str, original: Hsla) -> Option<Hsla> {
    let color = parse_hex(value)?;
    (value.len() != 9 || color != packed(original)).then(|| rgba(color).into())
}

fn hover(color: Hsla) -> Hsla {
    color.blend(on_color(color).opacity(0.08))
}

pub(crate) fn luminance(color: Hsla) -> f32 {
    let rgb: gpui::Rgba = color.into();
    let linear = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(rgb.r) + 0.7152 * linear(rgb.g) + 0.0722 * linear(rgb.b)
}

pub(crate) fn on_color(color: Hsla) -> Hsla {
    if luminance(color) > 0.179 {
        gpui::black()
    } else {
        gpui::white()
    }
}

pub(super) fn contrast(ink: Hsla, background: Hsla) -> f32 {
    let a = luminance(background.blend(ink));
    let b = luminance(background);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

pub(crate) fn readable(ink: Hsla, background: Hsla) -> Hsla {
    if contrast(ink, background) >= 4.5 {
        return ink;
    }
    let start = background.blend(ink);
    let end = on_color(background);
    let (mut low, mut high) = (0., 1.);
    for _ in 0..8 {
        let mid = (low + high) * 0.5;
        if contrast(start.blend(end.opacity(mid)), background) < 4.55 {
            low = mid;
        } else {
            high = mid;
        }
    }
    start.blend(end.opacity(high))
}

fn prompt_surface(panel: Hsla, accent: Hsla) -> Hsla {
    panel.blend(accent.opacity(0.13))
}

impl ThemeTokens {
    pub(super) fn finish_palette(&mut self, scheme: PaletteScheme) {
        // Keep the source hue, even for schemes that use one color for every surface.
        if contrast(self.card_bg, self.pane_bg) < 1.045 {
            self.card_bg = self.pane_bg.blend(self.text_primary.opacity(0.055));
            self.card_hover = self.card_bg.blend(self.text_primary.opacity(0.075));
        }
        self.editor_bar_bg = self.card_bg;
        self.editor_bar_border = self.card_border;
        self.chat_user_bg = prompt_surface(self.card_bg, self.primary_btn_bg);
        self.sidebar_item_active = self.sidebar_bg.blend(self.primary_btn_bg.opacity(0.14));
        super::imported::apply_layers(scheme, self);
        self.model_picker_bg = self.card_bg;
        self.chat_user_fg = readable(self.text_primary, self.chat_user_bg);
        self.sidebar_item_active_fg = readable(self.sidebar_fg, self.sidebar_item_active);
        self.sidebar_item_hover = self.sidebar_bg.blend(self.sidebar_fg.opacity(0.07));
        self.pane_border = self.border_subtle;
        self.pane_border_focused = self.pane_bg.blend(self.ring.opacity(0.42));
        self.pane_header_btn_hover = self.card_hover;
        self.titlebar_btn_hover = self.card_hover;
        self.pill_active_bg = self.primary_btn_bg;
        self.primary_btn_fg = readable(self.primary_btn_fg, self.primary_btn_bg);
        self.pill_active_fg = self.primary_btn_fg;

        // Use the least contrasting surface shared by body text and metadata.
        let worst = |a: Hsla, b: Hsla| {
            if (luminance(a) > luminance(b)) == self.is_dark {
                a
            } else {
                b
            }
        };
        let panel = [
            self.pane_bg,
            self.card_bg,
            self.card_hover,
            self.window_bg,
            self.chat_user_bg,
        ]
        .into_iter()
        .reduce(worst)
        .unwrap();
        let sidebar = worst(self.sidebar_bg, self.sidebar_item_active);
        self.text_muted = readable(self.text_muted, panel);
        self.text_secondary = readable(self.text_secondary, panel);
        self.sidebar_muted = readable(self.sidebar_muted, sidebar);
        self.sidebar_section_header = readable(self.sidebar_section_header, self.sidebar_bg);
        self.sidebar_icon = self.sidebar_muted;
        self.sidebar_icon_hover = self.sidebar_fg;
        self.pane_header_fg = readable(self.pane_header_fg, self.pane_header_bg);
        self.pane_header_icon = self.pane_header_fg;
        self.pane_header_icon_hover = self.text_primary;
        self.titlebar_fg = readable(self.titlebar_fg, self.titlebar_bg);
        self.pill_inactive_fg = readable(self.pill_inactive_fg, self.pill_inactive_bg);
        self.ring = readable(self.ring, panel);
        self.model_picker_accent = self.ring;
        self.block_success = readable(self.block_success, panel);
        self.block_failure = readable(self.block_failure, panel);
        self.block_warning = readable(self.block_warning, panel);
        self.primary_btn_pressed = self.primary_btn_hover;
        self.secondary_btn_pressed = self.secondary_btn_hover;
        self.link = self.ring;
        self.link_hover = self.link;
        self.link_pressed = self.link;
        self.selection = selection_fill(self.ring);
        self.scrollbar_thumb = scrollbar_thumb(self.text_primary);
        self.scrollbar_thumb_hover = scrollbar_thumb_hover(self.text_primary);
        self.terminal_scrollbar = self.text_secondary;
        self.control_thumb = on_color(self.card_bg.blend(self.ring));
        self.switch_thumb_off = readable(
            self.text_secondary,
            self.card_bg.blend(self.secondary_btn_bg),
        );
    }
}

// One table for settings export and resolution. Parents precede their children;
// only a changed parent replaces a scheme's own shade.
macro_rules! ui_fields {
    ($($field:ident: $key:literal $(| $role:literal)? $(<- $parent:ident $(=> $derive:ident)?)?;)+) => {
        impl AppearanceColors {
            fn is_ui_key(key: &str) -> bool {
                matches!(key, $($key | stringify!($field) $(| $role)? )|+)
                    || matches!(key, "model_picker.bg" | "model_picker_bg" | "model_picker.accent" | "model_picker_accent")
            }

            fn export_ui(&mut self, tokens: &ThemeTokens) {
                $(self.style.insert($key.into(), hex(tokens.$field));)+
            }

            pub(super) fn remove_obsolete_defaults(&mut self, old: &ThemeTokens, new: &ThemeTokens) {
                $(if old.$field != new.$field && self.style.get($key).is_some_and(|value|
                    value.len() == 9 && parse_hex(value) == Some(packed(old.$field))
                ) {
                    self.style.remove($key);
                })+
            }

            fn apply(&self, base: &ThemeTokens) -> ThemeTokens {
                let mut t = *base;
                $(
                    $(if t.$parent != base.$parent {
                        t.$field = $( $derive )? (t.$parent);
                    })?
                    if let Some(value) = self.color($key, stringify!($field), base.$field)
                        $(.or_else(|| self.color($role, $role, base.$field)))?
                    {
                        t.$field = value;
                    }
                )+
                t
            }
        }
    };
}

ui_fields! {
    window_bg: "window.bg" | "background";
    text_primary: "text.primary" | "text";
    text_secondary: "text.secondary" | "muted";
    text_muted: "text.muted" <- text_secondary;
    border: "border";
    border_subtle: "border.subtle" <- border;
    primary_btn_bg: "primary.btn.bg" | "primary";
    primary_btn_fg: "primary.btn.fg" <- primary_btn_bg => on_color;
    primary_btn_hover: "primary.btn.hover" <- primary_btn_bg => hover;
    ring: "ring" <- primary_btn_bg;
    card_bg: "card.bg" | "surface" <- window_bg;
    card_border: "card.border" <- border;
    card_hover: "card.hover" <- card_bg => hover;
    secondary_btn_bg: "secondary.btn.bg" | "secondary" <- card_hover;
    secondary_btn_hover: "secondary.btn.hover" <- secondary_btn_bg => hover;
    secondary_btn_fg: "secondary.btn.fg" <- text_primary;
    pill_active_bg: "pill.active.bg" <- primary_btn_bg;
    pill_active_fg: "pill.active.fg" <- primary_btn_fg;
    pill_inactive_bg: "pill.inactive.bg" <- secondary_btn_bg;
    pill_inactive_fg: "pill.inactive.fg" <- text_secondary;
    titlebar_bg: "titlebar.bg" <- window_bg;
    titlebar_border: "titlebar.border" <- border_subtle;
    titlebar_fg: "titlebar.fg" <- text_secondary;
    titlebar_btn_hover: "titlebar.btn.hover" <- card_hover;
    sidebar_bg: "sidebar.bg" <- window_bg;
    sidebar_bg_start: "sidebar.bg.start" <- sidebar_bg;
    sidebar_bg_end: "sidebar.bg.end" <- sidebar_bg;
    sidebar_border: "sidebar.border" <- border_subtle;
    sidebar_fg: "sidebar.fg" <- text_primary;
    sidebar_muted: "sidebar.muted" <- text_muted;
    sidebar_item_hover: "sidebar.item.hover" <- card_hover;
    sidebar_item_active: "sidebar.item.active" <- primary_btn_bg => selection;
    sidebar_item_active_fg: "sidebar.item.active.fg" <- sidebar_fg;
    sidebar_section_header: "sidebar.section.header" <- sidebar_muted;
    sidebar_icon_btn_hover: "sidebar.icon.btn.hover" <- sidebar_item_hover;
    sidebar_icon: "sidebar.icon" <- sidebar_muted;
    sidebar_icon_hover: "sidebar.icon.hover" <- sidebar_fg;
    sidebar_footer_bg: "sidebar.footer.bg" <- sidebar_bg;
    sidebar_footer_border: "sidebar.footer.border" <- sidebar_border;
    pane_bg: "pane.bg" <- window_bg;
    pane_border: "pane.border" <- border;
    pane_border_focused: "pane.border.focused" <- ring;
    pane_header_bg: "pane.header.bg" <- pane_bg;
    pane_header_fg: "pane.header.fg" <- text_secondary;
    pane_header_btn_hover: "pane.header.btn.hover" <- card_hover;
    pane_header_icon: "pane.header.icon" <- text_muted;
    pane_header_icon_hover: "pane.header.icon.hover" <- text_primary;
    block_bg: "block.bg" <- card_bg;
    block_bg_hover: "block.bg.hover" <- card_hover;
    block_border: "block.border" <- border;
    block_border_selected: "block.border.selected" <- ring;
    block_success: "block.success" | "success";
    block_failure: "block.failure" | "danger";
    block_warning: "block.warning" | "warning";
    block_separator: "block.separator" <- border_subtle;
    block_status_bg: "block.status.bg" <- secondary_btn_bg;
    editor_bar_bg: "editor.bar.bg" <- card_bg;
    editor_bar_border: "editor.bar.border" <- card_border;
    chat_user_bg: "chat.user.bg";
    chat_user_fg: "chat.user.fg" <- text_primary;
    chat_user_border: "chat.user.border" <- card_border;
    shadow: "shadow";
    scrim: "scrim";
    on_scrim: "on.scrim" <- scrim => on_color;
    control_thumb: "control.thumb" <- ring => on_color;
    overlay: "overlay" <- scrim => overlay;
    chart_accent: "chart.accent";
    chart_contrast: "chart.contrast";
    welcome_rim: "welcome.rim" <- primary_btn_bg;
    welcome_mid: "welcome.mid" <- ring;
    welcome_depth: "welcome.depth" <- pane_bg;
    welcome_base: "welcome.base" <- window_bg;
    welcome_glow: "welcome.glow" <- text_primary;
    welcome_ink: "welcome.ink" <- text_secondary;
    primary_btn_pressed: "primary.btn.pressed" <- primary_btn_hover;
    secondary_btn_pressed: "secondary.btn.pressed" <- secondary_btn_hover;
    link: "link" <- ring;
    link_hover: "link.hover" <- link;
    link_pressed: "link.pressed" <- link;
    selection: "selection" <- ring => selection_fill;
    scrollbar_track: "scrollbar.track";
    scrollbar_thumb: "scrollbar.thumb" <- text_primary => scrollbar_thumb;
    scrollbar_thumb_hover: "scrollbar.thumb.hover" <- text_primary => scrollbar_thumb_hover;
    terminal_scrollbar: "terminal.scrollbar" <- text_secondary;
    switch_thumb_off: "switch.thumb.off" <- control_thumb;
}

fn selection_fill(color: Hsla) -> Hsla {
    color.opacity(0.25)
}

fn scrollbar_thumb(color: Hsla) -> Hsla {
    color.opacity(0.14)
}

fn scrollbar_thumb_hover(color: Hsla) -> Hsla {
    color.opacity(0.38)
}

fn selection(primary: Hsla) -> Hsla {
    primary.opacity(0.16)
}

fn overlay(scrim: Hsla) -> Hsla {
    scrim.opacity(0.32)
}

pub(super) const ANSI: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "bright_black",
    "bright_red",
    "bright_green",
    "bright_yellow",
    "bright_blue",
    "bright_magenta",
    "bright_cyan",
    "bright_white",
];

impl AppearanceColors {
    pub(super) fn migrate_github_terminal(&mut self, dark: bool) {
        // Older generated GitHub settings used the terminal crate's fallback ANSI colors.
        if self
            .style
            .keys()
            .filter(|key| key.starts_with("terminal.ansi."))
            .count()
            < ANSI.len()
        {
            return;
        }
        let (background, cursor) = if dark {
            ("#010409ff", "#4493f8ff")
        } else {
            ("#ffffffff", "#0969daff")
        };
        let old = ColorPalette::default();
        self.style.retain(|key, value| match key.as_str() {
            "terminal.background" => value != background,
            "terminal.cursor" => value != cursor,
            _ => {
                let Some(name) = key.strip_prefix("terminal.ansi.") else {
                    return true;
                };
                let Some(i) = ANSI.iter().position(|&k| k == name) else {
                    return true;
                };
                *value != hex(old.ansi_colors()[i])
            }
        });
    }

    pub(super) fn generated(tokens: &ThemeTokens, palette: &ColorPalette) -> Self {
        let mut colors = Self::default();
        colors.export_ui(tokens);
        for (key, color) in [
            ("terminal.background", palette.background()),
            ("terminal.foreground", palette.foreground()),
            ("terminal.cursor", palette.cursor()),
        ] {
            colors.style.insert(key.into(), hex(color));
        }
        for (key, &color) in ANSI.iter().zip(palette.ansi_colors()) {
            colors
                .style
                .insert(format!("terminal.ansi.{key}"), hex(color));
        }
        colors
    }

    fn color(&self, key: &str, legacy: &str, original: Hsla) -> Option<Hsla> {
        self.style
            .get(key)
            .and_then(|v| custom(v, original))
            .or_else(|| self.style.get(legacy).and_then(|v| custom(v, original)))
            .or_else(|| {
                self.ui
                    .get(key)
                    .or_else(|| self.ui.get(legacy))
                    .and_then(|v| parse_hex(v))
                    .map(|v| rgba(v).into())
            })
    }

    fn tokens(&self, base: &ThemeTokens) -> ThemeTokens {
        let mut t = self.apply(base);
        if self
            .color("chat.user.bg", "chat_user_bg", base.chat_user_bg)
            .is_none()
        {
            if self
                .color(
                    "secondary.btn.bg",
                    "secondary_btn_bg",
                    base.secondary_btn_bg,
                )
                .or_else(|| self.color("secondary", "secondary", base.secondary_btn_bg))
                .is_some()
            {
                t.chat_user_bg = t.secondary_btn_bg;
            } else if t.primary_btn_bg != base.primary_btn_bg || t.card_bg != base.card_bg {
                t.chat_user_bg = prompt_surface(t.card_bg, t.primary_btn_bg);
            }
        }
        if t.chat_user_bg != base.chat_user_bg
            && self
                .color("chat.user.fg", "chat_user_fg", base.chat_user_fg)
                .is_none()
        {
            t.chat_user_fg = readable(t.chat_user_fg, t.pane_bg.blend(t.chat_user_bg));
        }
        if t.sidebar_item_active != base.sidebar_item_active
            && self
                .color(
                    "sidebar.item.active.fg",
                    "sidebar_item_active_fg",
                    base.sidebar_item_active_fg,
                )
                .is_none()
        {
            t.sidebar_item_active_fg = readable(
                t.sidebar_item_active_fg,
                t.sidebar_bg.blend(t.sidebar_item_active),
            );
        }
        if t.pane_bg != base.pane_bg
            && self
                .color("text.primary", "text_primary", base.text_primary)
                .is_none()
            && self.color("text", "text", base.text_primary).is_none()
        {
            t.text_primary = readable(t.text_primary, base.pane_bg.blend(t.pane_bg));
        }
        if (t.secondary_btn_bg != base.secondary_btn_bg
            || t.card_bg != base.card_bg
            || t.control_thumb != base.control_thumb)
            && self
                .color(
                    "switch.thumb.off",
                    "switch_thumb_off",
                    base.switch_thumb_off,
                )
                .is_none()
            && contrast(t.switch_thumb_off, t.card_bg.blend(t.secondary_btn_bg)) < 3.0
        {
            t.switch_thumb_off = on_color(t.card_bg.blend(t.secondary_btn_bg));
        }
        t.model_picker_bg = self
            .color("model_picker.bg", "model_picker_bg", base.model_picker_bg)
            .unwrap_or(t.card_bg);
        t.model_picker_accent = self
            .color(
                "model_picker.accent",
                "model_picker_accent",
                base.model_picker_accent,
            )
            .unwrap_or(t.ring);
        t
    }

    fn terminal_palette(
        &self,
        palette: ColorPalette,
        base: &ThemeTokens,
        t: &ThemeTokens,
    ) -> ColorPalette {
        let mut bg = palette.background();
        let mut fg = palette.foreground();
        let mut cursor = palette.cursor();
        let mut ansi = *palette.ansi_colors();
        for (slot, color, original) in [
            (&mut bg, t.pane_bg, base.pane_bg),
            (&mut fg, t.text_primary, base.text_primary),
            (&mut cursor, t.primary_btn_bg, base.primary_btn_bg),
        ] {
            if color != original {
                *slot = slot.blend(color);
            }
        }
        let legacy = self
            .terminal
            .iter()
            .map(|(key, value)| (key.as_str(), value, false));
        let style = self
            .style
            .iter()
            .filter_map(|(key, value)| Some((key.strip_prefix("terminal.")?, value, true)));
        for (key, value, generated) in legacy.chain(style) {
            let (slot, original) = match key {
                "background" => (&mut bg, palette.background()),
                "foreground" => (&mut fg, palette.foreground()),
                "cursor" => (&mut cursor, palette.cursor()),
                name => {
                    let name = name.strip_prefix("ansi.").unwrap_or(name);
                    let Some(i) = ANSI.iter().position(|&k| k == name) else {
                        continue;
                    };
                    (&mut ansi[i], palette.ansi_colors()[i])
                }
            };
            let Some(color) = parse_hex(value).filter(|c| c & 0xff == 0xff) else {
                eprintln!("invalid terminal theme color {key}: {value} (must be opaque)");
                continue;
            };
            if !generated || value.len() != 9 || color != packed(original) {
                *slot = rgba(color).into();
            }
        }
        if bg == palette.background()
            && fg == palette.foreground()
            && cursor == palette.cursor()
            && ansi == *palette.ansi_colors()
        {
            return palette;
        }
        let [bg, fg, cursor] = [bg, fg, cursor].map(hsla_to_rgb);
        let ansi_changed = ansi != *palette.ansi_colors();
        let builder = ColorPaletteBuilder::from_palette(palette)
            .background(bg.r, bg.g, bg.b)
            .foreground(fg.r, fg.g, fg.b)
            .cursor(cursor.r, cursor.g, cursor.b);
        if ansi_changed {
            builder
                .ansi(ansi.map(|c| {
                    let rgb = hsla_to_rgb(c);
                    (rgb.r, rgb.g, rgb.b)
                }))
                .build()
        } else {
            builder.build()
        }
    }
}

impl ThemeColors {
    pub fn validate_overrides(&self) -> Result<(), String> {
        let mut invalid = Vec::new();
        let terminal_key = |key: &str| {
            matches!(key, "background" | "foreground" | "cursor")
                || ANSI.contains(&key.strip_prefix("ansi.").unwrap_or(key))
        };
        for (mode, appearance) in [("light", &self.light), ("dark", &self.dark)] {
            for (section, entries) in [
                ("style", &appearance.style),
                ("ui", &appearance.ui),
                ("terminal", &appearance.terminal),
            ] {
                for (key, value) in entries {
                    let terminal = match section {
                        "terminal" => terminal_key(key),
                        "style" => key.strip_prefix("terminal.").is_some_and(terminal_key),
                        _ => false,
                    };
                    let ui = section != "terminal" && AppearanceColors::is_ui_key(key);
                    if !terminal && !ui {
                        continue;
                    }
                    if !parse_hex(value).is_some_and(|color| !terminal || color & 0xff == 0xff) {
                        let format = if terminal {
                            "#RRGGBB or #RRGGBBFF"
                        } else {
                            "#RRGGBB or #RRGGBBAA"
                        };
                        invalid.push(format!("{mode}.{section}.{key} must be {format}"));
                    }
                }
            }
        }
        if invalid.is_empty() {
            Ok(())
        } else {
            Err(invalid.join("\n"))
        }
    }

    fn appearance(&self, mode: ThemeMode) -> &AppearanceColors {
        if mode.is_dark() {
            &self.dark
        } else {
            &self.light
        }
    }

    pub fn tokens(&self, mode: ThemeMode, scheme: PaletteScheme) -> ThemeTokens {
        self.appearance(mode)
            .tokens(&ThemeTokens::from_mode_with_scheme(mode, scheme))
    }

    pub fn resolve(&self, mode: ThemeMode, scheme: PaletteScheme) -> (ThemeTokens, ColorPalette) {
        let appearance = self.appearance(mode);
        let base = ThemeTokens::from_mode_with_scheme(mode, scheme);
        let tokens = appearance.tokens(&base);
        let mut palette =
            appearance.terminal_palette(load_palette(scheme, mode.is_dark()), &base, &tokens);
        if scheme == PaletteScheme::MidnightGarden
            && mode.is_dark()
            && tokens.card_hover != base.card_hover
        {
            let panel = hsla_to_rgb(palette.background().blend(tokens.card_hover));
            palette = ColorPaletteBuilder::from_palette(palette)
                .background_override((0x0f, 0x12, 0x16), (panel.r, panel.g, panel.b))
                .build();
        }
        (tokens, palette)
    }
}
