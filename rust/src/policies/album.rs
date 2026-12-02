//! app/Policies/AlbumPolicy.php.

use laravel::auth::policy;

use crate::models::{Album, Permission, User};
use crate::queries::Viewer;
use crate::repositories::albums;
use crate::services::license;

pub struct AlbumPolicy;

#[policy]
impl AlbumPolicy {
    /// Every album in the Community edition; in Plus, the ones the user's library query reaches.
    pub async fn access(user: &User, album: &Album) -> laravel::Result<bool> {
        let edition = license::edition().await?;
        if edition.is_community() {
            return Ok(true);
        }

        albums::is_accessible_by_user(&album.id.to_string(), &Viewer::new(user, edition).await?).await
    }

    pub async fn embed(user: &User, album: &Album) -> laravel::Result<bool> {
        Ok(!user.is_guest().await? && Self::access(user, album).await?)
    }

    /// Editing the name or year or uploading the cover: never the Unknown Album; in Community, for
    /// those who manage songs; in Plus, for the album's owner.
    pub async fn update(user: &User, album: &Album) -> laravel::Result<bool> {
        if !album.is_standard() {
            return Ok(false);
        }

        let edition = license::edition().await?;
        if edition.is_community() && user.has_permission_to(Permission::ManageSongs).await? {
            return Ok(true);
        }

        Ok(album.belongs_to_user(user.id) && edition.is_plus())
    }

    pub async fn edit(user: &User, album: &Album) -> laravel::Result<bool> {
        Self::update(user, album).await
    }

    pub async fn merge(user: &User, source: &Album, target: &Album) -> laravel::Result<bool> {
        Ok(Self::update(user, source).await? && Self::update(user, target).await?)
    }
}
