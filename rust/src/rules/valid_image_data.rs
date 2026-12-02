//! Port of `App\Rules\ValidImageData`.

use laravel::validation::{Field, InputValue, RuleError, ValidationRule};

/// Accepts what PHP's rule accepts: text whose part after the first `base64,` (all of it without
/// the marker) is strict base64 that decodes to something PHP finds truthy.
///
/// PHP calls `Image::fromBase64(..)->toBytes()`, which with no transformations returns the decoded
/// bytes without reading them as an image, so any base64 passes, image or not. Whether the data is
/// an image is found out when it is stored, as in PHP.
pub struct ValidImageData;

impl ValidationRule for ValidImageData {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let valid = php_string(field.value).is_some_and(|value| {
            let payload = value.split_once("base64,").map_or(value.as_str(), |(_, after)| after);

            // `base64_decode(..) ?: throw`: an empty result and "0" are falsy.
            php_base64_decode_strict(payload).is_some_and(|bytes| !bytes.is_empty() && bytes != b"0")
        });

        if valid {
            Ok(())
        } else {
            Err(RuleError::invalid(format!("Invalid image for {}", field.name)))
        }
    }
}

/// The value as PHP's `Str::after` reads it: scalars as their string form, `null` as empty text,
/// and `None` for lists, maps and files, on which PHP throws (and the rule fails).
fn php_string(value: Option<&InputValue>) -> Option<String> {
    match value {
        None | Some(InputValue::Null | InputValue::Bool(false)) => Some(String::new()),
        Some(InputValue::Bool(true)) => Some("1".to_owned()),
        Some(InputValue::String(text)) => Some(text.clone()),
        Some(InputValue::Number(number)) => Some(match (number.as_i64(), number.as_u64(), number.as_f64()) {
            (Some(int), _, _) => int.to_string(),
            (_, Some(int), _) => int.to_string(),
            // A whole float prints without a fraction in PHP; any other float has a `.` or an
            // exponent, neither of which is base64, so its exact form doesn't matter.
            #[allow(clippy::cast_possible_truncation, reason = "whole and within i64")]
            (_, _, Some(float)) if float.fract() == 0.0 && float.abs() < 1e15 => (float as i64).to_string(),
            _ => number.to_string(),
        }),
        Some(_) => None,
    }
}

/// PHP's `base64_decode($text, true)`: skips spaces, tabs and line breaks, accepts missing padding,
/// and fails on any other character outside the alphabet, data after padding, a dangling last
/// character, or too much padding.
fn php_base64_decode_strict(text: &str) -> Option<Vec<u8>> {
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
