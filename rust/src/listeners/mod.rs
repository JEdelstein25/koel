//! Queued listeners. Like PHP's `ShouldQueue` listeners, each runs as a job on `QUEUE_CONNECTION`
//! (inline on `sync`, PHP's default), on the queue `config::queue::RUST_QUEUE`, so a PHP worker
//! never takes one. The event's models travel as keys and are reloaded when the job runs, as
//! PHP's `SerializesModels` does.

use laravel::event::{Event, listener};

use crate::events::{
    MultipleSongsLiked, MultipleSongsUnliked, NewPlaylistCollaboratorJoined, PlaybackStarted, SongFavoriteToggled,
};
use crate::models::{Playlist, Song, User};
use crate::services::integrations::lastfm_service as lastfm;
use crate::services::{playlist_service, scrobble_service};

/// app/Listeners/LoveTrackOnLastfm.php: loves or unloves the song on Last.fm.
#[listener(queued, name = "koel.love-track-on-lastfm")]
pub async fn love_track_on_lastfm(event: Event<SongFavoriteToggled>) -> laravel::Result<()> {
    if !event.song.is_scrobbleable().await? || !lastfm::is_connected(&event.user) {
        return Ok(());
    }

    lastfm::toggle_love_track(&event.song, &event.user, event.favorite).await;

    Ok(())
}

/// app/Listeners/LoveMultipleTracksOnLastfm.php.
#[listener(queued, name = "koel.love-multiple-tracks-on-lastfm")]
pub async fn love_multiple_tracks_on_lastfm(event: Event<MultipleSongsLiked>) -> laravel::Result<()> {
    batch_toggle_love(&event.songs, &event.user, true).await
}

/// app/Listeners/UnloveMultipleTracksOnLastfm.php.
#[listener(queued, name = "koel.unlove-multiple-tracks-on-lastfm")]
pub async fn unlove_multiple_tracks_on_lastfm(event: Event<MultipleSongsUnliked>) -> laravel::Result<()> {
    batch_toggle_love(&event.songs, &event.user, false).await
}

/// app/Listeners/UpdateNowPlaying.php: tells every scrobbler the user connected (Last.fm,
/// ListenBrainz) what they're playing.
#[listener(queued, name = "koel.update-now-playing")]
pub async fn update_now_playing(event: Event<PlaybackStarted>) -> laravel::Result<()> {
    if event.song.is_scrobbleable().await? {
        scrobble_service::update_now_playing(&event.song, &event.user).await;
    }

    Ok(())
}

/// app/Listeners/MakePlaylistSongsPublic.php: once a playlist has a collaborator, its owner's
/// private songs in it become public.
#[listener(queued, name = "koel.make-playlist-songs-public")]
pub async fn make_playlist_songs_public(event: Event<NewPlaylistCollaboratorJoined>) -> laravel::Result<()> {
    let Some(playlist) = Playlist::find(event.token.playlist_id.clone()).await? else {
        return Ok(());
    };
    let owner = playlist_service::owner_of(&playlist).await?;

    playlist_service::make_playlist_content_public(&playlist, &owner).await
}

/// The batch love or unlove of the songs Last.fm knows (not episodes, nor Unknown Artist's).
async fn batch_toggle_love(songs: &[Song], user: &User, love: bool) -> laravel::Result<()> {
    let mut scrobbleable = Vec::with_capacity(songs.len());
    for song in songs {
        if song.is_scrobbleable().await? {
            scrobbleable.push(song.clone());
        }
    }

    if scrobbleable.is_empty() || !lastfm::is_connected(user) {
        return Ok(());
    }

    lastfm::batch_toggle_love_tracks(&scrobbleable, user, love).await;

    Ok(())
}
