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

pub(super) fn restore(bytes: &[u8], edited: &str) -> Result<Vec<u8>, CliError> {
    let (raw, format) = source(bytes)?;
    // The document importer skips non-text controls. Do not silently drop
    // them from the original even if their encoding can be reproduced.
    if raw
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
    {
        return Err(lossy());
    }
    let text = line_endings(&raw, edited);
    let encoded = encode(&text, format).map_err(|_| lossy())?;
    if decode_text(&encoded) != text {
        return Err(lossy());
    }
    Ok(encoded)
}

fn line_endings<'a>(raw: &str, edited: &'a str) -> Cow<'a, str> {
    if !raw.contains('\r') {
        return Cow::Borrowed(edited);
    }
    let mut endings = Vec::new();
    let mut chars = raw.bytes().peekable();
    while let Some(b) = chars.next() {
        match b {
            b'\r' if chars.next_if_eq(&b'\n').is_some() => endings.push(0u8),
            b'\r' => endings.push(1),
            b'\n' => endings.push(2),
            _ => {}
        }
    }
    let separators = ["\r\n", "\r", "\n"];
    let mut out = String::with_capacity(edited.len() + endings.len());
    let mut lines = edited.split('\n');
    out.push_str(lines.next().unwrap_or_default());
    for (index, line) in lines.enumerate() {
        // Preserve mixed endings by line number. Extra lines use the last
        // separator in the source, including when appending to a CR-only file.
        let sep = endings
            .get(index)
            .or_else(|| endings.last())
            .copied()
            .unwrap_or(2);
        out.push_str(separators[sep as usize]);
        out.push_str(line);
    }
    Cow::Owned(out)
}
