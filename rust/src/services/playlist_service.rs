//! app/Services/Playlist/PlaylistService.php and PlaylistPlayableMover.php: creating, editing and
//! deleting playlists, adding, removing and reordering their songs, and whether a playlist is
//! collaborative. Subsonic's playlist endpoints and `/api/data` use it too.

use std::fmt;

use laravel::db::sqlx::AssertSqlSafe;
use laravel::db::{self, col, values};
use laravel::model::{create, update};

use crate::enums::Placement;
use crate::media::image::ImageStorage;
use crate::models::{JsonText, Playlist, PlaylistRole, PlaylistUser, SmartPlaylistRuleGroup, Song, User, UuidKey};
use crate::queries::Viewer;
use crate::repositories::playlists;
use crate::repositories::songs::{self, InPlaylist};
use crate::services::{library_summary_service, license, playlist_folder_service};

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

/// `OperationNotApplicableForSmartPlaylistException`: a smart playlist's songs come from its rules.
/// The API reports it as a 500, as PHP's handler does.
#[derive(Debug)]
pub struct OperationNotApplicableForSmartPlaylist;

impl fmt::Display for OperationNotApplicableForSmartPlaylist {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Operation is not applicable to smart playlists.")
    }
}

impl std::error::Error for OperationNotApplicableForSmartPlaylist {}

/// `addPlayablesToPlaylist`: appends those of the songs and episodes the playlist doesn't hold
/// yet, as added by `user`, makes the user's private songs in it public when it's collaborative,
/// and answers with the songs re-read with who added them (Plus), in the database's order.
pub async fn add_playables_to_playlist(
    playlist: &Playlist,
    playable_ids: &[String],
    user: &User,
) -> laravel::Result<Vec<InPlaylist>> {
    db::transaction(async |_| {
        let existing = playlists::get_playable_positions_in_playlist(playlist, playable_ids).await?;
        let new: Vec<String> = playable_ids
            .iter()
            .filter(|id| !existing.contains_key(id.as_str()))
            .cloned()
            .collect();
        add_playables(playlist, &new, user).await?;

        if is_playlist_collaborative(playlist).await? {
            make_playlist_content_public(playlist, user).await?;
        }

        let viewer = Viewer::new(user, license::edition().await?).await?;
        songs::get_many_in_collaborative_context(&playlist.id.to_string(), playable_ids, &viewer).await
    })
    .await
}

/// `replacePlayablesInPlaylist`: the playlist holds exactly these songs and episodes afterwards,
/// in this order, each once, as added by `user`.
pub async fn replace_playables_in_playlist(
    playlist: &Playlist,
    playable_ids: &[String],
    user: &User,
) -> laravel::Result<()> {
    db::transaction(async |_| {
        db::table("playlist_song")
            .filter(col("playlist_id").eq(playlist.id.to_string()))
            .delete()
            .await?;

        // `array_unique` keeps each id's first position.
        let mut unique: Vec<String> = Vec::with_capacity(playable_ids.len());
        for id in playable_ids {
            if !unique.contains(id) {
                unique.push(id.clone());
            }
        }
        add_playables(playlist, &unique, user).await?;

        if is_playlist_collaborative(playlist).await? {
            make_playlist_content_public(playlist, user).await?;
        }

        Ok(())
    })
    .await
}

/// `removePlayablesFromPlaylist`: detaches the songs and episodes, with the ids bound as given (an
/// integer from a request stays an integer, as PHP binds it).
pub async fn remove_playables_from_playlist(
    playlist: &Playlist,
    playable_ids: &[db::Value<'static>],
) -> laravel::Result<()> {
    if playable_ids.is_empty() {
        return Ok(());
    }

    db::table("playlist_song")
        .filter(col("playlist_id").eq(playlist.id.to_string()))
        .filter(col("song_id").is_in(playable_ids.to_vec()))
        .delete()
        .await?;

    Ok(())
}

/// `makePlaylistContentPublic`: makes the songs of `song_owner`'s in the playlist public.
pub async fn make_playlist_content_public(playlist: &Playlist, song_owner: &User) -> laravel::Result<()> {
    update!(
        Song::query()
            .filter(
                col("songs.id").is_in(
                    db::table("playlist_song")
                        .select(["song_id"])
                        .filter(col("playlist_id").eq(playlist.id.to_string())),
                ),
            )
            .filter(col("songs.owner_id").eq(song_owner.id))
            .filter(col("songs.is_public").eq(false)) {
            is_public: true,
            updated: Some(crate::models::now()),
        }
    )
    .await?;

    library_summary_service::mark_library_changed().await
}

/// `movePlayablesInPlaylist`: PlaylistPlayableMover. Moves those of `moving_ids` the playlist
/// holds, once each and in the given order, before or after `target`. Only the rows between the
/// moving rows and the insert position shift, so positions stay 1 to n without gaps. Nothing moves
/// when the playlist doesn't hold `target` or any of `moving_ids`. Fails with
/// [`OperationNotApplicableForSmartPlaylist`] for a smart playlist.
pub async fn move_playables_in_playlist(
    playlist: &Playlist,
    moving_ids: &[String],
    target: &str,
    placement: Placement,
) -> laravel::Result<()> {
    if playlist.is_smart() {
        return Err(OperationNotApplicableForSmartPlaylist.into());
    }

    db::transaction(async |_| {
        let mut lookup: Vec<&str> = moving_ids.iter().map(String::as_str).collect();
        lookup.push(target);
        let positions = playlists::get_playable_positions_in_playlist(playlist, &lookup).await?;

        let mut moving: Vec<&str> = Vec::new();
        for id in moving_ids {
            if positions.contains_key(id) && !moving.contains(&id.as_str()) {
                moving.push(id);
            }
        }
        let Some(&target_position) = positions.get(target) else {
            return Ok(());
        };
        if moving.is_empty() {
            return Ok(());
        }

        let insert_position = match placement {
            Placement::Before => target_position,
            Placement::After => target_position + 1,
        };
        let mut moving_positions: Vec<i64> = moving.iter().map(|id| positions[*id]).collect();
        moving_positions.sort_unstable();
        let (before, after): (Vec<i64>, Vec<i64>) = moving_positions
            .into_iter()
            .partition(|position| *position < insert_position);

        shift_around_insert_position(playlist, &moving, insert_position, &before, &after).await?;

        let first = insert_position - before.len() as i64;
        for (position, id) in (first..).zip(moving) {
            db::table("playlist_song")
                .filter(col("playlist_id").eq(playlist.id.to_string()))
                .filter(col("song_id").eq(id))
                .update(values! { position: position })
                .await?;
        }

        Ok(())
    })
    .await
}

/// `shiftPlayablesAroundInsertPosition`: the rows between each moving row and the insert position
/// close the gaps the moving rows leave, in one `CASE` update.
async fn shift_around_insert_position(
    playlist: &Playlist,
    moving: &[&str],
    insert_position: i64,
    before: &[i64],
    after: &[i64],
) -> laravel::Result<()> {
    let mut cases = Vec::with_capacity(before.len() + after.len());

    let upper_bounds_before = before.iter().skip(1).copied().chain([insert_position]);
    for (index, (lower, upper)) in before.iter().zip(upper_bounds_before).enumerate() {
        cases.push(format!(
            "WHEN position > {lower} AND position < {upper} THEN position - {}",
            index + 1
        ));
    }

    let lower_bounds_after = [insert_position - 1].into_iter().chain(after.iter().copied());
    for (index, (lower, upper)) in lower_bounds_after.zip(after).enumerate() {
        cases.push(format!(
            "WHEN position > {lower} AND position < {upper} THEN position + {}",
            after.len() - index
        ));
    }

    // Only integers go into the expression.
    let expression = format!("CASE {} ELSE position END", cases.join(" "));
    db::table("playlist_song")
        .filter(col("playlist_id").eq(playlist.id.to_string()))
        .filter(col("position").between(
            before.first().copied().unwrap_or(insert_position),
            after.last().copied().unwrap_or(insert_position),
        ))
        .filter(col("song_id").is_not_in(moving.to_vec()))
        .update(values! { position: db::raw!(AssertSqlSafe(expression)) })
        .await?;

    Ok(())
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
