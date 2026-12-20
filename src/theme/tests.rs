use super::*;

#[test]
fn gradient_ascii_maps_the_known_cli_panel_background() {
    let palette = ThemeColors::complete_defaults(PaletteScheme::MidnightGarden)
        .resolve(
            gpui_component::ThemeMode::Dark,
            PaletteScheme::MidnightGarden,
        )
        .1;
    let colors = alacritty_terminal::term::color::Colors::default();
    let source = alacritty_terminal::vte::ansi::Color::Spec(alacritty_terminal::vte::ansi::Rgb {
        r: 15,
        g: 18,
        b: 22,
    });
    let mapped = palette.map_background(palette.resolve(source, &colors));
    assert_eq!(
        terminal::hsla_to_rgb(mapped),
        alacritty_terminal::vte::ansi::Rgb {
            r: 10,
            g: 33,
            b: 71
        }
    );
}

#[test]
fn midnight_garden_switches_default_colors_and_round_trips() {
    let mut colors = ThemeColors::complete_defaults(PaletteScheme::Shob);
    colors.change_scheme(PaletteScheme::Shob, PaletteScheme::MidnightGarden);
    let tokens = colors.tokens(
        gpui_component::ThemeMode::Dark,
        PaletteScheme::MidnightGarden,
    );
    assert_eq!(tokens.pane_bg, rgba(0x001536ff).into());
    assert_eq!(tokens.model_picker_bg, tokens.card_bg);
    assert_eq!(tokens.model_picker_accent, tokens.ring);
    assert_eq!(
        colors
            .resolve(
                gpui_component::ThemeMode::Dark,
                PaletteScheme::MidnightGarden
            )
            .1
            .background(),
        load_palette(PaletteScheme::MidnightGarden, true).background()
    );
    assert_eq!(
        serde_json::to_string(&PaletteScheme::MidnightGarden).unwrap(),
        "\"midnight_garden\""
    );
    colors.change_scheme(PaletteScheme::MidnightGarden, PaletteScheme::Shob);
    assert_eq!(
        colors.dark.style,
        ThemeColors::complete_defaults(PaletteScheme::Shob)
            .dark
            .style
    );
}

#[test]
fn generated_defaults_match_built_in_and_keep_customizations_on_scheme_change() {
    let mut colors = ThemeColors::complete_defaults(PaletteScheme::Shob);
    let actual = colors.tokens(gpui_component::ThemeMode::Dark, PaletteScheme::Shob);
    let original =
        ThemeTokens::from_mode_with_scheme(gpui_component::ThemeMode::Dark, PaletteScheme::Shob);
    assert_eq!(actual.window_bg, original.window_bg);
    assert_eq!(actual.model_picker_bg, original.model_picker_bg);
    assert_eq!(actual.model_picker_accent, original.model_picker_accent);
    assert_eq!(
        colors
            .resolve(gpui_component::ThemeMode::Dark, PaletteScheme::Shob)
            .1
            .ansi_colors(),
        load_warp_palette(true).ansi_colors()
    );
    colors
        .dark
        .style
        .insert("window.bg".into(), "#123456".into());
    colors
        .dark
        .style
        .insert("model_picker.bg".into(), "#181818ff".into());
    colors
        .dark
        .style
        .insert("model_picker.accent".into(), "#456789".into());
    colors.migrate_generated_colors(PaletteScheme::Shob);
    assert!(!colors.dark.style.contains_key("model_picker.bg"));
    colors.change_scheme(PaletteScheme::Shob, PaletteScheme::Nord);
    assert_eq!(colors.dark.style["window.bg"], "#123456");
    assert_eq!(
        colors
            .tokens(gpui_component::ThemeMode::Dark, PaletteScheme::Nord)
            .model_picker_accent,
        rgba(0x456789ff).into()
    );
    assert_eq!(
        colors.dark.style["sidebar.bg"],
        ThemeColors::complete_defaults(PaletteScheme::Nord)
            .dark
            .style["sidebar.bg"]
    );
}

#[test]
fn overrides_apply_per_mode_and_preserve_palette_defaults() {
    let colors: ThemeColors = serde_json::from_str(
        r##"{
            "dark": {"ui": {"window_bg": "#12345680", "pane.bg": "#182838", "text.primary": "#abcdef", "editor.bar.bg": "#234567", "primary.btn.bg": "#456789", "chat.user.bg": "#1c1c1c", "chat.user.fg": "#fafafa", "chat.user.border": "#333333", "card.bg": "#345678", "ring": "#6789ab"},
                     "terminal": {"red": "#abcdef"}}
        }"##,
    )
    .unwrap();
    let dark = colors.tokens(gpui_component::ThemeMode::Dark, PaletteScheme::Shob);
    assert_eq!(dark.window_bg, rgba(0x12345680).into());
    assert_eq!(dark.primary_btn_bg, rgba(0x456789ff).into());
    assert_eq!(dark.chat().background, rgba(0x182838ff).into());
    assert_eq!(dark.chat().foreground, rgba(0xabcdefff).into());
    assert_eq!(dark.chat().composer, rgba(0x234567ff).into());
    assert_eq!(dark.chat().user_background, rgba(0x1c1c1cff).into());
    assert_eq!(dark.chat().user_foreground, rgba(0xfafafaff).into());
    assert_eq!(dark.chat().user_border, rgba(0x333333ff).into());
    assert_eq!(dark.chat().link, rgba(0x6789abff).into());
    assert_eq!(dark.model_picker_bg, rgba(0x345678ff).into());
    assert_eq!(dark.model_picker_accent, rgba(0x6789abff).into());
    let light = colors.tokens(gpui_component::ThemeMode::Light, PaletteScheme::Shob);
    assert_eq!(
        light.window_bg,
        ThemeTokens::from_mode_with_scheme(gpui_component::ThemeMode::Light, PaletteScheme::Shob)
            .window_bg
    );
    let (_, palette) = colors.resolve(gpui_component::ThemeMode::Dark, PaletteScheme::Shob);
    let red = terminal::hsla_to_rgb(palette.ansi_colors()[1]);
    assert_eq!((red.r, red.g, red.b), (0xab, 0xcd, 0xef));
    assert_eq!(
        terminal::hsla_to_rgb(palette.background()),
        terminal::hsla_to_rgb(dark.pane_bg)
    );
    assert_eq!(palette.extended_colors()[1], palette.ansi_colors()[1]);
}

#[test]
fn generated_leaves_inherit_root_edits_without_overwriting_user_choices() {
    for scheme in PaletteScheme::ALL {
        let mut colors = ThemeColors::complete_defaults(scheme);
        for mode in [
            gpui_component::ThemeMode::Dark,
            gpui_component::ThemeMode::Light,
        ] {
            let appearance = if mode.is_dark() {
                &mut colors.dark
            } else {
                &mut colors.light
            };
            for (key, value) in [
                ("primary", "#ff00ff"),
                ("background", "#021426"),
                ("surface", "#123456"),
                ("text", "#feeded"),
                ("muted", "#998877"),
                ("secondary", "#224466"),
                ("success", "#228866"),
                ("warning", "#bb8800"),
                ("danger", "#aa3344"),
                ("border", "#12345678"),
                ("sidebar.bg", "#050607"),
                ("terminal.foreground", "#eeeedd"),
                ("pill.active.fg", "#010101"),
            ] {
                appearance.style.insert(key.into(), value.into());
            }
            let (t, palette) = colors.resolve(mode, scheme);
            let magenta = Hsla::from(rgba(0xff00ffff));
            assert_eq!(t.primary_btn_bg, magenta);
            assert_eq!(t.pill_active_bg, magenta);
            assert_eq!(t.pill_active_fg, rgba(0x010101ff).into());
            assert_eq!(t.pane_border_focused, magenta);
            assert_eq!(t.model_picker_accent, magenta);
            assert_eq!(t.chat().link, magenta);
            assert_eq!(t.titlebar_bg, rgba(0x021426ff).into());
            assert_eq!(t.chat().background, t.titlebar_bg);
            assert_eq!(t.sidebar_bg_start, rgba(0x050607ff).into());
            assert_eq!(t.sidebar_footer_bg, t.sidebar_bg_start);
            assert_eq!(t.chat().surface, rgba(0x123456ff).into());
            assert_eq!(t.chat().composer, t.chat().surface);
            assert_eq!(t.chat().user_background, rgba(0x224466ff).into());
            assert_eq!(t.chat().foreground, rgba(0xfeededff).into());
            assert_eq!(t.sidebar_icon, rgba(0x998877ff).into());
            assert_eq!(t.chat().border, rgba(0x12345678).into());
            assert_eq!(t.block_success, rgba(0x228866ff).into());
            assert_eq!(t.block_warning, rgba(0xbb8800ff).into());
            assert_eq!(t.block_failure, rgba(0xaa3344ff).into());
            assert_eq!(
                terminal::hsla_to_rgb(palette.cursor()),
                terminal::hsla_to_rgb(magenta)
            );
            assert_eq!(
                terminal::hsla_to_rgb(palette.background()),
                terminal::hsla_to_rgb(t.pane_bg)
            );
            assert_eq!(
                terminal::hsla_to_rgb(palette.foreground()),
                terminal::hsla_to_rgb(rgba(0xeeeeddff).into())
            );
        }
    }
}

#[test]
fn user_prompt_bubble_colors_follow_theme_mode_and_scheme() {
    let warp_dark =
        ThemeTokens::from_mode_with_scheme(gpui_component::ThemeMode::Dark, PaletteScheme::Shob);
    assert_ne!(
        warp_dark.chat().user_background,
        warp_dark.chat().background
    );
    assert_eq!(warp_dark.chat().user_foreground, rgba(0xffffffff).into());
    assert_eq!(warp_dark.chat().user_border, rgba(0xffffff1a).into());

    let warp_light =
        ThemeTokens::from_mode_with_scheme(gpui_component::ThemeMode::Light, PaletteScheme::Shob);
    assert_ne!(
        warp_light.chat().user_background,
        warp_light.chat().background
    );
    assert_eq!(warp_light.chat().user_foreground, rgba(0x111111ff).into());
    assert_eq!(warp_light.chat().user_border, rgba(0x1111111a).into());

    let github_dark =
        ThemeTokens::from_mode_with_scheme(gpui_component::ThemeMode::Dark, PaletteScheme::Github);
    assert!(github_dark.chat().user_background.l < 0.2);
    assert!(github_dark.chat().user_foreground.l > 0.8);

    let github_light =
        ThemeTokens::from_mode_with_scheme(gpui_component::ThemeMode::Light, PaletteScheme::Github);
    assert!(github_light.chat().user_background.l > 0.8);
    assert!(github_light.chat().user_foreground.l < 0.2);

    let mut colors = ThemeColors::complete_defaults(PaletteScheme::Shob);
    let mut previous = colors.clone();
    previous
        .dark
        .style
        .insert("chat.user.bg".into(), "#141414ff".into());
    previous
        .light
        .style
        .insert("chat.user.bg".into(), "#efefefff".into());
    previous.migrate_generated_colors(PaletteScheme::Shob);
    assert!(!previous.dark.style.contains_key("chat.user.bg"));
    assert!(!previous.light.style.contains_key("chat.user.bg"));
    previous
        .dark
        .style
        .insert("chat.user.bg".into(), "#173e76ff".into());
    previous
        .light
        .style
        .insert("chat.user.bg".into(), "#e6f1ff".into());
    previous.migrate_generated_colors(PaletteScheme::Shob);
    assert!(!previous.dark.style.contains_key("chat.user.bg"));
    assert_eq!(previous.light.style["chat.user.bg"], "#e6f1ff");
    colors.change_scheme(PaletteScheme::Shob, PaletteScheme::MidnightGarden);
    assert_eq!(
        colors.dark.style["chat.user.bg"],
        ThemeColors::complete_defaults(PaletteScheme::MidnightGarden)
            .dark
            .style["chat.user.bg"]
    );
}

#[test]
fn invalid_colors_leave_defaults_intact() {
    let colors: ThemeColors = serde_json::from_str(
        r##"{
            "dark": {"ui": {"window_bg": "bad"}, "terminal": {"red": "#12345680"}}
        }"##,
    )
    .unwrap();
    assert_eq!(
        colors
            .tokens(gpui_component::ThemeMode::Dark, PaletteScheme::Shob)
            .window_bg,
        ThemeTokens::from_mode_with_scheme(gpui_component::ThemeMode::Dark, PaletteScheme::Shob)
            .window_bg
    );
    assert_eq!(
        colors
            .resolve(gpui_component::ThemeMode::Dark, PaletteScheme::Shob)
            .1
            .ansi_colors()[1],
        load_warp_palette(true).ansi_colors()[1]
    );
}

#[test]
fn test_theme_preference_default_is_system() {
    assert_eq!(ThemePreference::default(), ThemePreference::System);
}

#[test]
fn test_load_github_palette_dark_and_light() {
    let dark_palette = load_github_palette(true);
    let light_palette = load_github_palette(false);
    assert!(dark_palette.background().l < 0.2);
    assert!(light_palette.background().l > 0.95);
    let mut colors = ThemeColors::complete_defaults(PaletteScheme::Github);
    colors.dark.style.extend([
        ("terminal.ansi.red".into(), "#cc0000ff".into()),
        ("terminal.ansi.green".into(), "#112233ff".into()),
        ("terminal.cursor".into(), "#4493f8ff".into()),
    ]);
    colors.migrate_generated_colors(PaletteScheme::Github);
    let (_, migrated) = colors.resolve(gpui_component::ThemeMode::Dark, PaletteScheme::Github);
    let rgb = terminal::hsla_to_rgb;
    assert_eq!(rgb(migrated.ansi_colors()[1]), rgb(rgba(0xff7b72ff).into()));
    assert_eq!(rgb(migrated.ansi_colors()[2]), rgb(rgba(0x112233ff).into()));
    assert_eq!(rgb(migrated.cursor()), rgb(rgba(0x0576ffff).into()));
    assert_eq!(rgb(light_palette.cursor()), rgb(rgba(0x006edbff).into()));
}

#[test]
fn warp_palette_matches_upstream_colors() {
    let dark = load_warp_palette(true);
    // Warp dark background is #050505, foreground #FFFFFF.
    assert!(dark.background().l < 0.05);
    assert!(dark.foreground().l > 0.95);
    // ANSI red is Warp's #FF8272 and green #B4FA72.
    let ansi = dark.ansi_colors();
    let red = terminal::hsla_to_rgb(ansi[1]);
    assert_eq!((red.r, red.g, red.b), (0xff, 0x82, 0x72));
    let green = terminal::hsla_to_rgb(ansi[2]);
    assert_eq!((green.r, green.g, green.b), (0xb4, 0xfa, 0x72));

    let light = load_warp_palette(false);
    assert!(light.background().l > 0.95);
    assert!(light.foreground().l < 0.2);
}

#[test]
fn shob_scheme_is_default_and_overrides_tokens() {
    assert_eq!(PaletteScheme::default(), PaletteScheme::Shob);
    assert_eq!(
        serde_json::from_str::<PaletteScheme>("\"warp\"").unwrap(),
        PaletteScheme::Shob
    );
    assert_eq!(
        serde_json::to_string(&PaletteScheme::Shob).unwrap(),
        "\"shob\""
    );
    let mode = gpui_component::ThemeMode::Dark;
    let warp = ThemeTokens::from_mode_with_scheme(mode, PaletteScheme::Shob);
    let github = ThemeTokens::from_mode_with_scheme(mode, PaletteScheme::Github);
    // Warp pane background is near-black; GitHub's is a blue-grey.
    assert!(warp.pane_bg.l < 0.05);
    assert_ne!(warp.pane_bg, github.pane_bg);
    // Warp selection accent is the cyan #19AAD8.
    let accent = terminal::hsla_to_rgb(warp.block_border_selected);
    assert_eq!((accent.r, accent.g, accent.b), (0x19, 0xaa, 0xd8));
    for scheme in PaletteScheme::ALL {
        for mode in [
            gpui_component::ThemeMode::Dark,
            gpui_component::ThemeMode::Light,
        ] {
            let tokens = ThemeColors::complete_defaults(scheme).tokens(mode, scheme);
            assert_eq!(tokens.model_picker_bg, tokens.card_bg);
            let chat = tokens.chat();
            assert_eq!(chat.background, tokens.pane_bg);
            if scheme == PaletteScheme::Codex {
                assert_eq!(chat.composer, tokens.secondary_btn_bg);
            } else {
                assert_eq!(chat.composer, chat.surface);
            }
            for (ink, surface) in [
                (chat.muted, chat.background),
                (chat.muted, chat.surface),
                (chat.muted, tokens.card_hover),
                (chat.link, chat.surface),
                (chat.user_foreground, chat.user_background),
                (tokens.sidebar_muted, tokens.sidebar_item_active),
                (tokens.primary_btn_fg, tokens.primary_btn_bg),
                (tokens.control_thumb, tokens.card_bg.blend(tokens.ring)),
                (
                    tokens.switch_thumb_off,
                    tokens.card_bg.blend(tokens.secondary_btn_bg),
                ),
                (tokens.block_success, chat.surface),
                (tokens.block_warning, chat.surface),
                (tokens.block_failure, chat.surface),
            ] {
                let ratio = overrides::contrast(ink, surface);
                assert!(
                    ratio >= 4.5,
                    "{scheme:?} {mode:?}: {ink:?} on {surface:?}: {ratio}"
                );
            }
            assert_eq!(tokens.model_picker_accent, tokens.ring);
        }
    }
}

#[test]
fn load_palette_dispatches_by_scheme() {
    let shob = load_palette(PaletteScheme::Shob, true);
    let github = load_palette(PaletteScheme::Github, true);
    assert_eq!(shob.background(), load_warp_palette(true).background());
    assert_eq!(github.background(), load_github_palette(true).background());

    for scheme in PaletteScheme::ALL
        .into_iter()
        .filter(|scheme| scheme.is_imported())
    {
        use gpui_component::ThemeMode::{Dark, Light};
        for mode in [Dark, Light] {
            let colors = ThemeColors::complete_defaults(scheme);
            let (tokens, terminal) = colors.resolve(mode, scheme);
            let rgb = terminal::hsla_to_rgb;
            assert_eq!(
                rgb(terminal.background()),
                rgb(tokens.pane_bg),
                "{}",
                scheme.label()
            );
            assert_eq!(
                rgb(terminal.foreground()),
                rgb(tokens.text_primary),
                "{}",
                scheme.label()
            );
            assert_eq!(
                terminal.ansi_colors().map(rgb),
                load_palette(scheme, mode.is_dark()).ansi_colors().map(rgb),
                "{}",
                scheme.label(),
            );
            if mode.is_dark() {
                assert!(tokens.pane_bg.l < 0.5 && tokens.text_primary.l > 0.5);
            } else {
                assert!(tokens.pane_bg.l > 0.5 && tokens.text_primary.l < 0.5);
            }
            let stored = serde_json::to_string(&scheme).unwrap();
            assert_eq!(
                serde_json::from_str::<PaletteScheme>(&stored).unwrap(),
                scheme
            );
        }
    }
}
