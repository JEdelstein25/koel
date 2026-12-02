//! app/Services/Playlist/PlaylistService.php: creating, editing and deleting playlists, adding
//! their first songs, and whether a playlist is collaborative. Subsonic's playlist endpoints and
//! `/api/data` use it too.

use std::fmt;

use laravel::db::{self, col, values};
use laravel::model::{create, update};

use crate::media::image::ImageStorage;
use crate::models::{JsonText, Playlist, PlaylistRole, PlaylistUser, SmartPlaylistRuleGroup, User, UuidKey};
use crate::services::{license, playlist_folder_service};

/// `PlaylistCreateData`.
#[derive(Clone, Debug, Default)]
pub struct PlaylistCreateData {
    pub name: String,
    pub description: String,
    pub folder_id: Option<String>,
    /// A folder to create for the playlist, when `folder_id` isn't given.
    pub folder_name: Option<String>,
    /// The cover's source, such as a data URI.
    pub cover: Option<String>,
    pub playable_ids: Vec<String>,
    pub rule_groups: Option<Vec<SmartPlaylistRuleGroup>>,
}

/// `PlaylistUpdateData`.
#[derive(Clone, Debug, Default)]
pub struct PlaylistUpdateData {
    pub name: String,
    pub description: String,
    pub folder_id: Option<String>,
    pub folder_name: Option<String>,
    /// `None` keeps the cover, an empty string removes it, anything else replaces it.
    pub cover: Option<String>,
    /// `None` makes the playlist a regular one.
    pub rule_groups: Option<Vec<SmartPlaylistRuleGroup>>,
}

/// The fields `patchDetails` may change; `None` leaves one as it is.
#[derive(Clone, Debug, Default)]
pub struct PlaylistDetails {
    pub name: Option<String>,
    pub description: Option<String>,
}

/// `PlaylistBothSongsAndRulesProvidedException`: a smart playlist can't be given songs.
#[derive(Debug)]
pub struct PlaylistBothSongsAndRulesProvided;

impl fmt::Display for PlaylistBothSongsAndRulesProvided {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("A playlist cannot have both songs and rules")
    }
}

impl std::error::Error for PlaylistBothSongsAndRulesProvided {}

/// `createPlaylist`: the playlist with the user as its owner, filed in the folder `data` names or
/// creates, with its first songs unless it's smart. Fails with
/// [`PlaylistBothSongsAndRulesProvided`] when `data` has both songs and rules.
pub async fn create_playlist(data: PlaylistCreateData, user: &User) -> laravel::Result<Playlist> {
    if data.rule_groups.is_some() && !data.playable_ids.is_empty() {
        return Err(PlaylistBothSongsAndRulesProvided.into());
    }

    let cover = laravel::resolve::<ImageStorage>()
        .await?
        .store_optional_image(data.cover.as_deref())
        .await
        .file_name()
        .map(str::to_owned);

    db::transaction(async |_| {
        let playlist = create!(Playlist {
            name: data.name.as_str(),
            description: data.description.as_str(),
            rules: JsonText(data.rule_groups.clone()),
            cover: cover,
        })
        .await?;

        create!(PlaylistUser {
            user_id: user.id,
            playlist_id: playlist.id.clone(),
            role: PlaylistRole::Owner,
        })
        .await?;

        if let Some(folder_id) = resolve_folder_id(data.folder_id.as_deref(), data.folder_name.as_deref(), user).await?
        {
            playlist.folders().attach(UuidKey::new(folder_id)).await?;
        }

        if !playlist.is_smart() && !data.playable_ids.is_empty() {
            add_playables(&playlist, &data.playable_ids, user).await?;
        }

        Ok(playlist)
    })
    .await
}

/// `patchDetails`.
pub async fn patch_details(playlist: &mut Playlist, changes: PlaylistDetails) -> laravel::Result<()> {
    let name = changes.name.unwrap_or_else(|| playlist.name.clone());
    let description = changes.description.unwrap_or_else(|| playlist.description.clone());

    update!(playlist {
        name: name,
        description: description
    })
    .await
}

/// `updatePlaylist`: replaces the name, description, rules and (unless `data` keeps it) the cover,
/// and files the playlist in the folder `data` names or creates, or at its owner's top level.
pub async fn update_playlist(playlist: &mut Playlist, data: PlaylistUpdateData) -> laravel::Result<()> {
    let cover = laravel::resolve::<ImageStorage>()
        .await?
        .store_optional_image(data.cover.as_deref())
        .await;
    let rules = JsonText(data.rule_groups);

    match cover.attribute() {
        Some(cover) => {
            update!(playlist {
                name: data.name,
                description: data.description,
                rules: rules,
                cover: Some(cover.to_owned()),
            })
            .await?;
        }
        None => {
            update!(playlist {
                name: data.name,
                description: data.description,
                rules: rules,
            })
            .await?;
        }
    }

    let owner = owner_of(playlist).await?;
    let folder_id = resolve_folder_id(data.folder_id.as_deref(), data.folder_name.as_deref(), &owner).await?;

    db::transaction(async |_| {
        // Out of every folder of the owner's, then into the target: moving in, between folders and
        // to the top level alike.
        db::table("playlist_playlist_folder")
            .filter(col("playlist_id").eq(playlist.id.to_string()))
            .filter(
                col("folder_id").is_in(
                    db::table("playlist_folders")
                        .select(["id"])
                        .filter(col("user_id").eq(owner.id)),
                ),
            )
            .delete()
            .await?;

        if let Some(folder_id) = &folder_id {
            playlist.folders().attach(UuidKey::new(folder_id)).await?;
        }

        Ok(())
    })
    .await
}

/// `deletePlaylist`. The database deletes its songs, users, folder entries and invitations with it
/// (the foreign keys' `ON DELETE CASCADE`); the write hook deletes its cover.
pub async fn delete_playlist(playlist: Playlist) -> laravel::Result<()> {
    playlist.delete().await
}

/// `deletePlaylistsByUser`: deletes every playlist the user owns, one by one, so each playlist's
/// cover goes with it (`Written::IMAGES`).
pub async fn delete_playlists_by_user(user: &User) -> laravel::Result<()> {
    let owned = Playlist::query()
        .filter(
            col("id").is_in(
                db::table("playlist_user")
                    .select(["playlist_id"])
                    .filter(col("user_id").eq(user.id))
                    .filter(col("role").eq(PlaylistRole::Owner)),
            ),
        )
        .get()
        .await?;

    for playlist in owned {
        playlist.delete().await?;
    }

    Ok(())
}

/// `isPlaylistCollaborative`: a regular playlist with collaborators, in Plus.
pub async fn is_playlist_collaborative(playlist: &Playlist) -> laravel::Result<bool> {
    if playlist.is_smart() || !license::is_plus().await? {
        return Ok(false);
    }

    db::table("playlist_user")
        .filter(col("playlist_id").eq(playlist.id.to_string()))
        .filter(col("role").eq("collaborator"))
        .exists()
        .await
}

/// `Playlist::addPlayables`: appends the songs and episodes after the playlist's last one, as
/// added by `collaborator`. An id given twice is added once, at its last position, as PHP's keyed
/// `attach` does.
pub async fn add_playables(playlist: &Playlist, playable_ids: &[String], collaborator: &User) -> laravel::Result<()> {
    db::transaction(async |_| {
        let max: Option<i64> = db::table("playlist_song")
            .filter(col("playlist_id").eq(playlist.id.to_string()))
            .max("position")
            .await?;
        let mut position = max.unwrap_or(0);
        let now = crate::models::now();

        for chunk in playable_ids.chunks(1000) {
            let mut ordered: Vec<(&str, i64)> = Vec::with_capacity(chunk.len());
            for id in chunk {
                position += 1;
                match ordered.iter_mut().find(|(existing, _)| *existing == id.as_str()) {
                    Some(entry) => entry.1 = position,
                    None => ordered.push((id.as_str(), position)),
                }
            }

            let rows: Vec<_> = ordered
                .into_iter()
                .map(|(song_id, position)| {
                    values! {
                        playlist_id: playlist.id.to_string(),
                        song_id: song_id,
                        position: position,
                        user_id: collaborator.id,
                        created_at: now,
                        updated_at: now,
                    }
                })
                .collect();
            db::table("playlist_song").insert(rows).await?;
        }

        Ok(())
    })
    .await
}

/// `$playlist->owner`.
pub async fn owner_of(playlist: &Playlist) -> laravel::Result<User> {
    let owner_id: Option<i64> = db::table("playlist_user")
        .filter(col("playlist_id").eq(playlist.id.to_string()))
        .filter(col("role").eq("owner"))
        .value("user_id")
        .await?;
    let owner = match owner_id {
        Some(id) => User::find(id).await?,
        None => None,
    };

    owner.ok_or_else(|| laravel::Error::msg("Playlist has no owner"))
}

/// `resolveFolderId`: the given folder, else a new folder of the user's with the given name.
async fn resolve_folder_id(
    folder_id: Option<&str>,
    folder_name: Option<&str>,
    user: &User,
) -> laravel::Result<Option<String>> {
    if let Some(folder_id) = folder_id.filter(|id| crate::helpers::php::truthy(id)) {
        return Ok(Some(folder_id.to_owned()));
    }

    match folder_name.filter(|name| crate::helpers::php::truthy(name)) {
        Some(name) => Ok(Some(
            playlist_folder_service::create_folder(user, name, None)
                .await?
                .id
                .to_string(),
        )),
        None => Ok(None),
    }
}
