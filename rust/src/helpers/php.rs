//! PHP's semantics for the few built-ins the helpers rely on, so their output matches PHP's.

use serde_json::Value;

/// Whether PHP treats a string as true: anything but `""` and `"0"`.
pub(crate) fn truthy(value: &str) -> bool {
    !value.is_empty() && value != "0"
}

/// Whether PHP treats a getID3 value as true.
pub(crate) fn truthy_value(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => truthy(value),
        Value::Array(values) => !values.is_empty(),
        Value::Object(values) => !values.is_empty(),
    }
}

/// PHP's `trim()` with its default characters.
pub(crate) fn trim(value: &str) -> &str {
    value.trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
}

/// PHP's `strnatcasecmp()` (`SORT_NATURAL | SORT_FLAG_CASE`): runs of digits compare as numbers,
/// letters regardless of ASCII case, and whitespace is skipped. A port of ext/standard/strnatcmp.c.
pub(crate) fn strnatcasecmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering::{Equal, Greater, Less};

    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.is_empty() || b.is_empty() {
        return a.len().cmp(&b.len());
    }
    let at = |bytes: &[u8], index: usize| bytes.get(index).copied().unwrap_or(0);
    let digit = |bytes: &[u8], index: usize| index < bytes.len() && bytes[index].is_ascii_digit();

    let (mut ai, mut bi) = (0, 0);
    let mut leading = true;
    loop {
        if leading {
            while at(a, ai) == b'0' && digit(a, ai + 1) {
                ai += 1;
            }
            while at(b, bi) == b'0' && digit(b, bi + 1) {
                bi += 1;
            }
            leading = false;
        }
        while ai < a.len() && a[ai].is_ascii_whitespace() {
            ai += 1;
        }
        while bi < b.len() && b[bi].is_ascii_whitespace() {
            bi += 1;
        }

        if digit(a, ai) && digit(b, bi) {
            let fractional = a[ai] == b'0' || b[bi] == b'0';
            let mut bias = Equal;
            let result = loop {
                match (digit(a, ai), digit(b, bi)) {
                    (false, false) => break bias,
                    (false, true) => break Less,
                    (true, false) => break Greater,
                    (true, true) => {
                        let order = a[ai].cmp(&b[bi]);
                        if fractional && order != Equal {
                            break order;
                        }
                        if bias == Equal {
                            bias = order;
                        }
                    }
                }
                ai += 1;
                bi += 1;
            };
            if result != Equal {
                return result;
            }
            match (ai >= a.len(), bi >= b.len()) {
                (true, true) => return Equal,
                (true, false) => return Less,
                (false, true) => return Greater,
                (false, false) => {}
            }
        }

        let order = at(a, ai).to_ascii_uppercase().cmp(&at(b, bi).to_ascii_uppercase());
        if order != Equal {
            return order;
        }
        ai += 1;
        bi += 1;
        match (ai >= a.len(), bi >= b.len()) {
            (true, true) => return Equal,
            (true, false) => return Less,
            (false, true) => return Greater,
            (false, false) => {}
        }
    }
}

/// PHP's `trim()` with its default characters, on bytes.
pub(crate) fn trim_bytes(value: &[u8]) -> &[u8] {
    const TRIMMED: [u8; 6] = *b" \t\n\r\0\x0B";
    let start = value
        .iter()
        .position(|byte| !TRIMMED.contains(byte))
        .unwrap_or(value.len());
    let end = value
        .iter()
        .rposition(|byte| !TRIMMED.contains(byte))
        .map_or(start, |end| end + 1);

    &value[start..end]
}

/// PHP's `urlencode()`, which `http_build_query` uses: letters, digits, and `-_.` stay, a space
/// becomes `+`, and every other byte is percent-encoded.
pub(crate) fn urlencode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());

    for byte in value.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => encoded.push(char::from(byte)),
            b' ' => encoded.push('+'),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }

    encoded
}

/// PHP's `urldecode()`: `+` becomes a space and `%XX` its byte; a `%` without two hex digits
/// stays. Bytes that don't form UTF-8 become U+FFFD.
pub(crate) fn urldecode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;

    while at < bytes.len() {
        match bytes[at] {
            b'+' => decoded.push(b' '),
            b'%' if let (Some(high), Some(low)) = (
                bytes.get(at + 1).copied().and_then(hex),
                bytes.get(at + 2).copied().and_then(hex),
            ) =>
            {
                decoded.push(high << 4 | low);
                at += 2;
            }
            byte => decoded.push(byte),
        }
        at += 1;
    }

    String::from_utf8_lossy(&decoded).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    char::from(byte).to_digit(16).and_then(|digit| u8::try_from(digit).ok())
}

/// The integer at the start of a string, as `sscanf("%d")` reads it: leading whitespace, an
/// optional sign, then digits.
pub(crate) fn leading_int(value: &str) -> Option<i64> {
    let value = value.trim_start();
    let (sign, digits) = match value.as_bytes().first() {
        Some(b'-') => (-1, &value[1..]),
        Some(b'+') => (1, &value[1..]),
        _ => (1, value),
    };
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());

    if end == 0 {
        return None;
    }

    Some(sign * digits[..end].parse::<i64>().unwrap_or(i64::MAX))
}

/// PHP's `intval()` of a string: the number at its start after whitespace, in integer or float
/// syntax (`"1.5e3"` is 1500, `"42 bytes"` 42), 0 when there's none, and floats out of range
/// capped at the integer limits (`zend_dval_to_lval_cap`).
pub(crate) fn intval(value: &str) -> i64 {
    let value = value.trim_start_matches([' ', '\t', '\n', '\r', '\x0B', '\x0C']);
    let bytes = value.as_bytes();
    let digits_from = |start: usize| bytes[start..].iter().take_while(|byte| byte.is_ascii_digit()).count();

    let mut end = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let integer = digits_from(end);
    end += integer;
    let mut is_float = false;
    if bytes.get(end) == Some(&b'.') {
        let fraction = digits_from(end + 1);
        if integer + fraction > 0 {
            end += 1 + fraction;
            is_float = true;
        }
    }
    if end == usize::from(matches!(bytes.first(), Some(b'+' | b'-'))) {
        return 0;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exponent = digits_from(end + 1 + sign);
        if exponent > 0 {
            end += 1 + sign + exponent;
            is_float = true;
        }
    }

    let number = &value[..end];
    match number.parse::<i64>() {
        Ok(integer) if !is_float => integer,
        #[allow(clippy::cast_possible_truncation, reason = "PHP caps floats at the integer limits")]
        _ => number.parse::<f64>().map_or(0, |float| float as i64),
    }
}

/// PHP's `(int)` cast of a getID3 value.
pub(crate) fn int(value: &Value) -> i64 {
    match value {
        Value::Null => 0,
        Value::Bool(value) => i64::from(*value),
        #[allow(clippy::cast_possible_truncation)]
        Value::Number(number) => number
            .as_i64()
            .unwrap_or_else(|| number.as_f64().unwrap_or_default() as i64),
        Value::String(value) => leading_int(value).unwrap_or_default(),
        Value::Array(values) => i64::from(!values.is_empty()),
        Value::Object(values) => i64::from(!values.is_empty()),
    }
}

/// PHP's `(string)` cast of a scalar getID3 value, or `None` for an array.
pub(crate) fn string(value: &Value) -> Option<String> {
    match value {
        Value::Null | Value::Bool(false) => Some(String::new()),
        Value::Bool(true) => Some("1".into()),
        Value::Number(number) => Some(number.to_string()),
        Value::String(value) => Some(value.clone()),
        Value::Array(_) | Value::Object(_) => None,
    }
}

/// Laravel's `Arr::get` with a dot-separated key, on a getID3 array.
pub(crate) fn get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    key.split('.').try_fold(value, |value, segment| match value {
        Value::Object(values) => values.get(segment),
        Value::Array(values) => segment.parse::<usize>().ok().and_then(|index| values.get(index)),
        _ => None,
    })
}

/// The values of a getID3 array, in order; nothing for a scalar.
pub(crate) fn values(value: &Value) -> Box<dyn Iterator<Item = &Value> + '_> {
    match value {
        Value::Array(values) => Box::new(values.iter()),
        Value::Object(values) => Box::new(values.values()),
        _ => Box::new(std::iter::empty()),
    }
}

/// PHP's `strip_tags()` without allowed tags: drops tags, comments, and `<?...?>` blocks, and
/// keeps a `<` that whitespace follows, as `php_strip_tags_ex` does.
pub(crate) fn strip_tags(value: &str) -> String {
    #[derive(PartialEq)]
    enum State {
        Text,
        Tag,
        Php,
        Declaration,
        Comment,
    }

    let chars: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len());
    let mut state = State::Text;
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut index = 0;

    while index < chars.len() {
        let c = chars[index];
        let next = chars.get(index + 1).copied();
        match state {
            State::Text => {
                if c == '<' {
                    match next {
                        Some(next) if next.is_whitespace() => out.push(c),
                        None => {}
                        Some('?') => {
                            state = State::Php;
                            index += 1;
                        }
                        Some('!') => {
                            if chars[index + 1..].starts_with(&['!', '-', '-']) {
                                state = State::Comment;
                                index += 3;
                            } else {
                                state = State::Declaration;
                                index += 1;
                            }
                        }
                        Some(_) => state = State::Tag,
                    }
                } else {
                    out.push(c);
                }
            }
            State::Tag | State::Declaration => match c {
                '"' | '\'' if quote == Some(c) => quote = None,
                '"' | '\'' if quote.is_none() => quote = Some(c),
                '<' if quote.is_none() && state == State::Tag => depth += 1,
                '>' if quote.is_none() => {
                    if depth > 0 {
                        depth -= 1;
                    } else {
                        state = State::Text;
                    }
                }
                _ => {}
            },
            State::Php => {
                if c == '>' && index > 0 && chars[index - 1] == '?' {
                    state = State::Text;
                }
            }
            State::Comment => {
                if c == '>' && index >= 2 && chars[index - 1] == '-' && chars[index - 2] == '-' {
                    state = State::Text;
                }
            }
        }
        index += 1;
    }

    out
}

/// PHP's `(string)` of a float, with the default `precision` of 14 significant digits, for the
/// magnitudes koel formats (song lengths): no exponent notation.
pub(crate) fn float_to_string(value: f64) -> String {
    if value == 0.0 || !value.is_finite() {
        return value.to_string();
    }

    #[allow(clippy::cast_possible_truncation)]
    let integer_digits = value.abs().log10().floor() as i32 + 1;
    let decimals = usize::try_from(14 - integer_digits).unwrap_or(0);
    let formatted = format!("{value:.decimals$}");

    if formatted.contains('.') {
        formatted.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        formatted
    }
}

/// The float a database stores when Laravel writes `value`: PDO binds it as PHP's `(string)`, 14
/// significant digits, which every engine reads back as the nearest double. A song's length is
/// stored this way, not as getID3's full `playtime_seconds`.
pub(crate) fn stored_float(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    float_repr(value, Some(14), 'E').parse().unwrap_or(value)
}

/// A float as PHP prints it (`zend_gcvt`): `(string) $float` with `precision` 14 is
/// `float_repr(value, Some(14), 'E')`, and `json_encode` (`serialize_precision` -1, the shortest
/// text that reads back the same) is `float_repr(value, None, 'e')`. Exponent notation starts below
/// 1e-4 and at 1e+P (P is the precision, or 17 for the shortest), with at least one decimal in the
/// mantissa (`1.0e-5`) and a signed exponent; whole numbers print without a fraction.
pub(crate) fn float_repr(value: f64, precision: Option<usize>, exponent_char: char) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() { "-0" } else { "0" }.to_owned();
    }
    if value.is_nan() {
        return "NAN".to_owned();
    }
    if value.is_infinite() {
        return if value < 0.0 { "-INF" } else { "INF" }.to_owned();
    }

    // The significant digits and the decimal exponent of the first one.
    let scientific = match precision {
        Some(precision) => format!("{:.*e}", precision.saturating_sub(1), value.abs()),
        None => format!("{:e}", value.abs()),
    };
    let (mantissa, exponent) = scientific.split_once('e').expect("`{:e}` writes an exponent");
    let exponent: i32 = exponent.parse().expect("`{:e}` writes an integer exponent");
    let digits = mantissa.replace('.', "");
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let limit = precision.map_or(17, |precision| i32::try_from(precision).unwrap_or(i32::MAX));
    let sign = if value < 0.0 { "-" } else { "" };

    if exponent < -4 || exponent >= limit {
        let (first, rest) = digits.split_at(1);
        let rest = if rest.is_empty() { "0" } else { rest };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        return format!("{sign}{first}.{rest}{exponent_char}{exponent_sign}{}", exponent.abs());
    }

    let point = exponent + 1;
    if point <= 0 {
        let zeros = "0".repeat(usize::try_from(-point).unwrap_or_default());
        return format!("{sign}0.{zeros}{digits}");
    }
    let point = usize::try_from(point).unwrap_or_default();
    if digits.len() <= point {
        format!("{sign}{digits}{}", "0".repeat(point - digits.len()))
    } else {
        format!("{sign}{}.{}", &digits[..point], &digits[point..])
    }
}

/// PHP's `rawurlencode()`: letters, digits, and `-_.~` stay, and every other byte is
/// percent-encoded, a space included.
pub(crate) fn rawurlencode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());

    for byte in value.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => encoded.push(char::from(byte)),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }

    encoded
}

/// The number a value is when PHP's `is_numeric` takes it: a number, or a numeric string.
pub(crate) fn numeric(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => {
            let text = text.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
            let text = text.trim_end_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
            // Rust also parses "inf" and "nan", which PHP doesn't take for numbers.
            let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
            let well_formed = unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.');

            well_formed.then(|| text.parse::<f64>().ok()).flatten()
        }
        _ => None,
    }
}

/// `filter_var($value, FILTER_VALIDATE_INT)` of a decoded JSON or form value: an integer, a whole
/// float PHP prints without an exponent, `true` (`"1"`), or text of an optional sign and digits
/// without leading zeros, around whitespace.
pub(crate) fn filter_int(value: &Value) -> Option<i64> {
    let text = match value {
        Value::Bool(true) => return Some(1),
        Value::Number(number) if number.is_f64() => {
            let float = number.as_f64()?;
            // PHP prints floats from 1e15 up with an exponent, which isn't an integer.
            return (float.fract() == 0.0 && float.abs() < 1e15).then_some(float as i64);
        }
        Value::Number(number) => return number.as_i64(),
        Value::String(text) => text.trim_matches([' ', '\t', '\n', '\r', '\x0b']),
        _ => return None,
    };
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let well_formed = digits == "0"
        || (digits.starts_with(|c: char| ('1'..='9').contains(&c)) && digits.bytes().all(|b| b.is_ascii_digit()));

    if well_formed { text.parse().ok() } else { None }
}

/// PHP's `base64_decode($text, true)`: skips spaces, tabs and line breaks, accepts missing padding,
/// and fails on any other character outside the alphabet, data after padding, a dangling last
/// character, or too much padding.
pub(crate) fn base64_decode_strict(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() * 3 / 4);
    let (mut accumulator, mut bits, mut count, mut padding) = (0u32, 0u32, 0usize, 0usize);

    for byte in text.bytes() {
        let sextet = match byte {
            b'=' => {
                padding += 1;
                continue;
            }
            b' ' | b'\t' | b'\n' | b'\r' => continue,
            _ if padding > 0 => return None,
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };

        accumulator = (accumulator << 6) | u32::from(sextet);
        bits += 6;
        count += 1;

        if bits >= 8 {
            bits -= 8;
            #[allow(clippy::cast_possible_truncation, reason = "the top byte of the buffer")]
            bytes.push((accumulator >> bits) as u8);
            accumulator &= (1 << bits) - 1;
        }
    }

    if count % 4 == 1 || (padding > 0 && (padding > 2 || (count + padding) % 4 != 0)) {
        return None;
    }

    Some(bytes)
}

/// `filter_var($value, FILTER_VALIDATE_EMAIL)` without flags: PHP's regex in
/// ext/filter/logical_filters.c, ASCII only. Its lookaheads become length checks: at most 320
/// bytes, fewer than 255 characters in all and 65 in the local part (a quoted or escaped character
/// counting once), and domain labels under 64 characters.
pub(crate) fn filter_validate_email(value: &str) -> bool {
    use std::sync::LazyLock;

    use regex::Regex;

    static LOCAL: LazyLock<Regex> = LazyLock::new(|| {
        let word = r#"(?:[\x21\x23-\x27\x2A\x2B\x2D\x2F-\x39\x3D\x3F\x5E-\x7E]+|"(?:[\x01-\x08\x0B\x0C\x0E-\x1F\x21\x23-\x5B\x5D-\x7F]|\\[\x00-\x7F])*")"#;
        Regex::new(&format!(r"(?i-u)^{word}(?:\.{word})*$")).unwrap()
    });
    static DOMAIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i-u)^(?:(?:xn--)?[a-z0-9]+(?:-+[a-z0-9]+)*\.)+(?:[a-z][a-z0-9]*|xn--[a-z0-9]+)(?:-+[a-z0-9]+)*$")
            .unwrap()
    });
    static IPV4_LITERAL: LazyLock<Regex> = LazyLock::new(|| {
        let octet = r"(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])";
        Regex::new(&format!(r"^{octet}(?:\.{octet}){{3}}$")).unwrap()
    });

    fn units(text: &str) -> usize {
        let mut count = 0;
        let mut chars = text.chars();
        while let Some(char) = chars.next() {
            match char {
                '"' => continue,
                '\\' => {
                    chars.next();
                }
                _ => {}
            }
            count += 1;
        }
        count
    }

    if value.len() > 320 {
        return false;
    }
    let Some((local, domain)) = value.rsplit_once('@') else {
        return false;
    };
    if units(value) >= 255 || units(local) >= 65 || !LOCAL.is_match(local) {
        return false;
    }

    match domain.strip_prefix('[').and_then(|literal| literal.strip_suffix(']')) {
        Some(literal) => match literal.get(..5).filter(|prefix| prefix.eq_ignore_ascii_case("IPv6:")) {
            Some(_) => literal[5..].parse::<std::net::Ipv6Addr>().is_ok(),
            None => IPV4_LITERAL.is_match(literal),
        },
        None => domain.split('.').all(|label| label.len() < 64) && DOMAIN.is_match(domain),
    }
}
