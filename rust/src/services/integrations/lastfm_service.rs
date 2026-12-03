//! Port of `App\Services\Integrations\LastfmService`: Last.fm as an encyclopedia (artist and album
//! information) and as a scrobbler, plus the pieces of its web authentication flow.
//!
//! Like PHP's `rescue()`, the encyclopedia and scrobbler calls report a failure and carry on: a
//! lookup returns `None` and a scrobble does nothing.

use futures_util::StreamExt;
use futures_util::stream;
use laravel::cache;
use laravel::model::update;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::cache::ENCYCLOPEDIA;
use crate::config::integrations::Lastfm;
use crate::helpers::{cache_key, php};
use crate::http::integrations::lastfm::{self, LastfmConnector, LastfmRequest};
use crate::models::{Album, Artist, Song, User};
use crate::values::{AlbumInformation, ArtistInformation};

/// How many love or unlove requests a batch keeps in flight, Saloon's default pool concurrency.
const BATCH_CONCURRENCY: usize = 5;

/// `LastfmService::used()`: the API key is set.
pub fn used() -> bool {
    laravel::config()
        .section::<Lastfm>()
        .key
        .as_deref()
        .is_some_and(php::truthy)
}

/// `LastfmService::enabled()`: the API key and secret are set.
pub fn enabled() -> bool {
    used()
        && laravel::config()
            .section::<Lastfm>()
            .secret
            .as_deref()
            .is_some_and(php::truthy)
}

/// Artist information from `artist.getInfo`, kept a month in the encyclopedia store. `None` when
/// Last.fm is disabled, the artist is Unknown Artist or Various Artists, Last.fm doesn't know it,
/// or the lookup fails (reported).
pub async fn get_artist_information(artist: &Artist) -> Option<ArtistInformation> {
    if !artist.is_standard() || !enabled() {
        return None;
    }

    let name = artist.name();
    let key = cache_key(&[&"lastfm artist information", &name]);
    rescue(remember(key, async || {
        let response = LastfmConnector::new().send(&LastfmRequest::artist_info(&name)).await?;

        Ok(lastfm::artist_information(&response)?)
    }))
    .await
}

/// Album information from `album.getInfo`, kept a month in the encyclopedia store. `None` when
/// Last.fm is disabled, the album or its artist is unknown, Last.fm doesn't know it, or the
/// lookup fails (reported).
pub async fn get_album_information(album: &Album) -> Option<AlbumInformation> {
    if album.is_unknown() || !enabled() {
        return None;
    }

    rescue(async {
        // `is_identifiable`: the album's artist must be known too.
        let Some(artist) = album_artist(album).await?.filter(|artist| !artist.is_unknown()) else {
            return Ok(None);
        };
        let (name, artist) = (album.name(), artist.name());

        let key = cache_key(&[&"lastfm album information", &name, &artist]);
        remember(key, async || {
            let response = LastfmConnector::new()
                .send(&LastfmRequest::album_info(&name, &artist))
                .await?;

            Ok(lastfm::album_information(&response)?)
        })
        .await
    })
    .await
}

/// PHP's `Cache::store('encyclopedia')->remember(.., now()->addMonth(), ..)`. A `None` isn't kept,
/// as PHP's `remember` reads a cached `null` as a miss.
async fn remember<T, F>(key: String, fetch: F) -> laravel::Result<Option<T>>
where
    T: serde::Serialize + serde::de::DeserializeOwned,
    F: AsyncFnOnce() -> laravel::Result<Option<T>>,
{
    let store = cache::store(ENCYCLOPEDIA)?;

    if let Some(stored) = store.get::<T>(&key).await? {
        return Ok(Some(stored));
    }

    let fetched = fetch().await?;
    if let Some(value) = &fetched {
        store.put(&key, value, 1.month()).await?;
    }

    Ok(fetched)
}

/// `track.scrobble`, without the album when it's the unknown album.
pub async fn scrobble(song: &Song, user: &User, timestamp: i64) {
    rescue(async {
        let (artist, album) = song_artist_and_album(song).await?;
        let request = LastfmRequest::scrobble(
            &artist,
            &song.title(),
            timestamp,
            &session_key(user)?,
            known_album(album.as_deref()),
        );
        LastfmConnector::new().send(&request).await?;

        Ok(Some(()))
    })
    .await;
}

/// `track.love` or `track.unlove`.
pub async fn toggle_love_track(song: &Song, user: &User, love: bool) {
    rescue(async {
        LastfmConnector::new().send(&love_request(song, user, love)?).await?;

        Ok(Some(()))
    })
    .await;
}

/// `track.love` or `track.unlove` for each song, five requests at a time. Failures are ignored,
/// as PHP's pool without an exception handler ignores them.
pub async fn batch_toggle_love_tracks(songs: &[Song], user: &User, love: bool) {
    let connector = LastfmConnector::new();
    let Ok(requests) = songs
        .iter()
        .map(|song| love_request(song, user, love))
        .collect::<laravel::Result<Vec<_>>>()
    else {
        return;
    };

    // Collected first, so the future holds no closure and stays `Send` for queued listeners.
    let sends: Vec<_> = requests.iter().map(|request| connector.send(request)).collect();
    stream::iter(sends)
        .buffer_unordered(BATCH_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
}

/// `track.updateNowPlaying`, without the album when it's the unknown album.
pub async fn update_now_playing(song: &Song, user: &User) {
    rescue(async {
        let (artist, album) = song_artist_and_album(song).await?;
        let request = LastfmRequest::update_now_playing(
            &artist,
            &song.title(),
            song.length,
            &session_key(user)?,
            known_album(album.as_deref()),
        );
        LastfmConnector::new().send(&request).await?;

        Ok(Some(()))
    })
    .await;
}

/// `LastfmService::isConnected()`: Last.fm is enabled and the user has a session key.
pub fn is_connected(user: &User) -> bool {
    enabled()
        && user
            .decoded_preferences()
            .ok()
            .and_then(|preferences| preferences.lastfm_session_key)
            .is_some_and(|key| php::truthy(&key))
}

/// `auth.getSession`: the session key Last.fm gives for an authorized token (`session.key`).
///
/// # Errors
///
/// Fails when no response arrives or it isn't JSON.
pub async fn get_session_key(token: &str) -> laravel::Result<Option<String>> {
    let response = LastfmConnector::new().send(&LastfmRequest::session_key(token)).await?;
    let body: Value = response.json()?;

    Ok(php::get(&body, "session.key").and_then(php::string))
}

/// Saves the session key (`None` disconnects) in the user's preferences, encrypted.
///
/// # Errors
///
/// Fails when the preferences can't be decoded or saved.
pub async fn set_user_session_key(user: &mut User, session_key: Option<&str>) -> laravel::Result<()> {
    let preferences = user
        .decoded_preferences()?
        .set("lastfm_session_key", json!(session_key))?
        .to_column()?;

    update!(user {
        preferences: preferences
    })
    .await
}

/// The Last.fm page that asks the user to let koel scrobble, coming back to `lastfm.callback`
/// with a state that names the user for 10 minutes.
///
/// # Errors
///
/// Fails when the state can't be cached.
pub async fn get_authorization_url(user: &User) -> laravel::Result<String> {
    let state = laravel::str::random(40);
    let state_key = cache_key(&[&"lastfm connect state", &state]);
    cache::put(&state_key, user.id, 10.minutes()).await?;

    let key = laravel::config().section::<Lastfm>().key.clone().unwrap_or_default();
    let callback = format!("{}?state={state}", crate::http::url("/lastfm/callback"));

    Ok(authorization_url(&key, &callback))
}

/// `https://www.last.fm/api/auth/` with `api_key` and `cb`, encoded as Laravel's `Uri::withQuery`
/// encodes them (RFC 3986).
pub fn authorization_url(key: &str, callback: &str) -> String {
    format!(
        "https://www.last.fm/api/auth/?api_key={}&cb={}",
        rawurlencode(key),
        rawurlencode(callback)
    )
}

/// The user a connect state names, once: the state is forgotten.
///
/// # Errors
///
/// Fails when the cache or database can't be read.
pub async fn pull_user_from_connect_state(state: &str) -> laravel::Result<Option<User>> {
    let state_key = cache_key(&[&"lastfm connect state", &state]);
    let Some(user_id) = cache::pull::<i64>(&state_key).await? else {
        return Ok(None);
    };

    User::find(user_id).await
}

/// PHP's `rawurlencode()`: `urlencode()` with `%20` for a space and `~` kept.
fn rawurlencode(value: &str) -> String {
    php::urlencode(value).replace('+', "%20").replace("%7E", "~")
}

/// PHP's `rescue()`: the value, or `None` after reporting the error.
async fn rescue<T>(work: impl Future<Output = laravel::Result<Option<T>>>) -> Option<T> {
    match work.await {
        Ok(value) => value,
        Err(error) => {
            laravel::report(error);
            None
        }
    }
}

fn love_request(song: &Song, user: &User, love: bool) -> laravel::Result<LastfmRequest> {
    Ok(LastfmRequest::toggle_love(
        love,
        &session_key(user)?,
        song.artist_name.as_deref().unwrap_or_default(),
        &song.title(),
    ))
}

/// The user's session key, empty when they have none (PHP sends `sk` empty then too).
fn session_key(user: &User) -> laravel::Result<String> {
    Ok(user.decoded_preferences()?.lastfm_session_key.unwrap_or_default())
}

/// `None` for the unknown album, which Last.fm requests leave out.
fn known_album(album: Option<&str>) -> Option<&str> {
    album.filter(|album| *album != Album::UNKNOWN_NAME)
}

/// The names of the song's artist and album, from their rows (`$song->artist->name`).
async fn song_artist_and_album(song: &Song) -> laravel::Result<(String, Option<String>)> {
    let artist = match song.artist.try_loaded() {
        Some(artist) => artist.clone(),
        None => song.artist().first().await?,
    }
    .ok_or_else(|| laravel::Error::msg(format!("song {} has no artist", song.id)))?;
    let album = match song.album.try_loaded() {
        Some(album) => album.clone(),
        None => song.album().first().await?,
    };

    Ok((artist.name(), album.map(|album| album.name())))
}

async fn album_artist(album: &Album) -> laravel::Result<Option<Artist>> {
    match album.artist.try_loaded() {
        Some(artist) => Ok(artist.clone()),
        None => album.artist().first().await,
    }
}
