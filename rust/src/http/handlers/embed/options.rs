//! `EmbedOptionsController`: encrypting the options an embed code carries.

use laravel::prelude::*;
use laravel::validation::{Field, InputValue, RuleError, ValidationRule};
use serde_json::{Value, json};

use crate::http::php_json;
use crate::services::license;
use crate::values::embed::EmbedOptions;

/// `EmbedOptionsEncryptRequest`.
#[laravel::input]
#[validate(anyone)]
pub struct EncryptOptions {
    // PHP can't validate the theme's ID either, only that it isn't too long.
    #[validate(required, max_length(32))]
    theme: String,
    #[validate(required, one_of("full", "compact"))]
    layout: String,
    #[validate(PhpBoolean)]
    preview: laravel::validation::Sometimes<Value>,
}

/// PHP's `boolean` rule: `true`, `false`, `0`, `1`, `"0"` or `"1"`, nothing else (null included).
/// Laravel Rust's `bool` also takes `"true"`, `"on"`, `"yes"` and their opposites.
struct PhpBoolean;

impl ValidationRule for PhpBoolean {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let Some(value) = field.value else {
            return Ok(());
        };
        let accepted = match value {
            InputValue::Bool(_) => true,
            InputValue::Number(number) => matches!(number.as_i64(), Some(0 | 1)),
            InputValue::String(text) => text == "0" || text == "1",
            _ => false,
        };

        if accepted {
            Ok(())
        } else {
            Err(field.reject("The :attribute field must be true or false."))
        }
    }
}

/// `POST api/embed-options`: the encrypted options for an embed code. Community encrypts the
/// classic theme without preview, whatever is asked.
pub async fn encrypt_options(Valid(input): Valid<EncryptOptions>) -> laravel::Result<Response> {
    // `$request->boolean('preview')`, of a value the rule accepted.
    let preview = input
        .preview
        .present()
        .is_some_and(|value| value.as_bool() == Some(true) || value.as_i64() == Some(1) || value.as_str() == Some("1"));
    let options = EmbedOptions::make(input.theme, input.layout, preview, license::edition().await?);

    Ok(php_json(&json!({ "encrypted": options.encrypt()? })))
}
