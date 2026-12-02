//! Recovers the UTF-8 form of an ID3 tag string that was decoded wrongly upstream.
//!
//! Two failures are handled:
//!
//! - The tag reader returned raw bytes that aren't UTF-8.
//! - The tag reader already converted the bytes to UTF-8 as if they were Latin-1, which gives
//!   valid but meaningless UTF-8, the "double mojibake" case: the GB2312 bytes for "安妮" become
//!   `°²ÄÝ` (koel issue #1816).
//!
//! The fix is deliberately narrow. GB18030 covers GB2312 and GBK, the most common CJK reports,
//! and Windows-1252 covers Latin-1 and Western European text. Big5, Shift_JIS, EUC-JP, and EUC-KR
//! are left out because their byte patterns overlap with GB18030's, so any order gives false
//! positives one way or the other.

use std::borrow::Cow;

use encoding_rs::{GB18030, WINDOWS_1252};

/// The UTF-8 form of a tag value. Valid UTF-8 comes back unchanged unless it is double mojibake;
/// bytes that are neither UTF-8 nor convertible come back unchanged.
pub fn fix(value: &[u8]) -> Cow<'_, [u8]> {
    match std::str::from_utf8(value) {
        Ok(text) => {
            recover_from_double_mojibake(text).map_or(Cow::Borrowed(value), |text| Cow::Owned(text.into_bytes()))
        }
        Err(_) => Cow::Owned(convert_from_bytes(value).into_bytes()),
    }
}

/// [`fix`] for a value that is already a string.
pub fn fix_str(value: &str) -> Cow<'_, str> {
    recover_from_double_mojibake(value).map_or(Cow::Borrowed(value), Cow::Owned)
}

fn convert_from_bytes(value: &[u8]) -> String {
    if looks_like_cjk_bytes(value)
        && let Some(text) = decode_gb18030(value)
    {
        return text;
    }

    // Every byte is a Windows-1252 character to PHP's mbstring too: it maps the five undefined
    // ones to the C1 controls, as encoding_rs does.
    WINDOWS_1252.decode_without_bom_handling(value).0.into_owned()
}

/// Reverses a bogus Latin-1 to UTF-8 conversion. Text with characters beyond Latin-1 was real
/// UTF-8 and stays as it is.
fn recover_from_double_mojibake(value: &str) -> Option<String> {
    let bytes = value
        .chars()
        .map(|character| u8::try_from(u32::from(character)).ok())
        .collect::<Option<Vec<u8>>>()?;

    if !looks_like_cjk_bytes(&bytes) {
        return None;
    }

    decode_gb18030(&bytes)
}

/// The two-byte sequences PHP's mbstring decodes to private-use characters, following
/// GB18030-2005, where encoding_rs follows GB18030-2022's mappings.
const GB18030_2005_PAIRS: [([u8; 2], char); 14] = [
    ([0xA3, 0xA0], '\u{E5E5}'),
    ([0xA6, 0xD9], '\u{E78D}'),
    ([0xA6, 0xDA], '\u{E78E}'),
    ([0xA6, 0xDB], '\u{E78F}'),
    ([0xA6, 0xDC], '\u{E790}'),
    ([0xA6, 0xDD], '\u{E791}'),
    ([0xA6, 0xDE], '\u{E792}'),
    ([0xA6, 0xDF], '\u{E793}'),
    ([0xA6, 0xEC], '\u{E794}'),
    ([0xA6, 0xED], '\u{E795}'),
    ([0xA6, 0xF3], '\u{E796}'),
    ([0xA8, 0xBC], '\u{E7C7}'),
    ([0xFE, 0x90], '\u{E854}'),
    ([0xFE, 0xA0], '\u{E864}'),
];

/// GB18030 text as PHP's mbstring decodes it, or `None` when mbstring finds it invalid. Only for
/// bytes that [`looks_like_cjk_bytes`] accepts: ASCII and pairs of high bytes. mbstring rejects a
/// pair led by 0x80, which encoding_rs reads as the euro sign.
fn decode_gb18030(bytes: &[u8]) -> Option<String> {
    let mut text = String::with_capacity(bytes.len());
    let mut at = 0;

    while at < bytes.len() {
        if bytes[at] < 0x80 {
            text.push(char::from(bytes[at]));
            at += 1;
            continue;
        }

        let pair = [bytes[at], *bytes.get(at + 1)?];

        if pair[0] == 0x80 {
            return None;
        }

        match GB18030_2005_PAIRS.iter().find(|(bytes, _)| *bytes == pair) {
            Some((_, character)) => text.push(*character),
            None => text.push_str(&GB18030.decode_without_bom_handling_and_without_replacement(&pair)?),
        }

        at += 2;
    }

    Some(text)
}

/// True when every byte at or above 0x80 is paired with the next one, and there are at least four
/// such bytes (two CJK characters). GB18030 text always looks like this; Latin-1 text with
/// isolated accented letters ("Café", "Renée") doesn't, even when its bytes happen to be valid
/// GB18030.
fn looks_like_cjk_bytes(bytes: &[u8]) -> bool {
    let mut high_count = 0;
    let mut at = 0;

    while at < bytes.len() {
        if bytes[at] < 0x80 {
            at += 1;
            continue;
        }

        if bytes.get(at + 1).is_none_or(|next| *next < 0x80) {
            return false;
        }

        high_count += 2;
        at += 2;
    }

    high_count >= 4
}
