fn style_row(
    title: &'static str,
    hint: &'static str,
    control: impl IntoElement,
    narrow: bool,
    tokens: ThemeTokens,
) -> Div {
    div()
        .w_full()
        .flex()
        .flex_shrink_0()
        .gap(px(10.0))
        .py(px(8.0))
        .border_t_1()
        .border_color(tokens.border_subtle)
        .when_else(
            narrow,
            |row| row.flex_col(),
            |row| row.items_center().justify_between().min_h(px(67.0)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .gap(px(5.0))
                .child(title)
                .child(div().text_color(tokens.text_secondary).child(hint)),
        )
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .when(narrow, |s| s.justify_end())
                .child(control),
        )
}

fn style_trigger(
    id: &'static str,
    label: &'static str,
    leading: Option<Div>,
    tokens: ThemeTokens,
) -> Button {
    use gpui_component::button::ButtonVariants as _;
    Button::new(id)
        .debug_selector(move || id.into())
        .ghost()
        .small()
        .rounded(px(16.0))
        .px_0()
        .h(px(31.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(11.0))
                .h(px(31.0))
                .rounded_full()
                .border_1()
                .border_color(tokens.border_subtle)
                .text_color(tokens.text_primary)
                .text_size(px(14.0))
                .children(leading)
                .child(label)
                .child(
                    svg()
                        .path("icons/chevron-down.svg")
                        .size(px(13.0))
                        .text_color(tokens.text_secondary),
                ),
        )
}

fn style_dot(color: Hsla, tokens: ThemeTokens) -> Div {
    div()
        .size(px(14.0))
        .rounded_full()
        .bg(color)
        .border_1()
        .border_color(tokens.text_primary.opacity(0.12))
}

impl AppState {
    fn style_color_picker(
        &self,
        key: &'static str,
        color: Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        use gpui_component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
        let app = cx.weak_entity();
        let state = window.use_keyed_state(key, cx, |window, cx| {
            let picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(color));
            let subscription = cx.subscribe_in(&picker, window, move |_, _, event, window, cx| {
                if let ColorPickerEvent::Change(Some(color)) = event {
                    let _ = app.update(cx, |this, cx| {
                        this.edit_color(key, Some(appearance_rgb(*color)), window, cx)
                    });
                }
            });
            (picker, subscription)
        });
        let picker = state.read(cx).0.clone();
        if picker.read(cx).value() != Some(color) {
            picker.update(cx, |picker, cx| picker.set_value(color, window, cx));
        }
        div()
            .debug_selector(move || format!("color-{key}"))
            .flex()
            .items_center()
            .justify_center()
            .h(px(31.0))
            .min_w(px(106.0))
            .px(px(7.0))
            .rounded_full()
            .border_1()
            .border_color(self.tokens(cx).border_subtle)
            .child(
                ColorPicker::new(&picker)
                    .xsmall()
                    .anchor(gpui::Anchor::TopRight)
                    .label(format!("#{:06X}", appearance_rgb(color))),
            )
    }

    fn style_modes(&self, cx: &mut Context<Self>) -> Div {
        use gpui_component::ThemeMode;
        let tokens = self.tokens(cx);
        let light = self
            .settings
            .theme_colors
            .tokens(ThemeMode::Light, self.palette_scheme);
        let dark = self
            .settings
            .theme_colors
            .tokens(ThemeMode::Dark, self.palette_scheme);
        let sample = |t: ThemeTokens| {
            let line = t.text_primary.opacity(0.22);
            div()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .bg(t.window_bg)
                .p(px(6.0))
                .child(
                    div()
                        .w(px(72.0))
                        .h_full()
                        .flex_shrink_0()
                        .flex()
                        .overflow_hidden()
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(t.border_subtle)
                        .bg(t.pane_bg)
                        .child(
                            div()
                                .w(px(14.0))
                                .h_full()
                                .pt(px(4.0))
                                .bg(t.sidebar_bg)
                                .flex()
                                .justify_center()
                                .child(
                                    svg()
                                        .path("icons/settings.svg")
                                        .size(px(7.0))
                                        .text_color(t.sidebar_muted),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .p(px(4.0))
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .children(
                                    [
                                        (0.64, true),
                                        (0.7, false),
                                        (0.42, false),
                                        (0.87, false),
                                        (0.74, true),
                                        (0.43, true),
                                    ]
                                    .map(|(width, right)| {
                                        div().flex().when(right, |s| s.justify_end()).child(
                                            div()
                                                .rounded_full()
                                                .w(relative(width))
                                                .h(px(2.0))
                                                .bg(if right { tokens.ring } else { line }),
                                        )
                                    }),
                                )
                                .child(
                                    div()
                                        .mt_auto()
                                        .rounded_full()
                                        .border_1()
                                        .border_color(line)
                                        .h(px(8.0))
                                        .pr(px(2.0))
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .child(div().rounded_full().size(px(4.0)).bg(tokens.ring)),
                                ),
                        ),
                )
        };
        div().flex().gap(px(17.0)).children(
            [
                (ThemePreference::System, "theme-option-system", "System"),
                (ThemePreference::Light, "theme-option-light", "Light"),
                (ThemePreference::Dark, "theme-option-dark", "Dark"),
            ]
            .map(|(mode, id, name)| {
                let selected = self.theme_preference == mode;
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .role(gpui::Role::Button)
                    .aria_label(name)
                    .aria_selected(selected)
                    .tab_index(0)
                    .cursor_pointer()
                    .w(px(88.0))
                    .h(px(66.0))
                    .rounded(px(10.0))
                    .overflow_hidden()
                    .border_2()
                    .flex()
                    .border_color(if selected {
                        tokens.ring
                    } else {
                        tokens.border_subtle
                    })
                    .hover(move |s| s.border_color(tokens.ring))
                    .focus_visible(move |s| s.border_color(tokens.ring))
                    .when(mode != ThemePreference::Dark, |s| s.child(sample(light)))
                    .when(mode != ThemePreference::Light, |s| s.child(sample(dark)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_theme_preference(mode, Some(window), cx)
                    }))
            }),
        )
    }

    fn theme_json(&self) -> String {
        serde_json::to_string_pretty(&serde_json::json!({
            "theme": self.theme_preference,
            "palette_scheme": self.palette_scheme,
            "theme_colors": self.settings.theme_colors,
            "interface_font": self.settings.interface_font,
            "appearance": self.settings.appearance,
            "other_mode": self.settings.other_mode,
            "beautify": self.settings.beautify,
        }))
        .expect("appearance settings are serializable")
    }

    fn style_themes(&self, cx: &mut Context<Self>) -> Div {
        use gpui_component::{button::ButtonVariants as _, popover::Popover};
        let tokens = self.tokens(cx);
        let app = cx.weak_entity();
        let action = |id: &'static str, label: &'static str, icon: &'static str| {
            Button::new(id)
                .small()
                .compact()
                .ghost()
                .debug_selector(move || id.into())
                .tooltip(label)
                .child(
                    svg()
                        .path(icon)
                        .size(px(15.0))
                        .text_color(tokens.text_secondary),
                )
        };
        let badge = div()
            .size(px(21.0))
            .rounded_full()
            .border_1()
            .border_color(tokens.border_subtle)
            .text_size(px(12.0))
            .text_color(tokens.ring)
            .flex()
            .items_center()
            .justify_center()
            .child("Aa");
        let trigger = Button::new("style-theme")
            .ghost()
            .small()
            .rounded(px(16.0))
            .px_0()
            .h(px(31.0))
            .debug_selector(|| "style-theme".into())
            .child(
                div()
                    .w(px(194.0))
                    .h(px(31.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .pl(px(5.0))
                    .pr(px(10.0))
                    .rounded_full()
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .text_size(px(14.0))
                    .text_color(tokens.text_primary)
                    .child(badge)
                    .child(div().flex_1().child(self.palette_scheme.label()))
                    .child(
                        svg()
                            .path("icons/chevron-down.svg")
                            .size(px(13.0))
                            .text_color(tokens.text_secondary),
                    ),
            );
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                action("export-theme", "Save theme", "icons/download.svg").on_click(cx.listener(
                    |this, _, window, cx| {
                        let json = this.theme_json();
                        cx.spawn_in(window, async move |_, cx| {
                            let Some(file) = rfd::AsyncFileDialog::new()
                                .set_file_name("shob-theme.json")
                                .add_filter("JSON", &["json"])
                                .save_file()
                                .await
                            else {
                                return;
                            };
                            if let Err(error) = cx
                                .background_executor()
                                .spawn(async move { std::fs::write(file.path(), json) })
                                .await
                            {
                                let _ = cx.update(|window, cx| {
                                    window.push_notification(
                                        Notification::new()
                                            .message(format!("Could not save theme: {error}"))
                                            .with_type(NotificationType::Error),
                                        cx,
                                    )
                                });
                            }
                        })
                        .detach();
                    },
                )),
            )
            .child(
                action("copy-theme", "Copy theme as JSON", "icons/copy.svg").on_click(cx.listener(
                    |this, _, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(this.theme_json()));
                    },
                )),
            )
            .child(
                Popover::new("theme-menu")
                    .anchor(gpui::Anchor::TopRight)
                    .trigger(trigger)
                    .content(move |_, window, cx| {
                        let size = window.viewport_size();
                        let menu = cx.entity();
                        let cards = app
                            .update(cx, |this, cx| {
                                this.render_palette_scheme_picker(size.width < px(650.0), menu, cx)
                            })
                            .ok();
                        div()
                            .id("theme-options")
                            .w((size.width - px(54.0)).min(px(640.0)))
                            .max_h((size.height - px(64.0)).min(px(470.0)))
                            .overflow_y_scroll()
                            .children(cards)
                    }),
            )
    }

    fn render_visual_style(
        &self,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
        use settings::{Beautify, InterfaceFont};
        let tokens = self.tokens(cx);
        let expanded = self.appearance_expanded;
        let size = f32::from(self.settings.appearance.ui_size);
        let narrow = narrow || window.viewport_size().width < px(size * 46.0 + 210.0);
        let accent = appearance_rgb(tokens.primary_btn_bg);
        let mode = self.theme_preference.resolve_mode(window.appearance());
        let base = ThemeTokens::from_mode_with_scheme(mode, self.palette_scheme);
        let foreground = if self.settings.appearance.contrast == 60 {
            tokens.text_primary
        } else {
            self.settings
                .theme_colors
                .tokens(mode, self.palette_scheme)
                .text_primary
        };
        let accent_label = if accent == appearance_rgb(base.primary_btn_bg) {
            "Default"
        } else {
            ACCENT_SWATCHES
                .iter()
                .find(|(_, rgb)| *rgb == accent)
                .map_or("Custom", |(name, _)| *name)
        };
        let app = cx.weak_entity();
        let accent_menu = style_trigger(
            "style-accent",
            accent_label,
            Some(style_dot(tokens.primary_btn_bg, tokens)),
            tokens,
        )
        .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |mut menu, _, _| {
            for (name, value) in std::iter::once(("Default", None))
                .chain(ACCENT_SWATCHES.map(|(name, rgb)| (name, Some(rgb))))
            {
                let app = app.clone();
                let color = value.map_or(base.primary_btn_bg, |rgb| gpui::rgb(rgb).into());
                menu = menu.item(
                    PopupMenuItem::element(move |_, _| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .debug_selector(move || format!("style-accent-{name}"))
                            .child(style_dot(color, tokens))
                            .child(name)
                    })
                    .checked(name == accent_label)
                    .on_click(move |_, window, cx| {
                        let _ = app.update(cx, |this, cx| {
                            this.edit_color("primary.btn.bg", value, window, cx)
                        });
                    }),
                );
            }
            menu.scrollable(true).max_h(px(280.0))
        });
        let font = self.settings.interface_font;
        let app = cx.weak_entity();
        let font_label = |f: InterfaceFont| {
            if f == InterfaceFont::System {
                "System"
            } else {
                f.family()
            }
        };
        let font_menu = style_trigger("style-font", font_label(font), None, tokens)
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |mut menu, _, _| {
                for f in [
                    InterfaceFont::System,
                    InterfaceFont::Plex,
                    InterfaceFont::Lilex,
                ] {
                    let app = app.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            div()
                                .font_family(f.family())
                                .child(font_label(f))
                                .debug_selector(move || format!("style-font-{f:?}"))
                        })
                        .checked(font == f)
                        .on_click(move |_, window, cx| {
                            let _ = app.update(cx, |this, cx| {
                                this.settings.interface_font = f;
                                this.apply_theme_preference(Some(window), cx);
                                this.schedule_workspace_save(cx);
                            });
                        }),
                    );
                }
                menu
            });
        let shader = self.settings.beautify;
        let shader_label = |mode| match mode {
            Beautify::Off => "Off",
            Beautify::Still => "Dithered clouds",
            Beautify::Animated => "Animated clouds",
        };
        let app = cx.weak_entity();
        let shader_menu = style_trigger("style-shader", shader_label(shader), None, tokens)
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |mut menu, _, _| {
                for mode in [Beautify::Off, Beautify::Still, Beautify::Animated] {
                    let app = app.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            div()
                                .child(shader_label(mode))
                                .debug_selector(move || format!("shader-{mode:?}"))
                        })
                        .checked(mode == shader)
                        .on_click(move |_, _, cx| {
                            let _ = app.update(cx, |this, cx| {
                                this.settings.beautify = mode;
                                this.schedule_workspace_save(cx);
                                cx.notify();
                            });
                        }),
                    );
                }
                menu
            });
        div()
            .flex()
            .flex_col()
            .w_full()
            .text_size(px(size))
            .line_height(px(size + 5.0))
            .child(
                div()
                    .text_size(px(size + 1.0))
                    .pb(px(19.0))
                    .child("Visual style"),
            )
            .child(style_row(
                "Color mode",
                "Use light or dark colors, or follow your system setting",
                self.style_modes(cx),
                narrow,
                tokens,
            ))
            .child(style_row(
                "Theme",
                "Start with a preset, then adjust its colors and fonts",
                self.style_themes(cx),
                narrow,
                tokens,
            ))
            .child(style_row(
                "Accent",
                "Set the color for highlights and selected controls",
                accent_menu,
                narrow,
                tokens,
            ))
            .child(style_row(
                "Background",
                "Set the color behind app content",
                self.style_color_picker("window.bg", tokens.window_bg, window, cx),
                narrow,
                tokens,
            ))
            .child(style_row(
                "Foreground",
                "Choose the main text color",
                self.style_color_picker("text.primary", foreground, window, cx),
                narrow,
                tokens,
            ))
            .child(style_row(
                "Font",
                "Set the font for menus and controls",
                font_menu,
                narrow,
                tokens,
            ))
            .child(style_row(
                "Shader",
                "Show clouds on the new chat screen",
                shader_menu,
                narrow,
                tokens,
            ))
            .child(
                div()
                    .id("appearance-advanced")
                    .debug_selector(|| "appearance-advanced".into())
                    .role(gpui::Role::Button)
                    .aria_label("Advanced")
                    .tab_index(0)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .mt(px(18.0))
                    .py(px(16.0))
                    .when(!expanded, |row| row.border_b_1())
                    .border_color(tokens.border_subtle)
                    .text_color(tokens.text_secondary)
                    .hover(move |s| s.text_color(tokens.text_primary))
                    .focus_visible(move |s| s.text_color(tokens.ring))
                    .child("Advanced")
                    .child(
                        svg()
                            .path(if expanded {
                                "icons/chevron-down.svg"
                            } else {
                                "icons/chevron-right.svg"
                            })
                            .size(px(13.0))
                            .text_color(tokens.text_secondary),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.appearance_expanded = !this.appearance_expanded;
                        cx.notify();
                    })),
            )
            .when(expanded, |page| {
                page.child(self.advanced_style(narrow, window, cx))
            })
    }
}
