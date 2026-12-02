//! app/Policies/UserPolicy.php.

use laravel::auth::policy;

use crate::models::{Permission, Role, User};
use crate::services::license;

pub struct UserPolicy;

#[policy]
impl UserPolicy {
    pub async fn manage(current_user: &User) -> laravel::Result<bool> {
        current_user.has_permission_to(Permission::ManageUsers).await
    }

    pub async fn update(current_user: &User, user_to_update: &User) -> laravel::Result<bool> {
        Self::may_manage(current_user, user_to_update).await
    }

    pub async fn destroy(current_user: &User, user_to_destroy: &User) -> laravel::Result<bool> {
        Self::may_manage(current_user, user_to_destroy).await
    }

    /// Embedding a user's favorites: only their own, and never as a guest.
    pub async fn embed(current_user: &User, favorites_owner: &User) -> laravel::Result<bool> {
        Ok(!current_user.is_guest().await? && current_user.id == favorites_owner.id)
    }

    /// In the Community edition, uploading takes the song management permission; in Plus, every
    /// user but a guest uploads to their own library.
    pub async fn upload(current_user: &User) -> laravel::Result<bool> {
        if license::edition().await?.is_community() {
            return current_user.has_permission_to(Permission::ManageSongs).await;
        }

        Ok(current_user.role().await? != Role::Guest)
    }
}

impl UserPolicy {
    /// Another user of the same organization whose role is at most the current user's, when the
    /// current user may manage users.
    async fn may_manage(current_user: &User, other: &User) -> laravel::Result<bool> {
        Ok(current_user.has_permission_to(Permission::ManageUsers).await?
            && other.id != current_user.id
            && other.organization_id == current_user.organization_id
            && current_user.role().await?.can_manage(other.role().await?))
    }
}
