//! app/Policies/PlaylistPolicy.php.

use laravel::auth::policy;

use crate::models::{Playlist, User};
use crate::services::license;

pub struct PlaylistPolicy;

#[policy]
impl PlaylistPolicy {
    pub async fn access(user: &User, playlist: &Playlist) -> laravel::Result<bool> {
        Self::collaborate(user, playlist).await
    }

    pub async fn embed(user: &User, playlist: &Playlist) -> laravel::Result<bool> {
        Ok(!user.is_guest().await? && Self::access(user, playlist).await?)
    }

    pub async fn own(user: &User, playlist: &Playlist) -> laravel::Result<bool> {
        playlist.owned_by(user).await
    }

    pub async fn edit(user: &User, playlist: &Playlist) -> laravel::Result<bool> {
        playlist.owned_by(user).await
    }

    pub async fn delete(user: &User, playlist: &Playlist) -> laravel::Result<bool> {
        playlist.owned_by(user).await
    }

    pub async fn download(user: &User, playlist: &Playlist) -> laravel::Result<bool> {
        Self::access(user, playlist).await
    }

    /// Plus only, by the owner of a regular (not smart) playlist.
    pub async fn invite_collaborators(user: &User, playlist: &Playlist) -> laravel::Result<bool> {
        Ok(license::edition().await?.is_plus() && playlist.owned_by(user).await? && !playlist.is_smart())
    }

    /// The owner or a collaborator.
    pub async fn collaborate(user: &User, playlist: &Playlist) -> laravel::Result<bool> {
        Ok(playlist.owned_by(user).await? || playlist.has_collaborator(user).await?)
    }
}
