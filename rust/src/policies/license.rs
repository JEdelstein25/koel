//! app/Policies/LicensePolicy.php.

use laravel::auth::policy;

use crate::models::{Permission, User};
use crate::services::license;

pub struct LicensePolicy;

#[policy]
impl LicensePolicy {
    /// Activating a license: for those who manage settings, while koel is still Community.
    pub async fn activate(user: &User) -> laravel::Result<bool> {
        Ok(user.has_permission_to(Permission::ManageSettings).await? && license::edition().await?.is_community())
    }
}
