const THEME_COUNT: usize = PaletteScheme::ALL.len();

struct ThemeSwitcher {
    owner: gpui::WeakEntity<AppState>,
    focus: gpui::FocusHandle,
    geometry: Rc<std::cell::Cell<(Pixels, Pixels)>>,
    preview: usize,
    wallpapers: [Option<WelcomeWallpaper>; THEME_COUNT],
}

fn random_wallpaper_index(count: usize) -> usize {
    let mut random = [0; 8];
    let _ = getrandom::fill(&mut random);
    (u64::from_ne_bytes(random) % count as u64) as usize
}

fn theme_wallpaper_pairs() -> [Option<WelcomeWallpaper>; THEME_COUNT] {
    let mut pairs = [None; THEME_COUNT];
    for batch in pairs.chunks_mut(STOCK_WALLPAPERS.len()) {
        let mut wallpapers = STOCK_WALLPAPERS.map(|(choice, _, _)| choice);
        for i in (1..wallpapers.len()).rev() {
            wallpapers.swap(i, random_wallpaper_index(i + 1));
        }
        for (slot, wallpaper) in batch.iter_mut().zip(wallpapers) {
            *slot = Some(wallpaper);
        }
    }
    pairs
}

impl ThemeSwitcher {
    fn move_preview(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let next = (self.preview as isize + delta).rem_euclid(THEME_COUNT as isize) as usize;
        if self.apply(next, self.wallpapers[next], window, cx) {
            self.preview = next;
            cx.notify();
        }
    }

    fn shuffle_wallpaper(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.wallpapers[self.preview];
        let mut available = STOCK_WALLPAPERS
            .iter()
            .filter(|(choice, _, _)| Some(*choice) != current);
        let index = random_wallpaper_index(available.clone().count());
        let wallpaper = available.nth(index).map(|(choice, _, _)| *choice);
        if self.apply(self.preview, wallpaper, window, cx) {
            self.wallpapers[self.preview] = wallpaper;
            cx.notify();
        }
    }

    fn apply(
        &self,
        index: usize,
        wallpaper: Option<WelcomeWallpaper>,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let scheme = PaletteScheme::ALL[index];
        self.owner
            .update(cx, |this, cx| {
                this.set_palette_scheme(scheme, Some(window), cx);
                if this.palette_scheme != scheme {
                    return false;
                }
                this.set_welcome_wallpaper(wallpaper, window, cx);
                true
            })
            .unwrap_or(false)
    }
}

fn theme_preview_polygon(window: &mut Window, points: [Point<Pixels>; 4], color: Hsla) {
    let [first, rest @ ..] = points;
    let mut path = gpui::PathBuilder::fill();
    path.move_to(first);
    for vertex in rest {
        path.line_to(vertex);
    }
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn theme_preview_art(tokens: ThemeTokens, background: Hsla, ansi: [Hsla; 8]) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let at = |x, y| {
                gpui::point(
                    bounds.left() + bounds.size.width * x,
                    bounds.top() + bounds.size.height * y,
                )
            };
            let plate = [at(0.55, 0.0), at(1.0, 0.0), at(1.0, 1.0), at(0.33, 1.0)];
            theme_preview_polygon(window, plate, tokens.pane_bg);
            theme_preview_polygon(
                window,
                [plate[0], at(0.56, 0.0), at(0.34, 1.0), plate[3]],
                tokens.ring,
            );
            theme_preview_polygon(
                window,
                [
                    at(0.46, 0.19),
                    at(0.94, 0.19),
                    at(0.81, 0.79),
                    at(0.33, 0.79),
                ],
                tokens.ring,
            );
            theme_preview_polygon(
                window,
                [
                    at(0.464, 0.197),
                    at(0.935, 0.197),
                    at(0.806, 0.783),
                    at(0.335, 0.783),
                ],
                background,
            );
            for (i, color) in ansi.into_iter().enumerate() {
                let x = 0.44 + i as f32 * 0.052;
                theme_preview_polygon(
                    window,
                    [
                        at(x, 0.845),
                        at(x + 0.045, 0.845),
                        at(x + 0.033, 0.905),
                        at(x - 0.012, 0.905),
                    ],
                    color,
                );
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

impl Render for ThemeSwitcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scheme = PaletteScheme::ALL[self.preview];
        let mode = if theme::active_tokens(cx).is_dark {
            gpui_component::ThemeMode::Dark
        } else {
            gpui_component::ThemeMode::Light
        };
        let tokens = ThemeTokens::from_mode_with_scheme(mode, scheme);
        let terminal = theme::load_palette(scheme, mode.is_dark());
        let ansi = std::array::from_fn(|i| terminal.ansi_colors()[i + 1]);
        let choice = self.wallpapers[self.preview];
        let preview = choice.and_then(|choice| {
            window
                .use_asset::<WallpaperAsset>(&(choice, WALLPAPER_PREVIEW), cx)
                .flatten()
        });
        let (width, _) = self.geometry.get();
        let compact = width < px(475.0);
        let terminal_card = |label: &'static str| {
            div()
                .min_w_0()
                .flex_1()
                .overflow_hidden()
                .flex()
                .flex_col()
                .border_1()
                .border_color(tokens.card_border)
                .bg(terminal.background())
                .text_color(terminal.foreground())
                .font_family(MONO_FONT)
                .text_size(px(if compact { 9.0 } else { 11.0 }))
                .child(
                    div()
                        .px(px(6.0))
                        .py(px(3.0))
                        .bg(tokens.titlebar_bg)
                        .text_color(tokens.titlebar_fg)
                        .truncate()
                        .child(label),
                )
        };
        let lines = |values: &'static [(f32, usize)]| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .p(px(6.0))
                .children(values.iter().map(|&(width, color)| {
                    div()
                        .w(relative(width))
                        .h(px(2.0))
                        .bg(ansi[color].opacity(0.75))
                }))
        };
        let dashboard = div()
            .absolute()
            .left(relative(0.469))
            .right(relative(0.20))
            .top(relative(0.225))
            .bottom(relative(0.245))
            .flex()
            .gap(px(4.0))
            .child(
                terminal_card("Terminal")
                    .child(
                        div()
                            .px(px(6.0))
                            .pt(px(4.0))
                            .truncate()
                            .child("$ cargo check"),
                    )
                    .child(
                        div()
                            .px(px(6.0))
                            .text_color(ansi[1])
                            .truncate()
                            .child("✓ Finished"),
                    )
                    .child(lines(&[
                        (0.72, 5),
                        (0.50, 3),
                        (0.81, 4),
                        (0.60, 2),
                        (0.42, 1),
                    ])),
            )
            .when(!compact, |dashboard| {
                dashboard.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .flex_col()
                        .gap(px(4.0))
                        .child(terminal_card("Palette").child(lines(&[
                            (0.87, 0),
                            (0.65, 4),
                            (0.75, 2),
                        ])))
                        .child(
                            terminal_card("Activity").child(
                                div()
                                    .h_full()
                                    .px(px(5.0))
                                    .flex()
                                    .items_end()
                                    .gap(px(2.0))
                                    .children(
                                        [0.3, 0.6, 0.45, 0.78, 0.5, 0.9, 0.7, 0.38, 0.84, 0.57]
                                            .into_iter()
                                            .map(|height| {
                                                div()
                                                    .flex_1()
                                                    .h(relative(height))
                                                    .bg(ansi[5].opacity(0.8))
                                            }),
                                    ),
                            ),
                        ),
                )
            });
        div()
            .id("theme-switcher")
            .debug_selector(|| "theme-switcher".into())
            .track_focus(&self.focus)
            .role(gpui::Role::Group)
            .aria_label(format!("Theme switcher: {}", scheme.label()))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "left" => this.move_preview(-1, window, cx),
                    "right" => this.move_preview(1, window, cx),
                    "r" => this.shuffle_wallpaper(window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h((width * 0.48)
                        .clamp(px(132.0), px(320.0))
                        .min(window.viewport_size().height * 0.46))
                    .overflow_hidden()
                    .rounded(px(12.0))
                    .bg(tokens.pane_bg)
                    .children(preview.map(|wallpaper| {
                        img(wallpaper.image)
                            .absolute()
                            .inset_0()
                            .size_full()
                            .object_fit(ObjectFit::Cover)
                    }))
                    .child(theme_preview_art(tokens, terminal.background(), ansi))
                    .child(dashboard),
            )
    }
}

impl AppState {
    fn theme_switcher_geometry(&self, window: &Window) -> (Pixels, Pixels) {
        let viewport = window.viewport_size().width;
        let padding = gpui_component::window_paddings(window);
        let client_width = viewport - padding.left - padding.right;
        let workspace = self.active_view == ActiveView::Workspace;
        let sidebar = if workspace {
            self.docked_sidebar_width(viewport)
        } else if viewport >= px(720.0) {
            SETTINGS_NAV_WIDTH
        } else {
            px(0.0)
        };
        let available = (client_width - sidebar).max(px(1.0));
        let chat_split_width = self
            .focused_conversation_pane()
            .filter(|_| workspace)
            .and_then(|pane| self.chat_split_widths(pane, viewport - sidebar))
            .map(|(_, chat)| chat)
            .filter(|&chat| chat > px(0.0));
        let (left, width) = chat_split_width.map_or((sidebar, available), |chat| {
            (
                sidebar + px(4.0),
                chat.min((available - px(8.0)).max(px(1.0))),
            )
        });
        (
            (width - px(28.0)).clamp(px(1.0), px(700.0)),
            left + width / 2.0,
        )
    }

    fn open_theme_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let preview = PaletteScheme::ALL
            .iter()
            .position(|&scheme| scheme == self.palette_scheme)
            .expect("the current scheme is in the palette catalog");
        let mut wallpapers = theme_wallpaper_pairs();
        wallpapers[preview] = self.settings.welcome_wallpaper;
        let focus = cx.focus_handle();
        let owner = cx.weak_entity();
        let geometry = Rc::new(std::cell::Cell::new(self.theme_switcher_geometry(window)));
        self.shortcuts_ui.theme_switcher_geometry = Rc::downgrade(&geometry);
        let switcher = cx.new(|_| ThemeSwitcher {
            owner,
            focus: focus.clone(),
            geometry: geometry.clone(),
            preview,
            wallpapers,
        });
        window.open_dialog(cx, move |dialog, window, _| {
            let viewport = window.viewport_size();
            let (width, center) = geometry.get();
            dialog
                .width(width)
                .center_x(center)
                .margin_top(window_chrome::titlebar_inset(window) + px(56.0))
                .max_h((viewport.height - px(112.0)).max(px(120.0)))
                .p(px(0.0))
                .close_button(false)
                .child(switcher.clone())
        });
        focus.focus(window, cx);
    }
}
