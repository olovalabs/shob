const ACCENT_SWATCHES: [(&str, u32); 9] = [
    ("Blue", 0x6088ee),
    ("Lavender", 0x9987de),
    ("Pink", 0xdf679c),
    ("Red", 0xe15b52),
    ("Orange", 0xe59148),
    ("Gold", 0xd6aa38),
    ("Green", 0x71a56b),
    ("Teal", 0x299f9b),
    ("Gray", 0xa8a6a0),
];

fn appearance_rgb(color: Hsla) -> u32 {
    let color = terminal::hsla_to_rgb(color);
    u32::from_be_bytes([0, color.r, color.g, color.b])
}

impl AppState {
    fn edit_color(
        &mut self,
        key: &'static str,
        rgb: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.color_edits.set(self.tokens(cx).is_dark, key, rgb);
        self.color_edits.apply(&mut self.settings.theme_colors);
        self.apply_theme_preference(Some(window), cx);
        self.schedule_workspace_save(cx);
    }

    fn render_accent_swatches(&self, cx: &mut Context<Self>) -> Div {
        let tokens = self.tokens(cx);
        let accent = appearance_rgb(tokens.primary_btn_bg);
        div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .max_w(px(280.0))
            .children(ACCENT_SWATCHES.map(|(name, rgb)| {
                div()
                    .id(("accent-swatch", rgb as usize))
                    .debug_selector(move || format!("accent-{name}"))
                    .role(gpui::Role::Button)
                    .aria_label(format!("{name} accent"))
                    .aria_selected(accent == rgb)
                    .tab_index(0)
                    .size(px(26.0))
                    .p(px(3.0))
                    .rounded_full()
                    .border_1()
                    .border_color(if accent == rgb {
                        tokens.text_primary
                    } else {
                        gpui::transparent_black()
                    })
                    .cursor_pointer()
                    .hover(move |s| s.border_color(tokens.text_secondary))
                    .focus_visible(move |s| s.border_color(tokens.ring))
                    .child(div().size_full().rounded_full().bg(gpui::rgb(rgb)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit_color("primary.btn.bg", Some(rgb), window, cx);
                    }))
            }))
    }

    fn render_color_resets(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        use gpui_component::button::ButtonVariants as _;
        let tokens = self.tokens(cx);
        let pending = window.use_keyed_state("appearance-reset", cx, |_, _| None::<bool>);
        let dark = tokens.is_dark;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .text_size(px(13.0));
        if let Some(all) = *pending.read(cx) {
            let cancel = pending.clone();
            let message = if all {
                "Restore all appearance settings? This resets both themes, colors, fonts, motion, layout, shaders and the wallpaper selection."
            } else if dark {
                "Remove all dark mode color overrides, including terminal colors?"
            } else {
                "Remove all light mode color overrides, including terminal colors?"
            };
            return row
                .child(div().w_full().child(message))
                .child(
                    Button::new("cancel-reset")
                        .small()
                        .ghost()
                        .label("Cancel")
                        .debug_selector(|| "cancel-reset".into())
                        .on_click(move |_, _, cx| {
                            cancel.update(cx, |state, cx| {
                                *state = None;
                                cx.notify();
                            })
                        }),
                )
                .child(
                    Button::new("confirm-reset")
                        .small()
                        .danger()
                        .label("Reset")
                        .debug_selector(|| "confirm-reset".into())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            pending.update(cx, |state, cx| {
                                *state = None;
                                cx.notify();
                            });
                            if all {
                                this.color_edits.reset_all();
                                this.palette_scheme = PaletteScheme::default();
                                this.theme_preference = ThemePreference::default();
                                this.settings.beautify = settings::Beautify::Off;
                                this.set_welcome_wallpaper(None, window, cx);
                                this.settings.match_wallpaper_colors = true;
                                this.settings.interface_font = settings::InterfaceFont::default();
                                this.settings.appearance = Default::default();
                                this.settings.other_mode = None;
                            } else {
                                this.color_edits.reset_mode(dark);
                            }
                            this.color_edits.apply(&mut this.settings.theme_colors);
                            this.apply_theme_preference(Some(window), cx);
                            this.schedule_workspace_save(cx);
                        })),
                );
        }
        for (id, label, all) in [
            (
                "reset-mode",
                if dark {
                    "Reset dark colors"
                } else {
                    "Reset light colors"
                },
                false,
            ),
            ("reset-appearance", "Restore appearance defaults", true),
        ] {
            let pending = pending.clone();
            row = row.child(
                Button::new(id)
                    .small()
                    .label(label)
                    .debug_selector(move || id.into())
                    .on_click(move |_, _, cx| {
                        pending.update(cx, |state, cx| {
                            *state = Some(all);
                            cx.notify();
                        })
                    }),
            );
        }
        row
    }

    fn render_custom_colors(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let tokens = self.tokens(cx);
        let group = window.use_keyed_state("color-group", cx, |_, _| "General");
        let active = *group.read(cx);
        let fields: &[(&'static str, &'static str, Hsla)] = match active {
            "Chat" => &[
                ("pane.bg", "Chat background", tokens.pane_bg),
                ("chat.user.bg", "Your messages", tokens.chat_user_bg),
                ("chat.user.fg", "Message text", tokens.chat_user_fg),
                (
                    "chat.user.border",
                    "Message border",
                    tokens.chat_user_border,
                ),
                ("link", "Links", tokens.link),
                ("link.hover", "Link hover", tokens.link_hover),
            ],
            "Sidebar" => &[
                ("sidebar.bg", "Background", tokens.sidebar_bg),
                ("sidebar.fg", "Text", tokens.sidebar_fg),
                ("sidebar.muted", "Secondary text", tokens.sidebar_muted),
                ("sidebar.icon", "Icons", tokens.sidebar_icon),
                (
                    "sidebar.item.active",
                    "Selected thread",
                    tokens.sidebar_item_active,
                ),
                (
                    "sidebar.item.active.fg",
                    "Selected text",
                    tokens.sidebar_item_active_fg,
                ),
                ("sidebar.item.hover", "Hover", tokens.sidebar_item_hover),
                ("sidebar.border", "Divider", tokens.sidebar_border),
            ],
            "Terminal" => &[
                (
                    "terminal.background",
                    "Background",
                    self.palette.background(),
                ),
                ("terminal.foreground", "Text", self.palette.foreground()),
                ("terminal.cursor", "Cursor", self.palette.cursor()),
                (
                    "terminal.ansi.black",
                    "Black",
                    self.palette.ansi_colors()[0],
                ),
                ("terminal.ansi.red", "Red", self.palette.ansi_colors()[1]),
                (
                    "terminal.ansi.green",
                    "Green",
                    self.palette.ansi_colors()[2],
                ),
                (
                    "terminal.ansi.yellow",
                    "Yellow",
                    self.palette.ansi_colors()[3],
                ),
                ("terminal.ansi.blue", "Blue", self.palette.ansi_colors()[4]),
                (
                    "terminal.ansi.magenta",
                    "Magenta",
                    self.palette.ansi_colors()[5],
                ),
                ("terminal.ansi.cyan", "Cyan", self.palette.ansi_colors()[6]),
                (
                    "terminal.ansi.white",
                    "White",
                    self.palette.ansi_colors()[7],
                ),
                (
                    "terminal.ansi.bright_black",
                    "Bright black",
                    self.palette.ansi_colors()[8],
                ),
                (
                    "terminal.ansi.bright_red",
                    "Bright red",
                    self.palette.ansi_colors()[9],
                ),
                (
                    "terminal.ansi.bright_green",
                    "Bright green",
                    self.palette.ansi_colors()[10],
                ),
                (
                    "terminal.ansi.bright_yellow",
                    "Bright yellow",
                    self.palette.ansi_colors()[11],
                ),
                (
                    "terminal.ansi.bright_blue",
                    "Bright blue",
                    self.palette.ansi_colors()[12],
                ),
                (
                    "terminal.ansi.bright_magenta",
                    "Bright magenta",
                    self.palette.ansi_colors()[13],
                ),
                (
                    "terminal.ansi.bright_cyan",
                    "Bright cyan",
                    self.palette.ansi_colors()[14],
                ),
                (
                    "terminal.ansi.bright_white",
                    "Bright white",
                    self.palette.ansi_colors()[15],
                ),
            ],
            "Status" => &[
                ("block.success", "Success", tokens.block_success),
                ("block.warning", "Warning", tokens.block_warning),
                ("block.failure", "Error", tokens.block_failure),
                (
                    "block.status.bg",
                    "Status background",
                    tokens.block_status_bg,
                ),
                (
                    "block.border.selected",
                    "Selected block",
                    tokens.block_border_selected,
                ),
            ],
            _ => &[
                ("primary.btn.bg", "Accent", tokens.primary_btn_bg),
                ("window.bg", "Background", tokens.window_bg),
                ("card.bg", "Cards", tokens.card_bg),
                ("text.primary", "Text", tokens.text_primary),
                ("text.secondary", "Secondary text", tokens.text_secondary),
                ("border", "Borders", tokens.border),
                ("ring", "Focus ring", tokens.ring),
                ("titlebar.bg", "Title bar", tokens.titlebar_bg),
            ],
        };
        let mut list = div()
            .flex()
            .flex_col()
            .max_w(px(520.0))
            .gap(px(10.0))
            .child(
                div()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(if tokens.is_dark {
                        "Dark mode colors"
                    } else {
                        "Light mode colors"
                    }),
            )
            .child(self.render_accent_swatches(cx))
            .child(self.render_color_resets(window, cx))
            .child(div().flex().flex_wrap().gap(px(4.0)).children(
                ["General", "Chat", "Sidebar", "Terminal", "Status"].map(|label| {
                    let group = group.clone();
                    div()
                        .id(label)
                        .debug_selector(move || format!("colors-{label}"))
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .aria_selected(active == label)
                        .tab_index(0)
                        .rounded(px(7.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .cursor_pointer()
                        .text_size(px(13.0))
                        .when(active == label, |tab| {
                            tab.bg(tokens.primary_btn_bg)
                                .text_color(tokens.primary_btn_fg)
                        })
                        .when(active != label, |tab| {
                            tab.hover(move |s| s.bg(tokens.card_hover))
                        })
                        .focus_visible(move |s| s.underline())
                        .child(label)
                        .on_click(move |_, _, cx| {
                            group.update(cx, |current, cx| {
                                *current = label;
                                cx.notify();
                            })
                        })
                }),
            ));
        for (index, &(key, label, color)) in fields.iter().enumerate() {
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(tokens.card_border)
                    .text_size(px(13.0))
                    .child(div().flex_1().child(label))
                    .child(self.style_color_picker(key, color, window, cx))
                    .child(
                        div()
                            .id(("reset-color", index))
                            .debug_selector(move || format!("reset-{key}"))
                            .role(gpui::Role::Button)
                            .aria_label(format!("Reset {label}"))
                            .tab_index(0)
                            .cursor_pointer()
                            .rounded(px(6.0))
                            .px(px(8.0))
                            .py(px(5.0))
                            .text_color(tokens.text_secondary)
                            .hover(move |s| s.bg(tokens.card_hover))
                            .focus_visible(move |s| s.bg(tokens.card_hover))
                            .child("Reset")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.edit_color(key, None, window, cx)
                            })),
                    ),
            );
        }
        list
    }
}
