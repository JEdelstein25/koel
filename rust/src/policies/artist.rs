//! app/Policies/ArtistPolicy.php.

use laravel::auth::policy;

use crate::models::{Artist, Permission, User};
use crate::queries::Viewer;
use crate::repositories::{albums, artists};
use crate::services::license;

pub struct ArtistPolicy;

#[policy]
impl ArtistPolicy {
    /// Every artist in the Community edition; in Plus, the ones the user's library query reaches.
    pub async fn access(user: &User, artist: &Artist) -> laravel::Result<bool> {
        let edition = license::edition().await?;
        if edition.is_community() {
            return Ok(true);
        }

        artists::is_accessible_by_user(&artist.id.to_string(), &Viewer::new(user, edition).await?).await
    }

    pub async fn embed(user: &User, artist: &Artist) -> laravel::Result<bool> {
        Ok(!user.is_guest().await? && Self::access(user, artist).await?)
    }

    /// Never Unknown Artist or Various Artists; in Community, for those who manage songs; in Plus,
    /// for the artist's owner.
    pub async fn update(user: &User, artist: &Artist) -> laravel::Result<bool> {
        if !artist.is_standard() {
            return Ok(false);
        }

        let edition = license::edition().await?;
        if edition.is_community() && user.has_permission_to(Permission::ManageSongs).await? {
            return Ok(true);
        }

        Ok(artist.belongs_to_user(user.id) && edition.is_plus())
    }

    pub async fn edit(user: &User, artist: &Artist) -> laravel::Result<bool> {
        Self::update(user, artist).await
    }

    /// Both artists must be updatable; in Plus, the user must also own every album of the source
    /// and every album of the target it would merge into.
    pub async fn merge(user: &User, source: &Artist, target: &Artist) -> laravel::Result<bool> {
        if !Self::update(user, source).await? || !Self::update(user, target).await? {
            return Ok(false);
        }

        if license::edition().await?.is_community() {
            return Ok(true);
        }

        Self::owns_every_album_to_merge(user, source, target).await
    }
}

impl ArtistPolicy {
    async fn owns_every_album_to_merge(user: &User, source: &Artist, target: &Artist) -> laravel::Result<bool> {
        let target_id = target.id.to_string();

        for album in source.albums().get().await? {
            if !album.belongs_to_user(user.id) {
                return Ok(false);
            }

            let namesake = albums::find_one_by_artist_and_name_ignoring_case(&target_id, &album.name(), None).await?;
            if namesake.is_some_and(|namesake| !namesake.belongs_to_user(user.id)) {
                return Ok(false);
            }
        }

        Ok(true)
    }
}
