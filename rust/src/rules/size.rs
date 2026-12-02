//! Laravel's `size` rule, which Laravel Rust doesn't have, worded as koel's validation.php words it.

use laravel::validation::{Field, InputValue, Message, RuleError, ValidationRule};

/// Accepts a list of exactly this many items, text of this many characters, this number, or a file
/// of this many kilobytes, like PHP's `size:N`.
pub struct Size(pub u32);

impl ValidationRule for Size {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let (actual, template) = match field.value {
            Some(InputValue::Array(items)) => (items.len() as f64, "The :attribute must contain :size items."),
            Some(InputValue::String(text)) => (text.chars().count() as f64, "The :attribute must be :size characters."),
            Some(InputValue::Number(number)) => (number.as_f64().unwrap_or(f64::NAN), "The :attribute must be :size."),
            Some(InputValue::File(file)) => (file.size() as f64 / 1024.0, "The :attribute must be :size kilobytes."),
            _ => return Ok(()),
        };

        if actual == f64::from(self.0) {
            Ok(())
        } else {
            Err(field.reject(Message::new(template).with("size", self.0.to_string())))
        }
    }
}
