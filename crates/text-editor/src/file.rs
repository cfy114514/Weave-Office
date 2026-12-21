//! Text editor file loading, recovery and atomic publication.
use std::path::Path;

pub use weave_text_format::{
    Format, LineEnding, MAX_BYTES, TextEncoding, decode, encode, looks_like_text,
};
pub(crate) use weave_text_format::{MixedLines, decode_source, encode_with_lines};

/// Enforce the size limit before allocating and while reading. Skip special
/// files such as pipes rather than waiting for a writer on the UI thread.
pub(crate) fn read_bounded(path: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    use std::io::{Error, Read};
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(Error::other("不是普通文件"));
    }
    let too_large = || Error::other(format!("文件太大，最多打开 {} MB", limit >> 20));
    if metadata.len() > limit as u64 {
        return Err(too_large());
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize + 1);
    std::fs::File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(too_large());
    }
    let after = path.metadata()?;
    if metadata.len() != bytes.len() as u64
        || after.len() != metadata.len()
        || metadata.modified().ok() != after.modified().ok()
        || !after.is_file()
    {
        return Err(Error::other("读取期间文件已更改，请重新打开"));
    }
    Ok(bytes)
}

/// A recovery file is reopened without an encoding hint. Make it self-describing
/// if the original encoding is ambiguous, or if an edit cannot round-trip.
pub(super) fn encode_draft(
    text: String,
    mut format: Format,
    mixed: Option<&MixedLines>,
) -> Result<Vec<u8>, String> {
    match format.encoding {
        TextEncoding::Legacy(_) => {
            if let Ok(bytes) = encode_with_lines(&text, format, mixed)
                && decode(&bytes).is_ok_and(|(decoded, _)| decoded == text)
            {
                return Ok(bytes);
            }
            format.encoding = TextEncoding::Utf8;
            format.bom = true;
        }
        TextEncoding::Utf8 => {
            format.bom |= text.starts_with('\u{feff}') || !looks_like_text(text.as_bytes());
            if !format.bom && format.line_ending == LineEnding::Lf && mixed.is_none() {
                return Ok(text.into_bytes());
            }
        }
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => format.bom = true,
    }
    encode_with_lines(&text, format, mixed)
}

/// Write `bytes` to `path` through a temporary file in the same folder, so a failed save
/// never leaves a half-written file behind.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    // Renaming onto a symlink replaces the link itself, including broken links.
    let target;
    let path = if path.is_symlink() {
        target = path
            .canonicalize()
            .map_err(|error| format!("无法解析 {}：{error}", path.display()))?;
        target.as_path()
    } else {
        path
    };
    let permissions = match std::fs::metadata(path) {
        Ok(meta) if !meta.is_file() || meta.permissions().readonly() => {
            return Err(format!(
                "无法写入 {}：文件只读或不是普通文件",
                path.display()
            ));
        }
        Ok(meta) => Some(meta.permissions()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("无法检查 {}：{error}", path.display())),
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| format!("无法写入 {}:{error}", path.display()))?;
    temporary
        .write_all(bytes)
        .map_err(|error| format!("无法写入 {}:{error}", path.display()))?;
    if let Some(permissions) = permissions {
        temporary
            .as_file()
            .set_permissions(permissions)
            .map_err(|error| format!("无法保留 {} 的权限：{error}", path.display()))?;
    }
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| format!("无法写入 {}:{error}", path.display()))?;
    temporary
        .persist(path)
        .map_err(|error| format!("无法保存 {}:{}", path.display(), error.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_marks_leading_bom_and_binary_looking_text_as_utf8() {
        for text in ["\u{feff}heading", "a\0b", "\x07"] {
            let bytes = encode_draft(text.to_owned(), Format::default(), None).unwrap();
            let (decoded, format) = decode(&bytes).unwrap();
            assert_eq!(decoded, text);
            assert!(format.bom);
        }
    }

    #[test]
    fn bounded_reads_refuse_directories_and_oversized_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.txt");
        assert!(read_bounded(dir.path(), MAX_BYTES).is_err());
        std::fs::write(&path, b"1234").unwrap();
        assert_eq!(read_bounded(&path, 4).unwrap(), b"1234");
        assert!(read_bounded(&path, 3).is_err());
        std::fs::File::create(&path)
            .unwrap()
            .set_len(MAX_BYTES as u64 + 1)
            .unwrap();
        assert!(read_bounded(&path, MAX_BYTES).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_preserves_links_and_target_mode() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("source.txt");
        let link = dir.path().join("out.txt");
        symlink("source.txt", &link).unwrap();
        assert!(write_atomically(&link, b"broken").is_err());
        assert!(link.is_symlink());
        std::fs::write(&target, b"old").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
        write_atomically(&link, b"new").unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert_eq!(
            target.metadata().unwrap().permissions().mode() & 0o777,
            0o640
        );
    }
}
