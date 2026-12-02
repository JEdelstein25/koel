//! `UpdateAiSettingsController`: the organization's AI assistant settings (`#[RequiresPlus]`, which
//! the route's middleware applies).
//!
//! PHP validates `UpdateAiSettingsRequest` (422) before the controller checks `MANAGE_SETTINGS`
//! (403), so the handler does the same in that order.

use laravel::http::{Request, Response};
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde_json::Value;

use crate::ai::Lab;
use crate::helpers::php;
use crate::models::{Organization, Permission, User};
use crate::services::setting_service::{self, AiSettings};

/// `UpdateAiSettingsRequest`, whose rules [`validate`] checks the way PHP does, every failure
/// reported.
#[laravel::input]
#[validate(authenticated)]
pub struct UpdateSettings {
    enabled: Option<Value>,
    provider: Option<Value>,
    api_key: Option<Value>,
}

/// Laravel's `required`: present and not null, blank or an empty array.
fn filled(value: &Option<Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(fields)) => !fields.is_empty(),
        Some(_) => true,
    }
}

/// Laravel's `boolean`: one of `true`, `false`, `0`, `1`, `"0"` and `"1"`, compared strictly.
fn boolean(value: &Value) -> bool {
    match value {
        Value::Bool(_) => true,
        Value::Number(number) => matches!(number.as_i64(), Some(0 | 1)) && !number.is_f64(),
        Value::String(text) => text == "0" || text == "1",
        _ => false,
    }
}

/// The rules of `UpdateAiSettingsRequest`, plus its `sometimes`: `api_key` is required when the
/// assistant is turned on (PHP's `(bool)` of the input) while no key is stored or the provider
/// changes.
fn validate(input: &UpdateSettings, current: &AiSettings) -> laravel::Result<()> {
    let mut errors = InvalidInput::new();

    // `required`, `boolean`.
    if !filled(&input.enabled) {
        errors.add("enabled", "The enabled field is required.");
    } else if !input.enabled.as_ref().is_some_and(boolean) {
        errors.add("enabled", "The enabled field must be true or false.");
    }

    // `required`, `Rule::enum(Lab::class)->only(AiSettings::PROVIDERS)`.
    if !filled(&input.provider) {
        errors.add("provider", "The provider field is required.");
    } else if !matches!(&input.provider, Some(Value::String(s)) if Lab::from_value(s).is_some()) {
        errors.add("provider", "The selected provider is invalid.");
    }

    // `nullable`, `string`, `max:500`, then the `sometimes` `required`.
    if let Some(value) = input.api_key.as_ref().filter(|value| !value.is_null()) {
        if !value.is_string() {
            errors.add("api_key", "The api key must be a string.");
        }
        // Laravel's `getSize` without a numeric rule: an array's count, else the text's length.
        match value {
            Value::Array(items) if items.len() > 500 => {
                errors.add("api_key", "The api key may not have more than 500 items.");
            }
            Value::Object(fields) if fields.len() > 500 => {
                errors.add("api_key", "The api key may not have more than 500 items.");
            }
            Value::String(text) if text.chars().count() > 500 => {
                errors.add("api_key", "The api key may not be greater than 500 characters.");
            }
            _ => {}
        }
    }
    let provider_changes = match (
        input.provider.as_ref().filter(|value| !value.is_null()),
        current.provider,
    ) {
        (None, None) => false,
        (Some(Value::String(provider)), Some(current)) => provider != current.value(),
        _ => true,
    };
    let enabling = input.enabled.as_ref().is_some_and(php::truthy_value);
    if enabling && (current.api_key.is_none() || provider_changes) && !filled(&input.api_key) {
        errors.add("api_key", "The api key field is required.");
    }

    if errors.is_empty() { Ok(()) } else { Err(errors.into()) }
}

/// `PUT api/settings/ai`: saves the settings and answers them without the key.
pub async fn update(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let organization = Organization::find_or_fail(user.organization_id.clone()).await?;
    let input: UpdateSettings = request.validate().await?;
    validate(&input, &setting_service::get_ai_settings(&organization).await?)?;

    if !user.has_permission_to(Permission::ManageSettings).await? {
        return Err(laravel::abort(403));
    }

    let provider = match &input.provider {
        Some(Value::String(provider)) => Lab::from_value(provider).expect("a validated provider"),
        _ => unreachable!("a validated provider"),
    };
    let api_key = match &input.api_key {
        Some(Value::String(key)) if php::truthy(key) => Some(key.as_str()),
        _ => None,
    };
    setting_service::update_ai_settings(
        &organization,
        input.enabled.as_ref().is_some_and(php::truthy_value),
        provider,
        api_key,
    )
    .await?;

    Ok(crate::http::php_json(
        &setting_service::get_ai_settings(&organization)
            .await?
            .to_array_without_api_key(),
    ))
}
