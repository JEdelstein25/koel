//! The scan's half of `App\Services\LibraryManager`: deleting the songs a scan didn't find, and
//! pruning the albums, artists and genres left without songs.
//!
//! Both delete with queries, as PHP does, so no model event fires (no image cleanup for a pruned
//! album). PHP also removes the rows from its search index; Rust searches the tables themselves,
//! so there's no index to update.

use laravel::db::{self, col};

use crate::queries::songs as query;

/// `deleteLocalSongsMissingFromScan`: deletes the songs on the local file system that the scan
/// didn't find, unless it found nothing at all (or its files were cleared). Returns how many it
/// deleted.
///
/// # Errors
///
/// Fails when the database fails.
pub async fn delete_local_songs_missing_from_scan(scan_id: &str) -> laravel::Result<u64> {
    query::missing_from_scan(query::stored_locally(db::table("songs")), scan_id)
        .delete()
        .await
}

/// `prune`: deletes the albums without songs, then the artists without songs or albums, then the
/// genres without songs, in one transaction.
///
/// # Errors
///
/// Fails when the database fails.
pub async fn prune() -> laravel::Result<()> {
    db::transaction(async |_| {
        db::table("albums")
            .filter(!db::exists(
                db::table("songs").filter(col("songs.album_id").eq(col("albums.id"))),
            ))
            .delete()
            .await?;
        db::table("artists")
            .filter(!db::exists(
                db::table("songs").filter(col("songs.artist_id").eq(col("artists.id"))),
            ))
            .filter(!db::exists(
                db::table("albums").filter(col("albums.artist_id").eq(col("artists.id"))),
            ))
            .delete()
            .await?;
        db::table("genres")
            .filter(!db::exists(
                db::table("genre_song").filter(col("genre_song.genre_id").eq(col("genres.id"))),
            ))
            .delete()
            .await?;

        Ok(())
    })
    .await
}
