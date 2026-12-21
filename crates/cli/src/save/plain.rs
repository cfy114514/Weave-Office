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
    let text = weave_text_format::restore_line_endings(&raw, edited);
    let encoded = encode(&text, format).map_err(|_| lossy())?;
    if decode_text(&encoded) != text {
        return Err(lossy());
    }
    Ok(encoded)
}
