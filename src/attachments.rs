//! File attachments for the Shob bottom input bar.
//!
//! Attachments are kept as files on disk (dropped files keep their original
//! path, clipboard images are written to a session temp directory) so the
//! app can create bounded previews and still send the original paths or bytes.

pub(crate) mod preview;

use base64::Engine as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{Image, ImageFormat};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// One file attached to a pane's input bar.
#[derive(Clone, Debug)]
pub struct AttachedFile {
    pub path: PathBuf,
    pub name: String,
    pub is_image: bool,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub(crate) rpc_mime: Option<&'static str>,
}

impl AttachedFile {
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        Some((self.width?, self.height?))
    }
}

/// Build an attachment for any regular file on disk.
pub fn from_path(path: &Path) -> Option<AttachedFile> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }

    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let image_dimensions = probe_dimensions(&path);
    let is_image = image_dimensions.is_some();
    let (dimensions, rpc_mime) = image_dimensions.unwrap_or_default();

    Some(AttachedFile {
        name: file_name(&path),
        path,
        is_image,
        width: dimensions.map(|(width, _)| width),
        height: dimensions.map(|(_, height)| height),
        rpc_mime,
    })
}

/// Persist a clipboard image into the attachment directory and return it as
/// an attachment.
pub fn from_clipboard_image(image: &Image) -> Option<AttachedFile> {
    let extension = extension_for(image.format);
    let directory = attachment_directory();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    let sequence = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let path = directory.join(format!("pasted-{stamp}-{sequence}.{extension}"));
    std::fs::write(&path, &image.bytes).ok()?;

    let mut attachment = from_path(&path)?;
    attachment.name = "Pasted image".to_string();
    Some(attachment)
}

/// Add an attachment to the list unless it is
/// already present. Returns whether it was added.
pub fn push_unique(attachments: &mut Vec<AttachedFile>, attachment: AttachedFile) -> bool {
    if attachments
        .iter()
        .any(|existing| existing.path == attachment.path)
    {
        return false;
    }
    attachments.push(attachment);
    true
}

/// One image path, quoted when it contains spaces. Agent CLIs auto-attach an
/// image path when it arrives as a paste, so this is delivered with bracketed
/// paste rather than typed text.
pub fn prompt_path(path: &Path) -> String {
    quote_path(path)
}

/// Interpret pasted text as one or more local file paths. File managers and
/// screenshot tools often put a plain path (or a `file://` URI) on the
/// clipboard instead of pixel data; treating it as an attachment avoids
/// pasting a path where an image was meant.
pub fn from_clipboard_text(text: &str) -> Vec<AttachedFile> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    if let Some(attachment) = attachment_from_token(trimmed) {
        return vec![attachment];
    }

    let mut attachments = Vec::new();
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(attachment) = attachment_from_token(line) {
            attachments.push(attachment);
        }
    }

    let mut unique: Vec<AttachedFile> = Vec::new();
    for attachment in attachments {
        push_unique(&mut unique, attachment);
    }
    unique
}

fn attachment_from_token(token: &str) -> Option<AttachedFile> {
    let token = token.trim();
    let token = token
        .strip_prefix("file://")
        .or_else(|| token.strip_prefix("file:"))
        .unwrap_or(token);
    let token = token.trim_matches(|character| character == '\'' || character == '"');
    let token = token.replace("\\ ", " ");
    if token.is_empty() {
        return None;
    }

    from_path(Path::new(&percent_decode(&token)))
}

/// The initial selection resolves legitimate symlinks. Reject replacements
/// (including FIFOs) on the actual handle used to probe, preview or send.
pub(crate) fn open_image_file(
    path: &Path,
) -> Result<(std::fs::File, std::fs::Metadata), &'static str> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        // A staged path may have been replaced since it was selected.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(|_| "could not open image")?;
    let metadata = file.metadata().map_err(|_| "could not inspect image")?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("image was replaced by a link");
        }
    }
    if !metadata.is_file() {
        return Err("not a regular image file");
    }
    Ok((file, metadata))
}

fn has_svg_tag(header: &[u8]) -> bool {
    let text = String::from_utf8_lossy(header).to_ascii_lowercase();
    text.contains("<svg")
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| "image".to_string())
}

fn attachment_directory() -> PathBuf {
    let directory = std::env::temp_dir().join("shob-attachments");
    let _ = std::fs::create_dir_all(&directory);
    directory
}

fn extension_for(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Svg => "svg",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
        ImageFormat::Ico => "ico",
        ImageFormat::Pnm => "pnm",
    }
}

type ImageProbe = (Option<(u32, u32)>, Option<&'static str>);

fn probe_dimensions(path: &Path) -> Option<ImageProbe> {
    use std::io::BufRead as _;

    let (file, _) = open_image_file(path).ok()?;
    let mut buffer = std::io::BufReader::new(file);
    let header = buffer.fill_buf().ok()?;
    if has_svg_extension(path) || has_svg_tag(&header[..header.len().min(1024)]) {
        return Some((None, None));
    }
    let mut reader = image::ImageReader::new(buffer);
    if let Ok(format) = image::ImageFormat::from_path(path) {
        reader.set_format(format);
    }
    let reader = reader.with_guessed_format().ok()?;
    let mime = reader.format().and_then(rpc_mime);
    Some((Some(reader.into_dimensions().ok()?), mime))
}

fn rpc_mime(format: image::ImageFormat) -> Option<&'static str> {
    match format {
        image::ImageFormat::Png => Some("image/png"),
        image::ImageFormat::Jpeg => Some("image/jpeg"),
        _ => None,
    }
}

pub(crate) const MAX_RPC_IMAGES: usize = 4;
const MAX_RPC_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// Blocking: read and encode only explicitly selected raster files on a worker.
/// Do not include payload bytes in errors or Shob's transcript.
pub(crate) fn encode_rpc_images(
    attachments: &[AttachedFile],
) -> Result<Vec<serde_json::Value>, String> {
    if attachments.len() > MAX_RPC_IMAGES {
        return Err("Send at most four PNG or JPEG images in one prompt.".into());
    }
    let mut remaining = MAX_RPC_IMAGE_BYTES;
    let mut images = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        let error = |why| format!("{}: {why}", attachment.name);
        let (file, metadata) = open_image_file(&attachment.path).map_err(error)?;
        if metadata.len() > remaining as u64 {
            return Err(error("images exceed 8 MiB total"));
        }
        let mut bytes = Vec::new();
        file.take(remaining as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| error("could not read image"))?;
        remaining = remaining
            .checked_sub(bytes.len())
            .ok_or_else(|| error("images exceed 8 MiB total"))?;
        let mime = image::guess_format(&bytes)
            .ok()
            .and_then(rpc_mime)
            .filter(|mime| Some(*mime) == attachment.rpc_mime)
            .ok_or_else(|| error("file is no longer the selected PNG or JPEG"))?;
        images.push(serde_json::json!({
            "type": "image",
            "mimeType": mime,
            "data": base64::engine::general_purpose::STANDARD.encode(bytes),
        }));
    }
    Ok(images)
}

fn has_svg_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
}

fn quote_path(path: &Path) -> String {
    let path = path.display().to_string();
    if path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_./-".contains(c))
    {
        path
    } else {
        format!(
            "\"{}\"",
            path.replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('$', "\\$")
                .replace('`', "\\`")
        )
    }
}

fn percent_decode(input: &str) -> String {
    fn hex(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }

    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(index + 1).copied().and_then(hex),
                bytes.get(index + 2).copied().and_then(hex),
            )
        {
            decoded.push(high * 16 + low);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "shob-attachment-test-{}-{name}",
            std::process::id()
        ))
    }

    fn write_png(path: &Path, width: u32, height: u32) {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 255]));
        image
            .save_with_format(path, image::ImageFormat::Png)
            .expect("write test png");
    }

    #[test]
    fn reads_dimensions_from_a_png() {
        let path = temp_path("dimensions.png");
        write_png(&path, 3, 2);

        let attachment = from_path(&path).expect("png should be accepted");
        assert_eq!(attachment.dimensions(), Some((3, 2)));
        assert!(attachment.name.ends_with("dimensions.png"));

        std::fs::remove_file(path).ok();
    }

    #[test]
    fn accepts_extensionless_images_by_magic_bytes() {
        let path = temp_path("screenshot");
        write_png(&path, 1, 1);

        assert!(from_path(&path).is_some());

        std::fs::remove_file(path).ok();
    }

    #[test]
    fn accepts_non_image_files() {
        let path = temp_path("notes.txt");
        std::fs::write(&path, b"not an image").unwrap();

        let attachment = from_path(&path).expect("file should be accepted");
        assert!(!attachment.is_image);

        std::fs::remove_file(path).ok();
    }

    #[test]
    fn native_rpc_encoding_uses_contents_and_keeps_non_jpeg_png_path_only() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("screenshot.bin");
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(4, 3)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(&png, bytes.get_ref()).unwrap();
        let jpeg = dir.path().join("photo.jpeg");
        image::DynamicImage::new_rgb8(2, 2).save(&jpeg).unwrap();
        let svg = dir.path().join("drawing.svg");
        std::fs::write(&svg, "<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();

        let attachments = [from_path(&png).unwrap(), from_path(&jpeg).unwrap()];
        let image = from_path(&svg).unwrap();
        assert!(image.is_image);
        assert!(image.rpc_mime.is_none());
        let images = encode_rpc_images(&attachments).unwrap();
        assert_eq!(images[0]["type"], "image");
        assert_eq!(images[0]["mimeType"], "image/png");
        assert_eq!(images[1]["mimeType"], "image/jpeg");
        for (record, path) in images.iter().zip([png, jpeg]) {
            let data = base64::engine::general_purpose::STANDARD
                .decode(record["data"].as_str().unwrap())
                .unwrap();
            assert_eq!(data, std::fs::read(path).unwrap());
        }
    }

    #[test]
    fn native_rpc_encoding_refuses_count_size_and_replaced_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("selected.png");
        write_png(&path, 2, 2);
        let attachment = from_path(&path).unwrap();
        assert!(
            encode_rpc_images(&vec![attachment.clone(); MAX_RPC_IMAGES + 1])
                .unwrap_err()
                .contains("at most four")
        );
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_RPC_IMAGE_BYTES as u64 + 1)
            .unwrap();
        assert!(
            encode_rpc_images(std::slice::from_ref(&attachment))
                .unwrap_err()
                .contains("8 MiB")
        );
        std::fs::write(&path, "replaced").unwrap();
        assert!(
            encode_rpc_images(&[attachment])
                .unwrap_err()
                .contains("no longer")
        );
    }

    #[cfg(unix)]
    #[test]
    fn native_rpc_encoding_refuses_a_replaced_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("selected.png");
        let replacement = dir.path().join("other.png");
        write_png(&path, 2, 2);
        write_png(&replacement, 4, 4);
        let attachment = from_path(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(replacement, path).unwrap();
        assert!(encode_rpc_images(&[attachment]).is_err());
    }

    #[test]
    fn prompt_path_quotes_paths_with_spaces() {
        assert_eq!(prompt_path(Path::new("/tmp/a.png")), "/tmp/a.png");
        assert_eq!(prompt_path(Path::new("/tmp/a b.png")), "\"/tmp/a b.png\"");
    }

    #[test]
    fn clipboard_path_text_becomes_an_attachment() {
        let path = temp_path("clipboard path.png");
        write_png(&path, 2, 2);
        let displayed = path.display().to_string();

        let plain = from_clipboard_text(&displayed);
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].path, std::fs::canonicalize(&path).unwrap());

        let uri = format!("file://{}", displayed.replace(' ', "%20"));
        assert_eq!(from_clipboard_text(&uri).len(), 1);
        assert_eq!(from_clipboard_text(&format!("\"{displayed}\"")).len(), 1);
        assert!(from_clipboard_text("just some text").is_empty());

        std::fs::remove_file(path).ok();
    }

    #[test]
    fn push_unique_dedupes_the_list() {
        let make = |index: usize| AttachedFile {
            path: PathBuf::from(format!("/tmp/{index}.png")),
            name: String::new(),
            is_image: false,
            width: None,
            height: None,
            rpc_mime: None,
        };

        let mut attachments = Vec::new();
        assert!(push_unique(&mut attachments, make(0)));
        assert!(!push_unique(&mut attachments, make(0)));
        for index in 1..12 {
            assert!(push_unique(&mut attachments, make(index)));
        }
        assert_eq!(attachments.len(), 12);
    }
}
