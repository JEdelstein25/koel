//! Port of `App\Rules\ValidSmartPlaylistRulePayload`.

use laravel::validation::{Field, InputValue, RuleError, ValidationRule};
use serde_json::{Map, Value};

use crate::models::SmartPlaylistRuleGroup;

/// Accepts a smart playlist's rule groups that koel can read: each group with a UUID, and each
/// rule with a known model and operator and values of the right kind and number.
pub struct ValidSmartPlaylistRulePayload;

impl ValidationRule for ValidSmartPlaylistRulePayload {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let payload = field.value.map_or(Some(Value::Null), json);

        match payload.map(|payload| SmartPlaylistRuleGroup::many_from_payload(&payload)) {
            Some(Ok(_)) => Ok(()),
            _ => Err(field.reject("Invalid smart playlist rules")),
        }
    }
}

/// The submitted value as JSON; `None` when it holds an uploaded file, which no rule takes.
fn json(value: &InputValue) -> Option<Value> {
    Some(match value {
        InputValue::Null => Value::Null,
        InputValue::Bool(value) => Value::Bool(*value),
        InputValue::Number(number) => Value::Number(number.clone()),
        InputValue::String(text) => Value::String(text.clone()),
        InputValue::File(_) => return None,
        InputValue::Array(items) => Value::Array(items.iter().map(json).collect::<Option<_>>()?),
        InputValue::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, value)| Some((key.clone(), json(value)?)))
                .collect::<Option<Map<_, _>>>()?,
        ),
    })
}
