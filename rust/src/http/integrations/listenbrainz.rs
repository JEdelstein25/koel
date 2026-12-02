//! Port of `App\Http\Integrations\ListenBrainz`: the `submit-listens` and `validate-token` requests,
//! sent through [`Connector::listenbrainz`] with the user's token in `Authorization: Token ..`.

use laravel::http::client::PendingRequest;
use serde_json::{Map, Value, json};

use super::Connector;
use crate::helpers::php;
use crate::models::{Album, Artist, Song};

/// `App\Enums\ListenBrainzListenType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListenType {
    /// A finished listen, with the time it started.
    Single,
    /// What the user is listening to now, without a time.
    PlayingNow,
}

impl ListenType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::PlayingNow => "playing_now",
        }
    }
}

/// `SubmitListensRequest`: `POST /1/submit-listens` with one listen of the song. `timestamp` is
/// `listened_at`, sent only for a [`ListenType::Single`] listen (PHP sends `null` when a single
/// listen has none).
pub fn submit_listens(
    connector: &Connector,
    token: Option<&str>,
    track: &Track<'_>,
    listen_type: ListenType,
    timestamp: Option<i64>,
) -> PendingRequest {
    let mut listen = Map::new();
    listen.insert("track_metadata".into(), track.metadata());
    if listen_type == ListenType::Single {
        listen.insert("listened_at".into(), json!(timestamp));
    }

    connector
        .post("/1/submit-listens")
        .header("authorization", authorization(token))
        .json(json!({
            "listen_type": listen_type.as_str(),
            "payload": [listen],
        }))
}

/// `ValidateTokenRequest`: `GET /1/validate-token` with the token to check.
pub fn validate_token(connector: &Connector, token: &str) -> PendingRequest {
    connector
        .get("/1/validate-token")
        .header("authorization", authorization(Some(token)))
}

/// A song with the artist and album its listen names (`$song->artist`, `$song->album`).
pub struct Track<'a> {
    pub song: &'a Song,
    pub artist: &'a Artist,
    pub album: &'a Album,
}

impl Track<'_> {
    /// `getTrackMetadata()`. `additional_info` keeps only PHP-truthy values, as `array_filter` does.
    fn metadata(&self) -> Value {
        let mut info = Map::new();
        let mut put = |key: &str, value: Value| {
            if php::truthy_value(&value) {
                info.insert(key.into(), value);
            }
        };
        // A song without a length rounds to 0, which the filter drops as PHP's `null`.
        put("duration_ms", json!((self.song.length * 1000.0).round() as i64));
        put("tracknumber", json!(self.song.track));
        put("recording_mbid", json!(self.song.mbid));
        put("release_mbid", json!(self.album.mbid));
        put(
            "artist_mbids",
            match self.artist.mbid.as_deref().filter(|mbid| php::truthy(mbid)) {
                Some(mbid) => json!([mbid]),
                None => Value::Null,
            },
        );
        put("media_player", json!("Koel"));
        put("submission_client", json!("Koel"));

        let mut metadata = Map::new();
        metadata.insert("artist_name".into(), json!(self.artist.name()));
        metadata.insert("track_name".into(), json!(self.song.title()));
        metadata.insert("additional_info".into(), Value::Object(info));
        if !self.album.is_unknown() {
            metadata.insert("release_name".into(), json!(self.album.name()));
        }

        Value::Object(metadata)
    }
}

/// `Token {token}`, with an empty token when there is none, as PHP's string interpolation of `null`.
fn authorization(token: Option<&str>) -> String {
    format!("Token {}", token.unwrap_or_default())
}
