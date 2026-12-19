use gpui::{App, Hsla, Window, rgba};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use terminal::ColorPalette;

pub fn active_tokens(cx: &App) -> &ThemeTokens {
    gpui_component::Theme::global(cx)
        .application_data::<ThemeTokens>()
        .expect("Shob theme is installed before rendering")
}

mod components;
pub(crate) use components::apply_component_theme;
mod overrides;
pub(crate) use overrides::{luminance, on_color, readable};

pub use imported::PaletteScheme;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    #[allow(dead_code)]
    pub fn description(&self) -> &'static str {
        match self {
            Self::System => "Automatically match system appearance",
            Self::Light => "Clean, crisp light theme",
            Self::Dark => "Sleek high-contrast dark theme",
        }
    }

    pub fn resolve_mode(&self, appearance: gpui::WindowAppearance) -> gpui_component::ThemeMode {
        match self {
            Self::System => appearance.into(),
            Self::Light => gpui_component::ThemeMode::Light,
            Self::Dark => gpui_component::ThemeMode::Dark,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(dead_code)]
pub struct ThemeTokens {
    pub is_dark: bool,

    pub window_bg: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub border: Hsla,
    pub border_subtle: Hsla,
    pub shadow: Hsla,
    pub scrim: Hsla,
    pub on_scrim: Hsla,
    pub control_thumb: Hsla,
    pub overlay: Hsla,
    pub chart_accent: Hsla,
    pub chart_contrast: Hsla,
    pub welcome_rim: Hsla,
    pub welcome_mid: Hsla,
    pub welcome_depth: Hsla,
    pub welcome_base: Hsla,
    pub welcome_glow: Hsla,
    pub welcome_ink: Hsla,
    pub primary_btn_pressed: Hsla,
    pub secondary_btn_pressed: Hsla,
    pub link: Hsla,
    pub link_hover: Hsla,
    pub link_pressed: Hsla,
    pub selection: Hsla,
    pub scrollbar_track: Hsla,
    pub scrollbar_thumb: Hsla,
    pub scrollbar_thumb_hover: Hsla,
    pub terminal_scrollbar: Hsla,
    pub switch_thumb_off: Hsla,

    pub titlebar_bg: Hsla,
    pub titlebar_border: Hsla,
    pub titlebar_fg: Hsla,
    pub titlebar_btn_hover: Hsla,

    pub sidebar_bg: Hsla,
    pub sidebar_bg_start: Hsla,
    pub sidebar_bg_end: Hsla,
    pub sidebar_border: Hsla,
    pub sidebar_fg: Hsla,
    pub sidebar_muted: Hsla,
    pub sidebar_item_hover: Hsla,
    pub sidebar_item_active: Hsla,
    pub sidebar_item_active_fg: Hsla,
    pub sidebar_section_header: Hsla,
    pub sidebar_icon_btn_hover: Hsla,
    pub sidebar_icon: Hsla,
    pub sidebar_icon_hover: Hsla,
    pub sidebar_footer_bg: Hsla,
    pub sidebar_footer_border: Hsla,

    pub pane_bg: Hsla,
    pub pane_border: Hsla,
    pub pane_border_focused: Hsla,
    pub pane_header_bg: Hsla,
    pub pane_header_fg: Hsla,
    pub pane_header_btn_hover: Hsla,
    pub pane_header_icon: Hsla,
    pub pane_header_icon_hover: Hsla,

    pub primary_btn_bg: Hsla,
    pub primary_btn_hover: Hsla,
    pub primary_btn_fg: Hsla,
    pub secondary_btn_bg: Hsla,
    pub secondary_btn_hover: Hsla,
    pub secondary_btn_fg: Hsla,

    pub card_bg: Hsla,
    pub card_border: Hsla,
    pub card_hover: Hsla,
    pub model_picker_bg: Hsla,
    pub model_picker_accent: Hsla,
    pub pill_active_bg: Hsla,
    pub pill_active_fg: Hsla,
    pub pill_inactive_bg: Hsla,
    pub pill_inactive_fg: Hsla,
    pub ring: Hsla,

    pub block_bg: Hsla,
    pub block_bg_hover: Hsla,
    pub block_border: Hsla,
    pub block_border_selected: Hsla,
    pub block_success: Hsla,
    pub block_failure: Hsla,
    pub block_warning: Hsla,
    pub block_separator: Hsla,
    pub block_status_bg: Hsla,
    pub editor_bar_bg: Hsla,
    pub editor_bar_border: Hsla,

    pub chat_user_bg: Hsla,
    pub chat_user_fg: Hsla,
    pub chat_user_border: Hsla,
}

/// Per-appearance overrides. Colors use #RRGGBB or #RRGGBBAA.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeColors {
    pub light: AppearanceColors,
    pub dark: AppearanceColors,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceColors {
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub ui: std::collections::BTreeMap<String, String>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub terminal: std::collections::BTreeMap<String, String>,
    pub style: std::collections::BTreeMap<String, String>,
}

impl ThemeColors {
    /// An editable copy of the selected built-in palette.
    pub fn complete_defaults(scheme: PaletteScheme) -> Self {
        fn appearance(dark: bool, scheme: PaletteScheme) -> AppearanceColors {
            let mode = if dark {
                gpui_component::ThemeMode::Dark
            } else {
                gpui_component::ThemeMode::Light
            };
            let tokens = ThemeTokens::from_mode_with_scheme(mode, scheme);
            let palette = load_palette(scheme, dark);
            AppearanceColors::generated(&tokens, &palette)
        }
        Self {
            light: appearance(false, scheme),
            dark: appearance(true, scheme),
        }
    }

    /// Update untouched generated defaults while keeping custom colors.
    pub fn change_scheme(&mut self, old: PaletteScheme, new: PaletteScheme) {
        if self.dark.style.is_empty() && self.light.style.is_empty() {
            return;
        }
        let before = Self::complete_defaults(old);
        let after = Self::complete_defaults(new);
        for (current, previous, next) in [
            (&mut self.light, before.light, after.light),
            (&mut self.dark, before.dark, after.dark),
        ] {
            for (key, value) in &mut current.style {
                if previous.style.get(key) == Some(value)
                    && let Some(replacement) = next.style.get(key)
                {
                    *value = replacement.clone();
                }
            }
        }
    }

    pub(crate) fn migrate_generated_colors(&mut self, scheme: PaletteScheme) {
        if scheme == PaletteScheme::Github {
            self.dark.migrate_github_terminal(true);
            self.light.migrate_github_terminal(false);
        }
        if scheme == PaletteScheme::Shob {
            for (appearance, old) in [
                (&mut self.dark, ["#141414ff", "#173e76ff"]),
                (&mut self.light, ["#efefefff", "#e6f1ffff"]),
            ] {
                if appearance
                    .style
                    .get("chat.user.bg")
                    .is_some_and(|v| old.contains(&v.as_str()))
                {
                    appearance.style.remove("chat.user.bg");
                }
            }
            // Upgrade old generated light defaults without replacing other overrides.
            if self
                .light
                .style
                .get("ring")
                .is_some_and(|v| v == "#00c2ffff")
            {
                self.light.style.remove("ring");
            }
            for (key, old, new) in [
                ("primary.btn.fg", "#ffffffff", "#111111ff"),
                ("pill.active.fg", "#ffffffff", "#111111ff"),
                ("block.success", "#10a778ff", "#157050ff"),
            ] {
                if let Some(value) = self.light.style.get_mut(key)
                    && value == old
                {
                    *value = new.into();
                }
            }
        }

        for (mode, appearance) in [
            (gpui_component::ThemeMode::Dark, &mut self.dark),
            (gpui_component::ThemeMode::Light, &mut self.light),
        ] {
            if !appearance.style.is_empty() {
                appearance.remove_obsolete_defaults(
                    &ThemeTokens::palette_source(mode, scheme),
                    &ThemeTokens::from_mode_with_scheme(mode, scheme),
                );
            }
        }

        // Older settings files saved picker defaults as overrides, masking their theme colors.
        let dark_defaults = if scheme == PaletteScheme::MidnightGarden {
            [["#061b3cff", "#39a8f5ff"]; 2]
        } else {
            [["#181818ff", "#3b6ef5ff"], ["#0e0f20ff", "#aaa3ffff"]]
        };
        for (appearance, defaults) in [
            (&mut self.dark, dark_defaults),
            (&mut self.light, [["#ffffffff", "#2857d5ff"]; 2]),
        ] {
            for (index, key) in ["model_picker.bg", "model_picker.accent"]
                .into_iter()
                .enumerate()
            {
                if appearance
                    .style
                    .get(key)
                    .is_some_and(|value| defaults.iter().any(|pair| value == pair[index]))
                {
                    appearance.style.remove(key);
                }
            }
        }
    }
}

// The reasoning control is a fixed dark surface, including in light palettes.
pub(crate) mod reasoning {
    use gpui::{Hsla, rgb};

    pub fn surface() -> Hsla {
        rgb(0x2d2d2d).into()
    }
    pub fn track() -> Hsla {
        rgb(0x434343).into()
    }
    pub fn pill() -> Hsla {
        rgb(0x464646).into()
    }
    pub fn accent() -> Hsla {
        rgb(0x0285ff).into()
    }
    pub fn label() -> Hsla {
        rgb(0x99ceff).into()
    }
    pub fn secondary() -> Hsla {
        rgb(0xb6b6b6).into()
    }
    pub fn muted() -> Hsla {
        rgb(0xa1a1a1).into()
    }
}

impl ThemeTokens {
    pub fn chat(&self) -> crate::agent_appearance::ChatAppearance {
        crate::agent_appearance::ChatAppearance::from_theme(self)
    }

    pub fn from_mode_with_scheme(mode: gpui_component::ThemeMode, scheme: PaletteScheme) -> Self {
        // Settings previews request every swatch during paint. Resolve contrast once per variant.
        use std::sync::OnceLock;
        const COUNT: usize = PaletteScheme::ALL.len();
        static PALETTES: [[OnceLock<ThemeTokens>; COUNT]; 2] =
            [const { [const { OnceLock::new() }; COUNT] }; 2];
        *PALETTES[usize::from(mode.is_dark())][scheme as usize].get_or_init(|| {
            let mut tokens = Self::palette_source(mode, scheme);
            tokens.finish_palette(scheme);
            tokens
        })
    }

    fn palette_source(mode: gpui_component::ThemeMode, scheme: PaletteScheme) -> Self {
        let mut tokens = if mode.is_dark() {
            Self::dark()
        } else {
            Self::light()
        };
        match scheme {
            PaletteScheme::Shob => tokens.apply_warp(mode.is_dark()),
            PaletteScheme::MidnightGarden if mode.is_dark() => tokens.apply_midnight_garden(),
            _ => {
                if let Some(palette) = imported::lookup(scheme, mode.is_dark()) {
                    palette.apply(&mut tokens);
                }
            }
        }
        tokens.model_picker_bg = if scheme == PaletteScheme::Shob && mode.is_dark() {
            rgba(0x1d1d1dff).into()
        } else {
            tokens.card_bg
        };
        tokens.model_picker_accent = tokens.ring;
        tokens
    }

    fn apply_midnight_garden(&mut self) {
        self.window_bg = rgba(0x001536ff).into();
        self.pane_bg = rgba(0x001536ff).into();
        self.titlebar_bg = rgba(0x00112dff).into();
        self.titlebar_border = rgba(0x102a4cff).into();
        self.titlebar_fg = rgba(0xdce9ffff).into();
        self.titlebar_btn_hover = rgba(0x142d50ff).into();
        self.sidebar_bg = rgba(0x001028ff).into();
        self.sidebar_bg_start = self.sidebar_bg;
        self.sidebar_bg_end = self.sidebar_bg;
        self.sidebar_footer_bg = self.sidebar_bg;
        self.sidebar_border = rgba(0x102746ff).into();
        self.sidebar_footer_border = self.sidebar_border;
        self.sidebar_fg = rgba(0xeaf3ffff).into();
        self.sidebar_muted = rgba(0x829bbcff).into();
        self.sidebar_section_header = self.sidebar_muted;
        self.sidebar_icon = self.sidebar_muted;
        self.sidebar_item_hover = rgba(0x10284bff).into();
        self.sidebar_item_active = rgba(0x142e55ff).into();
        self.sidebar_item_active_fg = self.sidebar_fg;
        self.text_primary = rgba(0xeaf3ffff).into();
        self.text_secondary = rgba(0xa5bad7ff).into();
        self.text_muted = rgba(0x829bbcff).into();
        self.border = rgba(0x234878ff).into();
        self.border_subtle = rgba(0x102c50ff).into();
        self.pane_border = self.border_subtle;
        self.pane_header_bg = self.pane_bg;
        self.card_bg = rgba(0x061b3cff).into();
        self.card_hover = rgba(0x0a2147ff).into();
        self.card_border = rgba(0x244d80ff).into();
        self.pill_inactive_bg = rgba(0x0a2147ff).into();
        self.pill_inactive_fg = self.text_secondary;
        self.primary_btn_bg = rgba(0x1376daff).into();
        self.primary_btn_hover = rgba(0x299af0ff).into();
        self.primary_btn_fg = self.text_primary;
        self.ring = rgba(0x39a8f5ff).into();
        self.block_bg = self.pane_bg;
        self.block_bg_hover = self.card_hover;
        self.block_border = self.border_subtle;
        self.block_separator = self.border_subtle;
        self.block_border_selected = self.ring;
        self.editor_bar_bg = self.card_bg;
        self.editor_bar_border = self.card_border;
        self.chat_user_bg = self.card_hover;
        self.chat_user_fg = self.text_primary;
        self.chat_user_border = self.card_border;
    }

    /// Override surfaces, accents and block chrome with Warp's default theme.
    ///
    /// Colors come from Warp's `default_themes.rs` (background `#050505`,
    /// foreground `#FFFFFF`, accent `#19AAD8`) and its derived UI colors
    /// (`warp_core::ui::theme::color`): surfaces are the background blended
    /// with low-opacity foreground, outlines are foreground at ~4% alpha, and
    /// block selection is the accent at ~10% alpha.
    fn apply_warp(&mut self, dark: bool) {
        if dark {
            let bg = rgba(0x050505ff);
            let fg = rgba(0xffffffff);
            let accent = rgba(0x19aad8ff);
            // neutral_1 / neutral_2: background blended with foreground at
            // ~2% / ~4% alpha (Warp `internal_colors::neutral_1/2`).
            let surface_1 = rgba(0x0a0a0aff);
            let surface_2 = rgba(0x0f0f0fff);
            let surface_3 = rgba(0x141414ff);
            // outline: foreground at ~4% alpha (Warp `fg_overlay_2`).
            let outline = rgba(0xffffff1a);
            let text_sub = rgba(0xffffffb3);
            let text_disabled = rgba(0xffffff66);

            self.window_bg = bg.into();
            self.text_primary = fg.into();
            self.text_secondary = text_sub.into();
            self.text_muted = text_disabled.into();
            self.border = outline.into();
            self.border_subtle = rgba(0xffffff0d).into();

            self.titlebar_bg = bg.into();
            self.titlebar_border = rgba(0xffffff0d).into();
            self.titlebar_fg = text_sub.into();
            self.titlebar_btn_hover = surface_2.into();

            self.sidebar_bg = bg.into();
            self.sidebar_bg_start = bg.into();
            self.sidebar_bg_end = bg.into();
            self.sidebar_border = rgba(0xffffff0d).into();
            self.sidebar_fg = fg.into();
            self.sidebar_muted = text_disabled.into();
            self.sidebar_item_hover = rgba(0xffffff0d).into();
            self.sidebar_item_active = rgba(0xffffff1a).into();
            self.sidebar_item_active_fg = fg.into();
            self.sidebar_section_header = text_disabled.into();
            self.sidebar_icon_btn_hover = rgba(0xffffff1a).into();
            self.sidebar_icon = text_disabled.into();
            self.sidebar_icon_hover = fg.into();
            self.sidebar_footer_bg = bg.into();
            self.sidebar_footer_border = rgba(0xffffff0d).into();

            self.pane_bg = bg.into();
            self.pane_header_bg = bg.into();
            self.pane_header_fg = text_disabled.into();
            self.pane_header_btn_hover = surface_2.into();
            self.pane_header_icon = text_disabled.into();
            self.pane_header_icon_hover = fg.into();

            self.primary_btn_bg = accent.into();
            self.primary_btn_hover = rgba(0x3fb9e4ff).into();
            self.primary_btn_fg = rgba(0x050505ff).into();
            self.secondary_btn_bg = surface_2.into();
            self.secondary_btn_hover = surface_3.into();
            self.secondary_btn_fg = fg.into();

            self.card_bg = surface_1.into();
            self.card_border = outline.into();
            self.card_hover = surface_2.into();
            self.pill_active_bg = accent.into();
            self.pill_active_fg = rgba(0x050505ff).into();
            self.pill_inactive_bg = surface_2.into();
            self.pill_inactive_fg = text_sub.into();
            self.ring = accent.into();

            // Warp blocks sit on the terminal background, delineated by
            // dividers rather than card fills. Selection is the accent at
            // ~10% alpha; failure is Warp's ANSI red.
            self.block_bg = rgba(0x00000000).into();
            self.block_bg_hover = rgba(0xffffff08).into();
            self.block_border = outline.into();
            self.block_border_selected = accent.into();
            self.block_success = rgba(0xb4fa72ff).into();
            self.block_failure = rgba(0xff8272ff).into();
            self.block_warning = rgba(0xfefdc2ff).into();
            self.block_separator = outline.into();
            self.block_status_bg = rgba(0x00000000).into();
            self.editor_bar_bg = bg.into();
            self.editor_bar_border = outline.into();
            self.chat_user_bg = self.secondary_btn_bg;
            self.chat_user_fg = fg.into();
            self.chat_user_border = outline.into();
        } else {
            let bg = rgba(0xffffffff);
            let fg = rgba(0x111111ff);
            let accent = rgba(0x00c2ffff);
            let surface_1 = rgba(0xf7f7f7ff);
            let surface_2 = rgba(0xefefefff);
            let surface_3 = rgba(0xe7e7e7ff);
            let outline = rgba(0x1111111a);
            let text_sub = rgba(0x111111b3);
            let text_disabled = rgba(0x11111166);

            self.window_bg = bg.into();
            self.text_primary = fg.into();
            self.text_secondary = text_sub.into();
            self.text_muted = text_disabled.into();
            self.border = outline.into();
            self.border_subtle = rgba(0x1111110d).into();

            self.titlebar_bg = bg.into();
            self.titlebar_border = rgba(0x1111110d).into();
            self.titlebar_fg = text_sub.into();
            self.titlebar_btn_hover = surface_2.into();

            self.sidebar_bg = bg.into();
            self.sidebar_bg_start = bg.into();
            self.sidebar_bg_end = bg.into();
            self.sidebar_border = rgba(0x1111110d).into();
            self.sidebar_fg = fg.into();
            self.sidebar_muted = text_disabled.into();
            self.sidebar_item_hover = rgba(0x1111110d).into();
            self.sidebar_item_active = rgba(0x11111108).into();
            self.sidebar_item_active_fg = fg.into();
            self.sidebar_section_header = text_disabled.into();
            self.sidebar_icon_btn_hover = rgba(0x1111111a).into();
            self.sidebar_icon = text_disabled.into();
            self.sidebar_icon_hover = fg.into();
            self.sidebar_footer_bg = bg.into();
            self.sidebar_footer_border = rgba(0x1111110d).into();

            self.pane_bg = bg.into();
            self.pane_header_bg = bg.into();
            self.pane_header_fg = text_disabled.into();
            self.pane_header_btn_hover = surface_2.into();
            self.pane_header_icon = text_disabled.into();
            self.pane_header_icon_hover = fg.into();

            self.primary_btn_bg = accent.into();
            self.primary_btn_hover = rgba(0x00a8e0ff).into();
            self.primary_btn_fg = fg.into();
            self.secondary_btn_bg = surface_2.into();
            self.secondary_btn_hover = surface_3.into();
            self.secondary_btn_fg = fg.into();

            self.card_bg = surface_1.into();
            self.card_border = outline.into();
            self.card_hover = surface_2.into();
            self.pill_active_bg = accent.into();
            self.pill_active_fg = fg.into();
            self.pill_inactive_bg = surface_2.into();
            self.pill_inactive_fg = text_sub.into();
            self.ring = rgba(0x006e93ff).into();

            self.block_bg = rgba(0x00000000).into();
            self.block_bg_hover = rgba(0x11111108).into();
            self.block_border = outline.into();
            self.block_border_selected = accent.into();
            self.block_success = rgba(0x157050ff).into();
            self.block_failure = rgba(0xc30771ff).into();
            self.block_warning = rgba(0xa89c14ff).into();
            self.block_separator = outline.into();
            self.block_status_bg = rgba(0x00000000).into();
            self.editor_bar_bg = bg.into();
            self.editor_bar_border = outline.into();
            self.chat_user_bg = self.secondary_btn_bg;
            self.chat_user_fg = fg.into();
            self.chat_user_border = outline.into();
        }
    }

    fn dark() -> Self {
        Self {
            is_dark: true,
            window_bg: rgba(0x14151bff).into(),
            text_primary: rgba(0xe6edf3ff).into(),
            text_secondary: rgba(0x8788a5ff).into(),
            text_muted: rgba(0x625b69ff).into(),
            border: rgba(0x22232cff).into(),
            border_subtle: rgba(0x20212aff).into(),
            shadow: gpui::black(),
            scrim: gpui::black(),
            on_scrim: gpui::white(),
            control_thumb: gpui::white(),
            overlay: rgba(0xffffff08).into(),
            chart_accent: rgba(0x9333eaff).into(),
            chart_contrast: rgba(0x06b6d4ff).into(),
            welcome_rim: rgba(0x19bae8ff).into(),
            welcome_mid: rgba(0x186ed5ff).into(),
            welcome_depth: rgba(0x06164cff).into(),
            welcome_base: rgba(0x100e17ff).into(),
            welcome_glow: gpui::white(),
            welcome_ink: rgba(0xc8f3ffff).into(),
            primary_btn_pressed: gpui::transparent_black(),
            secondary_btn_pressed: gpui::transparent_black(),
            link: gpui::transparent_black(),
            link_hover: gpui::transparent_black(),
            link_pressed: gpui::transparent_black(),
            selection: gpui::transparent_black(),
            scrollbar_track: gpui::transparent_black(),
            scrollbar_thumb: gpui::transparent_black(),
            scrollbar_thumb_hover: gpui::transparent_black(),
            terminal_scrollbar: gpui::transparent_black(),
            switch_thumb_off: gpui::transparent_black(),

            titlebar_bg: rgba(0x14151bff).into(),
            titlebar_border: rgba(0x20212aff).into(),
            titlebar_fg: rgba(0x8788a5ff).into(),
            titlebar_btn_hover: rgba(0x23242cff).into(),

            sidebar_bg: rgba(0x121319ff).into(),
            sidebar_bg_start: rgba(0x121319ff).into(),
            sidebar_bg_end: rgba(0x121319ff).into(),
            sidebar_border: rgba(0x242531ff).into(),
            sidebar_fg: rgba(0xe6edf3ff).into(),
            sidebar_muted: rgba(0x8b879eff).into(),
            sidebar_item_hover: rgba(0xffffff15).into(),
            sidebar_item_active: rgba(0xffffff16).into(),
            sidebar_item_active_fg: rgba(0xffffffff).into(),
            sidebar_section_header: rgba(0x9a95adff).into(),
            sidebar_icon_btn_hover: rgba(0xffffff1a).into(),
            sidebar_icon: rgba(0x9a95adff).into(),
            sidebar_icon_hover: rgba(0xffffffff).into(),
            sidebar_footer_bg: rgba(0x13141aff).into(),
            sidebar_footer_border: rgba(0x242531ff).into(),

            pane_bg: rgba(0x0c0d12ff).into(),
            pane_border: rgba(0x3c4149ff).into(),
            pane_border_focused: rgba(0x8799adff).into(),
            pane_header_bg: rgba(0x0c0d12ff).into(),
            pane_header_fg: rgba(0x918995ff).into(),
            pane_header_btn_hover: rgba(0x23242cff).into(),
            pane_header_icon: rgba(0x817987ff).into(),
            pane_header_icon_hover: rgba(0xf0f6fcff).into(),

            primary_btn_bg: rgba(0x1f6febff).into(),
            primary_btn_hover: rgba(0x2f81f7ff).into(),
            primary_btn_fg: rgba(0xffffffff).into(),
            secondary_btn_bg: rgba(0x26272fff).into(),
            secondary_btn_hover: rgba(0x2d2e38ff).into(),
            secondary_btn_fg: rgba(0xffffffff).into(),

            card_bg: rgba(0x1a1b24ff).into(),
            card_border: rgba(0x2b2c3cff).into(),
            card_hover: rgba(0x222330ff).into(),
            model_picker_bg: rgba(0x1a1b24ff).into(),
            model_picker_accent: rgba(0x388bfdff).into(),
            pill_active_bg: rgba(0x1f6febff).into(),
            pill_active_fg: rgba(0xffffffff).into(),
            pill_inactive_bg: rgba(0x23242cff).into(),
            pill_inactive_fg: rgba(0x918995ff).into(),
            ring: rgba(0x388bfdff).into(),

            block_bg: rgba(0x11151aff).into(),
            block_bg_hover: rgba(0x151a21ff).into(),
            block_border: rgba(0x1f242bff).into(),
            block_border_selected: rgba(0x4c9aedff).into(),
            block_success: rgba(0x3fb950ff).into(),
            block_failure: rgba(0xf85149ff).into(),
            block_warning: rgba(0xd29922ff).into(),
            block_separator: rgba(0x1b2027ff).into(),
            block_status_bg: rgba(0x0d1116ff).into(),
            editor_bar_bg: rgba(0x0d1014ff).into(),
            editor_bar_border: rgba(0x2b2f36ff).into(),
            chat_user_bg: rgba(0x1a1b24ff).into(),
            chat_user_fg: rgba(0xe6edf3ff).into(),
            chat_user_border: rgba(0x2b2c3cff).into(),
        }
    }

    fn light() -> Self {
        Self {
            is_dark: false,
            window_bg: rgba(0xf6f8faff).into(),
            text_primary: rgba(0x1f2328ff).into(),
            text_secondary: rgba(0x59636eff).into(),
            text_muted: rgba(0x746d7aff).into(),
            border: rgba(0xd1d9e0ff).into(),
            border_subtle: rgba(0xe1e4e8ff).into(),
            shadow: gpui::black(),
            scrim: gpui::black(),
            on_scrim: gpui::white(),
            control_thumb: gpui::white(),
            overlay: rgba(0x0000000d).into(),
            chart_accent: rgba(0x9333eaff).into(),
            chart_contrast: rgba(0x06b6d4ff).into(),
            welcome_rim: rgba(0x19bae8ff).into(),
            welcome_mid: rgba(0x186ed5ff).into(),
            welcome_depth: rgba(0x06164cff).into(),
            welcome_base: rgba(0x100e17ff).into(),
            welcome_glow: gpui::white(),
            welcome_ink: rgba(0xc8f3ffff).into(),
            primary_btn_pressed: gpui::transparent_black(),
            secondary_btn_pressed: gpui::transparent_black(),
            link: gpui::transparent_black(),
            link_hover: gpui::transparent_black(),
            link_pressed: gpui::transparent_black(),
            selection: gpui::transparent_black(),
            scrollbar_track: gpui::transparent_black(),
            scrollbar_thumb: gpui::transparent_black(),
            scrollbar_thumb_hover: gpui::transparent_black(),
            terminal_scrollbar: gpui::transparent_black(),
            switch_thumb_off: gpui::transparent_black(),

            titlebar_bg: rgba(0xffffffff).into(),
            titlebar_border: rgba(0xd1d9e0ff).into(),
            titlebar_fg: rgba(0x1f2328ff).into(),
            titlebar_btn_hover: rgba(0xeaeef2ff).into(),

            sidebar_bg: rgba(0xffffffff).into(),
            sidebar_bg_start: rgba(0xffffffff).into(),
            sidebar_bg_end: rgba(0xffffffff).into(),
            sidebar_border: rgba(0xd1d9e0ff).into(),
            sidebar_fg: rgba(0x1f2328ff).into(),
            sidebar_muted: rgba(0x656d76ff).into(),
            sidebar_item_hover: rgba(0x0000000a).into(),
            sidebar_item_active: rgba(0x00000008).into(),
            sidebar_item_active_fg: rgba(0x1f2328ff).into(),
            sidebar_section_header: rgba(0x8c9095ff).into(),
            sidebar_icon_btn_hover: rgba(0x0000000e).into(),
            sidebar_icon: rgba(0x656d76ff).into(),
            sidebar_icon_hover: rgba(0x1f2328ff).into(),
            sidebar_footer_bg: rgba(0xffffffff).into(),
            sidebar_footer_border: rgba(0xd1d9e0ff).into(),

            pane_bg: rgba(0xffffffff).into(),
            pane_border: rgba(0xc0c6ceff).into(),
            pane_border_focused: rgba(0x71849aff).into(),
            pane_header_bg: rgba(0xf6f8faff).into(),
            pane_header_fg: rgba(0x59636eff).into(),
            pane_header_btn_hover: rgba(0xeaeef2ff).into(),
            pane_header_icon: rgba(0x59636eff).into(),
            pane_header_icon_hover: rgba(0x1f2328ff).into(),

            primary_btn_bg: rgba(0x0969daff).into(),
            primary_btn_hover: rgba(0x0854b0ff).into(),
            primary_btn_fg: rgba(0xffffffff).into(),
            secondary_btn_bg: rgba(0xeaeef2ff).into(),
            secondary_btn_hover: rgba(0xdfe4e8ff).into(),
            secondary_btn_fg: rgba(0x1f2328ff).into(),

            card_bg: rgba(0xffffffff).into(),
            card_border: rgba(0xd1d9e0ff).into(),
            card_hover: rgba(0xf6f8faff).into(),
            model_picker_bg: rgba(0xffffffff).into(),
            model_picker_accent: rgba(0x0969daff).into(),
            pill_active_bg: rgba(0x0969daff).into(),
            pill_active_fg: rgba(0xffffffff).into(),
            pill_inactive_bg: rgba(0xeaeef2ff).into(),
            pill_inactive_fg: rgba(0x59636eff).into(),
            ring: rgba(0x0969daff).into(),

            block_bg: rgba(0xffffffff).into(),
            block_bg_hover: rgba(0xf6f8faff).into(),
            block_border: rgba(0xd1d9e0ff).into(),
            block_border_selected: rgba(0x0969daff).into(),
            block_success: rgba(0x1a7f37ff).into(),
            block_failure: rgba(0xcf222eff).into(),
            block_warning: rgba(0x9a6700ff).into(),
            block_separator: rgba(0xeaeef2ff).into(),
            block_status_bg: rgba(0xf6f8faff).into(),
            editor_bar_bg: rgba(0xffffffff).into(),
            editor_bar_border: rgba(0xd1d9e0ff).into(),
            chat_user_bg: rgba(0xf6f8faff).into(),
            chat_user_fg: rgba(0x1f2328ff).into(),
            chat_user_border: rgba(0xd1d9e0ff).into(),
        }
    }
}

mod imported;
mod palette;
pub use palette::{hex_to_rgb, load_palette, parse_hex};
#[cfg(test)]
use palette::{load_github_palette, load_warp_palette};

#[cfg(test)]
mod tests;
