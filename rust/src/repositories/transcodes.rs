//! `TranscodeRepository`.

use laravel::db::col;

use crate::models::Transcode;

pub async fn find_by_song_ids(song_ids: &[impl AsRef<str>]) -> laravel::Result<Vec<Transcode>> {
    let song_ids: Vec<&str> = song_ids.iter().map(AsRef::as_ref).collect();

    Transcode::query().filter(col("song_id").is_in(song_ids)).get().await
}
