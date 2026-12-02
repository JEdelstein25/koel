//! Laravel's `string`, `numeric`, `integer` and `boolean` rules as PHP applies them, for fields
//! declared as `serde_json::Value`, whose type checks nothing. Laravel Rust's typed fields differ:
//! a `String` field reads a sent `null` as missing, an `i64` field answers only "must be an
//! integer" for text, and a `bool` field accepts `"yes"`. Worded as koel's validation.php.

use laravel::validation::{Field, InputValue, Message, RuleError, ValidationRule};

/// `string`: text. Like PHP's, it fails a sent `null` (an empty text, after
/// `ConvertEmptyStringsToNull`), unless the field is nullable; a missing field passes.
pub struct IsString;

impl ValidationRule for IsString {
    fn implicit(&self) -> bool {
        true
    }

    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        match field.value {
            None => Ok(()),
            Some(InputValue::String(text)) if !text.is_empty() => Ok(()),
            Some(_) => Err(field.reject(Message::new("The :attribute must be a string."))),
        }
    }
}

/// `numeric`: a number, or text PHP's `is_numeric` accepts.
pub struct Numeric;

impl ValidationRule for Numeric {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let numeric = match field.value {
            Some(InputValue::Number(_)) => true,
            Some(InputValue::String(text)) => is_numeric(text),
            _ => false,
        };

        if numeric {
            Ok(())
        } else {
            Err(field.reject(Message::new("The :attribute must be a number.")))
        }
    }
}

/// `integer`: what `filter_var($value, FILTER_VALIDATE_INT)` accepts: a whole number (a float
/// without a fraction too, which PHP prints without one), `true`, or text of an integer.
pub struct Integer;

impl ValidationRule for Integer {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let integer = match field.value {
            Some(InputValue::Number(number)) => {
                number.is_i64() || number.is_u64() || number.as_f64().is_some_and(|float| float.fract() == 0.0)
            }
            Some(InputValue::Bool(value)) => *value,
            Some(InputValue::String(text)) => is_int_text(text),
            _ => false,
        };

        if integer {
            Ok(())
        } else {
            Err(field.reject(Message::new("The :attribute must be an integer.")))
        }
    }
}

/// `boolean`: `true`, `false`, `0`, `1`, `"0"` or `"1"`. It fails a sent `null` too, as PHP's does
/// on a field that isn't nullable; a missing field passes.
pub struct Boolean;

impl Boolean {
    /// The field as PHP reads `$request->field` in a condition: `true`, `1` and `"1"` are true.
    pub fn truthy(value: Option<&serde_json::Value>) -> bool {
        matches!(value, Some(serde_json::Value::Bool(true)))
            || value.and_then(serde_json::Value::as_i64) == Some(1)
            || value.and_then(serde_json::Value::as_str) == Some("1")
    }
}

impl ValidationRule for Boolean {
    fn implicit(&self) -> bool {
        true
    }

    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let boolean = match field.value {
            None | Some(InputValue::Bool(_)) => true,
            Some(InputValue::Number(number)) => matches!(number.as_i64(), Some(0 | 1)),
            Some(InputValue::String(text)) => matches!(text.as_str(), "0" | "1"),
            Some(_) => false,
        };

        if boolean {
            Ok(())
        } else {
            Err(field.reject(Message::new("The :attribute field must be true or false.")))
        }
    }
}

/// PHP 8's `is_numeric` on text: optional leading and trailing whitespace around a decimal number
/// with an optional sign, fraction and exponent.
pub fn is_numeric(text: &str) -> bool {
    let text = text.trim_matches([' ', '\t', '\n', '\r', '\u{b}', '\u{c}']);
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(at) => (&unsigned[..at], Some(&unsigned[at + 1..])),
        None => (unsigned, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());

    (!whole.is_empty() || !fraction.is_empty())
        && digits(whole)
        && digits(fraction)
        && exponent.is_none_or(|exponent| {
            let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
            !exponent.is_empty() && digits(exponent)
        })
}

/// `FILTER_VALIDATE_INT` on text: surrounding whitespace, an optional sign, and digits without a
/// leading zero (`0` itself aside), within PHP's integer range.
pub fn is_int_text(text: &str) -> bool {
    let text = text.trim_matches([' ', '\t', '\n', '\r', '\u{b}']);
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);

    !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && text.parse::<i64>().is_ok()
}
