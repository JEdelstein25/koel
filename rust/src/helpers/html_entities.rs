use super::html_entities_table::NAMED;

/// PHP's `html_entity_decode` with its default flags (`ENT_QUOTES | ENT_SUBSTITUTE |
/// ENT_HTML401`): decodes the HTML 4.01 named entities and numeric entities, each only with its
/// closing semicolon, in one pass. Entities it doesn't know, and numeric entities for code points
/// HTML 4.01 doesn't allow, stay as they are.
pub fn html_entity_decode(value: &str) -> String {
    let mut decoded = String::with_capacity(value.len());
    let mut rest = value;

    while let Some(at) = rest.find('&') {
        decoded.push_str(&rest[..at]);
        rest = &rest[at..];

        match entity(rest) {
            Some((character, length)) => {
                decoded.push(character);
                rest = &rest[length..];
            }
            None => {
                decoded.push('&');
                rest = &rest[1..];
            }
        }
    }

    decoded.push_str(rest);
    decoded
}

/// The character the entity at the start of `value` (which starts with `&`) stands for, and the
/// entity's length.
fn entity(value: &str) -> Option<(char, usize)> {
    let body = &value[1..];

    if let Some(number) = body.strip_prefix('#') {
        let (digits, radix, prefix) = match number.strip_prefix(['x', 'X']) {
            Some(digits) => (digits, 16, 3),
            None => (number, 10, 2),
        };
        let end = digits.find(|c: char| !c.is_digit(radix)).unwrap_or(digits.len());

        if end == 0 || !digits[end..].starts_with(';') {
            return None;
        }

        let code = u32::from_str_radix(&digits[..end], radix).unwrap_or(u32::MAX);

        return allowed_in_html401(code)
            .then(|| char::from_u32(code))
            .flatten()
            .map(|character| (character, prefix + end + 1));
    }

    let end = body.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(body.len());

    if end == 0 || !body[end..].starts_with(';') {
        return None;
    }

    NAMED
        .binary_search_by(|(name, _)| name.cmp(&&body[..end]))
        .ok()
        .map(|index| (NAMED[index].1, end + 2))
}

/// PHP's `unicode_cp_is_allowed` for HTML 4.01: no C0 or C1 controls but tab and line breaks,
/// and no surrogates.
fn allowed_in_html401(code: u32) -> bool {
    matches!(code, 0x09 | 0x0A | 0x0D | 0x20..=0x7E | 0xA0..=0xD7FF | 0xE000..=0x10FFFF)
}
