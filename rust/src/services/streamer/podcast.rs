//! `PodcastStreamerAdapter` and `App\Values\Podcast\EpisodePlayable`: an episode plays from its
//! enclosure's host when that host allows any origin, and otherwise from a copy koel downloads once.

use std::io::Read;
use std::path::Path;

use laravel::cache;
use laravel::http::{Redirect, Request, Response};
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};

use super::local;
use crate::helpers::{artifact_path, lower_hex};
use crate::models::Song;
use crate::services::podcast_service;
use crate::services::safe_http::SafeHttp;

/// `Cache::forever`: ten years.
const FOREVER: laravel::time::SignedDuration = laravel::time::SignedDuration::from_secs(315_360_000);

/// `PodcastStreamerAdapter::stream`: a redirect to [`podcast_service::get_streamable_url`] when
/// there is one, otherwise the downloaded copy, streamed like a local song.
pub async fn stream(episode: &Song, request: &Request) -> laravel::Result<Response> {
    if let Some(url) = podcast_service::get_streamable_url(&episode.path).await {
        return Ok(Response::new(Redirect::to(url)));
    }

    let http = laravel::resolve::<SafeHttp>().await?;
    let playable = EpisodePlayable::get_for_episode(episode, &http).await?;

    local::stream_local_path(&playable.path, request).await
}

/// The downloaded copy of an episode and its MD5, cached forever. PHP caches a serialized PHP
/// object under `episode-playable.{id}`, which Rust can't read, so Rust keeps its own entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpisodePlayable {
    pub path: String,
    pub checksum: String,
}

impl EpisodePlayable {
    pub fn cache_key(episode: &Song) -> String {
        format!("koel_rust_episode_playable.{}", episode.id)
    }

    /// Whether the file is still there, readable, with the same content.
    pub fn valid(&self) -> bool {
        md5_file(&self.path).is_some_and(|checksum| checksum == self.checksum)
    }

    /// `getForEpisode`: the cached copy while it's valid, else a new one. The enclosure is
    /// downloaded only when the file is missing; a file that changed is hashed again as it is.
    pub async fn get_for_episode(episode: &Song, http: &SafeHttp) -> laravel::Result<Self> {
        let key = Self::cache_key(episode);
        if let Some(cached) = cache::get::<Self>(&key).await?
            && cached.valid()
        {
            return Ok(cached);
        }

        let file = artifact_path(Some(&format!("episodes/{}.mp3", episode.id)), true)?;
        let path = file.to_string_lossy().into_owned();

        if !file.exists() {
            // `$safeHttp->download(...)->throw()`: the body is written whatever the status, then a
            // 4xx or 5xx fails the request.
            let status = http.download(&episode.path, &file).await?;
            if !status.is_success() {
                return Err(laravel::Error::msg(format!(
                    "HTTP request returned status code {}",
                    status.as_u16()
                )));
            }
        }

        let checksum = md5_file(&path).ok_or_else(|| laravel::Error::msg(format!("Can't read {path}")))?;
        let playable = Self { path, checksum };
        cache::put(&key, &playable, FOREVER).await?;

        Ok(playable)
    }
}

/// PHP's `File::hash`: the file's MD5 in hex, or none when it can't be read.
fn md5_file(path: impl AsRef<Path>) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Md5::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }

    Some(lower_hex(&hasher.finalize()))
}
