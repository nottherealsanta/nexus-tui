//! What the file tab shows when a file is not text: the raw-image facts, or
//! Core's `415 not_text` answer for a binary or oversized file.
//!
//! Core's text route rejects anything that is not UTF-8 or that is over 1 MiB
//! with a 415 (`code: "not_text"`); its body names the guessed mime, the byte
//! size and why (`binary` or `too_large`). Missing fields are tolerated so an
//! older Core still yields a readable card.

use serde_json::Value;

/// Extensions shown in the image viewer, by path (case-insensitive).
pub const IMAGE_EXTENSIONS: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico"];

/// The key that hands the open file to the operating system's default app.
pub const OPEN_DEFAULT_KEY: &str = "o";

pub fn is_image_path(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            IMAGE_EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// Core said the text route cannot show the file (`415 not_text`). The status
/// or the code is the signal; the human `error` string is never parsed.
pub fn is_not_text(status: u16, code: Option<&str>) -> bool {
    status == 415 || code == Some("not_text")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    pub mime: Option<String>,
    pub size: Option<u64>,
    pub reason: String,
}

impl FileInfo {
    pub fn from_body(body: &Value) -> Self {
        let text = |key: &str| {
            body.get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        Self {
            mime: text("mime"),
            size: body.get("size").and_then(Value::as_u64),
            reason: text("reason").unwrap_or_else(|| "binary".into()),
        }
    }

    pub fn type_label(&self) -> &str {
        self.mime.as_deref().unwrap_or("unknown")
    }

    pub fn reason_label(&self) -> &'static str {
        reason_label(&self.reason)
    }
}

pub fn reason_label(reason: &str) -> &'static str {
    match reason {
        "too_large" => "File too large for the editor (max 1 MiB)",
        _ => "Binary file",
    }
}

/// A failed file read. A `not_text` answer keeps the facts for the info card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileError {
    pub message: String,
    pub info: Option<FileInfo>,
}

impl FileError {
    pub fn from_error(error: &crate::transport::Error) -> Self {
        if let crate::transport::Error::Api(api) = error {
            if is_not_text(api.status, api.code.as_deref()) {
                return Self {
                    message: api.to_string(),
                    info: Some(FileInfo::from_body(&api.body)),
                };
            }
        }
        Self {
            message: error.to_string(),
            info: None,
        }
    }

    pub fn is_not_found(&self) -> bool {
        message_is_not_found(&self.message)
    }
}

pub fn message_is_not_found(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.starts_with("http 404")
        || message.contains("not found")
        || message.contains("no such file")
        || message.contains("does not exist")
}

impl From<String> for FileError {
    fn from(message: String) -> Self {
        Self {
            message,
            info: None,
        }
    }
}

impl From<&str> for FileError {
    fn from(message: &str) -> Self {
        Self::from(message.to_owned())
    }
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// A decoded workspace image, its bytes as a data URL for the image viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileImage {
    pub data_url: String,
    pub width: u32,
    pub height: u32,
    pub size: u64,
    pub mime: Option<String>,
}

impl FileImage {
    /// Decode the raw bytes Core served; a bad image is an error for the tab.
    pub fn decode(bytes: Vec<u8>, mime: Option<String>) -> Result<Self, String> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let size = bytes.len() as u64;
        let decoded = image::load_from_memory(&bytes)
            .map_err(|error| format!("Could not read the image: {error}"))?;
        let mime = mime.unwrap_or_else(|| "application/octet-stream".to_owned());
        Ok(Self {
            data_url: format!("data:{mime};base64,{}", STANDARD.encode(&bytes)),
            width: decoded.width(),
            height: decoded.height(),
            size,
            mime: Some(mime),
        })
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// The image viewer's header: filename, pixel dimensions and file size.
pub fn image_caption(name: &str, width: u32, height: u32, size: u64) -> String {
    format!(
        "{name} \u{b7} {width}\u{d7}{height} \u{b7} {}",
        format_bytes(size)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_are_chosen_by_extension_case_insensitively() {
        for path in [
            "pic.png",
            "a/b/photo.JPG",
            "x.jpeg",
            "anim.gif",
            "logo.webp",
            "old.bmp",
            "icon.ico",
        ] {
            assert!(is_image_path(path), "{path}");
        }
        for path in [
            "a.rs",
            "README",
            "clip.mov",
            "notes.md",
            "archive.png.txt",
            "folder/",
        ] {
            assert!(!is_image_path(path), "{path}");
        }
    }

    #[test]
    fn not_text_is_the_415_or_its_code() {
        assert!(is_not_text(415, None));
        assert!(is_not_text(415, Some("not_text")));
        assert!(is_not_text(400, Some("not_text")));
        assert!(!is_not_text(500, Some("other")));
    }

    #[test]
    fn the_415_body_names_type_size_and_reason() {
        let info = FileInfo::from_body(&serde_json::json!({
            "error": "file is binary",
            "code": "not_text",
            "mime": "application/octet-stream",
            "size": 12345,
            "reason": "too_large"
        }));
        assert_eq!(info.type_label(), "application/octet-stream");
        assert_eq!(info.size, Some(12345));
        assert_eq!(
            info.reason_label(),
            "File too large for the editor (max 1 MiB)"
        );
    }

    #[test]
    fn a_415_body_with_missing_fields_still_makes_a_card() {
        let info = FileInfo::from_body(&serde_json::json!({ "code": "not_text" }));
        assert_eq!(info.type_label(), "unknown");
        assert_eq!(info.size, None);
        assert_eq!(info.reason_label(), "Binary file");
        assert_eq!(
            FileInfo::from_body(&serde_json::json!({"mime": null, "size": null})).reason_label(),
            "Binary file"
        );
    }

    #[test]
    fn a_415_answer_keeps_its_facts_for_the_card() {
        let api = crate::transport::ApiError {
            status: 415,
            message: "file is binary".into(),
            code: Some("not_text".into()),
            body: serde_json::json!({
                "error": "file is binary",
                "code": "not_text",
                "mime": "video/mp4",
                "size": 4096,
                "reason": "too_large"
            }),
        };
        let error = FileError::from_error(&crate::transport::Error::Api(api));
        let info = error.info.unwrap();
        assert_eq!(info.type_label(), "video/mp4");
        assert_eq!(info.size, Some(4096));
        assert_eq!(
            info.reason_label(),
            "File too large for the editor (max 1 MiB)"
        );

        // The code alone also marks it as not text, and missing fields default.
        let api = crate::transport::ApiError {
            status: 400,
            message: "not text".into(),
            code: Some("not_text".into()),
            body: serde_json::json!({"code": "not_text"}),
        };
        let error = FileError::from_error(&crate::transport::Error::Api(api));
        let info = error.info.unwrap();
        assert_eq!(info.type_label(), "unknown");
        assert_eq!(info.size, None);
    }

    #[test]
    fn the_image_header_has_the_name_dimensions_and_size() {
        assert_eq!(
            image_caption("photo.png", 640, 480, 1536),
            "photo.png \u{b7} 640\u{d7}480 \u{b7} 1.5 KiB"
        );
        assert_eq!(
            image_caption("a.bmp", 1, 2, 12),
            "a.bmp \u{b7} 1\u{d7}2 \u{b7} 12 B"
        );
    }

    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MiB");
    }
}
