//! Check each scalar independently. The unit tests exercise long and stateful
//! sequences. Run this sweep with the release profile before publishing.

use weave_text_format::{Format, LineEnding, TextEncoding, encode};

#[test]
#[ignore = "exhaustive Unicode sweep, run cargo test --release -p weave-text-format --test legacy -- --ignored --nocapture"]
fn every_accepted_scalar_decodes_to_the_same_character() {
    for encoding in [
        encoding_rs::SHIFT_JIS,
        encoding_rs::EUC_JP,
        encoding_rs::GBK,
        encoding_rs::BIG5,
        encoding_rs::GB18030,
        encoding_rs::WINDOWS_1252,
        encoding_rs::EUC_KR,
        encoding_rs::ISO_2022_JP,
    ] {
        let format = Format {
            encoding: TextEncoding::Legacy(encoding),
            line_ending: LineEnding::Lf,
            bom: false,
        };
        let mut aliases = 0;
        let mut exact = 0;
        for ch in char::MIN..=char::MAX {
            let mut buf = [0; 4];
            let text = ch.encode_utf8(&mut buf);
            let (bytes, _, unmappable) = encoding.encode(text);
            let actual = encode(text, format);
            if !unmappable
                && encoding
                    .decode_without_bom_handling_and_without_replacement(&bytes)
                    .as_deref()
                    == Some(text)
            {
                exact += 1;
                assert_eq!(
                    actual.as_deref().ok(),
                    Some(bytes.as_ref()),
                    "{encoding:?} {ch:?}"
                );
            } else {
                aliases += usize::from(!unmappable);
                assert!(actual.is_err(), "{encoding:?} {ch:?}");
            }
        }
        println!(
            "{}: {exact} exact, {aliases} aliases rejected",
            encoding.name()
        );
    }
}
