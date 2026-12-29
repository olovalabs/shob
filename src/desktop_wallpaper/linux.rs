use super::command;
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use ashpd::desktop::wallpaper::{SetOn, WallpaperRequest};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

const PLASMA_CURRENT: &str = r#"
var ds = desktopsForActivity(currentActivity());
if (ds.length) {
    var desktop = ds[0];
    for (var i = 0; i < ds.length; ++i) {
        if (ds[i].screen === 0) { desktop = ds[i]; break; }
    }
    desktop.currentConfigGroup = ["Wallpaper", desktop.wallpaperPlugin, "General"];
    print(desktop.readConfig("Image", ""));
}
"#;

#[derive(Clone, Copy)]
enum Desktop {
    Plasma,
    Gnome,
    Cinnamon,
    Mate,
    Xfce,
    Other,
}

impl Desktop {
    fn detect(desktops: &str) -> Self {
        desktops
            .split(':')
            .find_map(|name| match name.to_ascii_lowercase().as_str() {
                "kde" | "plasma" => Some(Self::Plasma),
                "gnome" | "unity" => Some(Self::Gnome),
                "x-cinnamon" | "cinnamon" => Some(Self::Cinnamon),
                "mate" => Some(Self::Mate),
                "xfce" => Some(Self::Xfce),
                _ => None,
            })
            .unwrap_or(Self::Other)
    }

    fn current_session() -> Self {
        Self::detect(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
    }
}

fn local_image(value: &str) -> Result<PathBuf> {
    let value = value.trim();
    if value.starts_with("file:") {
        return Url::parse(value)?
            .to_file_path()
            .map_err(|_| anyhow!("The desktop wallpaper is not a local file"));
    }
    let path = PathBuf::from(value);
    ensure!(
        path.is_absolute(),
        "The desktop does not report a static local wallpaper image"
    );
    Ok(path)
}

fn gvariant_string(value: &str) -> Result<String> {
    let mut chars = value.trim().chars();
    let quote = chars
        .next()
        .filter(|c| matches!(c, '\'' | '"'))
        .context("Missing desktop wallpaper setting")?;
    ensure!(
        chars.next_back() == Some(quote),
        "Invalid desktop wallpaper setting"
    );
    let mut result = String::new();
    while let Some(c) = chars.next() {
        result.push(if c == '\\' {
            match chars.next().context("Invalid desktop path escape")? {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                c => c,
            }
        } else {
            c
        });
    }
    Ok(result)
}

async fn gsettings_get(schema: &str, key: &str) -> Result<String> {
    gvariant_string(&command("gsettings", ["get", schema, key]).await?)
}

async fn gsettings_set(schema: &str, key: &str, value: &str) -> Result<()> {
    let quoted = format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"));
    command("gsettings", ["set", schema, key, &quoted]).await?;
    Ok(())
}

fn missing_command(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

async fn plasma_current() -> Result<String> {
    let args = [
        "org.kde.plasmashell",
        "/PlasmaShell",
        "org.kde.PlasmaShell.evaluateScript",
        PLASMA_CURRENT,
    ];
    for executable in ["qdbus6", "qdbus-qt6", "qdbus", "qdbus-qt5"] {
        match command(executable, args).await {
            Err(error) if missing_command(&error) => {}
            result => return result,
        }
    }
    bail!("Plasma needs qdbus to read the desktop wallpaper");
}

async fn xfce_properties() -> Result<String> {
    command("xfconf-query", ["-c", "xfce4-desktop", "-lv"]).await
}

fn xfce_images(properties: &str) -> impl Iterator<Item = (&str, &str)> {
    properties.lines().filter_map(|line| {
        let (key, value) = line.split_once(char::is_whitespace)?;
        (key.starts_with("/backdrop/") && key.ends_with("/last-image"))
            .then_some((key, value.trim_start()))
    })
}

async fn xfce_current() -> Result<PathBuf> {
    let properties = xfce_properties().await?;
    let read_property = |name| {
        properties.lines().find_map(|line| {
            let (key, value) = line.split_once(char::is_whitespace)?;
            (key == name).then_some(value.trim())
        })
    };
    let workspace = if read_property("/backdrop/single-workspace-mode") == Some("false") {
        command("xprop", ["-root", "_NET_CURRENT_DESKTOP"])
            .await
            .ok()
            .and_then(|output| {
                output
                    .rsplit_once('=')
                    .and_then(|(_, value)| value.trim().parse::<u32>().ok())
            })
    } else {
        Some(
            read_property("/backdrop/single-workspace-number")
                .and_then(|value| value.parse().ok())
                .unwrap_or(0),
        )
    };
    let selected = workspace.map(|number| format!("/workspace{number}/last-image"));
    let mut images = xfce_images(&properties);
    let (_, value) = images
        .find(|(key, _)| {
            selected
                .as_ref()
                .is_some_and(|suffix| key.ends_with(suffix))
        })
        .or_else(|| xfce_images(&properties).next())
        .context("Xfce does not report a static desktop wallpaper")?;
    local_image(value)
}

pub(crate) async fn current(dark: bool) -> Result<PathBuf> {
    let value = match Desktop::current_session() {
        Desktop::Plasma => plasma_current().await?,
        Desktop::Gnome => {
            let schema = "org.gnome.desktop.background";
            let dark_image = if dark {
                gsettings_get(schema, "picture-uri-dark").await.ok()
            } else {
                None
            };
            match dark_image.filter(|value| !value.is_empty()) {
                Some(value) => value,
                None => gsettings_get(schema, "picture-uri").await?,
            }
        }
        Desktop::Cinnamon => {
            gsettings_get("org.cinnamon.desktop.background", "picture-uri").await?
        }
        Desktop::Mate => gsettings_get("org.mate.background", "picture-filename").await?,
        Desktop::Xfce => return xfce_current().await,
        Desktop::Other => bail!(
            "This Linux desktop does not expose its current wallpaper to Shob. Upload the image file instead."
        ),
    };
    local_image(&value)
}

pub(crate) async fn set(path: PathBuf) -> Result<()> {
    let uri = || {
        Url::from_file_path(&path).map_err(|_| anyhow!("Could not create a desktop wallpaper URI"))
    };
    match Desktop::current_session() {
        Desktop::Plasma => match command("plasma-apply-wallpaperimage", [path.as_os_str()]).await {
            Ok(_) => return Ok(()),
            Err(error) if missing_command(&error) => {}
            Err(error) => return Err(error),
        },
        Desktop::Gnome => {
            let schema = "org.gnome.desktop.background";
            let uri = uri()?;
            gsettings_set(schema, "picture-uri", uri.as_str()).await?;
            if gsettings_get(schema, "picture-uri-dark").await.is_ok() {
                gsettings_set(schema, "picture-uri-dark", uri.as_str()).await?;
            }
            return Ok(());
        }
        Desktop::Cinnamon => {
            return gsettings_set(
                "org.cinnamon.desktop.background",
                "picture-uri",
                uri()?.as_str(),
            )
            .await;
        }
        Desktop::Mate => {
            return gsettings_set(
                "org.mate.background",
                "picture-filename",
                path.to_str().context("Invalid desktop wallpaper path")?,
            )
            .await;
        }
        Desktop::Xfce => {
            let properties = xfce_properties().await?;
            let mut images = xfce_images(&properties).peekable();
            if images.peek().is_some() {
                let path = path.to_str().context("Invalid desktop wallpaper path")?;
                for (key, _) in images {
                    command(
                        "xfconf-query",
                        ["-c", "xfce4-desktop", "-p", key, "-s", path],
                    )
                    .await?;
                }
                return Ok(());
            }
        }
        Desktop::Other => {}
    }
    portal_set(&path).await
}

async fn portal_set(path: &Path) -> Result<()> {
    let uri = Url::from_file_path(path)
        .map_err(|_| anyhow!("Could not create a desktop wallpaper URI"))?;
    let uri = ashpd::Uri::parse(uri.as_str())?;
    smol::future::race(
        async {
            WallpaperRequest::default()
                .set_on(SetOn::Background)
                .show_preview(true)
                .build_uri(&uri)
                .await?
                .response()?;
            Ok(())
        },
        async {
            smol::Timer::after(Duration::from_secs(120)).await;
            bail!("The desktop wallpaper portal did not respond")
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_wallpaper_readers_preserve_paths_without_fetching_urls() {
        for (value, expected) in [
            ("'file:///tmp/a%20b%27s.png'", "/tmp/a b's.png"),
            ("'/tmp/a\\'b.png'", "/tmp/a'b.png"),
            ("'/tmp/a\\\\b.png'", "/tmp/a\\b.png"),
        ] {
            assert_eq!(
                local_image(&gvariant_string(value).unwrap()).unwrap(),
                Path::new(expected)
            );
        }
        assert!(local_image("https://example.com/wallpaper.png").is_err());
        assert!(local_image("file://example.com/wallpaper.png").is_err());
        let mut images = xfce_images(
            "/backdrop/screen0/monitor0/workspace0/color  #fff\n/backdrop/screen0/monitor0/workspace0/last-image  /tmp/a b.png\n",
        );
        assert_eq!(images.next().unwrap().1, "/tmp/a b.png");
        assert!(images.next().is_none());
    }
}
