//! `App\Services\LibrarySummaryService`: the viewer's song, album and artist counts, the total
//! length of their songs, their genre summaries, and the file size of their organization's songs.
//!
//! PHP caches each per user until its `LibraryChanged` listeners write a new "library changed at"
//! value into PHP's cache. While PHP still scans and edits the library, Rust can't see those
//! writes, so it computes every summary on each call until cutover (section #3's cache risk, #228).

use crate::queries::Viewer;
use crate::repositories::genres::{self, GenreSummary};
use crate::repositories::{albums, artists, songs};

pub async fn get_song_count(viewer: &Viewer) -> laravel::Result<u64> {
    songs::count_songs(viewer).await
}

pub async fn get_album_count(viewer: &Viewer) -> laravel::Result<u64> {
    albums::count_accessible_by_user(viewer).await
}

pub async fn get_artist_count(viewer: &Viewer) -> laravel::Result<u64> {
    artists::count_accessible_by_user(viewer).await
}

/// The file size of the songs owned by the viewer's organization, whoever may play them.
pub async fn get_total_song_file_size(viewer: &Viewer) -> laravel::Result<i64> {
    songs::get_total_song_file_size(&viewer.organization_id).await
}

pub async fn get_total_song_length(viewer: &Viewer) -> laravel::Result<f64> {
    songs::get_total_song_length(viewer).await
}

pub async fn get_genre_summaries(viewer: &Viewer) -> laravel::Result<Vec<GenreSummary>> {
    genres::get_all_summaries(viewer).await
}
