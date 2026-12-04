//! `App\Ai\Services`: `PlaybackService`, which the play tools share, and `SongRequestResolver`,
//! which picks the song a tool acts on.
//!
//! PHP resolves both from the container with the `SongRepository` injected; the repositories here
//! are free functions. `PlaybackService` holds the shared [`AiAssistantResult`] instead of the
//! singleton PHP binds, and the functions that PHP gives `$user` take a [`Viewer`] instead, which
//! the tool builds from its context.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::helpers::php;
use crate::models::{Album, Artist, Organization};
use crate::queries::Viewer;
use crate::repositories::{self, songs::SongRow};
use crate::services::setting_service::AiSettings;

use super::{
    Provider,
    context::AiRequestContext,
    result::{AiAssistantResult, Outcome},
    tools::request,
};

/// PHP's `PlaybackService`.
pub struct PlaybackService {
    result: Arc<AiAssistantResult>,
}

impl PlaybackService {
    pub fn new(result: Arc<AiAssistantResult>) -> Self {
        Self { result }
    }

    /// `queueSchema`: the `queue` property the play tools add.
    pub fn queue_schema() -> Value {
        json!({
            "queue": {
                "type": "boolean",
                "description": "If true, add the songs to the end of the current queue instead of playing them immediately. Default false (play immediately).",
            }
        })
    }

    /// `limitSchema`.
    pub fn limit_schema(description: &str) -> Value {
        json!({ "limit": { "type": "integer", "description": description } })
    }

    /// `extractLimit`: `min((int) ($request['limit'] ?? $default), 500)`. A limit PHP would send
    /// to SQL as a negative number fails, as PHP's query errors when the tool runs.
    pub fn extract_limit(request: &Value, default: i64) -> laravel::Result<u64> {
        let limit = request
            .get("limit")
            .filter(|limit| !limit.is_null())
            .map_or(default, php::int)
            .min(500);

        u64::try_from(limit).map_err(|_| laravel::Error::msg("The limit must not be negative."))
    }

    /// `queueSongs`: sets the `play_songs` result and answers whether this is a queue-only run.
    pub async fn queue_songs(&self, songs: Vec<SongRow>, request: &Value) -> laravel::Result<bool> {
        let queue = request
            .get("queue")
            .filter(|queue| !queue.is_null())
            .is_some_and(php::truthy_value);

        self.result.set(Outcome::PlaySongs { songs, queue });

        Ok(queue)
    }

    /// `playEpisode`.
    pub async fn play_episode(&self, episode: SongRow, position: i64) {
        self.result.set(Outcome::PlayEpisode { episode, position });
    }

    /// `playAlbum`: plays or queues the album's songs, or answers that it has none.
    ///
    /// # Errors
    ///
    /// Fails when a query fails.
    pub async fn play_album(&self, album: &Album, viewer: &Viewer, request: &Value) -> laravel::Result<String> {
        let songs = repositories::songs::get_by_album(album.id.as_str(), viewer).await?;

        if songs.is_empty() {
            return Ok(format!("The album \"{}\" has no playable songs.", album.name()));
        }

        let count = songs.len();
        let queue = self.queue_songs(songs, request).await?;
        let (verb, suffix) = if queue {
            ("Added", " to the queue")
        } else {
            ("Playing", "")
        };

        Ok(format!("{verb} \"{}\" ({count} songs){suffix}.", album.name()))
    }

    /// `playArtist`: plays or queues the artist's songs, or answers that it has none.
    ///
    /// # Errors
    ///
    /// Fails when a query fails.
    pub async fn play_artist(&self, artist: &Artist, viewer: &Viewer, request: &Value) -> laravel::Result<String> {
        let songs = repositories::songs::get_by_artist(artist.id.as_str(), viewer).await?;

        if songs.is_empty() {
            return Ok(format!("No songs by \"{}\" found in the library.", artist.name()));
        }

        let count = songs.len();
        let queue = self.queue_songs(songs, request).await?;
        let (verb, suffix) = if queue {
            ("Added", " to the queue")
        } else {
            ("Playing", "")
        };

        Ok(format!("{verb} {count} song(s) by {}{suffix}.", artist.name()))
    }
}

/// `AiProviderRegistrar::registerOrganizationProvider`: the provider to prompt the assistant
/// with, named `organization-<id>` like PHP's registration, carrying the lab and the
/// organization's decrypted key. PHP extends laravel/ai's manager with the driver's configured
/// options merged in; the gateways here read the rest of the lab's configuration (the base URLs,
/// the models) from config/ai themselves, so the registration only carries what it overrides.
pub fn register_organization_provider(organization: &Organization, settings: &AiSettings) -> Provider {
    Provider::new(
        settings.provider.expect("usable AI settings"),
        format!("organization-{}", organization.id),
        settings.api_key.clone().expect("usable AI settings"),
    )
}

/// PHP's `SongRequestResolver`: the song a tool acts on, from the request's query or what plays.
#[derive(Default)]
pub struct SongRequestResolver;

impl SongRequestResolver {
    /// `resolveSong`: the first song the query finds, else the song that is currently playing.
    ///
    /// # Errors
    ///
    /// Fails when a query fails.
    pub async fn resolve_song(
        request: &Value,
        context: &AiRequestContext,
        query_key: &str,
    ) -> laravel::Result<Option<SongRow>> {
        let viewer = context.viewer().await?;

        if let Some(query) = request::isset(request, query_key) {
            return Ok(repositories::songs::search(&request::string(query)?, 1, &viewer)
                .await?
                .into_iter()
                .next());
        }

        match &context.current_song_id {
            Some(id) => repositories::songs::find_one(id, &viewer).await,
            None => Ok(None),
        }
    }

    /// `resolveSongs`: the songs the query finds, else the one song that is currently playing.
    ///
    /// # Errors
    ///
    /// Fails when a query fails.
    pub async fn resolve_songs(
        request: &Value,
        context: &AiRequestContext,
        query_key: &str,
        limit: u64,
    ) -> laravel::Result<Vec<SongRow>> {
        let viewer = context.viewer().await?;

        if let Some(query) = request::isset(request, query_key) {
            return repositories::songs::search(&request::string(query)?, limit, &viewer).await;
        }

        match &context.current_song_id {
            Some(id) => Ok(repositories::songs::find_one(id, &viewer).await?.into_iter().collect()),
            None => Ok(Vec::new()),
        }
    }
}
