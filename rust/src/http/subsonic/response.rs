//! `SubsonicResponse`: the `subsonic-response` envelope in XML, JSON or JSONP.
//!
//! Before either format, nulls are stripped at every level. XML follows PHP's SimpleXML serializer:
//! scalars become attributes (`true`/`false` for booleans), lists become repeated children (a
//! scalar item becomes the child's text), and objects become one child, which is how an empty
//! object emits a required empty element such as `<nowPlaying/>`, while an empty list emits
//! nothing. Under `albumInfo`, `artistInfo` and `artistInfo2`, scalars become child elements with
//! text, as the Subsonic XSD declares them. An object's `value` key is its element's text.

use std::sync::LazyLock;

use laravel::http::{Response, header};
use serde_json::{Map, Value, json};

use super::SubsonicError;
use super::request::Format;

pub const API_VERSION: &str = "1.16.1";

/// Elements whose fields the Subsonic XSD declares as child elements rather than attributes.
const ELEMENTS_WITH_SCALAR_CHILDREN: [&str; 3] = ["albumInfo", "artistInfo", "artistInfo2"];

/// `SubsonicResponse::ok($payload)`. `payload` is an object; its keys follow the envelope's.
pub fn ok(format: &Format, payload: Value) -> Response {
    render(format, envelope(None, payload))
}

/// `SubsonicResponse::error($code, $message)`.
pub fn error(format: &Format, error: &SubsonicError) -> Response {
    render(format, envelope(Some(error), Value::Null))
}

fn envelope(error: Option<&SubsonicError>, payload: Value) -> Map<String, Value> {
    let mut envelope = Map::new();
    envelope.insert("status".into(), json!(if error.is_some() { "failed" } else { "ok" }));
    envelope.insert("version".into(), json!(API_VERSION));
    envelope.insert("type".into(), json!("koel"));
    envelope.insert("serverVersion".into(), json!(crate::helpers::koel_version()));
    envelope.insert("openSubsonic".into(), json!(true));
    if let Some(error) = error {
        envelope.insert("error".into(), json!({ "code": error.code, "message": error.message }));
    }

    // `$envelope + $payload`: the envelope keeps its keys...
    if let Value::Object(payload) = payload {
        for (key, value) in payload {
            envelope.entry(key).or_insert(value);
        }
    }

    envelope
}

fn render(format: &Format, envelope: Map<String, Value>) -> Response {
    let envelope = strip_nulls(Value::Object(envelope));

    match format {
        Format::Json => json_response(&envelope),
        Format::Jsonp(callback) if is_valid_callback(callback) => {
            let body = format!(
                "/**/{callback}({});",
                crate::helpers::json_encode(&json!({ "subsonic-response": envelope }))
            );
            // Symfony gives a `text/*` type its charset when it sends the response...
            Response::new(([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], body))
        }
        // An invalid callback answers a JSON error instead, without the payload...
        Format::Jsonp(_) => json_response(&strip_nulls(Value::Object(envelope_of_error(
            &SubsonicError::required_parameter_missing(None),
        )))),
        Format::Xml => {
            let Value::Object(envelope) = &envelope else {
                unreachable!("the envelope is an object")
            };
            let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
            element(&mut xml, "subsonic-response", envelope);
            xml.push('\n');
            Response::new(([(header::CONTENT_TYPE, "application/xml")], xml))
        }
    }
}

fn envelope_of_error(error: &SubsonicError) -> Map<String, Value> {
    envelope(Some(error), Value::Null)
}

fn json_response(envelope: &Value) -> Response {
    crate::http::php_json(&json!({ "subsonic-response": envelope }))
}

/// `stripNulls`: drops null values at every level. Like PHP, a list that loses an item before its
/// last becomes an object keyed by the remaining indexes.
fn strip_nulls(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, value)| (key, strip_nulls(value)))
                .collect(),
        ),
        Value::Array(items) => {
            let last_kept = items.iter().rposition(|item| !item.is_null());
            let still_a_list = items
                .iter()
                .take(last_kept.map_or(0, |index| index + 1))
                .all(|item| !item.is_null());
            if still_a_list {
                Value::Array(
                    items
                        .into_iter()
                        .filter(|item| !item.is_null())
                        .map(strip_nulls)
                        .collect(),
                )
            } else {
                Value::Object(
                    items
                        .into_iter()
                        .enumerate()
                        .filter(|(_, item)| !item.is_null())
                        .map(|(index, item)| (index.to_string(), strip_nulls(item)))
                        .collect(),
                )
            }
        }
        value => value,
    }
}

/// `serializeTo` and `appendChild`: the element, its attributes, its text, then its children.
fn element(xml: &mut String, name: &str, data: &Map<String, Value>) {
    let scalars_as_children = ELEMENTS_WITH_SCALAR_CHILDREN.contains(&name);
    let text = data.get("value").and_then(scalar);

    xml.push('<');
    xml.push_str(name);
    let mut children = String::new();
    for (key, value) in data {
        if key == "value" {
            continue;
        }
        match value {
            Value::Array(items) => {
                for item in items {
                    match item {
                        Value::Object(map) => element(&mut children, key, map),
                        Value::Array(_) => element(&mut children, key, &list_as_map(item)),
                        item => element(&mut children, key, &text_only(item)),
                    }
                }
            }
            Value::Object(map) => element(&mut children, key, map),
            value if scalars_as_children => element(&mut children, key, &text_only(value)),
            value => {
                xml.push(' ');
                xml.push_str(key);
                xml.push_str("=\"");
                xml.push_str(&escape_attribute(&scalar(value).unwrap_or_default()));
                xml.push('"');
            }
        }
    }

    let text = text.filter(|text| !text.is_empty());
    if text.is_none() && children.is_empty() {
        xml.push_str("/>");
        return;
    }
    xml.push('>');
    if let Some(text) = text {
        xml.push_str(&escape_text(&text));
    }
    xml.push_str(&children);
    xml.push_str("</");
    xml.push_str(name);
    xml.push('>');
}

fn text_only(value: &Value) -> Map<String, Value> {
    Map::from_iter([("value".to_owned(), value.clone())])
}

/// A nested list as PHP's array: its items keyed by index, so a list item serializes them as
/// attributes or children named `0`, `1`...
fn list_as_map(value: &Value) -> Map<String, Value> {
    match value {
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item.clone()))
            .collect(),
        _ => Map::new(),
    }
}

/// `formatScalar`: booleans as `true`/`false` and numbers as PHP's string cast prints them.
fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::Bool(value) => Some(if *value { "true" } else { "false" }.to_owned()),
        Value::Number(number) if number.is_f64() => number.as_f64().map(php_float_string),
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) => Some(text.clone()),
        _ => None,
    }
}

/// PHP's `(string) $float`: 14 significant digits (`precision`), in exponent form below 1.0E-4 and
/// from 1.0E+14 on.
fn php_float_string(value: f64) -> String {
    if value.is_nan() {
        return "NAN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "INF" } else { "-INF" }.to_owned();
    }
    if value == 0.0 {
        return if value.is_sign_negative() { "-0" } else { "0" }.to_owned();
    }

    let formatted = format!("{:.13e}", value.abs());
    let (mantissa, exponent) = formatted.split_once('e').expect("exponent notation has an e");
    let exponent: i32 = exponent.parse().expect("the exponent is a number");
    let digits = mantissa.replace('.', "");
    let digits = digits.trim_end_matches('0');
    let sign = if value < 0.0 { "-" } else { "" };

    if !(-4..14).contains(&exponent) {
        let (first, rest) = digits.split_at(1);
        let rest = if rest.is_empty() { "0" } else { rest };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        return format!("{sign}{first}.{rest}E{exponent_sign}{}", exponent.abs());
    }

    let point = exponent + 1;
    let number = if point <= 0 {
        format!("0.{}{digits}", "0".repeat(point.unsigned_abs() as usize))
    } else {
        let point = point as usize;
        if digits.len() <= point {
            format!("{digits}{}", "0".repeat(point - digits.len()))
        } else {
            format!("{}.{}", &digits[..point], &digits[point..])
        }
    };

    format!("{sign}{number}")
}

/// libxml's escaping of an attribute value.
fn escape_attribute(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\n' => escaped.push_str("&#10;"),
            '\r' => escaped.push_str("&#13;"),
            '\t' => escaped.push_str("&#9;"),
            character => escaped.push(character),
        }
    }
    escaped
}

/// libxml's escaping of text.
fn escape_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '\r' => escaped.push_str("&#13;"),
            character => escaped.push(character),
        }
    }
    escaped
}

/// Symfony's `JsonResponse::setCallback` check: each dot-separated part is a JavaScript
/// identifier, optionally indexed, and not a reserved word.
fn is_valid_callback(callback: &str) -> bool {
    static PATTERN: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r#"^[$_\p{L}][$_\p{L}\p{Mn}\p{Mc}\p{Nd}\p{Pc}\x{200C}\x{200D}]*(?:\[(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\d+)\])*?\n?$"#,
        )
        .expect("the callback pattern compiles")
    });
    const RESERVED: [&str; 45] = [
        "break",
        "do",
        "instanceof",
        "typeof",
        "case",
        "else",
        "new",
        "var",
        "catch",
        "finally",
        "return",
        "void",
        "continue",
        "for",
        "switch",
        "while",
        "debugger",
        "function",
        "this",
        "with",
        "default",
        "if",
        "throw",
        "delete",
        "in",
        "try",
        "class",
        "enum",
        "extends",
        "super",
        "const",
        "export",
        "import",
        "implements",
        "let",
        "private",
        "public",
        "yield",
        "interface",
        "package",
        "protected",
        "static",
        "null",
        "true",
        "false",
    ];

    callback
        .split('.')
        .all(|part| PATTERN.is_match(part) && !RESERVED.contains(&part))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_print_as_phps_string_cast() {
        for (value, expected) in [
            (7.0, "7"),
            (1.5, "1.5"),
            (0.1 + 0.2, "0.3"),
            (1e25, "1.0E+25"),
            (1e15, "1.0E+15"),
            (1e14, "1.0E+14"),
            (123_456.789, "123456.789"),
            (0.0001, "0.0001"),
            (0.00001, "1.0E-5"),
            (-2.25, "-2.25"),
            (-0.0, "-0"),
        ] {
            assert_eq!(php_float_string(value), expected, "{value}");
        }
    }

    #[test]
    fn callbacks_are_checked_like_symfonys() {
        assert!(is_valid_callback("myCallback"));
        assert!(is_valid_callback("jQuery.handlers[0]"));
        assert!(is_valid_callback("ñandú"));
        assert!(!is_valid_callback(""));
        assert!(!is_valid_callback("</script><script>evil()"));
        assert!(!is_valid_callback("a.function"));
        assert!(!is_valid_callback("1abc"));
    }
}
