use settings::WelcomeWallpaper;

const WALLPAPER_PREVIEW: u32 = 440;
const WALLPAPER_DISPLAY: u32 = 3840;
const WALLPAPER_BASE_URL: &str =
    "https://raw.githubusercontent.com/olovalabs/shob/main/assets/wallpaper";
const MAX_STOCK_WALLPAPER_BYTES: u64 = 4 * 1024 * 1024;
const STOCK_WALLPAPERS: [(WelcomeWallpaper, &str, &str); 5] = [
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
];

fn custom_wallpaper_path() -> PathBuf {
    crate::paths::data_dir().join("welcome-wallpaper")
}

struct WallpaperAsset;

impl gpui::Asset for WallpaperAsset {
    type Source = (WelcomeWallpaper, u32);
    type Output = Option<Arc<gpui::RenderImage>>;

    fn load(
        (wallpaper, side): Self::Source,
        _: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            if wallpaper == WelcomeWallpaper::Custom {
                return crate::attachments::preview::decode(&custom_wallpaper_path(), side);
            }
            let (_, _, name) = STOCK_WALLPAPERS
                .iter()
                .find(|(choice, _, _)| *choice == wallpaper)?;
            let prefix = if side == WALLPAPER_PREVIEW {
                "previews/"
            } else {
                ""
            };
            let path = format!("{prefix}{name}");
            #[cfg(debug_assertions)]
            if let Some(image) = crate::attachments::preview::decode(
                &Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("assets/wallpaper")
                    .join(&path),
                side,
            ) {
                return Some(image);
            }
            smol::unblock(move || {
                static HTTP: std::sync::LazyLock<
                    Result<reqwest::blocking::Client, reqwest::Error>,
                > = std::sync::LazyLock::new(|| {
                    reqwest::blocking::Client::builder()
                        .connect_timeout(std::time::Duration::from_secs(5))
                        .timeout(std::time::Duration::from_secs(20))
                        .build()
                });
                let cache = crate::paths::state_dir()
                    .join("wallpaper-cache-v1")
                    .join(&path);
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
    }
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
        cx.drop_image(image, Some(window));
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
        self.wallpaper_importing = true;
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
                        .spawn(
                            async move { import_wallpaper(file.path(), &custom_wallpaper_path()) },
                        )
                        .await,
                )
            } else {
                None
            };
            let _ = state.update_in(cx, |this, window, cx| {
                this.wallpaper_importing = false;
                match result {
                    Some(Ok(())) => {
                        evict_wallpaper(WelcomeWallpaper::Custom, WALLPAPER_PREVIEW, window, cx);
                        if this.loaded_wallpaper.get() == Some(WelcomeWallpaper::Custom) {
                            evict_wallpaper(
                                WelcomeWallpaper::Custom,
                                WALLPAPER_DISPLAY,
                                window,
                                cx,
                            );
                        }
                        this.set_welcome_wallpaper(Some(WelcomeWallpaper::Custom), window, cx);
                    }
                    Some(Err(error)) => window.push_notification(
                        Notification::new()
                            .message(format!("Could not upload wallpaper: {error}"))
                            .with_type(NotificationType::Error),
                        cx,
                    ),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_appearance_tabs(&self, cx: &mut Context<Self>) -> Div {
        use gpui_component::button::ButtonVariants as _;
        div().flex().gap(px(6.0)).children(
            [
                (
                    SettingsSection::Appearance,
                    "appearance-style-tab",
                    "Visual style",
                ),
                (
                    SettingsSection::Wallpapers,
                    "appearance-wallpapers-tab",
                    "Wallpapers",
                ),
            ]
            .map(|(section, id, title)| {
                Button::new(id)
                    .small()
                    .ghost()
                    .selected(self.settings_section == section)
                    .label(title)
                    .debug_selector(move || id.into())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_settings_section(section, window, cx);
                    }))
            }),
        )
    }

    fn render_wallpapers(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let tokens = self.tokens(cx);
        let selected = self.settings.welcome_wallpaper;
        let mut gallery = div().flex().flex_wrap().gap(px(12.0));
        let custom = window
            .use_asset::<WallpaperAsset>(&(WelcomeWallpaper::Custom, WALLPAPER_PREVIEW), cx)
            .flatten();
        let mut preview_failed = false;
        let stock = STOCK_WALLPAPERS.map(|(choice, label, name)| {
            let preview = window.use_asset::<WallpaperAsset>(&(choice, WALLPAPER_PREVIEW), cx);
            preview_failed |= matches!(preview, Some(None));
            (Some(choice), label, name, preview.flatten())
        });
        for (choice, label, id, preview) in std::iter::once((None, "None", "wallpaper-none", None))
            .chain(stock)
            .chain(custom.map(|preview| {
                (
                    Some(WelcomeWallpaper::Custom),
                    "Custom",
                    "wallpaper-custom",
                    Some(preview),
                )
            }))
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
                    .w(px(196.0))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(if active { tokens.ring } else { tokens.border })
                    .hover(move |card| card.bg(tokens.card_hover))
                    .focus_visible(move |card| card.border_color(tokens.ring))
                    .child(
                        div()
                            .h(px(108.0))
                            .w_full()
                            .overflow_hidden()
                            .bg(tokens.chat().background)
                            .children(preview.map(|image| {
                                gpui::img(image)
                                    .size_full()
                                    .object_fit(gpui::ObjectFit::Cover)
                            })),
                    )
                    .child(
                        div()
                            .p(px(8.0))
                            .text_size(px(13.0))
                            .child(label)
                            .when(active, |label| label.text_color(tokens.ring)),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_welcome_wallpaper(choice, window, cx)
                    })),
            );
        }
        div().flex().flex_col().gap(px(14.0))
            .child(div().text_size(px(13.0)).text_color(tokens.text_secondary)
                .child("Choose an image for the new chat screen. It disappears when the conversation starts."))
            .child(gallery)
            .child(div().flex().flex_wrap().gap(px(8.0))
                .child(Button::new("upload-wallpaper")
                    .small()
                    .outline()
                    .label(if self.wallpaper_importing { "Uploading…" } else { "Upload image…" })
                    .disabled(self.wallpaper_importing)
                    .on_click(cx.listener(|this, _, window, cx| this.upload_wallpaper(window, cx))))
                .when(preview_failed, |actions| actions.child(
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
