//! Port of `App\Services\Integrations\YouTubeService`: the YouTube Data API key of an organization,
//! kept in its `youtube_api_key` setting as PHP's `Crypt::encryptString` (so each backend reads the
//! key the other saved) and falling back to `YOUTUBE_API_KEY`, and the videos related to a song.

use laravel::cache;
use laravel::prelude::*;
use serde_json::Value;

use crate::config::integrations::YouTube;
use crate::helpers::{cache_key, php};
use crate::http::integrations::Connector;
use crate::models::{Organization, Setting, Song};

const SETTING: &str = "youtube_api_key";

pub async fn enabled(organization: &Organization) -> laravel::Result<bool> {
    Ok(api_key(organization).await?.is_some())
}

/// The organization's stored key, else the install-wide one.
pub async fn api_key(organization: &Organization) -> laravel::Result<Option<String>> {
    Ok(match stored_api_key(organization).await? {
        Some(key) => Some(key),
        None => laravel::config()
            .section::<YouTube>()
            .key
            .clone()
            .filter(|key| php::truthy(key)),
    })
}

pub async fn has_stored_api_key(organization: &Organization) -> laravel::Result<bool> {
    Ok(stored_api_key(organization).await?.is_some())
}

/// The stored key, or `None` when there is none or it doesn't decrypt (most likely because
/// `APP_KEY` changed), which PHP logs as a warning.
async fn stored_api_key(organization: &Organization) -> laravel::Result<Option<String>> {
    let Some(stored) = Setting::get(SETTING, Some(organization)).await? else {
        return Ok(None);
    };
    if !php::truthy_value(&stored) {
        return Ok(None);
    }

    match stored.as_str().map(laravel::crypt::decrypt_string) {
        Some(Ok(key)) => Ok(Some(key).filter(|key| php::truthy(key))),
        _ => {
            tracing::warn!("The stored YouTube API key could not be decrypted, most likely because APP_KEY changed.");
            Ok(None)
        }
    }
}

/// Saves the organization's key, or with `None` removes it (PHP stores an empty string).
pub async fn update_api_key(organization: &Organization, api_key: Option<&str>) -> laravel::Result<()> {
    let value = match api_key.filter(|key| php::truthy(key)) {
        Some(key) => laravel::crypt::encrypt_string(key)?,
        None => String::new(),
    };

    Setting::set(SETTING, value, Some(organization)).await
}

/// YouTube's answer to a search for videos about the song, kept a week in the default cache store.
/// `None` without an API key, and when the search fails for any reason, which isn't cached.
pub async fn search_videos_related_to_song(
    song: &Song,
    organization: &Organization,
    page_token: &str,
) -> laravel::Result<Option<Value>> {
    let Some(api_key) = api_key(organization).await? else {
        return Ok(None);
    };

    Ok(search(song, &api_key, page_token).await.ok())
}

async fn search(song: &Song, api_key: &str, page_token: &str) -> laravel::Result<Value> {
    // `SearchVideosRequest`: the title, plus the artist's name unless it's Unknown or Various
    // Artists. PHP reads `$song->artist->is_standard`, an error for a song without an artist...
    let artist = match song.artist.try_loaded() {
        Some(artist) => artist.clone(),
        None => song.artist().first().await?,
    };
    let artist = artist.ok_or_else(|| laravel::Error::msg("the song has no artist"))?;
    let mut q = song.title();
    if artist.is_standard() {
        q = format!("{q} {}", artist.name());
    }

    let key = cache_key(&[&"YouTube search query", &serialized_query(page_token, &q)]);
    if let Some(cached) = cache::get::<Value>(&key).await? {
        return Ok(cached);
    }

    let connector = Connector::youtube(api_key);
    let request = connector.get("search").query([
        ("part", "snippet"),
        ("type", "video"),
        ("maxResults", "10"),
        ("pageToken", page_token),
        ("q", &q),
    ]);
    // PHP's `->throw()`: any 4xx or 5xx fails the search.
    let response = connector.send(request).await?;
    if response.failed() {
        return Err(laravel::Error::msg(format!("YouTube answered {}", response.status())));
    }
    let body: Value = response.json()?;

    // `Cache::remember` keeps a `null` answer, which then reads as a miss.
    if !body.is_null() {
        cache::put(&key, &body, 1.week()).await?;
    }
    Ok(body)
}

/// PHP's `serialize($request->query()->all())`, which the cache key hashes, so both backends name
/// the same search the same way.
fn serialized_query(page_token: &str, q: &str) -> String {
    let string = |value: &str| format!("s:{}:\"{value}\";", value.len());

    format!(
        "a:5:{{{}{}{}{}{}i:10;{}{}{}{}}}",
        string("part"),
        string("snippet"),
        string("type"),
        string("video"),
        string("maxResults"),
        string("pageToken"),
        string(page_token),
        string("q"),
        string(q),
    )
}
