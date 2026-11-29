//! Local image files: directory allow-list and type check via magic bytes.

use std::io::Read;
use std::path::PathBuf;

use crate::error::{Error, Result};

/// Upper bound for image files we are willing to upload.
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Jpeg,
    Png,
    Gif,
}

impl ImageKind {
    pub fn mime(self) -> &'static str {
        match self {
            ImageKind::Jpeg => "image/jpeg",
            ImageKind::Png => "image/png",
            ImageKind::Gif => "image/gif",
        }
    }
}

pub fn sniff(header: &[u8]) -> Option<ImageKind> {
    if header.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageKind::Jpeg)
    } else if header.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageKind::Png)
    } else if header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a") {
        Some(ImageKind::Gif)
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct CheckedImage {
    /// Canonical path inside one of the allowed directories.
    pub path: PathBuf,
    pub kind: ImageKind,
}

/// Validate that `path` is a local JPEG/PNG/GIF inside one of `allowed_dirs`.
///
/// Symlinks are resolved before the directory check, so a link pointing outside
/// the allowed directories is rejected.
pub fn check_image(path: &str, allowed_dirs: &[PathBuf]) -> Result<CheckedImage> {
    if path.contains("://") {
        return Err(Error::Invalid(
            "Bilder müssen lokale Dateien sein – URLs werden nicht unterstützt.".into(),
        ));
    }
    let p = crate::config::expand_tilde(path);
    let canonical = p
        .canonicalize()
        .map_err(|e| Error::Invalid(format!("Bild {}: {e}", p.display())))?;
    let inside = allowed_dirs
        .iter()
        .filter_map(|d| d.canonicalize().ok())
        .any(|d| canonical.starts_with(&d));
    if !inside {
        let dirs: Vec<String> = allowed_dirs
            .iter()
            .map(|d| d.display().to_string())
            .collect();
        return Err(Error::Invalid(format!(
            "Bild {} liegt nicht in einem erlaubten Verzeichnis ({}). \
             Erlaubte Verzeichnisse werden in config.toml unter `media_dirs` festgelegt.",
            canonical.display(),
            dirs.join(", ")
        )));
    }
    let meta = std::fs::metadata(&canonical)?;
    if !meta.is_file() {
        return Err(Error::Invalid(format!(
            "{} ist keine Datei.",
            canonical.display()
        )));
    }
    if meta.len() > MAX_IMAGE_BYTES {
        return Err(Error::Invalid(format!(
            "Bild {} ist zu groß ({} Bytes, max. {MAX_IMAGE_BYTES}).",
            canonical.display(),
            meta.len()
        )));
    }
    let mut header = [0u8; 8];
    let n = std::fs::File::open(&canonical)?.read(&mut header)?;
    let kind = sniff(&header[..n]).ok_or_else(|| {
        Error::Invalid(format!(
            "{} ist kein JPEG-, PNG- oder GIF-Bild.",
            canonical.display()
        ))
    })?;
    Ok(CheckedImage {
        path: canonical,
        kind,
    })
}

pub fn read_image(img: &CheckedImage) -> Result<Vec<u8>> {
    let bytes = std::fs::read(&img.path)?;
    // Re-check after reading: the file could have changed since the draft was made.
    if sniff(&bytes) != Some(img.kind) {
        return Err(Error::Invalid(format!(
            "{} hat sich verändert und ist kein gültiges Bild mehr.",
            img.path.display()
        )));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    #[test]
    fn sniffs_types() {
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(ImageKind::Jpeg));
        assert_eq!(sniff(PNG), Some(ImageKind::Png));
        assert_eq!(sniff(b"GIF89a.."), Some(ImageKind::Gif));
        assert_eq!(sniff(b"<svg"), None);
        assert_eq!(sniff(b""), None);
    }

    #[test]
    fn enforces_allowed_dirs_and_type() {
        let allowed = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let good = allowed.path().join("a.png");
        std::fs::write(&good, PNG).unwrap();
        let fake = allowed.path().join("b.png");
        std::fs::write(&fake, b"not an image").unwrap();
        let outside = other.path().join("c.png");
        std::fs::write(&outside, PNG).unwrap();
        let dirs = vec![allowed.path().to_path_buf()];

        let ok = check_image(good.to_str().unwrap(), &dirs).unwrap();
        assert_eq!(ok.kind, ImageKind::Png);
        assert!(check_image(fake.to_str().unwrap(), &dirs).is_err());
        assert!(check_image(outside.to_str().unwrap(), &dirs).is_err());
        assert!(check_image("https://example.com/a.png", &dirs).is_err());

        // traversal and symlinks out of the allowed dir are rejected
        let traversal = format!(
            "{}/../{}/c.png",
            allowed.path().display(),
            other.path().file_name().unwrap().to_str().unwrap()
        );
        assert!(check_image(&traversal, &dirs).is_err());
        #[cfg(unix)]
        {
            let link = allowed.path().join("link.png");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(check_image(link.to_str().unwrap(), &dirs).is_err());
        }
    }
}
