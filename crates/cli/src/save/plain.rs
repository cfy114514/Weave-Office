//! Word's plain-text export produces UTF-8 with CRLF. For an in-place
//! edit retain the original encoding and line separators instead. Check
//! both directions: a legacy encoding guessed from a short snippet can
//! change when more text is added, even when every character encodes.

use crate::CliError;
use std::borrow::Cow;
use weave_text_format::{Format, LineEnding, TextEncoding, decode_raw, encode};
use wordcraft_engine::io::decode_text;

fn lossy() -> CliError {
    CliError::new(
        "encoding",
        "cannot edit this text file in place without a change of encoding or loss of data",
    )
    .suggest("use --out copy.txt to write a separate UTF-8 copy")
}

fn source(bytes: &[u8]) -> Result<(Cow<'_, str>, Format), CliError> {
    let make = |encoding, bom| Format {
        encoding,
        bom,
        line_ending: LineEnding::Lf,
    };
    // Word also recognizes unmarked UTF-16. Accept its interpretation only
    // if the original bytes can be reconstructed exactly.
    if bytes.contains(&0) && !bytes.starts_with(b"\xff\xfe") && !bytes.starts_with(b"\xfe\xff") {
        let text = decode_text(bytes);
        for encoding in [TextEncoding::Utf16Le, TextEncoding::Utf16Be] {
            let format = make(encoding, false);
            if encode(&text, format).is_ok_and(|v| v == bytes) {
                return Ok((Cow::Owned(text), format));
            }
        }
        return Err(lossy());
    }
    let (raw, encoding, bom) = decode_raw(bytes).map_err(|_| lossy())?;
    let format = make(encoding, bom);
    if matches!(encoding, TextEncoding::Legacy(_))
        && (decode_text(bytes) != raw || encode(&raw, format).map_err(|_| lossy())? != bytes)
    {
        return Err(lossy());
    }
    Ok((raw, format))
}

/// A plain-text save often already has the requested line endings. Require
/// both sides to agree, including the last line and any bare CR or LF.
fn only_crlf(text: &str) -> bool {
    text.split_inclusive('\n').all(|line| {
        let body = line.strip_suffix("\r\n").unwrap_or(line);
        !body.ends_with('\n') && !body.contains('\r')
    })
}

fn line_endings(raw: &str, exported: String) -> String {
    if !exported.contains('\n') || (raw.contains('\r') && only_crlf(raw) && only_crlf(&exported)) {
        return exported;
    }
    let normalized = exported.replace("\r\n", "\n");
    match weave_text_format::restore_line_endings(raw, &normalized) {
        Cow::Borrowed(_) => normalized,
        Cow::Owned(text) => text,
    }
}

pub(super) fn restore(bytes: &[u8], exported: String) -> Result<Vec<u8>, CliError> {
    let (raw, format) = source(bytes)?;
    // The document importer skips non-text controls. Do not silently drop
    // them from the original even if their encoding can be reproduced.
    if raw
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
    {
        return Err(lossy());
    }
    let text = line_endings(&raw, exported);
    // UTF-8 is already verified by String. Without a BOM or NUL it cannot
    // be interpreted as a marked file or as unmarked UTF-16 by Word.
    if format.encoding == TextEncoding::Utf8
        && !format.bom
        && !text.starts_with('\u{feff}')
        && !text.contains('\0')
    {
        return Ok(text.into_bytes());
    }
    let encoded = encode(&text, format).map_err(|_| lossy())?;
    if decode_text(&encoded) != text {
        return Err(lossy());
    }
    Ok(encoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_exports_match_normalizing_and_restoring_every_separator() {
        let mut samples = vec![String::new()];
        for _ in 0..3 {
            samples = samples
                .iter()
                .flat_map(|prefix| {
                    ["", "文🍀", "\n", "\r", "\r\n"].map(|part| format!("{prefix}{part}"))
                })
                .collect();
        }
        samples.sort();
        samples.dedup();
        for raw in &samples {
            for exported in &samples {
                let normalized = exported.replace("\r\n", "\n");
                let expected = weave_text_format::restore_line_endings(raw, &normalized);
                assert_eq!(
                    line_endings(raw, exported.clone()),
                    expected,
                    "original={raw:?} exported={exported:?}"
                );
            }
        }
    }

    #[test]
    fn utf8_crlf_reuses_the_export_without_losing_a_leading_bom_character() {
        let text = "第一行\r\nÄ\r\n🐦".repeat(512);
        let exported = text.as_ptr();
        let bytes = restore(b"old\r\ntext", text).unwrap();
        assert_eq!(bytes.as_ptr(), exported);
        assert_eq!(bytes, "第一行\r\nÄ\r\n🐦".repeat(512).as_bytes());

        // A marker newly typed at the start of a BOM-less file would be
        // consumed on reopen. The original byte check must still catch it.
        let marker = "\u{feff}text\r\n".to_owned();
        assert_eq!(
            restore(b"old\r\n", marker.clone()).unwrap_err().code,
            "encoding"
        );
        let marked = restore(b"\xef\xbb\xbfold\r\n", marker.clone()).unwrap();
        assert_eq!(decode_text(&marked), marker);
        assert!(restore(b"has\x1bcontrol\r\n", "changed\r\n".into()).is_err());
    }
}
