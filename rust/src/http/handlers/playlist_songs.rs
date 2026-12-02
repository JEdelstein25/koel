//! `PlaylistSongController` and `MovePlaylistSongsController`: a playlist's songs.
//!
//! PHP binds the route's playlist (404), validates the form request (422), refuses a smart
//! playlist's content (403) and then authorizes `collaborate` (403), so the handlers do the same
//! in that order. Ids validated with `exists` or `whereIn` are bound as PHP binds them
//! ([`hidden_songs::binding`]): on MySQL and MariaDB an integer matches ids by their numeric prefix.
//!
//! `GET` and `PUT|PATCH api/playlists/{playlist}/songs/{song}` (the resource's `show` and
//! `update`) have no controller method (PHP's 500) and stay in PHP.

use laravel::http::{NoContent, Request, Response};
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde_json::Value;

use crate::enums::Placement;
use crate::http::errors::route_model_not_found;
use crate::http::handlers::hidden_songs::{self, children, php_text, required};
use crate::http::resources::{self, Collaboration, ResourceContext};
use crate::models::{Playlist, User, UuidKey};
use crate::policies::PlaylistPolicy;
use crate::repositories::playlists;
use crate::repositories::songs::{self, InPlaylist};
use crate::services::playlist_service;

/// The fields of `AddSongsToPlaylistRequest`, `RemoveSongsFromPlaylistRequest` and
/// `MovePlaylistSongsRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct PlaylistSongsInput {
    songs: Option<Value>,
    target: Option<Value>,
    placement: Option<Value>,
}

/// `GET api/playlists/{playlist}/songs`: a smart playlist's songs for its owner, or a regular
/// one's in their order for its owner and collaborators, with who added each in Plus.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(playlist) = Playlist::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Playlist", &id);
    };
    let (viewer, context) = super::viewing(&user).await?;

    if playlist.is_smart() {
        user.authorize(PlaylistPolicy::own, &playlist).await?;
        let rows = songs::get_by_smart_playlist(&playlist, &viewer).await?;

        return Ok(crate::http::php_json(&Value::Array(
            rows.iter().map(|row| resources::song(row, &context)).collect(),
        )));
    }

    user.authorize(PlaylistPolicy::collaborate, &playlist).await?;
    let rows = songs::get_by_standard_playlist(&playlist.id.to_string(), &viewer).await?;

    Ok(collection(&rows, &context))
}

/// `POST api/playlists/{playlist}/songs {songs}`: adds the songs the playlist doesn't hold yet and
/// answers with every requested song.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(playlist) = Playlist::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Playlist", &id);
    };
    let (viewer, context) = super::viewing(&user).await?;

    // `songs: [required, array, AllPlayablesAreAccessibleBy]`.
    let input: PlaylistSongsInput = request.validate().await?;
    let mut errors = InvalidInput::new();
    let Some(value) = required(input.songs) else {
        errors.add("songs", "The songs field is required.");
        return Err(errors.into());
    };
    if !matches!(value, Value::Array(_) | Value::Object(_)) {
        errors.add("songs", "The songs must be an array.");
    }
    // `array_unique(Arr::wrap($value))`, counted with `countWhereInChunks`, which binds them as
    // `whereIn` does: every distinct id must be a song or episode the user may access.
    let items = wrap(&value);
    let (expected, ids) = hidden_songs::where_in_bindings(&items)?;
    let ids = if items.len() > 1 {
        hidden_songs::bindings(&unique(&items))?
    } else {
        ids
    };
    if songs::count_accessible_by_bound_ids(&ids, &viewer).await? != expected as u64 {
        errors.add(
            "songs",
            "Not all songs or episodes exist in the database or are accessible by the user.",
        );
    }
    if !errors.is_empty() {
        return Err(errors.into());
    }

    refuse_smart_playlist(&playlist)?;
    user.authorize(PlaylistPolicy::collaborate, &playlist).await?;

    // `getMany($request->songs)`: the songs in the database's order, which is the order they're
    // added in.
    let playable_ids: Vec<String> = songs::get_many_bound(&ids, &viewer)
        .await?
        .iter()
        .map(|row| row.id.to_string())
        .collect();
    let added = playlist_service::add_playables_to_playlist(&playlist, &playable_ids, &user).await?;

    Ok(collection(&added, &context))
}

/// `DELETE api/playlists/{playlist}/songs {songs}`.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(playlist) = Playlist::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Playlist", &id);
    };

    // `songs: [required, array, exists:songs,id]`, the rules `ChangeSongsHiddenStatusRequest` has.
    let ids = hidden_songs::song_ids(&request).await?;
    refuse_smart_playlist(&playlist)?;
    user.authorize(PlaylistPolicy::collaborate, &playlist).await?;

    playlist_service::remove_playables_from_playlist(&playlist, &ids).await?;

    Ok(NoContent.into_response())
}

/// `POST api/playlists/{playlist}/songs/move {songs, target, placement}`.
pub async fn move_songs(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(playlist) = Playlist::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Playlist", &id);
    };

    // `songs: [required, array, exists:songs,id]`, `target: [required, exists:playlist_song,song_id]`
    // (in any playlist) and `placement: [required, Enum(Placement)]`.
    let input: PlaylistSongsInput = request.validate().await?;
    let mut errors = InvalidInput::new();
    let songs = input.songs.clone();
    hidden_songs::validate_song_ids(input.songs, laravel::db::table("songs"), &mut errors).await?;
    let target = required(input.target);
    match &target {
        None => {
            errors.add("target", "The target field is required.");
        }
        Some(target) => {
            let items = children(target).unwrap_or_else(|| vec![target]);
            if hidden_songs::exists(&items, laravel::db::table("playlist_song"), "song_id")
                .await?
                .is_none()
            {
                errors.add("target", "The selected target is invalid.");
            }
        }
    }
    let placement = match required(input.placement) {
        None => {
            errors.add("placement", "The placement field is required.");
            None
        }
        Some(value) => {
            let placement = value.as_str().and_then(Placement::from_value);
            if placement.is_none() {
                errors.add("placement", "The selected placement is invalid.");
            }
            placement
        }
    };
    if !errors.is_empty() {
        return Err(errors.into());
    }
    let (Some(songs), Some(target), Some(placement)) = (songs, target, placement) else {
        unreachable!("validated");
    };

    user.authorize(PlaylistPolicy::collaborate, &playlist).await?;
    if playlist.is_smart() {
        return Err(playlist_service::OperationNotApplicableForSmartPlaylist.into());
    }
    // `movePlayablesInPlaylist(Playlist, array, string $target, ..)` refuses an array target.
    if children(&target).is_some() {
        return Err(laravel::Error::msg(
            "movePlayablesInPlaylist(): Argument #3 ($target) must be of type string, array given",
        ));
    }
    let target = php_text(&target);

    let items = children(&songs).unwrap_or_default();
    if let [only] = items.as_slice()
        && let Some(inner) = children(only)
    {
        return move_nested(&playlist, &inner, &target).await;
    }
    // `Collection::has` of an id from the request: only text can name a song's id.
    let moving: Vec<String> = items
        .into_iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect();
    playlist_service::move_playables_in_playlist(&playlist, &moving, &target, placement).await?;

    Ok(NoContent.into_response())
}

/// A move of `songs: [[id]]`, which validation lets through as one id. PHP's mover keeps the inner
/// list: it moves nothing unless the playlist holds the id and the target, and then fails (a 500)
/// reading that list's position; a list nested deeper fails as soon as it's looked up.
async fn move_nested(playlist: &Playlist, inner: &[&Value], target: &str) -> laravel::Result<Response> {
    if inner.iter().any(|value| children(value).is_some()) {
        return Err(laravel::Error::msg("Illegal offset type"));
    }

    let mut lookup: Vec<String> = inner.iter().map(|value| php_text(value)).collect();
    lookup.push(target.to_owned());
    let positions = playlists::get_playable_positions_in_playlist(playlist, &lookup).await?;
    let held = inner
        .iter()
        .all(|value| value.as_str().is_some_and(|id| positions.contains_key(id)));

    if held && positions.contains_key(target) {
        return Err(laravel::Error::msg("Can only flip string and integer values"));
    }

    Ok(NoContent.into_response())
}

/// `abort_if($playlist->is_smart, 403, ..)`.
fn refuse_smart_playlist(playlist: &Playlist) -> laravel::Result<()> {
    if playlist.is_smart() {
        return Err(laravel::abort_with(
            403,
            "Smart playlist content is automatically generated",
        ));
    }

    Ok(())
}

/// `createResourceCollection`: `CollaborativeSongResource::collection` in Plus, otherwise
/// `SongResource::collection`.
fn collection(rows: &[InPlaylist], context: &ResourceContext) -> Response {
    let plus = context.edition.is_plus();
    let data = rows
        .iter()
        .map(|row| match (&row.collaborator, plus) {
            (Some(collaborator), true) => resources::collaborative_song(
                &row.song,
                &Collaboration {
                    public_id: collaborator.public_id.clone(),
                    name: collaborator.name.clone(),
                    email: collaborator.email.clone(),
                    avatar: collaborator.avatar.clone(),
                    added_at: row.added_at,
                },
                context,
            ),
            _ => resources::song(&row.song, context),
        })
        .collect();

    crate::http::php_json(&Value::Array(data))
}

/// `Arr::wrap`: the items of an array or object, nothing for null, else the value.
fn wrap(value: &Value) -> Vec<&Value> {
    match value {
        Value::Null => Vec::new(),
        value => children(value).unwrap_or_else(|| vec![value]),
    }
}

/// `array_unique`: each item whose text another before it doesn't have.
fn unique<'a>(items: &[&'a Value]) -> Vec<&'a Value> {
    let mut seen: Vec<String> = Vec::new();
    let mut unique = Vec::new();
    for item in items {
        let text = php_text(item);
        if !seen.contains(&text) {
            seen.push(text);
            unique.push(*item);
        }
    }
    unique
}
