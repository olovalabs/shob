use super::{App, Hsla, ThemeTokens, Window, overrides::on_color};
use gpui_component::highlighter::ThemeStyle;

fn status(color: Hsla) -> (Hsla, Hsla, Hsla, Hsla) {
    let foreground = on_color(color);
    (
        color,
        foreground,
        color.blend(foreground.opacity(0.08)),
        color.blend(foreground.opacity(0.16)),
    )
}

pub(crate) fn apply_component_theme(
    mode: gpui_component::ThemeMode,
    tokens: ThemeTokens,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    gpui_component::Theme::change(mode, None, cx);
    let kit_mode = if mode.is_dark() {
        gpui_kit::component::ThemeMode::Dark
    } else {
        gpui_kit::component::ThemeMode::Light
    };
    gpui_kit::component::Theme::change(kit_mode, None, cx);
    let success = status(tokens.block_success);
    let danger = status(tokens.block_failure);
    let warning = status(tokens.block_warning);
    let info = status(tokens.ring);

    // GPUI Kit and the local component fork have distinct ThemeColor types.
    macro_rules! map_colors {
        ($c:ident) => {{
            $c.background = tokens.pane_bg;
            $c.foreground = tokens.text_primary;
            $c.muted = tokens.card_hover;
            $c.muted_foreground = tokens.text_secondary;
            $c.popover = tokens.card_bg;
            $c.popover_foreground = tokens.text_primary;
            $c.border = tokens.card_border;
            $c.input = tokens.card_border;
            $c.caret = tokens.ring;
            $c.ring = tokens.ring;
            $c.link = tokens.ring;
            $c.link_hover = tokens.ring;
            $c.link_active = tokens.ring;
            $c.selection = tokens.ring.opacity(0.25);
            $c.accent = tokens.sidebar_item_active;
            $c.accent_foreground = tokens.sidebar_item_active_fg;
            $c.list = tokens.card_bg;
            $c.list_hover = tokens.card_hover;
            $c.list_active = tokens.sidebar_item_active;
            $c.list_active_border = tokens.ring;
            $c.list_even = tokens.card_bg;
            $c.list_head = tokens.pane_header_bg;
            $c.primary = tokens.primary_btn_bg;
            $c.primary_foreground = tokens.primary_btn_fg;
            $c.primary_hover = tokens.primary_btn_hover;
            $c.primary_active = tokens.primary_btn_hover;
            $c.secondary = tokens.secondary_btn_bg;
            $c.secondary_foreground = tokens.secondary_btn_fg;
            $c.secondary_hover = tokens.secondary_btn_hover;
            $c.secondary_active = tokens.secondary_btn_hover;
            $c.scrollbar = gpui::transparent_black();
            $c.scrollbar_thumb = tokens.text_primary.opacity(0.14);
            $c.scrollbar_thumb_hover = tokens.text_primary.opacity(0.38);
            $c.title_bar = tokens.titlebar_bg;
            $c.title_bar_border = tokens.titlebar_border;
            $c.window_border = tokens.border;
            $c.overlay = tokens.overlay;
            $c.accordion = tokens.card_bg;
            $c.group_box = tokens.card_bg;
            $c.group_box_foreground = tokens.text_primary;
            $c.description_list_label = tokens.card_hover;
            $c.description_list_label_foreground = tokens.text_secondary;
            $c.drag_border = tokens.ring;
            $c.drop_target = tokens.ring.opacity(0.16);
            $c.progress_bar = tokens.primary_btn_bg;
            $c.skeleton = tokens.text_muted.opacity(0.2);
            $c.slider_bar = tokens.primary_btn_bg;
            $c.slider_thumb = tokens.control_thumb;
            $c.switch = tokens.secondary_btn_bg;
            $c.switch_thumb = tokens.control_thumb;
            $c.sidebar = tokens.sidebar_bg;
            $c.sidebar_foreground = tokens.sidebar_fg;
            $c.sidebar_accent = tokens.sidebar_item_active;
            $c.sidebar_accent_foreground = tokens.sidebar_item_active_fg;
            $c.sidebar_primary = tokens.primary_btn_bg;
            $c.sidebar_primary_foreground = tokens.primary_btn_fg;
            $c.sidebar_border = tokens.sidebar_border;
            $c.tab = tokens.pill_inactive_bg;
            $c.tab_foreground = tokens.pill_inactive_fg;
            $c.tab_active = tokens.pill_active_bg;
            $c.tab_active_foreground = tokens.pill_active_fg;
            $c.tab_bar = tokens.pane_header_bg;
            $c.tab_bar_segmented = tokens.card_hover;
            $c.table = tokens.card_bg;
            $c.table_active = tokens.sidebar_item_active;
            $c.table_active_border = tokens.ring;
            $c.table_even = tokens.card_bg;
            $c.table_head = tokens.pane_header_bg;
            $c.table_head_foreground = tokens.pane_header_fg;
            $c.table_hover = tokens.card_hover;
            $c.table_row_border = tokens.border_subtle;
            (
                $c.success,
                $c.success_foreground,
                $c.success_hover,
                $c.success_active,
            ) = success;
            (
                $c.danger,
                $c.danger_foreground,
                $c.danger_hover,
                $c.danger_active,
            ) = danger;
            (
                $c.warning,
                $c.warning_foreground,
                $c.warning_hover,
                $c.warning_active,
            ) = warning;
            ($c.info, $c.info_foreground, $c.info_hover, $c.info_active) = info;
            $c.red = tokens.block_failure;
            $c.green = tokens.block_success;
            $c.blue = tokens.ring;
            $c.yellow = tokens.block_warning;
            $c.magenta = tokens.chart_accent;
            $c.cyan = tokens.chart_contrast;
            $c.red_light = tokens.card_bg.blend($c.red.opacity(0.25));
            $c.green_light = tokens.card_bg.blend($c.green.opacity(0.25));
            $c.blue_light = tokens.card_bg.blend($c.blue.opacity(0.25));
            $c.yellow_light = tokens.card_bg.blend($c.yellow.opacity(0.25));
            $c.magenta_light = tokens.card_bg.blend($c.magenta.opacity(0.25));
            $c.cyan_light = tokens.card_bg.blend($c.cyan.opacity(0.25));
            $c.chart_1 = $c.blue;
            $c.chart_2 = $c.green;
            $c.chart_3 = $c.yellow;
            $c.chart_4 = $c.magenta;
            $c.chart_5 = $c.red;
        }};
    }
    let component = gpui_component::Theme::global_mut(cx);
    component.shadow_color = tokens.shadow;
    let c = &mut component.colors;
    map_colors!(c);
    c.bullish = c.success;
    c.bearish = c.danger;
    c.tiles = tokens.pane_bg;
    c.accordion_hover = tokens.card_hover;
    let editor = &mut std::sync::Arc::make_mut(&mut component.highlight_theme).style;
    editor.editor_background = Some(tokens.pane_bg);
    editor.editor_foreground = Some(tokens.text_primary);
    editor.editor_line_number = Some(tokens.text_muted);
    editor.editor_active_line_number = Some(tokens.text_secondary);
    editor.editor_active_line = Some(tokens.card_hover);
    editor.status = Default::default();
    let syntax = &mut editor.syntax;
    // Preserve the original syntax shades unless the corresponding UI role changes.
    let original = ThemeTokens::from_mode_with_scheme(mode, super::PaletteScheme::Shob);
    macro_rules! syntax_role {
        ($role:ident: $($field:ident),+) => {
            if tokens.$role != original.$role {
                $(if let Some(ThemeStyle { color, .. }) = &mut syntax.$field {
                    *color = Some(tokens.$role);
                })+
            }
        };
    }
    syntax_role!(ring: link_text, link_uri, primary, keyword, tag, title);
    syntax_role!(text_secondary: comment, comment_doc, hint, predictive);
    syntax_role!(text_primary: embedded, variable, property, emphasis, emphasis_strong);
    syntax_role!(block_success: string, string_escape, string_regex);
    syntax_role!(block_warning: number, boolean, constant, attribute, variable_special, string_special, string_special_symbol);
    syntax_role!(chart_contrast: function);
    syntax_role!(chart_accent: type_, constructor, text_literal);

    // Kit refreshes every window after projecting the palette into GPUI Base.
    cx.set_global(tokens);
    gpui_kit::component::Theme::update(cx, |theme| {
        let c = &mut theme.colors;
        map_colors!(c);
        c.chart_bullish = c.success;
        c.chart_bearish = c.danger;
        c.chart_grid = tokens.border_subtle;
        c.list_highlight_foreground = tokens.ring;
        c.table_foot = c.table_head;
        c.table_foot_foreground = c.table_head_foreground;
        c.status_bar = tokens.sidebar_footer_bg;
        c.status_bar_border = tokens.sidebar_footer_border;
        (
            c.button,
            c.button_foreground,
            c.button_hover,
            c.button_active,
        ) = (
            c.secondary,
            c.secondary_foreground,
            c.secondary_hover,
            c.secondary_active,
        );
        (
            c.button_primary,
            c.button_primary_foreground,
            c.button_primary_hover,
            c.button_primary_active,
        ) = (
            c.primary,
            c.primary_foreground,
            c.primary_hover,
            c.primary_active,
        );
        (
            c.button_secondary,
            c.button_secondary_foreground,
            c.button_secondary_hover,
            c.button_secondary_active,
        ) = (
            c.secondary,
            c.secondary_foreground,
            c.secondary_hover,
            c.secondary_active,
        );
        (
            c.button_success,
            c.button_success_foreground,
            c.button_success_hover,
            c.button_success_active,
        ) = success;
        (
            c.button_warning,
            c.button_warning_foreground,
            c.button_warning_hover,
            c.button_warning_active,
        ) = warning;
        (
            c.button_danger,
            c.button_danger_foreground,
            c.button_danger_hover,
            c.button_danger_active,
        ) = danger;
        (
            c.button_info,
            c.button_info_foreground,
            c.button_info_hover,
            c.button_info_active,
        ) = info;
    });
    if let Some(window) = window {
        window.refresh();
    }
}
