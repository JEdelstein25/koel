//! Port of `App\Rules\CustomizableUserPreference`.

use laravel::validation::{Field, RuleError, ValidationRule};

use crate::models::UserPreferences;

/// Accepts the key of a preference the generic preferences endpoint may set.
pub struct CustomizableUserPreference;

impl ValidationRule for CustomizableUserPreference {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        match field.value.and_then(|value| value.as_str()) {
            Some(key) if UserPreferences::customizable(key) => Ok(()),
            _ => Err(RuleError::invalid("Invalid or uncustomizable user preference key.")),
        }
    }
}
