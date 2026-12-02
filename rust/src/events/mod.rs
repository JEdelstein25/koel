//! Events, including the ones broadcast to the browser.
//!
//! The broadcast events carry the dotted names PHP gives them in `broadcastAs`, which
//! resources/assets/js/services/broadcastSubscriber.ts listens for, and PHP's `broadcastWith`
//! payloads. Like PHP's `ShouldBroadcast`, they're delivered by a queued job (on
//! [`RUST_QUEUE`](crate::config::queue::RUST_QUEUE)) after the transaction commits;
//! [`NewVersionDeployed`] is `ShouldBroadcastNow` and publishes at once.

use laravel::event::Event;
use laravel::queue::Queueable;
use serde_json::Value;

/// app/Events/NewVersionDeployed.php: a new frontend build is live, announced on the public
/// `koel` channel by `koel:announce-update`.
#[derive(Event)]
#[event(broadcast(name = "app.updated", public = "koel", immediately))]
pub struct NewVersionDeployed {
    pub build: String,
}

/// app/Responses/SongUploadResponse.php, broadcast to the song's owner when a queued upload is
/// done. `song` and `album` are the `SongResource` and `AlbumResource` the upload route returns.
#[derive(Event)]
#[event(broadcast(name = "song.uploaded", private = "user.{owner}"))]
pub struct SongUploaded {
    /// The owner's `public_id`.
    owner: String,
    pub song: Value,
    pub album: Value,
    pub upload_key: Option<String>,
}

impl SongUploaded {
    pub fn new(owner: impl Into<String>, song: Value, album: Value, upload_key: Option<String>) -> Self {
        Self {
            owner: owner.into(),
            song,
            album,
            upload_key,
        }
    }
}

/// app/Responses/SongUploadFailedResponse.php.
#[derive(Event)]
#[event(broadcast(name = "song.upload_failed", private = "user.{uploader}"))]
pub struct SongUploadFailed {
    /// The uploader's `public_id`.
    uploader: String,
    pub upload_key: String,
    pub message: String,
}

impl SongUploadFailed {
    pub fn new(uploader: impl Into<String>, upload_key: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            uploader: uploader.into(),
            upload_key: upload_key.into(),
            message: message.into(),
        }
    }
}

/// app/Responses/SongUploadDuplicatedResponse.php. `duplicate` is the `DuplicateUploadResource`.
#[derive(Event)]
#[event(broadcast(name = "song.upload_duplicated", private = "user.{uploader}"))]
pub struct SongUploadDuplicated {
    /// The uploader's `public_id`.
    uploader: String,
    pub upload_key: String,
    pub duplicate: Value,
}

impl SongUploadDuplicated {
    pub fn new(uploader: impl Into<String>, upload_key: impl Into<String>, duplicate: Value) -> Self {
        Self {
            uploader: uploader.into(),
            upload_key: upload_key.into(),
            duplicate,
        }
    }
}

/// app/Events/PlaybackStarted.php: a user started playing a song or episode (`POST
/// api/interaction/play`). Not broadcast; `listeners::update_now_playing` tells the user's
/// scrobblers.
#[derive(Clone, Debug, Event, Queueable)]
pub struct PlaybackStarted {
    pub song: crate::models::Song,
    pub user: crate::models::User,
}

/// app/Events/LibraryChanged.php: songs were added or removed outside a full scan, such as by a
/// watch record.
#[derive(Clone, Copy, Debug, Event)]
pub struct LibraryChanged;

/// app/Events/SongFavoriteToggled.php: the user favorited (`favorite`) or unfavorited a song.
/// `listeners::love_track_on_lastfm` loves the track on Last.fm from it; nothing broadcasts it.
#[derive(Clone, Debug, Event, Queueable)]
pub struct SongFavoriteToggled {
    pub song: crate::models::Song,
    pub favorite: bool,
    pub user: crate::models::User,
}

/// app/Events/MultipleSongsLiked.php: the user favorited these songs at once.
#[derive(Clone, Debug, Event, Queueable)]
pub struct MultipleSongsLiked {
    pub songs: Vec<crate::models::Song>,
    pub user: crate::models::User,
}

/// app/Events/MultipleSongsUnliked.php: the user unfavorited these songs at once.
#[derive(Clone, Debug, Event, Queueable)]
pub struct MultipleSongsUnliked {
    pub songs: Vec<crate::models::Song>,
    pub user: crate::models::User,
}

/// app/Events/NewPlaylistCollaboratorJoined.php: a user joined a playlist with an invite token.
/// `listeners::make_playlist_songs_public` makes the owner's private songs in it public.
#[derive(Clone, Debug, Event, Queueable)]
pub struct NewPlaylistCollaboratorJoined {
    pub collaborator: crate::models::User,
    pub token: crate::models::PlaylistCollaborationToken,
}

/// Registers LibraryChanged's listeners in EventServiceProvider's order: `PruneLibrary`, then
/// `InvalidateLibrarySummaries`. PHP queues `PruneLibrary` with a 10-second debounce; here it
/// runs at dispatch, as PHP's default sync queue runs it, so a `koel:scan <record>` leaves the
/// library pruned when it exits.
pub fn listen(events: &mut laravel::event::Dispatcher) {
    events.listen(async |_: laravel::event::Event<LibraryChanged>| {
        crate::services::library_manager::prune(false).await?;
        crate::services::library_summary_service::mark_library_changed().await
    });
}
