use super::*;

pub fn parse_hex(s: &str) -> Option<u32> {
    let hex = s.strip_prefix('#')?;
    if hex.len() == 6 {
        u32::from_str_radix(hex, 16).ok().map(|rgb| rgb << 8 | 0xff)
    } else if hex.len() == 8 {
        u32::from_str_radix(hex, 16).ok()
    } else {
        None
    }
}

pub fn hex_to_rgb(hex: u32) -> (u8, u8, u8) {
    (
        ((hex >> 24) & 0xff) as u8,
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
    )
}

pub fn load_github_palette(dark: bool) -> ColorPalette {
    static PALETTES: std::sync::LazyLock<[ColorPalette; 2]> = std::sync::LazyLock::new(|| {
        let asset =
            crate::assets::AppAssets::get("themes/github.json").expect("bundled GitHub theme");
        let file: Value = serde_json::from_slice(&asset.data).expect("valid GitHub theme");
        let themes = file["themes"].as_array().expect("GitHub theme variants");
        ["GitHub Light", "GitHub Dark"].map(|name| {
            let theme = themes
                .iter()
                .find(|t| t["name"] == name)
                .expect("GitHub appearance");
            let style = &theme["style"];
            let rgb = |value: &Value| {
                hex_to_rgb(
                    value
                        .as_str()
                        .and_then(parse_hex)
                        .expect("GitHub terminal color"),
                )
            };
            let (r, g, b) = rgb(&style["terminal.background"]);
            let builder = ColorPalette::builder().background(r, g, b);
            let (r, g, b) = rgb(&style["terminal.foreground"]);
            let builder = builder.foreground(r, g, b);
            let (r, g, b) = rgb(&style["players"][0]["cursor"]);
            builder
                .cursor(r, g, b)
                .ansi(overrides::ANSI.map(|key| rgb(&style[format!("terminal.ansi.{key}")])))
                .build()
        })
    });
    PALETTES[usize::from(dark)].clone()
}

fn base_builder(tokens: &ThemeTokens, cursor: Hsla) -> terminal::ColorPaletteBuilder {
    let [bg, fg, cursor] = [tokens.pane_bg, tokens.text_primary, cursor].map(terminal::hsla_to_rgb);
    ColorPalette::builder()
        .background(bg.r, bg.g, bg.b)
        .foreground(fg.r, fg.g, fg.b)
        .cursor(cursor.r, cursor.g, cursor.b)
}

/// Load the terminal palette for a scheme and light/dark mode.
pub fn load_palette(scheme: PaletteScheme, dark: bool) -> ColorPalette {
    match scheme {
        PaletteScheme::Shob => load_warp_palette(dark),
        PaletteScheme::Github => load_github_palette(dark),
        PaletteScheme::MidnightGarden if dark => {
            let tokens =
                ThemeTokens::from_mode_with_scheme(gpui_component::ThemeMode::Dark, scheme);
            let panel = terminal::hsla_to_rgb(tokens.card_hover);
            warp_ansi(base_builder(&tokens, tokens.ring), dark)
                // Some agent CLIs paint their panels with this fixed dark surface.
                .background_override((0x0f, 0x12, 0x16), (panel.r, panel.g, panel.b))
                .build()
        }
        PaletteScheme::MidnightGarden => load_warp_palette(false),
        scheme => imported::lookup(scheme, dark)
            .expect("imported scheme has a palette")
            .terminal(),
    }
}

/// Warp's default terminal palette, transcribed from the open-source Warp
/// repository (`app/src/themes/default_themes.rs`).
///
/// Dark: background `#050505`, foreground `#FFFFFF`, cursor/accent `#19AAD8`.
/// Light: background `#FFFFFF`, foreground `#111111`, accent `#00C2FF`.
/// The 16 ANSI colors match Warp's `DARK_MODE_*` / `LIGHT_MODE_*` constants.
pub fn load_warp_palette(dark: bool) -> ColorPalette {
    use gpui_component::ThemeMode::{Dark, Light};
    let tokens =
        ThemeTokens::from_mode_with_scheme(if dark { Dark } else { Light }, PaletteScheme::Shob);
    warp_ansi(base_builder(&tokens, tokens.primary_btn_bg), dark).build()
}

fn warp_ansi(builder: terminal::ColorPaletteBuilder, dark: bool) -> terminal::ColorPaletteBuilder {
    if dark {
        builder
            // normal
            .black(0x61, 0x61, 0x61)
            .red(0xff, 0x82, 0x72)
            .green(0xb4, 0xfa, 0x72)
            .yellow(0xfe, 0xfd, 0xc2)
            .blue(0xa5, 0xd5, 0xfe)
            .magenta(0xff, 0x8f, 0xfd)
            .cyan(0xd0, 0xd1, 0xfe)
            .white(0xf1, 0xf1, 0xf1)
            // bright
            .bright_black(0x8e, 0x8e, 0x8e)
            .bright_red(0xff, 0xc4, 0xbd)
            .bright_green(0xd6, 0xfc, 0xb9)
            .bright_yellow(0xfe, 0xfd, 0xd5)
            .bright_blue(0xc1, 0xe3, 0xfe)
            .bright_magenta(0xff, 0xb1, 0xfe)
            .bright_cyan(0xe5, 0xe6, 0xfe)
            .bright_white(0xfe, 0xff, 0xff)
    } else {
        builder
            // normal
            .black(0x21, 0x21, 0x21)
            .red(0xc3, 0x07, 0x71)
            .green(0x10, 0xa7, 0x78)
            .yellow(0xa8, 0x9c, 0x14)
            .blue(0x00, 0x8e, 0xc4)
            .magenta(0x52, 0x3c, 0x79)
            .cyan(0x20, 0xa5, 0xba)
            .white(0xe0, 0xe0, 0xe0)
            // bright
            .bright_black(0x21, 0x21, 0x21)
            .bright_red(0xfb, 0x00, 0x7a)
            .bright_green(0x5f, 0xd7, 0xaf)
            .bright_yellow(0xf3, 0xe4, 0x30)
            .bright_blue(0x20, 0xbb, 0xfc)
            .bright_magenta(0x68, 0x55, 0xde)
            .bright_cyan(0x4f, 0xb8, 0xcc)
            .bright_white(0xf1, 0xf1, 0xf1)
    }
}
