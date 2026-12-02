//! `QueueStateController` and `UpdatePlaybackStatusController`: the user's saved queue and what
//! is playing in it.
//!
//! Their form requests validate before the controllers run, so each handler checks its input the
//! way PHP's rules do (every message of a field, until an implicit rule such as `required` fails),
//! then does the controller's work.

use laravel::http::{Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::validation::{InvalidInput, Sometimes};
use serde_json::Value;

use crate::helpers::php;
use crate::http::errors::model_not_found;
use crate::http::handlers::viewing;
use crate::http::resources;
use crate::models::{Song, User, UuidKey};
use crate::repositories::songs;
use crate::services::{podcast_service, queue_service};

/// `GET api/queue/state`: `QueueStateResource`.
pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let (viewer, context) = viewing(&user).await?;
    let state = queue_service::get_queue_state(&user, &viewer).await?;

    Ok(crate::http::php_json(&resources::queue_state(&state, &context)))
}

/// `UpdateQueueStateRequest`, checked by [`update`].
#[laravel::input]
#[validate(authenticated)]
pub struct UpdateQueueState {
    songs: Sometimes<Value>,
}

/// `PUT api/queue/state`: replaces the queued songs.
pub async fn update(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input: UpdateQueueState = request.validate().await?;
    let mut errors = InvalidInput::new();

    // `present`, the only implicit rule: a missing field fails it and nothing else runs; blank
    // text passes it and skips the others.
    let Sometimes::Present(songs) = input.songs else {
        errors.add("songs", "The songs field must be present.");
        return Err(errors.into());
    };
    if matches!(&songs, Value::String(text) if php::trim(text).is_empty()) {
        // PHP then hands the text to `updateQueueState(array $songIds)`, a TypeError.
        return Err(laravel::Error::msg("`songs` must be an array"));
    }

    let is_array = matches!(songs, Value::Array(_) | Value::Object(_));
    if !is_array {
        errors.add("songs", "The songs must be an array.");
    }
    // `AllPlayablesAreAccessibleBy`: as many accessible songs as `Arr::wrap($value)` has distinct
    // items, bound as PHP binds them (an integer or `true` can match ids on MariaDB).
    let items: Vec<Value> = match &songs {
        Value::Null => vec![],
        Value::Array(items) => items.clone(),
        Value::Object(fields) => fields.values().cloned().collect(),
        other => vec![other.clone()],
    };
    let (expected, ids) = queue_service::where_in(&items)?;
    if expected > 0 {
        let (viewer, _) = viewing(&user).await?;
        if songs::count_accessible_by_bound_ids(&ids, &viewer).await? != expected as u64 {
            errors.add(
                "songs",
                "Not all songs or episodes exist in the database or are accessible by the user.",
            );
        }
    }
    if !errors.is_empty() {
        return Err(errors.into());
    }

    queue_service::update_queue_state(&user, songs).await?;

    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `UpdatePlaybackStatusRequest`, checked by [`update_playback_status`].
#[laravel::input]
#[validate(authenticated)]
pub struct UpdatePlaybackStatus {
    song: Option<Value>,
    position: Option<Value>,
}

/// `PUT api/queue/playback-status`: the song playing and how far into it, which for an episode is
/// also the podcast's progress.
pub async fn update_playback_status(
    Authenticated(user): Authenticated<User>,
    request: Request,
) -> laravel::Result<Response> {
    let input: UpdatePlaybackStatus = request.validate().await?;
    let mut errors = InvalidInput::new();

    // 'song' => required, string, exists:songs,id
    let song_id = match input.song.filter(filled) {
        None => {
            errors.add("song", "The song field is required.");
            None
        }
        Some(value) => {
            // `exists` runs only while the field has no error (Laravel skips it then, to spare
            // the database a comparison of other types), so only for text.
            match value {
                Value::String(id) if Song::find(UuidKey::new(id.clone())).await?.is_some() => Some(id),
                Value::String(_) => {
                    errors.add("song", "The selected song is invalid.");
                    None
                }
                _ => {
                    errors.add("song", "The song must be a string.");
                    None
                }
            }
        }
    };

    // 'position' => required, numeric, integer
    let position = match input.position.filter(filled) {
        None => {
            errors.add("position", "The position field is required.");
            None
        }
        Some(value) => {
            if php::numeric(&value).is_none() {
                errors.add("position", "The position must be a number.");
            }
            let integer = php::filter_int(&value);
            if integer.is_none() {
                errors.add("position", "The position must be an integer.");
            }
            integer
        }
    };

    let (Some(song_id), Some(position), true) = (song_id, position, errors.is_empty()) else {
        return Err(errors.into());
    };

    let (viewer, _) = viewing(&user).await?;
    let song = match songs::get_one_accessible_without_relations(&song_id, &viewer).await {
        Ok(song) => song,
        Err(error) if error.downcast_ref::<laravel::model::ModelNotFound>().is_some() => {
            return model_not_found(&request, "Song", &song_id);
        }
        Err(error) => return Err(error),
    };

    queue_service::update_playback_status(&user, &song, position).await?;

    if song.is_episode() {
        podcast_service::update_episode_progress(&user, &song, position).await?;
    }

    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Whether `required` passes: not null, blank text or an empty array.
fn filled(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(text) => !php::trim(text).is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
        _ => true,
    }
}
