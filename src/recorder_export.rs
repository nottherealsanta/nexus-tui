//! Saving a recording's exported audio or transcript to the user's Downloads.
//!
//! The directory is a parameter so tests never touch the real home directory.

use std::io::Write as _;
use std::path::{Path, PathBuf};

/// A filename-safe version of a recording title.
pub fn sanitize_title(title: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    for ch in title.chars() {
        let ch = match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => ' ',
            c if c.is_control() => ' ',
            c => c,
        };
        if ch.is_whitespace() {
            if !out.is_empty() && !space {
                out.push(' ');
                space = true;
            }
        } else {
            out.push(ch);
            space = false;
        }
    }
    let name = out.trim();
    if name.is_empty() {
        "recording".to_owned()
    } else {
        name.to_owned()
    }
}

/// `~/Downloads`, created if needed.
pub fn downloads_dir() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| !home.as_os_str().is_empty())
        .ok_or("No home directory")?;
    let dir = home.join("Downloads");
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("Creating {}: {error}", dir.display()))?;
    Ok(dir)
}

/// Write `bytes` to the first free `base.ext`, `base (2).ext`, `base (3).ext`…
/// and return the path written.
pub fn write_unique(dir: &Path, base: &str, ext: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    for n in 1..=1000 {
        let name = if n == 1 {
            format!("{base}.{ext}")
        } else {
            format!("{base} ({n}).{ext}")
        };
        let path = dir.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                file.write_all(bytes)
                    .map_err(|error| format!("Writing {}: {error}", path.display()))?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("Writing {}: {error}", path.display())),
        }
    }
    Err(format!(
        "Too many files named {base}.{ext} in {}",
        dir.display()
    ))
}

/// Save one export in `dir`; the callers pass `~/Downloads` and tests pass a
/// scratch directory.
pub fn save_export(dir: &Path, title: &str, ext: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("Creating {}: {error}", dir.display()))?;
    write_unique(dir, &sanitize_title(title), ext, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "nexus-recorder-export-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn sanitizes_path_characters_and_controls() {
        assert_eq!(
            sanitize_title("a/b\\c:d*e?f\"g<h>i|j"),
            "a b c d e f g h i j"
        );
        assert_eq!(sanitize_title("  Weekly   sync  "), "Weekly sync");
        assert_eq!(sanitize_title("line\nbreak\there"), "line break here");
        assert_eq!(sanitize_title(""), "recording");
        assert_eq!(sanitize_title("\u{7}"), "recording");
    }

    #[test]
    fn writes_export_bytes_to_a_temp_dir() {
        let dir = scratch("write");
        let path = save_export(&dir, "Weekly/sync", "txt", b"hello transcript").expect("export");
        assert_eq!(path, dir.join("Weekly sync.txt"));
        assert_eq!(std::fs::read(&path).unwrap(), b"hello transcript");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn collision_naming_adds_a_counter() {
        let dir = scratch("collision");
        let one = save_export(&dir, "Weekly sync", "wav", b"one").expect("first");
        let two = save_export(&dir, "Weekly sync", "wav", b"two").expect("second");
        let three = save_export(&dir, "Weekly sync", "wav", b"three").expect("third");
        assert_eq!(one, dir.join("Weekly sync.wav"));
        assert_eq!(two, dir.join("Weekly sync (2).wav"));
        assert_eq!(three, dir.join("Weekly sync (3).wav"));
        assert_eq!(std::fs::read(&one).unwrap(), b"one");
        assert_eq!(std::fs::read(&two).unwrap(), b"two");
        assert_eq!(std::fs::read(&three).unwrap(), b"three");
        let _ = std::fs::remove_dir_all(dir);
    }
}
