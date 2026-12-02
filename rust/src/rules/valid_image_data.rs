//! Port of `App\Rules\ValidImageData`.

use laravel::validation::{Field, InputValue, RuleError, ValidationRule};

use crate::helpers::php;

/// Accepts what PHP's rule accepts: text whose part after the first `base64,` (all of it without
/// the marker) is strict base64 that decodes to something PHP finds truthy.
///
/// PHP calls `Image::fromBase64(..)->toBytes()`, which with no transformations returns the decoded
/// bytes without reading them as an image, so any base64 passes, image or not. Whether the data is
/// an image is found out when it is stored, as in PHP.
pub struct ValidImageData;

impl ValidationRule for ValidImageData {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        if php_string(field.value).is_some_and(|value| is_image_data(&value)) {
            Ok(())
        } else {
            Err(RuleError::invalid(format!("Invalid image for {}", field.name)))
        }
    }
}

/// The rule's check of a value as text: the part after the first `base64,` (all of it without the
/// marker) is strict base64 that decodes to something PHP finds truthy.
pub fn is_image_data(value: &str) -> bool {
    let payload = value.split_once("base64,").map_or(value, |(_, after)| after);

    // `base64_decode(..) ?: throw`: an empty result and "0" are falsy.
    php::base64_decode_strict(payload).is_some_and(|bytes| !bytes.is_empty() && bytes != b"0")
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
