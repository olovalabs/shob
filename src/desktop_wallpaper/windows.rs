use anyhow::{Context as _, Result, ensure};
use std::{
    ffi::OsString,
    os::windows::ffi::{OsStrExt as _, OsStringExt as _},
    path::PathBuf,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SPI_GETDESKWALLPAPER, SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE,
    SystemParametersInfoW,
};

pub(crate) async fn current(_: bool) -> Result<PathBuf> {
    smol::unblock(|| {
        let mut path = vec![0u16; 32768];
        // SPI_GETDESKWALLPAPER takes a writable UTF-16 buffer and its capacity in characters.
        let status = unsafe {
            SystemParametersInfoW(
                SPI_GETDESKWALLPAPER,
                path.len() as u32,
                path.as_mut_ptr().cast(),
                0,
            )
        };
        if status == 0 {
            return Err(std::io::Error::last_os_error())
                .context("Windows could not read the desktop wallpaper");
        }
        let end = path
            .iter()
            .position(|&unit| unit == 0)
            .context("Invalid desktop wallpaper path")?;
        ensure!(
            end != 0,
            "Windows does not report a static desktop wallpaper"
        );
        Ok(PathBuf::from(OsString::from_wide(&path[..end])))
    })
    .await
}

pub(crate) async fn set(path: PathBuf) -> Result<()> {
    smol::unblock(move || {
        let mut path = path.as_os_str().encode_wide().collect::<Vec<_>>();
        ensure!(!path.contains(&0), "Invalid desktop wallpaper path");
        path.push(0);
        // The export is a persistent BMP. SPI_SETDESKWALLPAPER reads the terminated path.
        let status = unsafe {
            SystemParametersInfoW(
                SPI_SETDESKWALLPAPER,
                0,
                path.as_mut_ptr().cast(),
                SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
            )
        };
        if status == 0 {
            return Err(std::io::Error::last_os_error())
                .context("Windows could not set the desktop wallpaper");
        }
        Ok(())
    })
    .await
}
