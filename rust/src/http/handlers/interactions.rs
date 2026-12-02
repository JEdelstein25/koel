//! `RegisterPlayController` and `FetchRecentlyPlayedSongController`.

use laravel::http::{Request, Response, StatusCode};
use laravel::model::FoundOrCreated;
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde_json::{Value, json};

use super::viewing;
use crate::events::PlaybackStarted;
use crate::http::{php_json, resources};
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

/// The song `IncreasePlayCountRequest` names, or its 422 with koel's messages.
async fn song(request: &Request) -> laravel::Result<Song> {
    let input: IncreasePlayCount = request.validate().await?;
    let mut errors = InvalidInput::new();

    // `exists` looks a scalar up as it is; PHP compares numbers to the text column too.
    let id = match input.song {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(Value::Array(items)) if items.is_empty() => None,
        Some(Value::String(text)) => Some(Some(text)),
        Some(Value::Number(number)) => Some(Some(number.to_string())),
        Some(_) => Some(None),
    };
    let Some(id) = id else {
        errors.add("song", "The song field is required.");
        return Err(errors.into());
    };

    match id {
        Some(id) => match Song::find(UuidKey::new(id)).await? {
            Some(song) => Ok(song),
            None => {
                errors.add("song", "The selected song is invalid.");
                Err(errors.into())
            }
        },
        None => {
            errors.add("song", "The selected song is invalid.");
            Err(errors.into())
        }
    }
}

/// `POST api/interaction/play`: counts a play of the song by the user and answers with the
/// `InteractionResource`, `201` when it's the user's first play of the song (PHP's resource
/// response for a model created in the request).
pub async fn play(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let song = song(&request).await?;
    user.authorize(SongPolicy::access, &song).await?;

    let interaction = interaction_service::increase_play_count(&song, &user).await?;
    PlaybackStarted {
        song_id: song.id.as_str().to_owned(),
        user_id: user.id,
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
