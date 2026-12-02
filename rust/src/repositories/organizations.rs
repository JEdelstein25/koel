//! `OrganizationRepository`.

use crate::models::Organization;

/// The default organization, created when it's missing.
pub async fn get_default() -> laravel::Result<Organization> {
    Organization::default_organization().await
}

/// The organization a request is for, which is always the default one.
pub async fn get_requested_organization() -> laravel::Result<Organization> {
    get_default().await
}
