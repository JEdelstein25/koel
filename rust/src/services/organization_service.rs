//! Port of app/Services/OrganizationService.php.

use crate::models::{Organization, User};

/// The signed-in user's organization, or the default one without a user (PHP's
/// `getCurrentOrganization()`, which reads `auth()->user()`).
pub async fn current_organization(user: Option<&User>) -> laravel::Result<Organization> {
    match user {
        Some(user) => Organization::find_or_fail(user.organization_id.clone()).await,
        None => Organization::default_organization().await,
    }
}
