use super::command;
use anyhow::{Context as _, Result, anyhow, ensure};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSScreen, NSWorkspace};
use objc2_foundation::{NSDictionary, NSString, NSURL};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

pub(crate) async fn current(_: bool) -> Result<PathBuf> {
    let main =
        MainThreadMarker::new().context("Wallpaper lookup requires the app's main thread")?;
    let screen = NSScreen::screens(main)
        .firstObject()
        .context("No primary display")?;
    let url = NSWorkspace::sharedWorkspace()
        .desktopImageURLForScreen(&screen)
        .context("macOS does not report a static image for the current desktop")?;
    ensure!(
        url.isFileURL(),
        "The current wallpaper is not a local image"
    );
    Ok(PathBuf::from(
        url.path()
            .context("Missing desktop wallpaper path")?
            .to_string(),
    ))
}

pub(crate) async fn set(path: PathBuf) -> Result<()> {
    let main =
        MainThreadMarker::new().context("Wallpaper updates require the app's main thread")?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(
        path.to_str().context("Invalid desktop wallpaper path")?,
    ));
    let workspace = NSWorkspace::sharedWorkspace();
    let screens = NSScreen::screens(main);
    ensure!(!screens.is_empty(), "No connected display");
    for screen in screens.to_vec() {
        let options = workspace
            .desktopImageOptionsForScreen(&screen)
            .unwrap_or_else(NSDictionary::new);
        // Use only AppKit's own options for this display, or an empty dictionary.
        unsafe { workspace.setDesktopImageURL_forScreen_options_error(&url, &screen, &options) }
            .map_err(|error| anyhow!("{}", error.localizedDescription()))?;
    }
    Ok(())
}

pub(crate) async fn convert(source: &Path, destination: &Path) -> Result<()> {
    command(
        "/usr/bin/sips",
        [
            OsStr::new("-s"),
            OsStr::new("format"),
            OsStr::new("jpeg"),
            OsStr::new("-s"),
            OsStr::new("formatOptions"),
            OsStr::new("95"),
            OsStr::new("-Z"),
            OsStr::new("3840"),
            source.as_os_str(),
            OsStr::new("--out"),
            destination.as_os_str(),
        ],
    )
    .await?;
    Ok(())
}
