//! `RegisterPlayController` and `FetchRecentlyPlayedSongController`.

use std::collections::BTreeSet;

use laravel::db::{self, col};
use laravel::http::{Request, Response, StatusCode};
use laravel::model::FoundOrCreated;
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde_json::{Value, json};

use super::hidden_songs::{self, children, php_text};
use super::viewing;
use crate::events::PlaybackStarted;
use crate::http::{errors, php_json, resources};
use crate::models::{Song, User, UuidKey};
use crate::policies::SongPolicy;
use crate::repositories::songs;
use crate::services::interaction_service;

/// `FetchRecentlyPlayedSongController::MAX_ITEM_COUNT`.
const MAX_RECENTLY_PLAYED: u64 = 128;

/// `IncreasePlayCountRequest`, whose rules [`song`] checks the way PHP does:
/// `required|exists:songs,id`.
#[laravel::input]
#[validate(authenticated)]
pub struct IncreasePlayCount {
    song: Option<Value>,
}

/// The song `IncreasePlayCountRequest` names and the controller's `Song::findOrFail` loads, or
/// PHP's answer: the request's 422, the 404 of `findOrFail`, or for a list (which both accept)
/// what `authorize('access', $collection)` and `increasePlayCount` then do.
async fn song(user: &User, request: &Request) -> laravel::Result<Result<Song, Response>> {
    let input: IncreasePlayCount = request.validate().await?;
    let invalid = |message: &str| {
        let mut errors = InvalidInput::new();
        errors.add("song", message);
        Err(errors.into())
    };

    // A JSON object is an array to PHP, so an empty one is missing too.
    let value = match input.song {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(Value::Array(items)) if items.is_empty() => None,
        Some(Value::Object(fields)) if fields.is_empty() => None,
        Some(value) => Some(value),
    };
    let Some(value) = value else {
        return invalid("The song field is required.");
    };

    // `exists` checks each item of a list, or the value as PHP binds it: an integer or a boolean
    // as an integer, which MariaDB compares with ids as numbers.
    let list = children(&value);
    let items = list.clone().unwrap_or_else(|| vec![&value]);
    let Some(ids) = hidden_songs::exists(&items, db::table("songs"), "id").await? else {
        return invalid("The selected song is invalid.");
    };

    if let Some(items) = list {
        // `findOrFail` of a list is `findMany`, which fails unless it finds one song per distinct
        // item (more when MariaDB matches an integer with several ids), naming the items
        // `array_diff` (as text) leaves of the keys found.
        let found: Vec<String> = db::table("songs").filter(col("id").is_in(ids)).pluck("id").await?;
        let distinct: BTreeSet<String> = items.iter().map(|item| php_text(item)).collect();
        if found.len() > distinct.len() {
            if items.iter().any(|item| children(item).is_some()) {
                return Err(laravel::Error::msg("Array to string conversion"));
            }
            let missing: Vec<String> = items
                .iter()
                .map(|item| php_text(item))
                .filter(|id| !found.contains(id))
                .collect();
            return errors::model_not_found(request, "Song", &missing.join(", ")).map(Err);
        }
        // No policy takes a collection, so only `Gate::after` (admins) allows `access`, and
        // `increasePlayCount(Song $playable)` then refuses the collection.
        if !user.gate_after(None).await? {
            return Err(laravel::abort_with(403, "This action is unauthorized."));
        }
        return Err(laravel::Error::msg(
            "App\\Services\\InteractionService::increasePlayCount(): Argument #1 ($playable) must be of type \
             App\\Models\\Song, Illuminate\\Database\\Eloquent\\Collection given",
        ));
    }

    // `findOrFail` of a scalar looks it up as text (`whereKey` casts it for a string key).
    let id = php_text(&value);
    match Song::find(UuidKey::new(id.clone())).await? {
        Some(song) => Ok(Ok(song)),
        None => errors::model_not_found(request, "Song", &id).map(Err),
    }
}

/// `POST api/interaction/play`: counts a play of the song by the user and answers with the
/// `InteractionResource`, `201` when it's the user's first play of the song (PHP's resource
/// response for a model created in the request).
pub async fn play(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let song = match song(&user, &request).await? {
        Ok(song) => song,
        Err(response) => return Ok(response),
    };
    user.authorize(SongPolicy::access, &song).await?;

    let interaction = interaction_service::increase_play_count(&song, &user).await?;
    PlaybackStarted {
        song: song.clone(),
        user: user.clone(),
    }
    .dispatch()
    .await?;

    let (interaction, status) = match interaction {
        FoundOrCreated::Found(interaction) => (interaction, StatusCode::OK),
        FoundOrCreated::Created(interaction) => (interaction, StatusCode::CREATED),
    };
    let mut response = php_json(&json!({
        "type": "interactions",
        "id": interaction.id,
        "songId": interaction.song_id.as_str(),
        "song_id": interaction.song_id.as_str(),
        "playCount": interaction.play_count,
        "play_count": interaction.play_count,
    }));
    *response.status_mut() = status;

    Ok(response)
}

/// `GET api/songs/recently-played`: the user's 128 most recently played songs and episodes.
pub async fn recently_played(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let (viewer, context) = viewing(&user).await?;
    let songs: Value = songs::get_recently_played(MAX_RECENTLY_PLAYED, &viewer, None)
        .await?
        .iter()
        .map(|row| resources::song(row, &context))
        .collect();

    Ok(php_json(&songs))
}
