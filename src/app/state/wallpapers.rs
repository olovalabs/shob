use settings::WelcomeWallpaper;

const WALLPAPER_PREVIEW: u32 = 440;
const WALLPAPER_DISPLAY: u32 = 3840;
const WALLPAPER_BASE_URL: &str =
    "https://raw.githubusercontent.com/olovalabs/shob/main/assets/wallpaper";
const MAX_STOCK_WALLPAPER_BYTES: u64 = 4 * 1024 * 1024;
const STOCK_WALLPAPERS: [(WelcomeWallpaper, &str, &str); 8] = [
    (
        WelcomeWallpaper::SereneSummer,
        "Serene Summer",
        "serene-summer.webp",
    ),
    (
        WelcomeWallpaper::SunlitGarden,
        "Sunlit Garden",
        "sunlit-garden.webp",
    ),
    (
        WelcomeWallpaper::SunlitHibiscus,
        "Sunlit Hibiscus",
        "sunlit-hibiscus.webp",
    ),
    (
        WelcomeWallpaper::SunlitTabby,
        "Sunlit Tabby",
        "sunlit-tabby.webp",
    ),
    (
        WelcomeWallpaper::SunsetLake,
        "Sunset Lake",
        "sunset-lake.webp",
    ),
    (
        WelcomeWallpaper::GlowingBlueSakuraNight,
        "Glowing Blue Sakura Night",
        "glowing-blue-sakura-night.jpeg",
    ),
    (
        WelcomeWallpaper::RainyNightCat,
        "Rainy Night Cat",
        "rainy-night-cat.jpeg",
    ),
    (
        WelcomeWallpaper::WhiteAndBlackCats,
        "White and Black Cats",
        "white-and-black-cats.jpeg",
    ),
];

fn wallpaper_source_path(choice: WelcomeWallpaper) -> Option<PathBuf> {
    let file = match choice {
        WelcomeWallpaper::Custom => "welcome-wallpaper",
        WelcomeWallpaper::Desktop => "desktop-wallpaper-source",
        _ => return None,
    };
    Some(crate::paths::data_dir().join(file))
}

#[derive(Clone)]
struct WallpaperImage {
    image: Arc<gpui::RenderImage>,
    haze: Option<Arc<gpui::RenderImage>>,
    colors: Option<theme::WallpaperColors>,
}

enum WelcomeBackdrop {
    Wallpaper(WallpaperImage),
    Layer(gpui::Stateful<Div>),
}

impl WallpaperImage {
    fn new(image: Arc<gpui::RenderImage>, side: u32) -> Self {
        let (haze, colors) = if side == WALLPAPER_DISPLAY {
            (
                wallpaper_haze(&image),
                theme::WallpaperColors::sample(&image),
            )
        } else {
            (None, None)
        };
        Self {
            image,
            haze,
            colors,
        }
    }

    fn render(self, pane_id: usize, tokens: ThemeTokens) -> gpui::Stateful<Div> {
        let background = tokens.chat().background;
        let scrim = gpui::linear_gradient(
            180.0,
            gpui::linear_color_stop(background.opacity(0.89), 0.0),
            gpui::linear_color_stop(
                background.opacity(if tokens.is_dark { 0.61 } else { 0.57 }),
                0.52,
            ),
        );
        div()
            .id(("welcome-wallpaper", pane_id))
            .debug_selector(|| "welcome-wallpaper".into())
            .absolute()
            .inset_0()
            .overflow_hidden()
            .child(
                gpui::img(self.image)
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover),
            )
            .children(self.haze.map(|image| {
                gpui::img(image)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover)
            }))
            .child(div().absolute().inset_0().bg(scrim))
    }
}

fn wallpaper_haze(image: &gpui::RenderImage) -> Option<Arc<gpui::RenderImage>> {
    let bytes = image.as_bytes(0)?;
    let size = image.size(0);
    let (width, height) = (size.width.0 as u32, size.height.0 as u32);
    if width == 0 || height == 0 {
        return None;
    }
    let max = width.max(height);
    let w = (144 * width / max).max(1);
    let h = (144 * height / max).max(1);
    // Blur in premultiplied space so transparent uploads do not leave color fringes.
    let reduced = image::RgbaImage::from_fn(w, h, |x, y| {
        let x = (2 * x + 1) * width / (2 * w);
        let y = (2 * y + 1) * height / (2 * h);
        let offset = ((y * width + x) * 4) as usize;
        let alpha = u16::from(bytes[offset + 3]);
        let channel = |i| (u16::from(bytes[offset + i]) * alpha / 255) as u8;
        image::Rgba([channel(0), channel(1), channel(2), alpha as u8])
    });
    let mut haze = image::imageops::blur(&reduced, 3.5);
    let (w, h) = (haze.width() as f32, haze.height() as f32);
    for (x, y, pixel) in haze.enumerate_pixels_mut() {
        let alpha = u16::from(pixel[3]);
        if alpha == 0 {
            continue;
        }
        for channel in &mut pixel.0[..3] {
            *channel = (u16::from(*channel) * 255 / alpha).min(255) as u8;
        }
        let t = (1.0 - 0.65 * x as f32 / w - 0.9 * y as f32 / h).clamp(0.0, 1.0);
        pixel[3] = (f32::from(alpha) * 0.92 * t * t * (3.0 - 2.0 * t)).round() as u8;
    }
    Some(Arc::new(gpui::RenderImage::new([image::Frame::new(haze)])))
}

struct WallpaperAsset;

impl gpui::Asset for WallpaperAsset {
    type Source = (WelcomeWallpaper, u32);
    type Output = Option<WallpaperImage>;

    fn load(
        (wallpaper, side): Self::Source,
        _: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            load_requested_wallpaper(wallpaper, side)
                .await
                .map(|image| WallpaperImage::new(image, side))
        }
    }
}

async fn load_requested_wallpaper(
    wallpaper: WelcomeWallpaper,
    side: u32,
) -> Option<Arc<gpui::RenderImage>> {
    if let Some(path) = wallpaper_source_path(wallpaper) {
        return crate::attachments::preview::decode(&path, side);
    }
    let (_, _, name) = STOCK_WALLPAPERS
        .iter()
        .find(|(choice, _, _)| *choice == wallpaper)?;
    let preview = (side == WALLPAPER_PREVIEW).then(|| {
        let stem = name.rsplit_once('.').map_or(*name, |(stem, _)| stem);
        format!("previews/{stem}.webp")
    });
    #[cfg(debug_assertions)]
    {
        let path = preview.as_deref().unwrap_or(name);
        if let Some(image) = crate::attachments::preview::decode(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("assets/wallpaper")
                .join(path),
            side,
        ) {
            return Some(image);
        }
    }
    smol::unblock(move || {
        let path = preview.as_deref().unwrap_or(name);
        static HTTP: std::sync::LazyLock<Result<reqwest::blocking::Client, reqwest::Error>> =
            std::sync::LazyLock::new(|| {
                reqwest::blocking::Client::builder()
                    .connect_timeout(std::time::Duration::from_secs(5))
                    .timeout(std::time::Duration::from_secs(20))
                    .build()
            });
        let cache = crate::paths::state_dir()
            .join("wallpaper-cache-v1")
            .join(path);
        load_stock_wallpaper(&cache, side, || {
            let client = HTTP.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
            Ok(client
                .get(format!("{WALLPAPER_BASE_URL}/{path}"))
                .send()?
                .error_for_status()?)
        })
        .ok()
    })
    .await
}

fn load_stock_wallpaper(
    cache: &Path,
    side: u32,
    download: impl FnOnce() -> anyhow::Result<reqwest::blocking::Response>,
) -> anyhow::Result<Arc<gpui::RenderImage>> {
    use anyhow::Context as _;
    use std::io::{Read as _, Write as _};

    if let Some(image) = crate::attachments::preview::decode(cache, side) {
        return Ok(image);
    }
    let response = download()?;
    let limit = MAX_STOCK_WALLPAPER_BYTES;
    anyhow::ensure!(
        response
            .content_length()
            .is_none_or(|length| length <= limit),
        "Wallpaper download exceeds 4 MiB"
    );
    let mut bytes = Vec::new();
    response.take(limit + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= limit,
        "Wallpaper download exceeds 4 MiB"
    );
    let image = crate::attachments::preview::decode_raster(&bytes, side)
        .context("Invalid wallpaper image")?;
    let parent = cache
        .parent()
        .context("Missing wallpaper cache directory")?;
    std::fs::create_dir_all(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(&bytes)?;
    staged.persist(cache)?;
    Ok(image)
}

fn import_wallpaper(source: &Path, destination: &Path) -> anyhow::Result<()> {
    use std::io::{Read as _, Seek as _};

    let source = source.canonicalize()?;
    let (file, metadata) =
        crate::attachments::open_image_file(&source).map_err(anyhow::Error::msg)?;
    let limit = crate::attachments::preview::MAX_FILE_BYTES;
    anyhow::ensure!(metadata.len() <= limit, "The image exceeds 32 MiB");
    let parent = destination.parent().expect("wallpaper path has a parent");
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    let length = std::io::copy(&mut file.take(limit + 1), &mut temporary)?;
    anyhow::ensure!(length <= limit, "The image exceeds 32 MiB");
    temporary.rewind()?;
    anyhow::ensure!(
        crate::attachments::preview::decode_reader(&mut temporary, Some(length), WALLPAPER_PREVIEW)
            .is_some(),
        "Unsupported, invalid, or oversized image"
    );
    temporary.persist(destination)?;
    Ok(())
}

fn evict_wallpaper(choice: WelcomeWallpaper, side: u32, window: &mut Window, cx: &mut App) {
    let source = (choice, side);
    if let Some(Some(image)) = window.get_asset::<WallpaperAsset>(&source, cx) {
        cx.drop_image(image.image, Some(window));
        if let Some(haze) = image.haze {
            cx.drop_image(haze, Some(window));
        }
    }
    cx.remove_asset::<WallpaperAsset>(&source);
}

impl AppState {
    fn set_welcome_wallpaper(
        &mut self,
        choice: Option<WelcomeWallpaper>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.welcome_wallpaper != choice {
            if let Some(previous) = self.loaded_wallpaper.take() {
                evict_wallpaper(previous, WALLPAPER_DISPLAY, window, cx);
            }
            self.settings.welcome_wallpaper = choice;
            self.schedule_workspace_save(cx);
            cx.notify();
        }
    }

    fn upload_wallpaper(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.wallpaper_busy = true;
        cx.notify();
        cx.spawn_in(window, async move |state, cx| {
            let file = rfd::AsyncFileDialog::new()
                .add_filter(
                    "Images",
                    &[
                        "png", "jpg", "jpeg", "webp", "gif", "bmp", "tif", "tiff", "svg",
                    ],
                )
                .pick_file()
                .await;
            let result = if let Some(file) = file {
                Some(
                    cx.background_executor()
                        .spawn(async move {
                            import_wallpaper(
                                file.path(),
                                &wallpaper_source_path(WelcomeWallpaper::Custom).unwrap(),
                            )
                        })
                        .await,
                )
            } else {
                None
            };
            let _ = state.update_in(cx, |this, window, cx| {
                this.finish_wallpaper_import(WelcomeWallpaper::Custom, result, window, cx);
            });
        })
        .detach();
    }

    fn finish_wallpaper_import(
        &mut self,
        choice: WelcomeWallpaper,
        result: Option<anyhow::Result<()>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.wallpaper_busy = false;
        match result {
            Some(Ok(())) => {
                evict_wallpaper(choice, WALLPAPER_PREVIEW, window, cx);
                if self.loaded_wallpaper.get() == Some(choice) {
                    evict_wallpaper(choice, WALLPAPER_DISPLAY, window, cx);
                }
                self.set_welcome_wallpaper(Some(choice), window, cx);
            }
            Some(Err(error)) => window.push_notification(
                Notification::new()
                    .message(format!("Could not import wallpaper: {error:#}"))
                    .with_type(NotificationType::Error),
                cx,
            ),
            None => {}
        }
        cx.notify();
    }

    fn use_desktop_wallpaper(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.wallpaper_busy = true;
        cx.notify();
        let system_dark = ThemePreference::System
            .resolve_mode(window.appearance())
            .is_dark();
        cx.spawn_in(window, async move |state, cx| {
            let result = async {
                let source = crate::desktop_wallpaper::current(system_dark).await?;
                import_desktop_wallpaper(source).await
            }
            .await;
            let _ = state.update_in(cx, |this, window, cx| {
                this.finish_wallpaper_import(WelcomeWallpaper::Desktop, Some(result), window, cx);
            });
        })
        .detach();
    }

    fn apply_desktop_wallpaper(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(choice) = self.settings.welcome_wallpaper else {
            return;
        };
        self.wallpaper_busy = true;
        cx.notify();
        cx.spawn_in(window, async move |state, cx| {
            let result = async {
                let path = cx
                    .background_executor()
                    .spawn(async move {
                        let image = load_requested_wallpaper(choice, WALLPAPER_DISPLAY)
                            .await
                            .ok_or_else(|| anyhow::anyhow!("The selected image is unavailable"))?;
                        crate::desktop_wallpaper::export(
                            &image,
                            &crate::paths::data_dir().join("desktop-wallpapers"),
                        )
                    })
                    .await?;
                crate::desktop_wallpaper::set(path).await
            }
            .await;
            let _ = state.update_in(cx, |this, window, cx| {
                this.wallpaper_busy = false;
                let notice = match result {
                    Ok(()) => Notification::new()
                        .message("Desktop wallpaper updated")
                        .with_type(NotificationType::Success),
                    Err(error) => Notification::new()
                        .message(format!("Could not set desktop wallpaper: {error:#}"))
                        .with_type(NotificationType::Error),
                };
                window.push_notification(notice, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn render_appearance_tabs(
        &self,
        content_width: Pixels,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        use gpui_component::tab::{Tab, TabBar};

        let tokens = self.tokens(cx);
        let compact = content_width < px(338.0);
        let active = match self.settings_section {
            SettingsSection::Wallpapers => 1,
            SettingsSection::WallpaperOptions => 2,
            _ => 0,
        };
        div()
            .id("appearance-tab-group")
            .role(gpui::Role::TabList)
            .aria_label("Appearance")
            .flex()
            .child(
                TabBar::new("appearance-tabs")
                    .pill()
                    .when_else(compact, |tabs| tabs.xsmall(), |tabs| tabs.small())
                    .rounded_full()
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .bg(tokens.card_hover)
                    .p(px(3.0))
                    .w(px(if compact { 254.0 } else { 338.0 }))
                    .max_w_full()
                    .selected_index(active)
                    .children(
                        [
                            (
                                SettingsSection::Appearance,
                                "appearance-style-tab",
                                "Visual style",
                                "Visual style",
                                94.0,
                            ),
                            (
                                SettingsSection::Wallpapers,
                                "appearance-wallpapers-tab",
                                "Wallpapers",
                                "Wallpapers",
                                94.0,
                            ),
                            (
                                SettingsSection::WallpaperOptions,
                                "appearance-wallpaper-options-tab",
                                "Wallpaper options",
                                "Options",
                                134.0,
                            ),
                        ]
                        .map(|(section, id, title, short_title, width)| {
                            Tab::new()
                                .label(if compact { short_title } else { title })
                                .debug_selector(move || id.into())
                                .role(gpui::Role::Tab)
                                .aria_label(title)
                                .aria_selected(self.settings_section == section)
                                .tab_index(0)
                                .w(px(if compact { 79.0 } else { width }))
                                .cursor_pointer()
                                .on_key_down(cx.listener(
                                    move |this, event: &KeyDownEvent, window, cx| {
                                        if matches!(event.keystroke.key.as_str(), "enter" | "space")
                                        {
                                            this.select_settings_section(section, window, cx);
                                            cx.stop_propagation();
                                        }
                                    },
                                ))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.select_settings_section(section, window, cx);
                                }))
                        }),
                    ),
            )
    }

    fn render_wallpapers(
        &self,
        content_width: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let tokens = self.tokens(cx);
        let selected = self.settings.welcome_wallpaper;
        let columns = if content_width >= px(590.0) {
            3
        } else if content_width >= px(290.0) {
            2
        } else {
            1
        };
        let preview_height = px(if columns == 3 { 128.0 } else { 100.0 });
        let mut gallery = div().grid().grid_cols(columns).gap(px(12.0));
        let local = [
            (WelcomeWallpaper::Custom, "Custom", "wallpaper-custom"),
            (
                WelcomeWallpaper::Desktop,
                "Desktop wallpaper",
                "wallpaper-desktop",
            ),
        ]
        .map(|(choice, label, id)| {
            let preview =
                window.use_asset::<WallpaperAsset>(&(choice, WALLPAPER_PREVIEW), cx)??;
            Some((Some(choice), label, id, Some(preview)))
        });
        let mut preview_failed = false;
        let stock = STOCK_WALLPAPERS.map(|(choice, label, name)| {
            let preview = window.use_asset::<WallpaperAsset>(&(choice, WALLPAPER_PREVIEW), cx);
            preview_failed |= matches!(preview, Some(None));
            (Some(choice), label, name, preview.flatten())
        });
        for (choice, label, id, preview) in
            std::iter::once((None, "No wallpaper", "wallpaper-none", None))
                .chain(stock)
                .chain(local.into_iter().flatten())
        {
            let active = selected == choice;
            gallery = gallery.child(
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .aria_selected(active)
                    .tab_index(0)
                    .cursor_pointer()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(if active {
                        tokens.ring
                    } else {
                        tokens.card_border
                    })
                    .bg(if active {
                        tokens.sidebar_item_active
                    } else {
                        tokens.card_bg
                    })
                    .hover(move |card| card.bg(tokens.card_hover))
                    .focus_visible(move |card| card.border_color(tokens.ring))
                    .child(
                        div()
                            .h(preview_height)
                            .w_full()
                            .overflow_hidden()
                            .bg(tokens.window_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .map(|tile| match preview {
                                Some(image) => tile.child(
                                    gpui::img(image.image)
                                        .size_full()
                                        .object_fit(gpui::ObjectFit::Cover),
                                ),
                                None => tile.child(
                                    svg()
                                        .path(if choice.is_none() {
                                            "icons/square-dashed.svg"
                                        } else {
                                            "icons/chat-image.svg"
                                        })
                                        .size(px(24.0))
                                        .text_color(tokens.text_muted),
                                ),
                            }),
                    )
                    .child(
                        div()
                            .h(px(38.0))
                            .px(px(10.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(5.0))
                            .text_size(px(13.0))
                            .child(div().min_w_0().truncate().child(label))
                            .when(active, |caption| {
                                caption.text_color(tokens.sidebar_item_active_fg).child(
                                    svg()
                                        .path("icons/status-check.svg")
                                        .size(px(16.0))
                                        .flex_shrink_0()
                                        .text_color(tokens.ring),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_welcome_wallpaper(choice, window, cx)
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            this.set_welcome_wallpaper(choice, window, cx);
                            cx.stop_propagation();
                        }
                    })),
            );
        }
        div().flex().flex_col().gap(px(24.0))
            .child(div().flex().flex_col().gap(px(5.0))
                .child(div().text_size(px(22.0)).font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("New chat wallpaper"))
                .child(div().text_size(px(13.0)).text_color(tokens.text_secondary)
                    .child("Choose a background for new chats. It only appears before the first message."))
            )
            .child(gallery)
            .when(preview_failed, |page| page.child(div().self_start().child(
                Button::new("retry-wallpaper-previews")
                    .small().outline().label("Retry unavailable previews")
                    .on_click(|_, window, cx| {
                        for (choice, _, _) in STOCK_WALLPAPERS {
                            let source = (choice, WALLPAPER_PREVIEW);
                            if matches!(window.get_asset::<WallpaperAsset>(&source, cx), Some(None)) {
                                cx.remove_asset::<WallpaperAsset>(&source);
                            }
                        }
                        window.refresh();
                    }),
            )))
    }

    fn update_wallpaper_color_matching(&mut self, checked: bool, cx: &mut Context<Self>) {
        self.settings.match_wallpaper_colors = checked;
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn render_wallpaper_options(
        &self,
        narrow: bool,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        use gpui_component::button::ButtonVariants as _;
        let app = cx.weak_entity();
        let checked = self.settings.match_wallpaper_colors;
        let matching = div()
            .id("wallpaper-color-matching")
            .debug_selector(|| "match-wallpaper-colors".into())
            .role(gpui::Role::Button)
            .aria_label("Match wallpaper colors")
            .aria_selected(checked)
            .tab_index(0)
            .rounded_full()
            .focus_visible(move |control| control.bg(tokens.card_hover))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.update_wallpaper_color_matching(!checked, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                gpui_component::switch::Switch::new("match-wallpaper-colors")
                    .checked(checked)
                    .on_click(move |checked, _, cx| {
                        let _ = app.update(cx, |this, cx| {
                            this.update_wallpaper_color_matching(*checked, cx)
                        });
                    }),
            );
        let button = |id: &'static str, label| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .label(label)
                .disabled(self.wallpaper_busy)
        };

        div()
            .flex()
            .flex_col()
            .gap(px(18.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(22.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Wallpaper options"),
                    )
                    .child(div().text_size(px(13.0)).text_color(tokens.text_secondary)
                        .child("Add your own images, share them with your desktop, or match Shob’s colors to your wallpaper."))
                    .when(self.wallpaper_busy, |header| {
                        header.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(tokens.text_secondary)
                                .child("Working…"),
                        )
                    }),
            )
            .child(
                div()
                    .id("wallpaper-options")
                    .debug_selector(|| "wallpaper-options".into())
                    .flex()
                    .flex_col()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(tokens.card_border)
                    .bg(tokens.card_bg)
                    .child(
                        wallpaper_option_row(
                            "icons/file-plus.svg",
                            "Upload an image",
                            "Use a picture from this device.",
                            narrow,
                            tokens,
                            button("upload-wallpaper", "Upload image…")
                                .primary()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.upload_wallpaper(window, cx)
                                })),
                        )
                        .border_t(px(0.0)),
                    )
                    .child(wallpaper_option_row(
                        "icons/download.svg",
                        "Import from your desktop",
                        "Copy your current desktop wallpaper into Shob.",
                        narrow,
                        tokens,
                        button("use-desktop-wallpaper", "Use current desktop wallpaper")
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.use_desktop_wallpaper(window, cx)
                            })),
                    ))
                    .child(wallpaper_option_row(
                        "icons/monitor.svg",
                        "Apply to your desktop",
                        "Use the selected image on your device, too.",
                        narrow,
                        tokens,
                        button("set-desktop-wallpaper", "Set as desktop wallpaper")
                            .outline()
                            .disabled(
                                self.wallpaper_busy || self.settings.welcome_wallpaper.is_none(),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.apply_desktop_wallpaper(window, cx)
                            })),
                    ))
                    .child(wallpaper_option_row(
                        "icons/palette.svg",
                        "Match wallpaper colors",
                        "Tint the title bar, sidebar, and composer.",
                        false,
                        tokens,
                        matching,
                    )),
            )
    }
}

fn wallpaper_option_row(
    icon: &'static str,
    title: &'static str,
    description: &'static str,
    narrow: bool,
    tokens: ThemeTokens,
    action: impl IntoElement,
) -> Div {
    div()
        .flex()
        .gap(px(10.0))
        .p(px(12.0))
        .border_t_1()
        .border_color(tokens.border_subtle)
        .when_else(
            narrow,
            |row| row.flex_col(),
            |row| row.items_center().justify_between(),
        )
        .child(
            div()
                .flex()
                .items_center()
                .min_w_0()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(32.0))
                        .flex_shrink_0()
                        .rounded(px(8.0))
                        .bg(tokens.card_hover)
                        .child(
                            svg()
                                .path(icon)
                                .size(px(16.0))
                                .text_color(tokens.text_secondary),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .gap(px(3.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(tokens.text_secondary)
                                .child(description),
                        ),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .when(narrow, |action| action.self_end())
                .child(action),
        )
}

async fn import_desktop_wallpaper(source: PathBuf) -> anyhow::Result<()> {
    let destination = wallpaper_source_path(WelcomeWallpaper::Desktop).unwrap();
    #[cfg(not(target_os = "macos"))]
    return smol::unblock(move || import_wallpaper(&source, &destination)).await;
    #[cfg(target_os = "macos")]
    {
        let (source, destination, result) = smol::unblock(move || {
            let result = import_wallpaper(&source, &destination);
            (source, destination, result)
        })
        .await;
        if result.is_ok() {
            return result;
        }
        let staging = smol::unblock(tempfile::tempdir).await?;
        let converted = staging.path().join("desktop.jpg");
        crate::desktop_wallpaper::convert(&source, &converted).await?;
        smol::unblock(move || {
            let result = import_wallpaper(&converted, &destination);
            drop(staging);
            result
        })
        .await
    }
}

#[cfg(test)]
#[test]
fn wallpaper_haze_blurs_the_upper_left_and_fades_away() {
    let source = image::RgbaImage::from_fn(144, 144, |x, y| {
        let value = if (x + y) % 2 == 0 { 0 } else { 255 };
        image::Rgba([value, value, value, 255])
    });
    let source = gpui::RenderImage::new([image::Frame::new(source)]);
    let haze = wallpaper_haze(&source).unwrap();
    let bytes = haze.as_bytes(0).unwrap();
    let sample = |x: usize, y: usize| {
        let offset = (y * 144 + x) * 4;
        (bytes[offset], bytes[offset + 3])
    };
    let (tone, top_left) = sample(4, 4);
    assert!((110..=145).contains(&tone), "the checkerboard should blur");
    assert!(top_left > 200);
    let (_, middle) = sample(72, 72);
    assert!(middle > 0 && middle < top_left);
    assert_eq!(sample(143, 143).1, 0);
}

#[cfg(test)]
#[test]
fn wallpaper_download_caches_only_valid_images_and_works_offline() {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;

    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("wallpaper.webp");
    let fixture = dir.path().join("fixture.webp");
    image::RgbImage::new(8, 4).save(&fixture).unwrap();
    let wallpaper = std::fs::read(fixture).unwrap();
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap();
    for (body, length, valid) in [
        (&b"not an image"[..], 12, false),
        (&b""[..], MAX_STOCK_WALLPAPER_BYTES + 1, false),
        (&wallpaper, wallpaper.len() as u64, true),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/wallpaper.webp", listener.local_addr().unwrap());
        std::thread::scope(|scope| {
            let peer = scope.spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&socket);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() != 0 && line != "\r\n" {
                    line.clear();
                }
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                socket.write_all(body).unwrap();
            });
            let result = load_stock_wallpaper(&cache, WALLPAPER_PREVIEW, || {
                Ok(client.get(&url).send()?.error_for_status()?)
            });
            peer.join().unwrap();
            assert_eq!(result.is_ok(), valid);
        });
        assert_eq!(cache.exists(), valid);
    }
    assert_eq!(std::fs::read(&cache).unwrap(), wallpaper);
    assert!(
        load_stock_wallpaper(&cache, WALLPAPER_PREVIEW, || { anyhow::bail!("offline") }).is_ok()
    );
}

#[cfg(test)]
#[test]
fn wallpaper_import_keeps_the_last_valid_image() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("image.png");
    let destination = dir.path().join("welcome-wallpaper");
    std::fs::write(&original, APP_ICON_PNG).unwrap();
    import_wallpaper(&original, &destination).unwrap();
    std::fs::remove_file(&original).unwrap();
    assert!(crate::attachments::preview::decode(&destination, WALLPAPER_PREVIEW).is_some());
    std::fs::write(&original, b"not an image").unwrap();
    assert!(import_wallpaper(&original, &destination).is_err());
    assert_eq!(std::fs::read(&destination).unwrap(), APP_ICON_PNG);

    std::fs::File::create(&original)
        .unwrap()
        .set_len(crate::attachments::preview::MAX_FILE_BYTES + 1)
        .unwrap();
    assert!(import_wallpaper(&original, &destination).is_err());
    assert_eq!(std::fs::read(&destination).unwrap(), APP_ICON_PNG);

    image::RgbImage::new(8, 4).save(&original).unwrap();
    import_wallpaper(&original, &destination).unwrap();
    assert_eq!(
        std::fs::read(&destination).unwrap(),
        std::fs::read(&original).unwrap()
    );
}
