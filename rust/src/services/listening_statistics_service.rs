//! app/Services/ListeningStatisticsService.php: a user's listening statistics for a period, and
//! the "plays changed at" marker that play registration writes.
//!
//! PHP caches each user's totals per period until that marker or the "library changed at" one
//! changes. Both live in each backend's own cache, and PHP still writes plays (Subsonic's
//! `scrobble`) and the library (scans, uploads) without touching Rust's markers, so Rust computes
//! the totals on every call until cutover, as `library_summary_service` does (risks #167, #228).
//! It still writes the plays marker, so the cache can return then.

use indexmap::IndexMap;
use laravel::cache;
use laravel::time::ToSpan;
use laravel::time::tz::TimeZone;

use super::listening_streak_calculator::{self, ListeningStreak};
use crate::enums::ListeningPeriod;
use crate::helpers::{cache_key, image_storage_url};
use crate::http::resources::load_album_relations;
use crate::models::{Album, Artist, User};
use crate::queries::{InUserContext, Viewer};
use crate::repositories::plays::{self, GenreListening, HourlyListening, ListeningSummary};
use crate::repositories::songs::{self, SongRow};
use crate::repositories::{albums, artists};

/// PHP's `Cache::forever`, which is ten years.
const FOREVER_SECONDS: i64 = 315_360_000;

/// `Discoveries`: songs and artists first played in the period.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Discoveries {
    pub song_count: u64,
    pub artist_count: u64,
}

/// One of the user's most played songs.
pub struct TopSong {
    pub song: SongRow,
    pub plays: i64,
}

/// One of the artists the user listened to longest, with the cover of the artist's album they
/// listened to longest, as a URL.
pub struct TopArtist {
    pub artist: InUserContext<Artist>,
    /// In seconds.
    pub listening_time: f64,
    pub album_cover: Option<String>,
}

/// One of the albums the user listened to longest, its artist loaded.
pub struct TopAlbum {
    pub album: InUserContext<Album>,
    /// In seconds.
    pub listening_time: f64,
}

/// `ListeningStatistics`.
pub struct ListeningStatistics {
    pub summary: ListeningSummary,
    pub top_songs: Vec<TopSong>,
    pub top_artists: Vec<TopArtist>,
    pub top_albums: Vec<TopAlbum>,
    pub top_genres: Vec<GenreListening>,
    /// Keyed by UTC hour as an ISO 8601 string, earliest first.
    pub hourly_listening: IndexMap<String, HourlyListening>,
    /// The period before this one, for bounded periods.
    pub previous_summary: Option<ListeningSummary>,
    /// For bounded periods.
    pub discoveries: Option<Discoveries>,
    /// Over all of the user's plays, whatever the period.
    pub streak: ListeningStreak,
}

/// `getStatistics`: the viewer's listening in `period`, with days counted in `timezone`. Songs,
/// artists and albums the viewer may no longer see are left out of the top lists.
///
/// # Errors
///
/// Fails when a query fails.
pub async fn get_statistics(
    viewer: &Viewer,
    period: ListeningPeriod,
    timezone: &TimeZone,
) -> laravel::Result<ListeningStatistics> {
    let user_id = viewer.user_id;
    let now = crate::models::now();
    let since = period.starts_at(now);
    let previous_since = period.previous_starts_at(now);

    let song_plays = plays::get_top_song_ids(user_id, since).await?;
    let artist_listening_times = plays::get_top_artist_ids(user_id, since).await?;
    let artist_ids: Vec<&String> = artist_listening_times.keys().collect();
    let album_covers = plays::get_most_listened_album_covers(user_id, since, &artist_ids).await?;
    let album_listening_times = plays::get_top_album_ids(user_id, since).await?;
    let hourly_listening = plays::get_hourly_listening(user_id, since).await?;

    let previous_summary = match (since, previous_since) {
        (Some(since), Some(previous_since)) => {
            Some(plays::get_summary(user_id, Some(previous_since), Some(since)).await?)
        }
        _ => None,
    };
    let discoveries = match since {
        Some(since) => Some(Discoveries {
            song_count: plays::count_songs_first_played_since(user_id, since).await?,
            artist_count: plays::count_artists_first_played_since(user_id, since).await?,
        }),
        None => None,
    };
    let played_hours = match since {
        Some(_) => plays::get_played_hours(user_id).await?,
        None => hourly_listening.keys().cloned().collect(),
    };

    let song_ids: Vec<String> = song_plays.keys().cloned().collect();
    let top_songs = songs::get_many(&song_ids, true, viewer)
        .await?
        .into_iter()
        .map(|song| {
            let plays = song_plays[song.id.as_str()];
            TopSong { song, plays }
        })
        .collect();

    let top_artists = artists::get_many(&artist_ids, true, viewer)
        .await?
        .into_iter()
        .map(|artist| {
            let id = artist.id.as_str();
            TopArtist {
                listening_time: artist_listening_times[id],
                album_cover: image_storage_url(album_covers.get(id).map(String::as_str)),
                artist,
            }
        })
        .collect();

    let album_ids: Vec<&String> = album_listening_times.keys().collect();
    let top_albums = load_album_relations(albums::get_many(&album_ids, true, viewer).await?)
        .await?
        .into_iter()
        .map(|album| TopAlbum {
            listening_time: album_listening_times[album.id.as_str()],
            album,
        })
        .collect();

    Ok(ListeningStatistics {
        summary: plays::get_summary(user_id, since, None).await?,
        top_songs,
        top_artists,
        top_albums,
        top_genres: plays::get_top_genres(user_id, since).await?,
        hourly_listening,
        previous_summary,
        discoveries,
        streak: listening_streak_calculator::calculate_streak(&played_hours, timezone),
    })
}

/// The cache key of the user's marker.
pub fn plays_changed_at_key(user_id: i64) -> String {
    cache_key(&[&"plays changed at", &user_id])
}

/// The cache key of the user's totals for `period`, which PHP caches.
pub fn statistics_key(user_id: i64, period: ListeningPeriod) -> String {
    cache_key(&[&"listening statistics", &user_id, &period.value()])
}

/// `markPlaysChanged`: records now, in microseconds since the epoch, as when the user's plays
/// last changed.
///
/// # Errors
///
/// Fails when the cache fails.
pub async fn mark_plays_changed(user: &User) -> laravel::Result<()> {
    let now = laravel::now().timestamp().as_microsecond();

    cache::put(&plays_changed_at_key(user.id), now, FOREVER_SECONDS.seconds()).await
}
