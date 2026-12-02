//! `ScrobbleController`: the Vue app reports a finished listen, which koel queues for every
//! scrobbler the user connected.

use laravel::http::{NoContent, Request, Response};
use laravel::prelude::*;

use crate::http::errors::route_model_not_found;
use crate::jobs::Scrobble;
use crate::models::{Song, User, UuidKey};
use crate::policies::SongPolicy;
use crate::services::scrobble_service;

#[laravel::input]
#[validate(authenticated)]
pub struct ScrobbleInput {
    #[validate(required)]
    timestamp: f64,
}

/// `POST api/songs/{song}/scrobble`: `204` whether or not anything is queued. Only a scrobbleable
/// song (not an episode, not by Unknown Artist) of a user with a connected scrobbler queues a
/// [`Scrobble`]. As in PHP, an unknown song is a `404` before the body is validated, and the
/// access check comes after it.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params(song_id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(song) = Song::find(UuidKey::new(song_id.clone())).await? else {
        return route_model_not_found(&request, "Song", &song_id);
    };
    let input: ScrobbleInput = request.validate().await?;
    user.authorize(SongPolicy::access, &song).await?;

    if song.is_scrobbleable().await? && scrobble_service::has_connected_scrobbler(&user) {
        crate::jobs::dispatch(Scrobble {
            user_id: user.id,
            song_id: song.id.clone(),
            // PHP passes the numeric input to an `int` parameter, which drops any fraction.
            timestamp: input.timestamp as i64,
        })
        .await?;
    }

    Ok(NoContent.into_response())
}
