//! app/Services/Playlist/PlaylistCollaborationService.php: invite tokens, joining a playlist with
//! one, and listing and removing its collaborators.

use std::fmt;

use laravel::db::{self, col};
use laravel::model::create;
use serde_json::{Value, json};

use crate::events::NewPlaylistCollaboratorJoined;
use crate::models::{Playlist, PlaylistCollaborationToken, PlaylistRole, PlaylistUser, User};
use crate::services::playlist_service::{self, OperationNotApplicableForSmartPlaylist};

/// `PlaylistCollaborationTokenExpiredException`, which renders as a JSON 404.
#[derive(Debug)]
pub struct PlaylistCollaborationTokenExpired;

impl fmt::Display for PlaylistCollaborationTokenExpired {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("The collaboration invite has expired.")
    }
}

impl std::error::Error for PlaylistCollaborationTokenExpired {}

/// `CannotRemoveOwnerFromPlaylistException`.
#[derive(Debug)]
pub struct CannotRemoveOwnerFromPlaylist;

impl fmt::Display for CannotRemoveOwnerFromPlaylist {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Cannot remove the owner from the playlist")
    }
}

impl std::error::Error for CannotRemoveOwnerFromPlaylist {}

/// `NotAPlaylistCollaboratorException`.
#[derive(Debug)]
pub struct NotAPlaylistCollaborator;

impl fmt::Display for NotAPlaylistCollaborator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("The user is not a collaborator of the playlist")
    }
}

impl std::error::Error for NotAPlaylistCollaborator {}

/// `createToken`: a new invite to the playlist. Fails with
/// [`OperationNotApplicableForSmartPlaylist`] for a smart playlist.
pub async fn create_token(playlist: &Playlist) -> laravel::Result<PlaylistCollaborationToken> {
    if playlist.is_smart() {
        return Err(OperationNotApplicableForSmartPlaylist.into());
    }

    create!(PlaylistCollaborationToken {
        playlist_id: playlist.id.clone(),
    })
    .await
}

/// `acceptUsingToken`: the token's playlist, which the user now collaborates on unless they own
/// it, and whether it was collaborative before they joined (what PHP's `PlaylistResource` then
/// reports, from the relation loaded before the attach). Fails with the model's 404 for an unknown token and [`PlaylistCollaborationTokenExpired`]
/// for an expired one. Like PHP, it fires [`NewPlaylistCollaboratorJoined`] (whose listener makes
/// the owner's private songs in the playlist public) even for a user who already collaborated.
pub async fn accept_using_token(token: &str, user: &User) -> laravel::Result<(Playlist, bool)> {
    let Some(collaboration_token) = PlaylistCollaborationToken::query()
        .filter(PlaylistCollaborationToken::token.eq(token))
        .first()
        .await?
    else {
        return Err(crate::http::errors::model_not_found_error(
            "PlaylistCollaborationToken",
            "",
        ));
    };

    if collaboration_token.expired() {
        return Err(PlaylistCollaborationTokenExpired.into());
    }

    let playlist = Playlist::find(collaboration_token.playlist_id.clone())
        .await?
        .ok_or_else(|| laravel::Error::msg("The token's playlist is gone"))?;

    let was_collaborative = playlist_service::is_playlist_collaborative(&playlist).await?;
    if playlist.owned_by(user).await? {
        return Ok((playlist, was_collaborative));
    }

    add_collaborator(&playlist, user).await?;

    NewPlaylistCollaboratorJoined {
        collaborator: user.clone(),
        token: collaboration_token,
    }
    .dispatch()
    .await?;

    Ok((playlist, was_collaborative))
}

/// `addCollaborator`: attaches the user as a collaborator unless they already are one.
pub async fn add_collaborator(playlist: &Playlist, user: &User) -> laravel::Result<()> {
    if playlist.has_collaborator(user).await? {
        return Ok(());
    }

    create!(PlaylistUser {
        user_id: user.id,
        playlist_id: playlist.id.clone(),
        role: PlaylistRole::Collaborator,
    })
    .await?;

    Ok(())
}

/// `getCollaborators`: the playlist's collaborators, with its owner when `including_owner`, in the
/// order PHP's `$playlist->users` (or `collaborators`) query returns them.
pub async fn get_collaborators(playlist: &Playlist, including_owner: bool) -> laravel::Result<Vec<User>> {
    let mut query = db::table("users")
        .select(["users.*"])
        .join("playlist_user", col("users.id").eq(col("playlist_user.user_id")))
        .filter(col("playlist_user.playlist_id").eq(playlist.id.to_string()));
    if !including_owner {
        query = query.filter(col("playlist_user.role").eq(PlaylistRole::Collaborator));
    }

    query.get::<User>().await
}

/// `PlaylistCollaborator::fromUser()->toArray()`.
pub fn collaborator(user: &User) -> Value {
    json!({
        "type": "playlist_collaborators",
        "id": user.public_id,
        "name": user.name,
        "avatar": user.avatar_url(),
    })
}

/// `removeCollaborator`: detaches the collaborator and the songs they added. Fails with
/// [`CannotRemoveOwnerFromPlaylist`] for the owner and [`NotAPlaylistCollaborator`] for anyone
/// else who doesn't collaborate.
pub async fn remove_collaborator(playlist: &Playlist, user: &User) -> laravel::Result<()> {
    if playlist.owned_by(user).await? {
        return Err(CannotRemoveOwnerFromPlaylist.into());
    }
    if !playlist.has_collaborator(user).await? {
        return Err(NotAPlaylistCollaborator.into());
    }

    db::transaction(async |_| {
        PlaylistUser::query()
            .filter(col("playlist_id").eq(playlist.id.to_string()))
            .filter(col("user_id").eq(user.id))
            .filter(col("role").eq(PlaylistRole::Collaborator))
            .delete()
            .await?;
        db::table("playlist_song")
            .filter(col("playlist_id").eq(playlist.id.to_string()))
            .filter(col("user_id").eq(user.id))
            .delete()
            .await?;

        Ok(())
    })
    .await
}
