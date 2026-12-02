//! The role rules of `ValidatesRole`: `required`, `Rule::enum(Role::class)`,
//! app/Rules/AvailableRole.php and app/Rules/UserCanManageRole.php.
//!
//! The PHP rules read the value with `Role::from()`, which throws for a value that isn't a role,
//! so such a value fails the whole request with a 500 instead of a validation error (the enum
//! rule's message never shows). These rules return that failure too.

use laravel::validation::{Field, InputValue, RuleError, ValidationRule};

use crate::enums::Edition;
use crate::models::Role;

/// `AvailableRole`: Community refuses the roles only Plus offers.
pub struct AvailableRole(pub Edition);

impl ValidationRule for AvailableRole {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        if self.0.is_plus() {
            return Ok(());
        }

        let role = role_from(field)?;
        if role.available(self.0) {
            Ok(())
        } else {
            Err(RuleError::invalid(format!("Invalid role {role}.")))
        }
    }
}

/// `UserCanManageRole`: the current user's role must be able to manage the role given.
pub struct UserCanManageRole(pub Role);

impl ValidationRule for UserCanManageRole {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let role = role_from(field)?;
        if self.0.can_manage(role) {
            Ok(())
        } else {
            Err(RuleError::invalid(format!(
                "The role {role} is not manageable by the current user's role {}.",
                self.0
            )))
        }
    }
}

/// PHP's `Role::from($value)`: a value that names no role is a failure, not a rejection.
fn role_from(field: &Field<'_>) -> Result<Role, RuleError> {
    match field.value {
        Some(InputValue::String(text)) => Ok(text.as_str().parse()?),
        value => Err(laravel::Error::msg(format!(
            "{value:?} is not a valid backing value for enum App\\Enums\\Acl\\Role"
        ))
        .into()),
    }
}
