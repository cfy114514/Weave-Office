//! How a text file is stored on disk: its encoding, byte-order mark and line endings.
//!
//! The editor works on a `String` with `\n` line endings. Saving writes the text back in the
//! form it was read in, so opening and saving a file without editing it changes no bytes.

use encoding_rs::Encoding;
use std::path::Path;

/// Files larger than this are refused: the editor keeps the whole text in memory and lays it
/// out at once.
pub const MAX_BYTES: usize = 64 * 1024 * 1024;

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
    Ok(bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
}

impl LineEnding {
    pub fn label(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::CrLf => "CRLF",
        }
    }
}

/// The text encodings the editor reads and writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    /// Any single- or multi-byte legacy encoding encoding_rs can write (GBK, Shift_JIS, ...).
    Legacy(&'static Encoding),
}

impl TextEncoding {
    pub(crate) fn from_label(label: &str) -> Option<Self> {
        let encoding = Encoding::for_label_no_replacement(label.as_bytes())?;
        Some(if encoding == encoding_rs::UTF_8 {
            Self::Utf8
        } else if encoding == encoding_rs::UTF_16LE {
            Self::Utf16Le
        } else if encoding == encoding_rs::UTF_16BE {
            Self::Utf16Be
        } else {
            Self::Legacy(encoding)
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
            Self::Legacy(encoding) => encoding.name(),
        }
    }
}

/// The on-disk form of a text file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub encoding: TextEncoding,
    pub bom: bool,
    pub line_ending: LineEnding,
}

impl Default for Format {
    fn default() -> Self {
        Self {
            encoding: TextEncoding::Utf8,
            bom: false,
            line_ending: if cfg!(windows) {
                LineEnding::CrLf
            } else {
                LineEnding::Lf
            },
        }
    }
}

/// Decode `bytes` into editor text (`\n` line endings) and the format to write it back in.
pub fn decode(bytes: &[u8]) -> Result<(String, Format), String> {
    decode_source(bytes).map(|(text, format, _)| (text, format))
}

/// The third return value flags inputs that may not round-trip from the
/// normalized text alone.
pub(crate) fn decode_source(bytes: &[u8]) -> Result<(String, Format, bool), String> {
    if bytes.len() > MAX_BYTES {
        return Err(format!(
            "文件太大({} MB),文本编辑器最多打开 {} MB",
            bytes.len() / (1024 * 1024),
            MAX_BYTES / (1024 * 1024)
        ));
    }
    let (encoding, bom, body) = if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        (TextEncoding::Utf8, true, rest)
    } else if let Some(rest) = bytes.strip_prefix(b"\xFF\xFE") {
        (TextEncoding::Utf16Le, true, rest)
    } else if let Some(rest) = bytes.strip_prefix(b"\xFE\xFF") {
        (TextEncoding::Utf16Be, true, rest)
    } else {
        (sniff(bytes)?, false, bytes)
    };
    let decoder = match encoding {
        TextEncoding::Utf8 => encoding_rs::UTF_8,
        TextEncoding::Utf16Le => encoding_rs::UTF_16LE,
        TextEncoding::Utf16Be => encoding_rs::UTF_16BE,
        TextEncoding::Legacy(encoding) => encoding,
    };
    let text = decoder
        .decode_without_bom_handling_and_without_replacement(body)
        .ok_or_else(|| format!("文件包含无效的 {} 字符", encoding.label()))?;
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count();
    let line_ending = if lf == 0 {
        Format::default().line_ending
    } else if crlf * 2 > lf {
        LineEnding::CrLf
    } else {
        LineEnding::Lf
    };
    let text = if crlf > 0 {
        text.replace("\r\n", "\n")
    } else {
        text.into_owned()
    };
    Ok((
        text,
        Format {
            encoding,
            bom,
            line_ending,
        },
        (crlf > 0 && crlf != lf) || matches!(encoding, TextEncoding::Legacy(_)),
    ))
}

/// Whether `bytes` (the start of a file) look like text rather than a binary format.
pub fn looks_like_text(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(8192)];
    if head.starts_with(b"\xFF\xFE") || head.starts_with(b"\xFE\xFF") {
        return true;
    }
    if head.contains(&0) {
        return false;
    }
    // Control characters other than whitespace, backspace, form feed and escape mean binary.
    let control = head
        .iter()
        .filter(|&&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x08 | 0x0C | 0x1B))
        .count();
    control * 100 <= head.len()
}

fn sniff(bytes: &[u8]) -> Result<TextEncoding, String> {
    if !looks_like_text(bytes) {
        return Err("这不是文本文件,无法用文本编辑器打开".into());
    }
    if std::str::from_utf8(bytes).is_ok() {
        return Ok(TextEncoding::Utf8);
    }
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    let guess = detector.guess(None, chardetng::Utf8Detection::Allow);
    Ok(if guess == encoding_rs::UTF_8 {
        TextEncoding::Utf8
    } else {
        TextEncoding::Legacy(guess)
    })
}

/// Encode editor text in `format`. Characters the encoding cannot represent are an error, so
/// saving never silently replaces them.
pub fn encode(text: &str, format: Format) -> Result<Vec<u8>, String> {
    let owned;
    let text = if format.line_ending == LineEnding::CrLf {
        owned = text.replace('\n', "\r\n");
        owned.as_str()
    } else {
        text
    };
    let mut out = Vec::with_capacity(text.len() + 3);
    match format.encoding {
        TextEncoding::Utf8 => {
            if format.bom {
                out.extend_from_slice(b"\xEF\xBB\xBF");
            }
            out.extend_from_slice(text.as_bytes());
        }
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
            let little = format.encoding == TextEncoding::Utf16Le;
            if format.bom {
                out.extend_from_slice(if little { b"\xFF\xFE" } else { b"\xFE\xFF" });
            }
            for unit in text.encode_utf16() {
                out.extend_from_slice(&if little {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                });
            }
        }
        TextEncoding::Legacy(encoding) => {
            let (bytes, _, unmappable) = encoding.encode(text);
            if unmappable {
                return Err(format!(
                    "文本中有 {} 编码无法表示的字符,请改用 UTF-8 保存",
                    encoding.name()
                ));
            }
            out.extend_from_slice(&bytes);
        }
    }
    Ok(out)
}

/// A recovery file is reopened without an encoding hint. Make it self-describing
/// if the original encoding is ambiguous, or if an edit cannot round-trip.
pub(super) fn encode_draft(text: String, mut format: Format) -> Result<Vec<u8>, String> {
    match format.encoding {
        TextEncoding::Legacy(_) => {
            if let Ok(bytes) = encode(&text, format)
                && decode(&bytes).is_ok_and(|(decoded, _)| decoded == text)
            {
                return Ok(bytes);
            }
            format.encoding = TextEncoding::Utf8;
            format.bom = true;
        }
        TextEncoding::Utf8 => {
            format.bom |= text.starts_with('\u{feff}') || !looks_like_text(text.as_bytes());
            if !format.bom && format.line_ending == LineEnding::Lf {
                return Ok(text.into_bytes());
            }
        }
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => format.bom = true,
    }
    encode(&text, format)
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
            let bytes = encode_draft(text.to_owned(), Format::default()).unwrap();
            let (decoded, format) = decode(&bytes).unwrap();
            assert_eq!(decoded, text);
            assert!(format.bom);
        }
    }

    #[test]
    fn round_trips_every_supported_form_byte_for_byte() {
        let samples: Vec<Vec<u8>> = vec![
            b"plain\nlines\n".to_vec(),
            b"windows\r\nlines\r\n".to_vec(),
            b"\xEF\xBB\xBFbom\n".to_vec(),
            [
                b"\xFF\xFE".as_slice(),
                &"中文\n"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            ]
            .concat(),
            encoding_rs::GBK
                .encode("这是一段比较长的中文文本,用来检测编码。\n")
                .0
                .into_owned(),
            Vec::new(),
        ];
        for bytes in samples {
            let (text, format) = decode(&bytes).unwrap();
            assert!(!text.contains('\r'));
            assert_eq!(encode(&text, format).unwrap(), bytes, "{format:?}");
        }
    }

    #[test]
    fn refuses_malformed_bom_files_instead_of_inserting_replacement_characters() {
        for bytes in [
            b"\xEF\xBB\xBF\xFF".as_slice(),
            b"\xFF\xFEa",
            b"\xFE\xFF\xD8\x00",
        ] {
            assert!(decode(bytes).is_err());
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

    #[test]
    fn detects_legacy_chinese_and_refuses_binary() {
        let gbk = encoding_rs::GBK.encode("你好,世界。这是一个测试文件。\n").0;
        let (text, format) = decode(&gbk).unwrap();
        assert!(text.starts_with("你好"));
        assert!(matches!(format.encoding, TextEncoding::Legacy(_)));
        assert!(decode(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").is_err());
        assert!(!looks_like_text(b"PK\x03\x04\0\0"));
        assert!(looks_like_text("# 标题\n".as_bytes()));
    }

    #[test]
    fn legacy_encoding_refuses_unmappable_text() {
        let format = Format {
            encoding: TextEncoding::Legacy(encoding_rs::WINDOWS_1252),
            bom: false,
            line_ending: LineEnding::Lf,
        };
        assert!(encode("中文", format).is_err());
        assert_eq!(encode("abc\n", format).unwrap(), b"abc\n");
    }
}
