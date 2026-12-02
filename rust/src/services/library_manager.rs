//! `App\Services\LibraryManager`'s scan and prune half: deleting the songs a scan didn't find, and
//! pruning the albums, artists and genres left without songs.
//!
//! Both delete with queries, as PHP does, so no model event fires (no image cleanup for a pruned
//! album). PHP also removes the rows from its search index; Rust searches the tables themselves,
//! so there's no index to update.

use laravel::db::{self, Builder, col};

use crate::models::{Album, Artist, Genre};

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

/// What [`prune`] found empty (and deleted, unless it was a dry run).
#[derive(Debug, Default)]
pub struct PruneResults {
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
    pub genres: Vec<Genre>,
}

/// `prune`: finds the albums without songs, the artists without songs or albums, and the genres
/// without songs, then, unless `dry_run`, deletes the albums, then the artists (including those
/// whose only albums were just deleted, which the results don't list, as in PHP), then the genres,
/// in one transaction.
///
/// # Errors
///
/// Fails when the database fails.
pub async fn prune(dry_run: bool) -> laravel::Result<PruneResults> {
    db::transaction(async |_| {
        let results = PruneResults {
            albums: empty_albums(Album::query()).get().await?,
            artists: empty_artists(Artist::query()).get().await?,
            genres: empty_genres(Genre::query()).get().await?,
        };

        if !dry_run {
            empty_albums(db::table("albums")).delete().await?;
            empty_artists(db::table("artists")).delete().await?;
            empty_genres(db::table("genres")).delete().await?;
        }

        Ok(results)
    })
    .await
}

/// `pruneEmptyGenres`: deletes the genres without songs and returns them.
///
/// # Errors
///
/// Fails when the database fails.
pub async fn prune_empty_genres() -> laravel::Result<Vec<Genre>> {
    db::transaction(async |_| {
        let genres = empty_genres(Genre::query()).get().await?;
        empty_genres(db::table("genres")).delete().await?;

        Ok(genres)
    })
    .await
}

fn empty_albums<M>(query: Builder<M>) -> Builder<M> {
    query.filter(!db::exists(
        db::table("songs").filter(col("songs.album_id").eq(col("albums.id"))),
    ))
}

fn empty_artists<M>(query: Builder<M>) -> Builder<M> {
    query
        .filter(!db::exists(
            db::table("songs").filter(col("songs.artist_id").eq(col("artists.id"))),
        ))
        .filter(!db::exists(
            db::table("albums").filter(col("albums.artist_id").eq(col("artists.id"))),
        ))
}

fn empty_genres<M>(query: Builder<M>) -> Builder<M> {
    query.filter(!db::exists(
        db::table("genre_song").filter(col("genre_song.genre_id").eq(col("genres.id"))),
    ))
}
