//! Port of `App\Services\Integrations\ListenBrainzService`: ListenBrainz as a scrobbler, and the
//! user's token, which koel checks with ListenBrainz before storing it (encrypted, in the user's
//! preferences).
//!
//! Like PHP's `rescue()`, a submission that fails is reported and does nothing.

use laravel::model::update;
use serde_json::{Value, json};

use crate::helpers::php;
use crate::http::integrations::Connector;
use crate::http::integrations::listenbrainz::{self, ListenType, Track};
use crate::models::{Song, User};

/// `isConnected()`: the user has a token.
pub fn is_connected(user: &User) -> bool {
    token(user).is_some_and(|token| php::truthy(&token))
}

/// Submits a finished listen that started at `timestamp`.
pub async fn scrobble(song: &Song, user: &User, timestamp: i64) {
    submit(song, user, ListenType::Single, Some(timestamp)).await;
}

/// Submits the song as what the user is listening to now.
pub async fn update_now_playing(song: &Song, user: &User) {
    submit(song, user, ListenType::PlayingNow, None).await;
}

/// Whether ListenBrainz accepts the token (`{"valid": true}`), so an invalid one is never stored.
/// No answer, or one that isn't such an object, counts as invalid.
pub async fn validate_token(token: &str) -> bool {
    let connector = Connector::listenbrainz();
    let Ok(response) = connector.send(listenbrainz::validate_token(&connector, token)).await else {
        return false;
    };

    // PHP reads `valid` off the decoded object, whatever the status.
    response
        .json::<Value>()
        .ok()
        .and_then(|body| body.as_object()?.get("valid").cloned())
        .is_some_and(|valid| php::truthy_value(&valid))
}

/// Saves the token (`None` disconnects) in the user's preferences, encrypted.
///
/// # Errors
///
/// Fails when the preferences can't be decoded or saved.
pub async fn set_user_token(user: &mut User, token: Option<&str>) -> laravel::Result<()> {
    let preferences = user
        .decoded_preferences()?
        .set("listenbrainz_token", json!(token))?
        .to_column()?;

    update!(user {
        preferences: preferences
    })
    .await
}

async fn submit(song: &Song, user: &User, listen_type: ListenType, timestamp: Option<i64>) {
    let result: laravel::Result<()> = async {
        // PHP reads `$song->artist->name` and `$song->album->name`, failing when either is missing...
        let artist = song
            .artist()
            .first()
            .await?
            .ok_or_else(|| laravel::Error::msg(format!("song {} has no artist", song.id)))?;
        let album = song
            .album()
            .first()
            .await?
            .ok_or_else(|| laravel::Error::msg(format!("song {} has no album", song.id)))?;
        let track = Track {
            song,
            artist: &artist,
            album: &album,
        };

        let connector = Connector::listenbrainz();
        let request = listenbrainz::submit_listens(&connector, token(user).as_deref(), &track, listen_type, timestamp);
        connector.send(request).await?;

        Ok(())
    }
    .await;

    if let Err(error) = result {
        laravel::report(error);
    }
}

/// The user's token; one that doesn't decrypt reads as none.
fn token(user: &User) -> Option<String> {
    user.decoded_preferences().ok()?.listenbrainz_token
}
