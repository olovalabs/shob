use crate::appearance::{Style as FontChoice, Typography};

impl AppState {
    fn change_appearance(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut settings::AppSettings),
    ) {
        let separate = self.settings.other_mode.is_some();
        change(&mut self.settings);
        if separate && self.settings.other_mode.is_none() {
            self.color_edits.palette_changed = true;
        }
        self.apply_theme_preference(Some(window), cx);
        self.schedule_workspace_save(cx);
    }

    fn size_field(
        &self,
        id: &'static str,
        field: fn(&mut Typography) -> &mut u8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        use gpui_component::input::{Input, InputEvent, InputState};
        let mut typography = self.settings.appearance.typography;
        let value = *field(&mut typography);
        let app = cx.weak_entity();
        let state = window.use_keyed_state(id, cx, |window, cx| {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .validate(|s, _| s.len() <= 2 && s.bytes().all(|b| b.is_ascii_digit()))
                    .default_value(value.to_string())
            });
            let subscription =
                cx.subscribe_in(&input, window, move |_, input, event, window, cx| {
                    if !matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                        return;
                    }
                    let entered = input.read(cx).value();
                    let _ = app.update(cx, |this, cx| {
                        let mut typography = this.settings.appearance.typography;
                        if let Ok(size) = entered.parse() {
                            *field(&mut typography) = size;
                            typography.normalize();
                            if typography != this.settings.appearance.typography {
                                this.change_appearance(window, cx, |s| {
                                    s.appearance.typography = typography
                                });
                            }
                        }
                        let normalized = field(&mut typography).to_string();
                        if normalized != entered.as_ref() {
                            input.update(cx, |input, cx| input.set_value(normalized, window, cx));
                        }
                    });
                });
            (input, subscription)
        });
        let input = state.read(cx).0.clone();
        if !input.read(cx).focus_handle().is_focused(window)
            && input.read(cx).value().parse::<u8>() != Ok(value)
        {
            input.update(cx, |input, cx| {
                input.set_value(value.to_string(), window, cx)
            });
        }
        div()
            .flex()
            .items_center()
            .gap(px(9.))
            .debug_selector(move || id.into())
            .child(Input::new(&input).small().w(px(70.)).h(px(31.)))
            .child(div().text_color(self.tokens(cx).text_secondary).child("px"))
    }

    fn appearance_menu<T: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        active: T,
        values: &'static [(T, &'static str)],
        set: fn(&mut Typography, T),
        cx: &mut Context<Self>,
    ) -> Div {
        use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
        let label = values.iter().find(|(value, _)| *value == active).unwrap().1;
        let app = cx.weak_entity();
        div().child(
            style_trigger(id, label, None, self.tokens(cx)).dropdown_menu_with_anchor(
                gpui::Anchor::TopRight,
                move |mut menu, _, _| {
                    for &(value, label) in values {
                        let app = app.clone();
                        menu = menu.item(
                            PopupMenuItem::element(move |_, _| {
                                div()
                                    .debug_selector(move || format!("{id}-{label}"))
                                    .child(label)
                            })
                            .checked(value == active)
                            .on_click(move |_, window, cx| {
                                let _ = app.update(cx, |this, cx| {
                                    this.change_appearance(window, cx, |s| {
                                        set(&mut s.appearance.typography, value)
                                    })
                                });
                            }),
                        );
                    }
                    menu
                },
            ),
        )
    }

    fn appearance_segments<T: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        active: T,
        choices: &'static [(T, &'static str)],
        set: fn(&mut crate::appearance::Preferences, T),
        cx: &mut Context<Self>,
    ) -> Div {
        let tokens = self.tokens(cx);
        div()
            .flex()
            .gap(px(2.))
            .children(choices.iter().enumerate().map(|(index, &(value, label))| {
                div()
                    .id((id, index))
                    .debug_selector(move || format!("{id}-{label}"))
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .tab_index(0)
                    .cursor_pointer()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(10.))
                    .text_color(tokens.text_secondary)
                    .when(value == active, |s| {
                        s.bg(tokens.secondary_btn_bg)
                            .text_color(tokens.secondary_btn_fg)
                    })
                    .hover(move |s| s.bg(tokens.card_hover))
                    .focus_visible(move |s| s.text_color(tokens.ring))
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.change_appearance(window, cx, |s| set(&mut s.appearance, value));
                    }))
            }))
    }

    fn appearance_switch(
        &self,
        id: &'static str,
        checked: bool,
        set: impl Fn(&mut settings::AppSettings, bool) + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let app = cx.weak_entity();
        div().debug_selector(move || id.into()).child(
            gpui_component::switch::Switch::new(id)
                .small()
                .checked(checked)
                .on_click(move |value, window, cx| {
                    let _ = app.update(cx, |this, cx| {
                        this.change_appearance(window, cx, |s| set(s, *value))
                    });
                }),
        )
    }

    fn contrast_control(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        use gpui_component::slider::{Slider, SliderEvent, SliderState};
        let contrast = self.settings.appearance.contrast;
        let app = cx.weak_entity();
        let state = window.use_keyed_state("contrast-slider", cx, |window, cx| {
            let slider = cx.new(|_| {
                SliderState::new()
                    .step(1.)
                    .default_value(f32::from(contrast))
            });
            let subscription = cx.subscribe_in(&slider, window, move |_, _, event, window, cx| {
                let SliderEvent::Change(value) = event;
                let _ = app.update(cx, |this, cx| {
                    let value = value.end() as u8;
                    if this.settings.appearance.contrast != value {
                        this.change_appearance(window, cx, |s| s.appearance.contrast = value);
                    }
                });
            });
            (slider, subscription)
        });
        let slider = state.read(cx).0.clone();
        if slider.read(cx).value().end() != f32::from(contrast) {
            slider.update(cx, |s, cx| s.set_value(f32::from(contrast), window, cx));
        }
        let tokens = self.tokens(cx);
        div()
            .flex()
            .items_center()
            .gap(px(18.))
            .child(
                div()
                    .w(px(160.))
                    .debug_selector(|| "style-contrast".into())
                    .child(
                        Slider::new(&slider)
                            .dimensions(px(2.), px(20.))
                            .bg(tokens.primary_btn_bg)
                            .text_color(tokens.control_thumb),
                    ),
            )
            .child(div().w(px(34.)).text_right().child(contrast.to_string()))
    }

    fn advanced_style(&self, narrow: bool, window: &mut Window, cx: &mut Context<Self>) -> Div {
        use FontChoice::*;
        use crate::appearance::Motion;
        use settings::InterfaceFont::{Inter, Lilex, OpenMono, Plex, System};
        const STYLES: &[(FontChoice, &str)] = &[
            (Regular, "Regular"),
            (Medium, "Medium"),
            (Semibold, "Semibold"),
            (Bold, "Bold"),
            (Italic, "Italic"),
        ];
        let p = self.settings.appearance;
        let tokens = self.tokens(cx);
        let pair = |a: Div, b: Div| {
            div()
                .flex()
                .flex_wrap()
                .justify_end()
                .gap(px(9.))
                .child(a)
                .child(b)
        };
        let row = |title, hint, control: Div| style_row(title, hint, control, narrow, tokens);
        div()
            .w_full()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(row(
                "UI font size",
                "Adjust the base size used for Shob",
                self.size_field("ui-size", |t| &mut t.ui_size, window, cx),
            ))
            .child(row(
                "Content font size",
                "Adjust the base size used for chat messages",
                self.size_field("content-size", |t| &mut t.content_size, window, cx),
            ))
            .child(row(
                "Code font size",
                "Adjust the base size used for code across chats and diffs",
                self.size_field("code-size", |t| &mut t.code_size, window, cx),
            ))
            .child(row(
                "Reduce motion",
                "Reduce animations or match your system",
                self.appearance_segments(
                    "reduce-motion",
                    p.reduce_motion,
                    &[
                        (Motion::System, "System"),
                        (Motion::On, "On"),
                        (Motion::Off, "Off"),
                    ],
                    |p, v| p.reduce_motion = v,
                    cx,
                ),
            ))
            .child(row(
                "Separate light and dark modes",
                "Choose a theme, colors, and fonts for each",
                self.appearance_switch(
                    "separate-modes",
                    self.settings.other_mode.is_some(),
                    move |s, on| s.other_mode = on.then(|| s.mode_style(!tokens.is_dark)),
                    cx,
                ),
            ))
            .child(row(
                "UI font style",
                "Adjust the weight and style of interface text",
                self.appearance_menu("ui-style", p.ui_style, STYLES, |t, v| t.ui_style = v, cx),
            ))
            .child(row(
                "Content font",
                "Set the font for chat messages",
                pair(
                    self.appearance_menu(
                        "content-font",
                        p.content_font,
                        &[
                            (None, "Same as UI font"),
                            (Some(Inter), "Inter"),
                            (Some(OpenMono), "OpenMono"),
                            (Some(System), "System"),
                            (Some(Plex), "IBM Plex Sans"),
                            (Some(Lilex), "Lilex"),
                        ],
                        |t, v| t.content_font = v,
                        cx,
                    ),
                    self.appearance_menu(
                        "content-style",
                        p.content_style,
                        STYLES,
                        |t, v| t.content_style = v,
                        cx,
                    ),
                ),
            ))
            .child(row(
                "Code font",
                "Set the font for code and diffs",
                pair(
                    self.appearance_menu(
                        "code-font",
                        p.code_font,
                        &[
                            (OpenMono, "OpenMono"),
                            (Inter, "Inter"),
                            (System, "System"),
                            (Lilex, "Lilex"),
                            (Plex, "IBM Plex Sans"),
                        ],
                        |t, v| t.code_font = v,
                        cx,
                    ),
                    self.appearance_menu(
                        "code-style",
                        p.code_style,
                        STYLES,
                        |t, v| t.code_style = v,
                        cx,
                    ),
                ),
            ))
            .child(row(
                "Contrast",
                "Adjust how strongly text and controls stand out from the background",
                self.contrast_control(window, cx),
            ))
            .child(row(
                "Full width chats",
                "Use the full pane width for messages and the composer",
                self.appearance_switch(
                    "full-width",
                    p.full_width,
                    |s, v| s.appearance.full_width = v,
                    cx,
                ),
            ))
            .child(row(
                "Diff markers",
                "Show changes using colors or +/− markers",
                self.appearance_segments(
                    "diff-markers",
                    p.diff_markers,
                    &[(false, "Color"), (true, "+/−")],
                    |p, v| p.diff_markers = v,
                    cx,
                ),
            ))
            .child(row(
                "Use pointer cursors",
                "Change the cursor to a pointer over interactive elements",
                self.appearance_switch(
                    "pointer-cursors",
                    p.pointer_cursors,
                    |s, v| s.appearance.pointer_cursors = v,
                    cx,
                ),
            ))
            .child(row(
                "Customize colors",
                "Edit individual colors, reload a theme or restore defaults",
                div().child(
                    Button::new("custom-colors")
                        .debug_selector(|| "custom-colors".into())
                        .small()
                        .label("Customize")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.select_settings_section(SettingsSection::Colors, window, cx)
                        })),
                ),
            ))
    }
}
