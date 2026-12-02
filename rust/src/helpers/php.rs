//! PHP's semantics for the few built-ins the helpers rely on, so their output matches PHP's.

use serde_json::Value;

/// Whether PHP treats a string as true: anything but `""` and `"0"`.
pub(super) fn truthy(value: &str) -> bool {
    !value.is_empty() && value != "0"
}

/// Whether PHP treats a getID3 value as true.
pub(super) fn truthy_value(value: &Value) -> bool {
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
pub(super) fn trim(value: &str) -> &str {
    value.trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
}

/// PHP's `urlencode()`, which `http_build_query` uses: letters, digits, and `-_.` stay, a space
/// becomes `+`, and every other byte is percent-encoded.
pub(super) fn urlencode(value: &str) -> String {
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
pub(super) fn urldecode(value: &str) -> String {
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
pub(super) fn leading_int(value: &str) -> Option<i64> {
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

/// PHP's `(int)` cast of a getID3 value.
pub(super) fn int(value: &Value) -> i64 {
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
pub(super) fn string(value: &Value) -> Option<String> {
    match value {
        Value::Null | Value::Bool(false) => Some(String::new()),
        Value::Bool(true) => Some("1".into()),
        Value::Number(number) => Some(number.to_string()),
        Value::String(value) => Some(value.clone()),
        Value::Array(_) | Value::Object(_) => None,
    }
}

/// Laravel's `Arr::get` with a dot-separated key, on a getID3 array.
pub(super) fn get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    key.split('.').try_fold(value, |value, segment| match value {
        Value::Object(values) => values.get(segment),
        Value::Array(values) => segment.parse::<usize>().ok().and_then(|index| values.get(index)),
        _ => None,
    })
}

/// The values of a getID3 array, in order; nothing for a scalar.
pub(super) fn values(value: &Value) -> Box<dyn Iterator<Item = &Value> + '_> {
    match value {
        Value::Array(values) => Box::new(values.iter()),
        Value::Object(values) => Box::new(values.values()),
        _ => Box::new(std::iter::empty()),
    }
}
