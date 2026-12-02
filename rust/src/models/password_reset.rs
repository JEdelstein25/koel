use laravel::model::{Draft, Hooks, model};
use laravel::time::civil::DateTime;

use crate::models::now;

/// A row of `password_resets`, the table Laravel's password broker keeps one hashed reset token
/// per email in. The table has no primary key; the broker deletes an email's row before it
/// inserts another, so the email identifies the row.
#[model(hooks)]
pub struct PasswordReset {
    #[key]
    pub email: String,
    #[serde(skip)]
    pub token: String,
    #[column("created_at")]
    #[serde(rename = "created_at")]
    pub created: DateTime,
}

impl Hooks for PasswordReset {
    async fn creating(reset: &mut Draft<Self>) -> laravel::Result<()> {
        if reset.get(PasswordReset::created).is_none() {
            reset.set(PasswordReset::created, now());
        }
        Ok(())
    }
}
