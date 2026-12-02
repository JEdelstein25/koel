//! Removes a leading byte-order mark and converts what follows to UTF-8.
//!
//! Without this, a stray BOM lands in the database as a literal U+FEFF and breaks equality
//! lookups ("Beethoven" isn't "\u{FEFF}Beethoven").

use std::borrow::Cow;

/// The BOMs in the order they're tested: the 4-byte ones first, so UTF-32LE (`FF FE 00 00`) isn't
/// taken for UTF-16LE (`FF FE`).
const BOMS: [(&[u8], Encoding); 5] = [
    (b"\x00\x00\xFE\xFF", Encoding::Utf32Be),
    (b"\xFF\xFE\x00\x00", Encoding::Utf32Le),
    (b"\xFE\xFF", Encoding::Utf16Be),
    (b"\xFF\xFE", Encoding::Utf16Le),
    (b"\xEF\xBB\xBF", Encoding::Utf8),
];

#[derive(Clone, Copy)]
enum Encoding {
    Utf32Be,
    Utf32Le,
    Utf16Be,
    Utf16Le,
    Utf8,
}

/// Strips a leading BOM. The text after a UTF-16 or UTF-32 BOM is converted to UTF-8, with `?` for
/// each malformed code unit, as PHP's `mb_convert_encoding` does. Text without a BOM comes back
/// unchanged.
pub fn strip(value: &[u8]) -> Cow<'_, [u8]> {
    let Some((bom, encoding)) = BOMS.iter().find(|(bom, _)| value.starts_with(bom)) else {
        return Cow::Borrowed(value);
    };
    let rest = &value[bom.len()..];

    match encoding {
        Encoding::Utf8 => Cow::Borrowed(rest),
        Encoding::Utf16Be => Cow::Owned(utf16(rest, u16::from_be_bytes).into_bytes()),
        Encoding::Utf16Le => Cow::Owned(utf16(rest, u16::from_le_bytes).into_bytes()),
        Encoding::Utf32Be => Cow::Owned(utf32(rest, u32::from_be_bytes).into_bytes()),
        Encoding::Utf32Le => Cow::Owned(utf32(rest, u32::from_le_bytes).into_bytes()),
    }
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let (units, remainder) = bytes.as_chunks::<2>();
    let mut text: String = char::decode_utf16(units.iter().map(|chunk| unit(*chunk)))
        .map(|character| character.unwrap_or('?'))
        .collect();

    if !remainder.is_empty() {
        text.push('?');
    }

    text
}

fn utf32(bytes: &[u8], unit: fn([u8; 4]) -> u32) -> String {
    let (units, remainder) = bytes.as_chunks::<4>();
    let mut text: String = units
        .iter()
        .map(|chunk| char::from_u32(unit(*chunk)).unwrap_or('?'))
        .collect();

    if !remainder.is_empty() {
        text.push('?');
    }

    text
}
