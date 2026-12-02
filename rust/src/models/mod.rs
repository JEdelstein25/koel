//! Models for the tables koel's PHP migrations create, one file per model.
//!
//! Time columns are `civil::DateTime` in UTC, not `Timestamp`: PHP writes them as
//! `Y-m-d H:i:s` wall-clock UTC text, and `Timestamp` writes `…T…+00:00` on SQLite and shifts by
//! the session time zone on PostgreSQL. Because the framework only fills `Timestamp` fields named
//! `created_at` and `updated_at`, models name those fields `created` and `updated` and set them in
//! their hooks with [`now`].

use laravel::time::civil::DateTime;

mod acl;
mod audit;
mod license;
mod organization;
mod passkey;
mod password_reset;
mod personal_access_token;
mod setting;
mod theme;
mod user;
pub mod user_preferences;

pub use acl::{
    AclPermission, AclRole, ModelHasPermission, ModelHasRole, Permission, PermissionHolder, Role, RoleHolder,
};
pub use audit::Audit;
pub use license::{License, LicenseInstance, LicenseMeta};
pub use organization::Organization;
pub use passkey::Passkey;
pub use password_reset::PasswordReset;
pub use personal_access_token::PersonalAccessToken;
pub use setting::Setting;
pub use theme::{Theme, ThemeProperties};
pub use user::User;
pub use user_preferences::UserPreferences;

/// The current time the way PHP stores it: UTC, in whole seconds.
pub fn now() -> DateTime {
    let now = laravel::now().datetime();

    now.with()
        .subsec_nanosecond(0)
        .build()
        .expect("whole seconds are a valid time")
}
