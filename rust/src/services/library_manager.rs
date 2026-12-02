//! `App\Services\LibraryManager`: handing a leaving user's scanned library to another admin,
//! deleting the songs a scan didn't find, and pruning the albums, artists and genres left without
//! songs.
//!
//! Both delete with queries, as PHP does, so no model event fires (no image cleanup for a pruned
//! album). PHP also removes the rows from its search index; Rust searches the tables themselves,
//! so there's no index to update.

use laravel::db::{self, Builder, col};
use laravel::model::update;

use crate::enums::Edition;
use crate::models::{Album, Artist, Genre, Song, User, now};
use crate::queries::songs as query;
use crate::repositories::{albums, artists, songs, users};

/// `handOverScannedLibraryOfUser`: before a user is deleted, gives the songs they got from a
/// library scan (stored locally, outside an uploads folder), and the artists and albums of theirs
/// that other users' songs still use, to the oldest other admin of their organization, in one
/// transaction. Their uploads stay theirs, to be deleted with them. Does nothing without such an
/// admin.
///
/// In Plus, an artist the heir already has by the same name, or an album the heir has by the same
/// name and artist, takes the handed-over songs (and albums) instead of changing hands.
///
/// # Errors
///
/// Fails when the database fails; nothing is handed over then.
pub async fn hand_over_scanned_library_of_user(user: &User, edition: Edition) -> laravel::Result<()> {
    let Some(heir) = users::find_oldest_admin_other_than(user).await? else {
        return Ok(());
    };

    db::transaction_with_attempts(3, async |_| {
        for ids in songs::get_ids_of_scanned_songs_owned_by(user.id).await?.chunks(1_000) {
            update!(Song::query().filter(col("songs.id").is_in(ids.to_vec())) {
                owner_id: Some(heir.id),
                updated: Some(now()),
            })
            .await?;
        }

        for artist in artists::get_owned_by_user_but_used_by_others(user.id).await? {
            hand_over_artist(artist, &heir, edition).await?;
        }

        for album in albums::get_owned_by_user_but_used_by_others(user.id).await? {
            hand_over_album(album, &heir, edition).await?;
        }

        Ok(())
    })
    .await
}

async fn hand_over_artist(mut artist: Artist, heir: &User, edition: Edition) -> laravel::Result<()> {
    let heirs_artist = if edition.is_plus() {
        Artist::query()
            .filter(col("user_id").eq(heir.id))
            .filter(col("name").eq(artist.raw_name.as_str()))
            .first()
            .await?
    } else {
        None
    };

    let Some(heirs_artist) = heirs_artist else {
        artist.update().user_id(Some(heir.id)).await?;
        return Ok(());
    };

    update!(Song::query().filter(Song::artist_id.eq(artist.id.clone())) {
        artist_id: Some(heirs_artist.id.clone()),
        updated: Some(now()),
    })
    .await?;
    update!(Album::query().filter(Album::artist_id.eq(artist.id.clone())) {
        artist_id: Some(heirs_artist.id.clone()),
        updated: Some(now()),
    })
    .await?;

    Ok(())
}

async fn hand_over_album(mut album: Album, heir: &User, edition: Edition) -> laravel::Result<()> {
    let heirs_album = match (&album.artist_id, edition.is_plus()) {
        (Some(artist_id), true) => {
            Album::query()
                .filter(col("user_id").eq(heir.id))
                .filter(col("artist_id").eq(artist_id.to_string()))
                .filter(col("name").eq(album.raw_name.as_str()))
                .first()
                .await?
        }
        _ => None,
    };

    let Some(heirs_album) = heirs_album else {
        album.update().user_id(Some(heir.id)).await?;
        return Ok(());
    };

    update!(Song::query().filter(Song::album_id.eq(album.id.clone())) {
        album_id: Some(heirs_album.id.clone()),
        updated: Some(now()),
    })
    .await?;

    Ok(())
}

/// `pruneAlbumsAndArtistsOfSongs`: deletes the songs' albums that have no songs left, then their
/// artists, and the artists of those albums, that have neither songs nor albums left, in one
/// transaction, with queries as PHP does (no model events, so no image cleanup).
///
/// # Errors
///
/// Fails when the database fails.
pub async fn prune_albums_and_artists_of_songs(songs: &[Song]) -> laravel::Result<()> {
    let mut album_ids: Vec<String> = songs
        .iter()
        .filter_map(|song| song.album_id.as_ref().map(ToString::to_string))
        .collect();
    album_ids.sort_unstable();
    album_ids.dedup();

    // SQLite refuses a transaction's first write while another connection writes, without waiting,
    // so a contested attempt runs again.
    db::transaction_with_attempts(3, async |_| {
        let mut artist_ids: Vec<String> = songs
            .iter()
            .filter_map(|song| song.artist_id.as_ref().map(ToString::to_string))
            .collect();

        if !album_ids.is_empty() {
            let emptied = empty_albums(Album::query())
                .filter(col("albums.id").is_in(album_ids.clone()))
                .get()
                .await?;
            empty_albums(db::table("albums"))
                .filter(col("albums.id").is_in(album_ids.clone()))
                .delete()
                .await?;
            artist_ids.extend(
                emptied
                    .iter()
                    .filter_map(|album| album.artist_id.as_ref().map(ToString::to_string)),
            );
        }

        artist_ids.sort_unstable();
        artist_ids.dedup();
        if !artist_ids.is_empty() {
            empty_artists(db::table("artists"))
                .filter(col("artists.id").is_in(artist_ids))
                .delete()
                .await?;
        }

        Ok(())
    })
    .await
}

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
