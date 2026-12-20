//! Output directory layout: folder and file names, sanitizing, atomic writes.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

const MAX_NAME_LEN: usize = 80;

/// Makes a string safe to use as a single folder name on Linux and Windows.
pub fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let mut result = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if result.chars().count() > MAX_NAME_LEN {
        result = result.chars().take(MAX_NAME_LEN).collect();
    }
    let result = result
        .trim_end_matches(['.', ' '])
        .trim_start_matches('.')
        .trim()
        .to_string();
    if result.is_empty() {
        "untitled".to_string()
    } else {
        result
    }
}

pub fn entry_folder_name(number: i64, title: &str) -> String {
    format!("{number:04}_{}", sanitize(title))
}

pub fn file_prefix(entry_number: i64, iteration_number: i64) -> String {
    format!("{entry_number:04}_{iteration_number:02}")
}

pub fn meta_filename(entry_number: i64, iteration_number: i64) -> String {
    format!("{}_meta.json", file_prefix(entry_number, iteration_number))
}

pub fn image_filename(entry_number: i64, iteration_number: i64, variant: i64, ext: &str) -> String {
    format!(
        "{}_image-{variant}.{ext}",
        file_prefix(entry_number, iteration_number)
    )
}

pub fn entry_dir(output_dir: &Path, concept_folder: &str, entry_folder: &str) -> PathBuf {
    output_dir.join(concept_folder).join(entry_folder)
}

/// Writes a file via a temporary file and rename, so readers never see a partial file.
pub fn write_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    let dir = path.parent().context("path has no parent")?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.tmp",
        path.file_name()
            .context("path has no file name")?
            .to_string_lossy()
    ));
    std::fs::write(&tmp, contents).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("renaming to {}", path.display()))?;
    Ok(())
}

/// Detects the image format from its magic bytes; used to verify downloaded images.
pub fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// Renames a folder inside `parent`. The new name must not exist yet.
pub fn rename_folder(parent: &Path, old: &str, new: &str) -> Result<()> {
    if old == new {
        return Ok(());
    }
    let from = parent.join(old);
    let to = parent.join(new);
    if to.exists() {
        bail!("folder {} already exists", to.display());
    }
    if from.exists() {
        std::fs::rename(&from, &to)
            .with_context(|| format!("renaming {} to {}", from.display(), to.display()))?;
    } else {
        std::fs::create_dir_all(&to)?;
    }
    Ok(())
}

pub fn remove_folder(path: &Path) -> Result<()> {
    if path.exists() {
        std::fs::remove_dir_all(path).with_context(|| format!("deleting {}", path.display()))?;
    }
    Ok(())
}

pub fn remove_file(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result.with_context(|| format!("deleting {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_names() {
        assert_eq!(sanitize("Ancient Observatory"), "Ancient Observatory");
        assert_eq!(sanitize("a/b\\c:d*e?"), "a b c d e");
        assert_eq!(sanitize(".."), "untitled");
        assert_eq!(sanitize("  name.  "), "name");
        assert_eq!(sanitize(&"x".repeat(200)).len(), MAX_NAME_LEN);
        assert_eq!(
            entry_folder_name(1, "Forgotten Temple"),
            "0001_Forgotten Temple"
        );
        assert_eq!(image_filename(1, 2, 3, "png"), "0001_02_image-3.png");
    }
}
