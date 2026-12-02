//! app/Policies/SongPolicy.php.

use laravel::auth::policy;

use crate::models::{Permission, Song, User};
use crate::services::license;

pub struct SongPolicy;

#[policy]
impl SongPolicy {
    /// Every song in the Community edition; in Plus, see [`Song::accessible_by`].
    pub async fn access(user: &User, song: &Song) -> laravel::Result<bool> {
        if license::edition().await?.is_community() {
            return Ok(true);
        }

        song.accessible_by(user).await
    }

    pub async fn embed(user: &User, song: &Song) -> laravel::Result<bool> {
        Ok(!user.is_guest().await? && Self::access(user, song).await?)
    }

    pub fn own(user: &User, song: &Song) -> bool {
        song.owned_by(user.id)
    }

    pub async fn delete(user: &User, song: &Song) -> laravel::Result<bool> {
        Self::manage(user, song).await
    }

    pub async fn edit(user: &User, song: &Song) -> laravel::Result<bool> {
        Self::manage(user, song).await
    }

    pub async fn download(user: &User, song: &Song) -> laravel::Result<bool> {
        Self::access(user, song).await
    }
}

impl SongPolicy {
    /// In Community, those who manage songs; in Plus, the song's owner.
    async fn manage(user: &User, song: &Song) -> laravel::Result<bool> {
        if license::edition().await?.is_community() {
            return user.has_permission_to(Permission::ManageSongs).await;
        }

        Ok(song.owned_by(user.id))
    }
}
