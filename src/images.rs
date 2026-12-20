//! Local clipboard images; no daemon clipboard access.
use base64::{engine::general_purpose::STANDARD, Engine};
use ratatui_image::{
    picker::{Picker, ProtocolType},
    protocol::StatefulProtocol,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{hash_map::DefaultHasher, HashMap},
    hash::{Hash, Hasher},
    io::Cursor,
    time::Duration,
};
use tokio::io::AsyncReadExt;

const MAX_BYTES: usize = 8 * 1024 * 1024;
/// Both the composer strip and the timeline use the same small square
/// thumbnail: three rows (six columns).
pub const COMPOSER_THUMB_ROWS: usize = 3;
pub const COMPOSER_THUMB_COLS: usize = COMPOSER_THUMB_ROWS * 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    pub name: String,
    pub data_url: String,
}
impl Image {
    pub fn from_png(name: String, data: &[u8]) -> Result<Self, String> {
        if data.len() > MAX_BYTES {
            return Err("Images must be at most 8 MiB".into());
        }
        png::Decoder::new(Cursor::new(data))
            .read_info()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            name,
            data_url: format!("data:image/png;base64,{}", STANDARD.encode(data)),
        })
    }
}

/// One rendered preview in the timeline: `start` is its first line and `key`
/// identifies the message part whose protocol state is kept in [`Viewer`].
#[derive(Clone)]
pub struct Preview {
    pub start: usize,
    pub column: usize,
    pub width: usize,
    pub rows: usize,
    pub key: String,
    pub name: String,
    /// The bytes, when the message carries them (an image just sent, older
    /// history). Empty for a stored image, which is fetched by `artifact`.
    pub data_url: String,
    pub artifact: Option<String>,
}

struct Cached {
    data_url: u64,
    protocol: StatefulProtocol,
}

/// The picker and per-image protocol states used to draw previews.
///
/// `Picker::from_query_stdio` runs once at startup (after the alternate screen
/// is entered and before input is read); tests, `--dump-frame` and any terminal
/// that does not answer fall back to half-blocks.
pub struct Viewer {
    picker: Picker,
    states: HashMap<String, Cached>,
    failed: HashMap<String, u64>,
    /// Artifacts a drawn thumbnail needs and that were not asked for yet; the
    /// loop sends them to sync after the frame (`take_wanted`).
    wanted: Vec<String>,
    requested: std::collections::HashSet<String>,
}

impl Default for Viewer {
    fn default() -> Self {
        let mut picker = Picker::from_fontsize((10, 20));
        // Deterministic for tests and dumps; the interactive client replaces
        // this with the terminal's queried protocol.
        picker.set_protocol_type(ProtocolType::Halfblocks);
        Self {
            picker,
            states: HashMap::new(),
            failed: HashMap::new(),
            wanted: Vec::new(),
            requested: std::collections::HashSet::new(),
        }
    }
}

impl Viewer {
    pub fn set_picker(&mut self, picker: Picker) {
        if self.picker.protocol_type() != picker.protocol_type()
            || self.picker.font_size() != picker.font_size()
        {
            self.states.clear();
            self.failed.clear();
        }
        self.picker = picker;
    }

    /// The terminal cell size the picker uses, for fitting a file image.
    pub fn font_size(&self) -> (u16, u16) {
        self.picker.font_size()
    }

    /// Whether the terminal draws images with a protocol; half blocks are the
    /// deterministic test/dump fallback and make diagram rasters unreadable.
    pub fn has_image_protocol(&self) -> bool {
        self.picker.protocol_type() != ProtocolType::Halfblocks
    }

    /// The bytes to draw `preview` from: its own data URL, or its fetched
    /// artifact. A stored image not fetched yet is asked for once and drawn
    /// empty until it arrives (or stays empty if the fetch failed).
    pub fn preview_url<'a>(
        &mut self,
        preview: &'a Preview,
        fetched: &'a HashMap<String, Option<String>>,
    ) -> &'a str {
        let Some(id) = preview
            .artifact
            .as_ref()
            .filter(|_| preview.data_url.is_empty())
        else {
            return &preview.data_url;
        };
        match fetched.get(id) {
            Some(Some(url)) => url,
            Some(None) => "",
            None => {
                if self.requested.insert(id.clone()) {
                    self.wanted.push(id.clone());
                }
                ""
            }
        }
    }

    /// Artifacts to fetch, each once.
    pub fn take_wanted(&mut self) -> Vec<String> {
        std::mem::take(&mut self.wanted)
    }

    /// The protocol for `key`, decoding its data URL on first use. `None` means
    /// the image cannot be decoded (the marker in the text still shows).
    pub fn protocol(&mut self, key: &str, data_url: &str) -> Option<&mut StatefulProtocol> {
        self.protocol_for_clip(key, data_url, false)
    }

    /// Protocol escape sequences cannot be cropped by copying buffer cells.
    /// Use a separate half-block state when only part of an image is visible.
    pub fn protocol_for_clip(
        &mut self,
        key: &str,
        data_url: &str,
        clipped: bool,
    ) -> Option<&mut StatefulProtocol> {
        let halfblocks = clipped && self.picker.protocol_type() != ProtocolType::Halfblocks;
        let cache_key = if halfblocks {
            format!("{key}\0clipped")
        } else {
            key.to_owned()
        };
        let key = cache_key.as_str();
        let mut hasher = DefaultHasher::new();
        data_url.hash(&mut hasher);
        let hash = hasher.finish();
        if self
            .states
            .get(key)
            .is_some_and(|cached| cached.data_url == hash)
        {
            return self.states.get_mut(key).map(|cached| &mut cached.protocol);
        }
        self.states.remove(key);
        // A failed decode is only retried when the data changes.
        if self.failed.get(key) == Some(&hash) {
            return None;
        }
        let Some(image) = decode(data_url) else {
            self.failed.insert(key.to_owned(), hash);
            return None;
        };
        self.failed.remove(key);
        let protocol = if halfblocks {
            let mut picker = Picker::from_fontsize(self.picker.font_size());
            picker.set_protocol_type(ProtocolType::Halfblocks);
            picker.new_resize_protocol(image)
        } else {
            self.picker.new_resize_protocol(image)
        };
        self.states.insert(
            key.to_owned(),
            Cached {
                data_url: hash,
                protocol,
            },
        );
        self.states.get_mut(key).map(|cached| &mut cached.protocol)
    }
}

/// Cell size for a timeline attachment preview: the composer's small square
/// (cells are about twice as tall as they are wide), capped by the width.
pub fn preview_size(data_url: &str, available: usize) -> Option<(usize, usize)> {
    dimensions(data_url)?;
    Some(square_size(available, COMPOSER_THUMB_ROWS))
}

/// A square thumbnail in cells, given the width available and the row cap.
pub fn square_size(available: usize, max_rows: usize) -> (usize, usize) {
    let rows = (available / 2).clamp(1, max_rows.max(1));
    (rows * 2, rows)
}

/// The cell rectangle for an image in the tab: fit to the available cells,
/// centred later, never larger than its natural pixel size. `font` is the
/// cell size in pixels.
pub fn fit_size(
    width: u32,
    height: u32,
    avail_cols: u16,
    avail_rows: u16,
    font: (u16, u16),
) -> (u16, u16) {
    let (cell_w, cell_h) = (font.0.max(1) as f32, font.1.max(1) as f32);
    let (cols, rows) = (avail_cols.max(1) as f32, avail_rows.max(1) as f32);
    let scale = (cols * cell_w / width.max(1) as f32)
        .min(rows * cell_h / height.max(1) as f32)
        .min(1.0);
    let fitted_cols = (width as f32 * scale / cell_w).ceil().max(1.0);
    let fitted_rows = (height as f32 * scale / cell_h).ceil().max(1.0);
    (
        (fitted_cols as u16).min(avail_cols.max(1)),
        (fitted_rows as u16).min(avail_rows.max(1)),
    )
}

/// Image dimensions from a data URL, reading only the header where possible.
pub fn dimensions(data_url: &str) -> Option<(u32, u32)> {
    let payload = payload(data_url);
    // PNG's signature and IHDR are in the first 24 bytes; the first 44 base64
    // characters decode them without touching the rest of a large image.
    if let Some(head) = payload.get(..44) {
        if let Ok(bytes) = STANDARD.decode(head) {
            if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() >= 24 {
                let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
                let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
                if width > 0 && height > 0 {
                    return Some((width, height));
                }
            }
        }
    }
    let bytes = STANDARD.decode(payload).ok()?;
    image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

fn payload(data_url: &str) -> &str {
    data_url
        .split_once(',')
        .map(|(_, payload)| payload)
        .unwrap_or(data_url)
        .trim()
}

pub fn decode(data_url: &str) -> Option<image::DynamicImage> {
    let bytes = STANDARD.decode(payload(data_url)).ok()?;
    image::load_from_memory(&bytes).ok()
}

pub async fn clipboard() -> Result<Option<Image>, String> {
    if std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some() {
        return Err(SSH_ERROR.into());
    }
    let mut cmd;
    if cfg!(target_os = "macos") {
        cmd = tokio::process::Command::new("osascript");
        cmd.args(["-l", "JavaScript", "-e", r#"ObjC.import('AppKit');
const board = $.NSPasteboard.generalPasteboard;
let data = board.dataForType($.NSPasteboardTypePNG);
if (!data) { const tiff = board.dataForType($.NSPasteboardTypeTIFF); if (tiff) data = $.NSBitmapImageRep.imageRepWithData(tiff).representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $({})); }
if (data) { if (data.length > 8388608) throw Error('Image exceeds 8 MiB'); data.base64EncodedStringWithOptions(0).js; } else { ''; }"#]);
    } else if cfg!(target_os = "linux") {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            cmd = tokio::process::Command::new("wl-paste");
            cmd.args(["--no-newline", "--type", "image/png"]);
        } else {
            cmd = tokio::process::Command::new("xclip");
            cmd.args(["-selection", "clipboard", "-t", "image/png", "-o"]);
        }
    } else {
        return Err("Image paste is supported on macOS and Linux".into());
    }
    cmd.kill_on_drop(true)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = cmd.spawn().map_err(spawn_error)?;
    let stdout = child.stdout.take().ok_or("No clipboard output")?;
    let mut bytes = Vec::new();
    let limit = MAX_BYTES * 4 / 3 + 128;
    let read = async {
        stdout
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        child.wait().await
    };
    let status = tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .map_err(|_| "Clipboard read timed out")?
        .map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err("Clipboard image exceeds 8 MiB".into());
    }
    if !status.success() {
        // Linux clipboard tools exit nonzero when the requested image target is absent.
        // Try text instead; a text-only clipboard is not an image read error.
        if cfg!(target_os = "linux") {
            return Ok(None);
        }
        return Err("Could not read clipboard image".into());
    }
    if cfg!(target_os = "macos") {
        bytes = STANDARD
            .decode(String::from_utf8_lossy(&bytes).trim())
            .map_err(|e| e.to_string())?;
    }
    if bytes.is_empty() {
        return Ok(None);
    }
    Image::from_png("clipboard.png".into(), &bytes).map(Some)
}

pub const SSH_ERROR: &str =
    "Ctrl+V reads the local clipboard; over SSH use your terminal's paste shortcut";
/// Largest clipboard text Ctrl+V will insert.
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;

/// What one Ctrl+V found on the clipboard.
#[derive(Debug, Clone)]
pub enum Clip {
    Image(Image),
    Text(String),
    Empty,
}

fn spawn_error(e: std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound && cfg!(target_os = "linux") {
        let tool = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            "wl-paste"
        } else {
            "xclip"
        };
        return format!("Could not read the clipboard: {tool} is not installed");
    }
    format!("Could not read clipboard: {e}")
}

/// One clipboard read for Ctrl+V: an image if present, else text, else empty.
pub async fn clipboard_any() -> Result<Clip, String> {
    if let Some(image) = clipboard().await? {
        return Ok(Clip::Image(image));
    }
    let text = clipboard_text().await?;
    Ok(if text.is_empty() {
        Clip::Empty
    } else {
        Clip::Text(text)
    })
}

pub async fn clipboard_text() -> Result<String, String> {
    let mut cmd;
    if cfg!(target_os = "macos") {
        cmd = tokio::process::Command::new("pbpaste");
    } else if cfg!(target_os = "linux") {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            cmd = tokio::process::Command::new("wl-paste");
            cmd.args(["--no-newline", "--type", "text/plain"]);
        } else {
            cmd = tokio::process::Command::new("xclip");
            cmd.args(["-selection", "clipboard", "-o"]);
        }
    } else {
        return Err("Clipboard paste is supported on macOS and Linux".into());
    }
    cmd.kill_on_drop(true)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = cmd.spawn().map_err(spawn_error)?;
    let stdout = child.stdout.take().ok_or("No clipboard output")?;
    let mut bytes = Vec::new();
    let read = async {
        stdout
            .take(MAX_TEXT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        child.wait().await
    };
    let status = tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .map_err(|_| "Clipboard read timed out")?
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_TEXT_BYTES {
        return Err("Clipboard text exceeds 1 MiB".into());
    }
    if !status.success() {
        // wl-paste/xclip fail when the clipboard has no text target.
        return Ok(String::new());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_are_square_and_respect_the_width_and_row_cap() {
        assert_eq!(square_size(0, 14), (2, 1));
        assert_eq!(square_size(20, 14), (20, 10));
        assert_eq!(square_size(200, 14), (28, 14));
        assert_eq!(square_size(100, COMPOSER_THUMB_ROWS), (6, 3));
        assert_eq!(COMPOSER_THUMB_COLS, COMPOSER_THUMB_ROWS * 2);
    }

    #[test]
    fn a_file_image_fits_the_tab_without_upscaling() {
        // A tiny image keeps its natural cell size.
        assert_eq!(fit_size(20, 40, 80, 20, (10, 20)), (2, 2));
        // A large image is fit to the available cells on its limiting side.
        assert_eq!(fit_size(1000, 1000, 20, 10, (10, 20)), (20, 10));
        assert_eq!(fit_size(4000, 1000, 20, 20, (10, 20)), (20, 3));
        // Never below one cell.
        assert_eq!(fit_size(1, 1, 1, 1, (10, 20)), (1, 1));
    }
}
