//! PHP behaviors the gateways reproduce so they send and parse what laravel/ai does.

use serde_json::Value;

use super::Tool;

/// The tool's arguments schema as laravel/ai's `ObjectSchema::toSchema()` gives it, or
/// `Value::Null` when the tool has none (`filled($schema)` is false).
pub(super) fn object_schema(tool: &dyn Tool) -> Value {
    let schema = tool.schema();

    if is_empty(&schema) {
        Value::Null
    } else {
        disable_additional_properties(schema)
    }
}

/// laravel/ai's `ObjectSchema::disableAdditionalProperties`: every object node, nested in
/// `properties` or `items`, gets `additionalProperties: false`.
fn disable_additional_properties(mut schema: Value) -> Value {
    let is_object = match &schema["type"] {
        Value::String(kind) => kind == "object",
        Value::Array(kinds) => kinds.iter().any(|kind| kind == "object"),
        _ => false,
    };

    if let Value::Object(fields) = &mut schema {
        if is_object {
            fields.insert("additionalProperties".into(), false.into());

            if let Some(Value::Object(properties)) = fields.get_mut("properties") {
                for property in properties.values_mut() {
                    if property.is_object() {
                        *property = disable_additional_properties(property.take());
                    }
                }
            }
        }

        if let Some(items) = fields.get_mut("items").filter(|items| items.is_object()) {
            *items = disable_additional_properties(items.take());
        }
    }

    schema
}

/// Tool call arguments as `json_decode($arguments ?? '{}', true) ?? []` decodes them, with the
/// empty array PHP makes of `{}` (and of anything but an object or list) as `[]`.
pub(super) fn decode_arguments(json: Option<&str>) -> Value {
    serde_json::from_str::<Value>(json.unwrap_or("{}"))
        .ok()
        .filter(|arguments| !is_empty(arguments) && (arguments.is_object() || arguments.is_array()))
        .unwrap_or_else(|| Value::Array(Vec::new()))
}

/// An argument object from a decoded answer, with `{}` as PHP's empty array.
pub(super) fn arguments(value: &Value) -> Value {
    if is_empty(value) {
        Value::Array(Vec::new())
    } else {
        value.clone()
    }
}

/// PHP's `filled()` for a string: anything but whitespace.
pub(super) fn filled(value: &str) -> bool {
    !value.trim().is_empty()
}

/// What PHP treats as an empty array: `null`, `[]`, or `{}`.
pub(super) fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

/// A scalar as PHP's `sprintf('%s')` prints it, or `None` for null and non-scalars.
pub(super) fn php_string(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => Some(value.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(true) => Some("1".into()),
        Value::Bool(false) => Some(String::new()),
        _ => None,
    }
}

/// A float as PHP's `json_encode` writes it: `0` for `0.0`, `0.5` for `0.5`.
pub(super) fn php_float(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        #[allow(clippy::cast_possible_truncation)]
        Value::from(value as i64)
    } else {
        serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

/// PHP's `json_encode` of a value PHP decoded with `json_decode($json, true)`: slashes and
/// non-ASCII characters escaped, empty objects and objects keyed 0..n written as lists, and
/// floats written as PHP does (`1.0`, not `1.00` or `1e0`).
pub(super) fn php_json_encode(value: &Value) -> String {
    let mut out = String::new();
    write_php_json(value, &mut out);
    out
}

fn write_php_json(value: &Value, out: &mut String) {
    match value {
        Value::Null | Value::Bool(_) => out.push_str(&value.to_string()),
        Value::Number(number) => {
            let text = number.to_string();

            if text.contains(['.', 'e', 'E']) {
                let float = text.parse::<f64>().unwrap_or_default();

                if float.fract() == 0.0 && float.abs() < 1e15 {
                    out.push_str(&format!("{float:.1}"));
                } else {
                    out.push_str(&float.to_string());
                }
            } else {
                out.push_str(&text);
            }
        }
        Value::String(text) => write_php_string(text, out),
        Value::Array(items) => write_list(items.iter(), out),
        Value::Object(fields) => {
            let is_list = fields.keys().enumerate().all(|(index, key)| *key == index.to_string());

            if is_list {
                write_list(fields.values(), out);
                return;
            }

            out.push('{');
            for (index, (key, item)) in fields.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_php_string(key, out);
                out.push(':');
                write_php_json(item, out);
            }
            out.push('}');
        }
    }
}

fn write_list<'a>(items: impl Iterator<Item = &'a Value>, out: &mut String) {
    out.push('[');
    for (index, item) in items.enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_php_json(item, out);
    }
    out.push(']');
}

fn write_php_string(text: &str, out: &mut String) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ' '..='\u{7f}' => out.push(character),
            _ => {
                let mut units = [0; 2];
                for unit in character.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_encoded_as_php_does() {
        let decoded: Value = serde_json::from_str(
            r#"{"q":"Sigur Rós / AC\\DC 🎸","n":1.50,"m":2,"e":{},"l":{"0":"a","1":"b"},"t":"\u0001"}"#,
        )
        .unwrap();

        assert_eq!(
            php_json_encode(&decoded),
            r#"{"q":"Sigur R\u00f3s \/ AC\\DC \ud83c\udfb8","n":1.5,"m":2,"e":[],"l":["a","b"],"t":"\u0001"}"#
        );
        assert_eq!(
            php_json_encode(&serde_json::from_str("[1.0, 3e2]").unwrap()),
            "[1.0,300.0]"
        );
    }
}
