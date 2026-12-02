//! Port of `App\Http\Integrations\Spotify\SpotifyClient` and
//! `App\Services\Integrations\SpotifyService`, without the jwilsson/spotify-web-api-php SDK: koel
//! only ever made two calls through it, a client-credentials token and a search.

use std::fmt;

use laravel::cache;
use laravel::http::client;
use laravel::prelude::*;
use serde_json::Value;

use crate::config::integrations::Spotify;
use crate::http::integrations::{Connector, Throws};

/// `SpotifyClient::ACCESS_TOKEN_CACHE_KEY`.
pub const ACCESS_TOKEN_CACHE_KEY: &str = "spotify.access_token";

/// `Artist::UNKNOWN_NAME`, `Artist::VARIOUS_NAME` and `Album::UNKNOWN_NAME`, whose names make an
/// artist or album one Spotify can't look up.
const UNKNOWN_ARTIST: &str = "Unknown Artist";
const VARIOUS_ARTISTS: &str = "Various Artists";
const UNKNOWN_ALBUM: &str = "Unknown Album";

#[derive(Debug)]
pub enum SpotifyError {
    /// PHP's `SpotifyIntegrationDisabledException`.
    Disabled,
    /// The token endpoint answered without an access token.
    NoAccessToken,
    /// A failed request or error status. Like the SDK, every 4xx and 5xx is an error.
    Http(client::Error),
    Cache(laravel::Error),
}

impl fmt::Display for SpotifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled => f.write_str("Spotify integration is disabled."),
            Self::NoAccessToken => f.write_str("Spotify returned no access token."),
            Self::Http(error) => error.fmt(f),
            Self::Cache(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SpotifyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Http(error) => Some(error),
            _ => None,
        }
    }
}

impl From<client::Error> for SpotifyError {
    fn from(error: client::Error) -> Self {
        Self::Http(error)
    }
}

impl From<laravel::Error> for SpotifyError {
    fn from(error: laravel::Error) -> Self {
        Self::Cache(error)
    }
}

/// `SpotifyService::enabled()`: both the client ID and secret are set.
pub fn enabled() -> bool {
    credentials().is_some()
}

fn credentials() -> Option<(String, String)> {
    let config = laravel::config();
    let config = config.section::<Spotify>();
    let id = config.client_id.clone().filter(|id| !id.is_empty())?;
    let secret = config.client_secret.clone().filter(|secret| !secret.is_empty())?;

    Some((id, secret))
}

/// The SDK's `search($query, $type, ['limit' => $limit])`: Spotify's decoded answer.
///
/// # Errors
///
/// [`SpotifyError::Disabled`] without credentials, or when the token or search request fails.
pub async fn search(query: &str, kind: &str, limit: u32) -> Result<Value, SpotifyError> {
    let (id, secret) = credentials().ok_or(SpotifyError::Disabled)?;
    let token = access_token(&id, &secret).await?;
    let api = Connector::new("https://api.spotify.com", Throws::OnErrors);
    let request = api
        .get("v1/search")
        .token(token)
        .query([("limit", limit.to_string())])
        .query([("q", query), ("type", kind)]);

    Ok(api.send(request).await?.json()?)
}

/// A client-credentials token, cached for 59 minutes because Spotify's expire after an hour.
async fn access_token(id: &str, secret: &str) -> Result<String, SpotifyError> {
    if let Some(token) = cache::get::<String>(ACCESS_TOKEN_CACHE_KEY)
        .await?
        .filter(|token| !token.is_empty())
    {
        return Ok(token);
    }

    let accounts = Connector::new("https://accounts.spotify.com", Throws::OnErrors);
    let request = accounts
        .post("api/token")
        .basic_auth(id, secret)
        .form([("grant_type", "client_credentials")]);
    let token = accounts.send(request).await?.json::<Value>()?["access_token"]
        .as_str()
        .filter(|token| !token.is_empty())
        .ok_or(SpotifyError::NoAccessToken)?
        .to_owned();

    cache::put(ACCESS_TOKEN_CACHE_KEY, &token, 59.minutes()).await?;

    Ok(token)
}

/// `SpotifyService::tryGetArtistImage()`. `None` when Spotify is disabled, the artist is Unknown
/// Artist or Various Artists, or the search finds no image.
///
/// # Errors
///
/// When the token or search request fails.
pub async fn try_get_artist_image(artist: &str) -> Result<Option<String>, SpotifyError> {
    if !enabled() || artist == UNKNOWN_ARTIST || artist == VARIOUS_ARTISTS {
        return Ok(None);
    }

    let found = search(artist, "artist", 1).await?;

    Ok(first_image(&found["artists"]))
}

/// `SpotifyService::tryGetAlbumCover()`. `None` when Spotify is disabled, the album or its artist
/// is unknown, or the search finds no cover.
///
/// # Errors
///
/// When the token or search request fails.
pub async fn try_get_album_cover(album: &str, artist: &str) -> Result<Option<String>, SpotifyError> {
    if !enabled() || album == UNKNOWN_ALBUM || artist == UNKNOWN_ARTIST {
        return Ok(None);
    }

    let found = search(&format!("{album} artist:{artist}"), "album", 1).await?;

    Ok(first_image(&found["albums"]))
}

/// `items.0.images.0.url`.
fn first_image(results: &Value) -> Option<String> {
    results["items"][0]["images"][0]["url"].as_str().map(str::to_owned)
}
