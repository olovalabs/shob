use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
#[path = "desktop_wallpaper/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "desktop_wallpaper/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "desktop_wallpaper/windows.rs"]
mod platform;

#[cfg(target_os = "macos")]
pub(crate) use platform::convert;
pub(crate) use platform::{current, set};

pub(crate) fn export(image: &gpui::RenderImage, directory: &Path) -> anyhow::Result<PathBuf> {
    use anyhow::Context as _;
    use sha2::{Digest as _, Sha256};

    let bytes = image
        .as_bytes(0)
        .context("The wallpaper has no still image")?;
    let size = image.size(0);
    let (width, height) = (size.width.0 as u32, size.height.0 as u32);
    let mut hash = Sha256::new();
    hash.update(width.to_le_bytes());
    hash.update(height.to_le_bytes());
    hash.update(bytes);
    let (extension, format) = if cfg!(windows) {
        ("bmp", image::ImageFormat::Bmp)
    } else {
        ("png", image::ImageFormat::Png)
    };
    let path = std::path::absolute(directory)?.join(format!("{:x}.{extension}", hash.finalize()));
    if path.is_file() {
        return Ok(path);
    }

    // Desktop services may keep the path instead of copying the image.
    std::fs::create_dir_all(directory)?;
    let mut output = tempfile::NamedTempFile::new_in(directory)?;
    let mut pixels = Vec::with_capacity(bytes.len() / 4 * 3);
    for &[b, g, r, alpha] in bytes.as_chunks::<4>().0 {
        let opaque = |channel| (u16::from(channel) * u16::from(alpha) / 255) as u8;
        pixels.extend([opaque(r), opaque(g), opaque(b)]);
    }
    let frame =
        image::RgbImage::from_raw(width, height, pixels).context("Invalid wallpaper image")?;
    image::DynamicImage::ImageRgb8(frame).write_to(output.as_file_mut(), format)?;
    output.persist(&path)?;
    Ok(path)
}

#[cfg(unix)]
async fn command(
    program: &str,
    args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>,
) -> anyhow::Result<String> {
    use anyhow::Context as _;
    use smol::io::AsyncReadExt as _;
    use std::{process::Stdio, time::Duration};

    smol::future::race(
        async {
            let mut child = async_process::Command::new(program)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .with_context(|| format!("Could not start {program}"))?;
            const LIMIT: u64 = 256 * 1024;
            let mut output = Vec::new();
            child
                .stdout
                .take()
                .context("Missing command output")?
                .take(LIMIT + 1)
                .read_to_end(&mut output)
                .await?;
            anyhow::ensure!(
                output.len() as u64 <= LIMIT,
                "{program} returned too much data"
            );
            anyhow::ensure!(
                child.status().await?.success(),
                "{program} could not access the desktop wallpaper"
            );
            Ok(String::from_utf8(output)?)
        },
        async {
            smol::Timer::after(Duration::from_secs(15)).await;
            anyhow::bail!("{program} did not respond")
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_wallpaper_export_is_persistent_and_preserves_color() {
        let directory = tempfile::tempdir().unwrap();
        let pixels =
            image::RgbaImage::from_vec(2, 1, vec![3, 41, 220, 255, 20, 100, 240, 128]).unwrap();
        let render = gpui::RenderImage::new([image::Frame::new(pixels)]);
        let path = export(&render, directory.path()).unwrap();
        assert_eq!(path, export(&render, directory.path()).unwrap());
        drop(render);
        let pixels = image::open(path).unwrap().into_rgb8();
        assert_eq!(pixels.dimensions(), (2, 1));
        assert_eq!(pixels.into_raw(), [220, 41, 3, 120, 50, 10]);
    }
}
