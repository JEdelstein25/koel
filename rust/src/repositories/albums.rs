//! `AlbumRepository`. The listing functions return albums with the viewer's context.

use std::collections::BTreeMap;

use laravel::db::{self, AnyRow, Builder, FromRow, col};
use laravel::stream::BoxStream;

use super::SEARCH_CANDIDATE_LIMIT;
use super::pagination::{self, Page, Strategy};
use super::{lazy_by_string_key, order_by_array, pluck_from_random_hash, shuffle};
use crate::models::Album;
use crate::models::search::SearchKeys;
use crate::queries::albums::{
    UserContext, accessible, only_standard, sort, sort_keys, table, with_play_count, with_user_context,
};
use crate::queries::{InUserContext, Viewer, get_where_in_chunks, number};

/// How many songs `get_random` samples per album it needs.
const RANDOM_SONGS_SAMPLED_PER_ALBUM: u64 = 4;

/// The ids of the standard albums the viewer may open.
fn accessible_ids(viewer: &Viewer) -> Builder {
    accessible(only_standard(db::table("albums").select(["albums.id"])), viewer)
}

fn in_user_context(viewer: &Viewer) -> Builder {
    with_user_context(table(), viewer, UserContext::default())
}

fn without_small_cover() -> Builder<Album> {
    Album::query()
        .filter(col("albums.cover").ne(""))
        .filter(col("albums.small_cover").is_null())
}

/// Albums missing a MusicBrainz id of their own or on any of their songs. A tagged file commonly
/// names the release without naming the recording, so the two run out separately.
fn with_incomplete_mbids() -> Builder<Album> {
    let song_without_mbid = db::table("songs")
        .filter(col("songs.album_id").eq(col("albums.id")))
        .filter(col("songs.mbid").is_null());

    only_standard(Album::query()).filter(col("albums.mbid").is_null() | db::exists(song_without_mbid))
}

pub async fn is_accessible_by_user(album_id: &str, viewer: &Viewer) -> laravel::Result<bool> {
    accessible(db::table("albums"), viewer)
        .filter(col("albums.id").eq(album_id))
        .exists()
        .await
}

pub fn lazy_get_with_incomplete_mbids() -> BoxStream<'static, laravel::Result<Album>> {
    lazy_by_string_key(with_incomplete_mbids(), "albums.id", |album: &Album| {
        album.id.to_string()
    })
}

pub async fn count_with_incomplete_mbids() -> laravel::Result<u64> {
    with_incomplete_mbids().count().await
}

pub fn lazy_get_without_small_cover() -> BoxStream<'static, laravel::Result<Album>> {
    lazy_by_string_key(without_small_cover(), "albums.id", |album: &Album| album.id.to_string())
}

pub async fn count_without_small_cover() -> laravel::Result<u64> {
    without_small_cover().count().await
}

pub async fn count_accessible_by_user(viewer: &Viewer) -> laravel::Result<u64> {
    accessible(only_standard(Album::query()), viewer).count().await
}

/// Another album of the artist named `name` in any case.
pub async fn find_one_by_artist_and_name_ignoring_case(
    artist_id: &str,
    name: &str,
    excluded_album_id: Option<&str>,
) -> laravel::Result<Option<Album>> {
    Album::query()
        .filter(col("artist_id").eq(artist_id))
        .filter(db::raw!("LOWER(name) = LOWER({name})"))
        .filter(excluded_album_id.map(|id| col("id").ne(id)))
        .first()
        .await
}

/// The album, when the viewer may open it.
pub async fn get_one(id: &str, viewer: &Viewer) -> laravel::Result<InUserContext<Album>> {
    in_user_context(viewer).filter(col("albums.id").eq(id)).sole().await
}

pub async fn find_one(id: &str, viewer: &Viewer) -> laravel::Result<Option<InUserContext<Album>>> {
    in_user_context(viewer).filter(col("albums.id").eq(id)).first().await
}

/// How many songs each album has and their total length, of every owner (PHP's
/// `loadCount('songs')->loadSum('songs', 'length')`), by album id. Albums without songs are left
/// out.
pub async fn get_song_counts_and_lengths(ids: &[String]) -> laravel::Result<BTreeMap<String, (i64, f64)>> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }

    let rows: Vec<SongTotals> = db::table("songs")
        .filter(col("songs.album_id").is_in(ids.to_vec()))
        .group_by(["songs.album_id"])
        .select(["songs.album_id"])
        .add_select([
            db::raw!("COUNT(*)").alias("song_count"),
            db::raw!("SUM(songs.length)").alias("length"),
        ])
        .get()
        .await?;

    Ok(rows
        .into_iter()
        .map(|row| (row.album_id, (row.song_count, row.length)))
        .collect())
}

struct SongTotals {
    album_id: String,
    song_count: i64,
    length: f64,
}

impl FromRow for SongTotals {
    fn from_row(row: &AnyRow) -> laravel::Result<Self> {
        Ok(Self {
            album_id: row.try_get("album_id")?,
            song_count: row.try_get("song_count")?,
            length: number(row, "length")?,
        })
    }
}

/// The newest albums, `count` from `offset`.
pub async fn get_recently_added(
    count: u64,
    offset: u64,
    viewer: &Viewer,
) -> laravel::Result<Vec<InUserContext<Album>>> {
    let ids: Vec<String> = accessible_ids(viewer)
        .order_by(col("albums.created_at").desc())
        .order_by("albums.id")
        .offset(offset)
        .limit(count)
        .pluck("albums.id")
        .await?;

    get_many(&ids, true, viewer).await
}

/// The albums the viewer played most, `count` from `offset`.
pub async fn get_most_played(count: u64, offset: u64, viewer: &Viewer) -> laravel::Result<Vec<InUserContext<Album>>> {
    let ids: Vec<String> = with_play_count(accessible_ids(viewer), viewer, true)
        .order_by(col("play_count").desc())
        .order_by("albums.id")
        .offset(offset)
        .limit(count)
        .pluck("albums.id")
        .await?;

    get_many(&ids, true, viewer).await
}

/// The albums the viewer played last, `count` from `offset`.
pub async fn get_recently_played(
    count: u64,
    offset: u64,
    viewer: &Viewer,
) -> laravel::Result<Vec<InUserContext<Album>>> {
    let last_played_at_by_album = db::table("interactions")
        .join(
            "songs as recently_played_songs",
            col("recently_played_songs.id").eq(col("interactions.song_id")),
        )
        .filter(col("interactions.user_id").eq(viewer.user_id))
        .filter(col("interactions.last_played_at").is_not_null())
        .group_by(["recently_played_songs.album_id"])
        .select(["recently_played_songs.album_id"])
        .add_select([db::raw!("MAX(interactions.last_played_at)").alias("last_played_at")]);

    let ids: Vec<String> = accessible_ids(viewer)
        .join(
            db::sub(last_played_at_by_album, "album_last_played"),
            col("album_last_played.album_id").eq(col("albums.id")),
        )
        .order_by(col("album_last_played.last_played_at").desc())
        .offset(offset)
        .limit(count)
        .pluck("albums.id")
        .await?;

    get_many(&ids, true, viewer).await
}

/// The standard albums from one year to another, in that direction, then by name. The years are
/// PHP's unbounded ints, so they can name a year no album has.
pub async fn get_by_year_range(
    from_year: i64,
    to_year: i64,
    size: u64,
    offset: u64,
    viewer: &Viewer,
) -> laravel::Result<Vec<InUserContext<Album>>> {
    let reverse = from_year > to_year;
    let (low, high) = if reverse {
        (to_year, from_year)
    } else {
        (from_year, to_year)
    };

    only_standard(in_user_context(viewer))
        .filter(col("albums.year").between(low, high))
        .order_by(if reverse {
            col("albums.year").desc()
        } else {
            col("albums.year").asc()
        })
        .order_by("albums.name")
        .offset(offset)
        .limit(size)
        .get()
        .await
}

/// The standard albums with a song in the genre named `genre_name`, by name.
pub async fn get_by_genre(
    genre_name: &str,
    size: u64,
    offset: u64,
    viewer: &Viewer,
) -> laravel::Result<Vec<InUserContext<Album>>> {
    let album_ids = db::table("songs")
        .join("genre_song", col("genre_song.song_id").eq(col("songs.id")))
        .join("genres", col("genres.id").eq(col("genre_song.genre_id")))
        .filter(col("genres.name").eq(genre_name))
        .select(["songs.album_id"]);

    only_standard(in_user_context(viewer))
        .filter(col("albums.id").is_in(album_ids))
        .order_by("albums.name")
        .order_by("albums.id")
        .offset(offset)
        .limit(size)
        .get()
        .await
}

/// The standard albums the viewer rated, highest first.
pub async fn get_highest_rated(size: u64, offset: u64, viewer: &Viewer) -> laravel::Result<Vec<InUserContext<Album>>> {
    only_standard(in_user_context(viewer))
        .join(
            "ratings",
            col("ratings.rateable_id").eq(col("albums.id"))
                & col("ratings.rateable_type").eq("album")
                & col("ratings.user_id").eq(viewer.user_id),
        )
        .order_by(col("ratings.rating").desc())
        .order_by("albums.name")
        .order_by("albums.id")
        .offset(offset)
        .limit(size)
        .get()
        .await
}

/// The user's albums that songs owned by others still use.
pub async fn get_owned_by_user_but_used_by_others(user_id: i64) -> laravel::Result<Vec<Album>> {
    Album::query()
        .filter(col("albums.user_id").eq(user_id))
        .filter(db::exists(
            db::table("songs")
                .filter(col("songs.album_id").eq(col("albums.id")))
                .filter(col("songs.owner_id").ne(user_id)),
        ))
        .get()
        .await
}

/// The standard albums with `ids` the viewer may open.
pub async fn get_many(
    ids: &[impl AsRef<str>],
    preserve_order: bool,
    viewer: &Viewer,
) -> laravel::Result<Vec<InUserContext<Album>>> {
    let albums = get_where_in_chunks(&only_standard(in_user_context(viewer)), "albums.id", ids).await?;

    Ok(if preserve_order {
        order_by_array(albums, ids, |album: &InUserContext<Album>| album.id.to_string())
    } else {
        albums
    })
}

/// The artist's albums and the albums the artist has songs on, by name.
pub async fn get_by_artist(artist_id: &str, viewer: &Viewer) -> laravel::Result<Vec<InUserContext<Album>>> {
    let album_ids = db::union([
        db::table("albums")
            .select(["albums.id"])
            .filter(col("albums.artist_id").eq(artist_id)),
        db::table("songs")
            .select(["songs.album_id"])
            .filter(col("songs.artist_id").eq(artist_id)),
    ]);

    in_user_context(viewer)
        .filter(col("albums.id").is_in(album_ids))
        .order_by("albums.name")
        .get()
        .await
}

/// The viewer's favorite albums, in the order they arranged them.
pub async fn get_favorites(
    limit: Option<u64>,
    offset: u64,
    viewer: &Viewer,
) -> laravel::Result<Vec<InUserContext<Album>>> {
    let context = UserContext {
        favorites_only: true,
        ..Default::default()
    };

    with_user_context(only_standard(table()), viewer, context)
        .order_by("favorites.position")
        .when(offset > 0, |query| query.offset(offset))
        .when_some(limit, Builder::limit)
        .get()
        .await
}

/// Up to `limit` random albums, picked through random songs so that an album with many songs
/// isn't more likely, in random order.
pub async fn get_random(limit: u64, viewer: &Viewer) -> laravel::Result<Vec<InUserContext<Album>>> {
    let limit_len = usize::try_from(limit).unwrap_or(usize::MAX);
    let mut ids: Vec<String> = Vec::new();

    loop {
        let missing = limit - ids.len() as u64;
        let query = accessible_ids(viewer)
            .filter(col("albums.id").is_not_in(ids.clone()))
            .join(
                "songs as random_songs",
                col("random_songs.album_id").eq(col("albums.id")),
            );
        let new_ids = pluck_from_random_hash(
            query,
            "random_songs.path_hash",
            "albums.id",
            missing * RANDOM_SONGS_SAMPLED_PER_ALBUM,
        )
        .await?;

        let mut unique: Vec<String> = Vec::new();
        for id in &new_ids {
            if !unique.contains(id) {
                unique.push(id.clone());
            }
        }
        unique.truncate(usize::try_from(missing).unwrap_or(usize::MAX));
        ids.extend(unique);

        if new_ids.is_empty() || ids.len() >= limit_len {
            break;
        }
    }

    get_many(&shuffle(ids), true, viewer).await
}

/// A page of standard albums, sorted as the API asks.
pub async fn get_ordered(
    sort_column: &str,
    sort_direction: &str,
    limit: u64,
    offset: u64,
    viewer: &Viewer,
) -> laravel::Result<Vec<InUserContext<Album>>> {
    sort(only_standard(in_user_context(viewer)), sort_column, sort_direction)?
        .order_by("albums.id")
        .offset(offset)
        .limit(limit)
        .get()
        .await
}

/// Up to `limit` of the standard albums the viewer may open matching `keywords`, in the search engine's order.
pub async fn search(keywords: &str, limit: usize, viewer: &Viewer) -> laravel::Result<Vec<InUserContext<Album>>> {
    let ids: Vec<String> = Album::search_keys(keywords, SEARCH_CANDIDATE_LIMIT)
        .await?
        .iter()
        .map(ToString::to_string)
        .collect();
    let mut rows = get_many(&ids, true, viewer).await?;
    rows.truncate(limit);

    Ok(rows)
}

/// A page of 60 standard albums, sorted as the API asks; with `favorites_only`, of the viewer's
/// favorites.
pub async fn paginate(
    sort_column: &str,
    sort_direction: &str,
    strategy: &Strategy,
    favorites_only: bool,
    viewer: &Viewer,
) -> laravel::Result<Page<InUserContext<Album>>> {
    let context = UserContext {
        favorites_only,
        ..Default::default()
    };
    let keys = sort_keys(sort_column, sort_direction)?;

    pagination::apply(
        strategy,
        with_user_context(only_standard(table()), viewer, context),
        keys,
        "albums",
        "albums.id",
        60,
    )
    .await
}
