//! `ArtistRepository`. The listing functions return artists with the viewer's context.

use std::collections::BTreeMap;

use laravel::db::{self, AnyRow, Builder, FromRow, col};
use laravel::stream::BoxStream;

use super::SEARCH_CANDIDATE_LIMIT;
use super::pagination::{self, Page, Strategy};
use super::{lazy_by_string_key, order_by_array};
use crate::models::Artist;
use crate::models::search::SearchKeys;
use crate::queries::artists::{
    UserContext, accessible, only_album_artists, only_standard, sort, sort_keys, table,
    with_album_count_including_appearances, with_album_cover_presence, with_play_count, with_user_context,
};
use crate::queries::{InUserContext, Viewer, get_where_in_chunks};

/// The ids of the standard artists with an album of their own that the viewer may see.
fn accessible_album_artist_ids(viewer: &Viewer) -> Builder {
    accessible(
        only_album_artists(only_standard(db::table("artists").select(["artists.id"]))),
        viewer,
    )
}

pub async fn is_accessible_by_user(artist_id: &str, viewer: &Viewer) -> laravel::Result<bool> {
    accessible(db::table("artists"), viewer)
        .filter(col("artists.id").eq(artist_id))
        .exists()
        .await
}

/// Another artist named `name` in any case, of the owner when given.
pub async fn find_one_by_name_ignoring_case(
    name: &str,
    owner_id: Option<i64>,
    excluded_artist_id: &str,
) -> laravel::Result<Option<Artist>> {
    Artist::query()
        .filter(owner_id.map(|owner_id| col("user_id").eq(owner_id)))
        .filter(db::raw!("LOWER(name) = LOWER({name})"))
        .filter(col("id").ne(excluded_artist_id))
        .first()
        .await
}

/// The artist, when the viewer may see it.
pub async fn get_one(id: &str, viewer: &Viewer) -> laravel::Result<InUserContext<Artist>> {
    with_user_context(table(), viewer, UserContext::default())
        .filter(col("artists.id").eq(id))
        .sole()
        .await
}

pub async fn find_one(id: &str, viewer: &Viewer) -> laravel::Result<Option<InUserContext<Artist>>> {
    with_user_context(table(), viewer, UserContext::default())
        .filter(col("artists.id").eq(id))
        .first()
        .await
}

/// The `count` newest artists.
pub async fn get_recently_added(count: u64, viewer: &Viewer) -> laravel::Result<Vec<InUserContext<Artist>>> {
    let ids: Vec<String> = accessible_album_artist_ids(viewer)
        .order_by(col("artists.created_at").desc())
        .limit(count)
        .pluck("artists.id")
        .await?;

    get_many(&ids, true, viewer).await
}

/// The `count` artists the viewer played most.
pub async fn get_most_played(count: u64, viewer: &Viewer) -> laravel::Result<Vec<InUserContext<Artist>>> {
    let ids: Vec<String> = with_play_count(accessible_album_artist_ids(viewer), viewer, true)
        .order_by(col("play_count").desc())
        .limit(count)
        .pluck("artists.id")
        .await?;

    get_many(&ids, true, viewer).await
}

/// Up to `limit` random artists.
pub async fn get_random(limit: u64, viewer: &Viewer) -> laravel::Result<Vec<InUserContext<Artist>>> {
    let ids: Vec<String> = accessible_album_artist_ids(viewer)
        .order_by(db::random())
        .limit(limit)
        .pluck("artists.id")
        .await?;

    get_many(&ids, true, viewer).await
}

/// The user's artists that songs or albums owned by others still use.
pub async fn get_owned_by_user_but_used_by_others(user_id: i64) -> laravel::Result<Vec<Artist>> {
    let songs_of_others = db::table("songs")
        .filter(col("songs.artist_id").eq(col("artists.id")))
        .filter(col("songs.owner_id").ne(user_id));
    let album_songs_of_others = db::table("albums")
        .join("songs", col("songs.album_id").eq(col("albums.id")))
        .filter(col("albums.artist_id").eq(col("artists.id")))
        .filter(col("songs.owner_id").ne(user_id));

    Artist::query()
        .filter(col("artists.user_id").eq(user_id))
        .filter(db::exists(songs_of_others) | db::exists(album_songs_of_others))
        .get()
        .await
}

/// The standard artists with `ids` the viewer may see.
pub async fn get_many(
    ids: &[impl AsRef<str>],
    preserve_order: bool,
    viewer: &Viewer,
) -> laravel::Result<Vec<InUserContext<Artist>>> {
    let query = with_user_context(only_standard(table()), viewer, UserContext::default());
    let artists = get_where_in_chunks(&query, "artists.id", ids).await?;

    Ok(if preserve_order {
        order_by_array(artists, ids, |artist: &InUserContext<Artist>| artist.id.to_string())
    } else {
        artists
    })
}

/// How many albums each of `ids` has (`Artist::albums()`'s plain count, which `loadCount` makes),
/// the way `getStarred2` and `search2` read `albumCount`.
pub async fn get_album_counts(ids: &[String]) -> laravel::Result<BTreeMap<String, i64>> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }

    let rows: Vec<AlbumCount> = db::table("albums")
        .filter(col("albums.artist_id").is_in(ids.to_vec()))
        .group_by(["albums.artist_id"])
        .select(["albums.artist_id"])
        .add_select([db::raw!("COUNT(*)").alias("album_count")])
        .get()
        .await?;

    Ok(rows.into_iter().map(|row| (row.artist_id, row.album_count)).collect())
}

struct AlbumCount {
    artist_id: String,
    album_count: i64,
}

impl FromRow for AlbumCount {
    fn from_row(row: &AnyRow) -> laravel::Result<Self> {
        Ok(Self {
            artist_id: row.try_get("artist_id")?,
            album_count: row.try_get("album_count")?,
        })
    }
}

/// The viewer's favorite artists, in the order they arranged them.
pub async fn get_favorites(
    limit: Option<u64>,
    offset: u64,
    viewer: &Viewer,
) -> laravel::Result<Vec<InUserContext<Artist>>> {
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

/// The standard artists without a MusicBrainz id, a page at a time.
pub fn lazy_get_without_mbid() -> BoxStream<'static, laravel::Result<Artist>> {
    lazy_by_string_key(
        only_standard(Artist::query()).filter(col("artists.mbid").is_null()),
        "artists.id",
        |artist: &Artist| artist.id.to_string(),
    )
}

pub async fn count_without_mbid() -> laravel::Result<u64> {
    only_standard(Artist::query())
        .filter(col("artists.mbid").is_null())
        .count()
        .await
}

pub async fn count_accessible_by_user(viewer: &Viewer) -> laravel::Result<u64> {
    accessible(only_album_artists(only_standard(Artist::query())), viewer)
        .count()
        .await
}

/// Every standard artist with an album, by name, with whether it has an album cover to show
/// and its album count.
pub async fn get_all(viewer: &Viewer) -> laravel::Result<Vec<InUserContext<Artist>>> {
    let context = UserContext {
        album_cover: false,
        ..Default::default()
    };
    let query = with_album_cover_presence(with_user_context(table(), viewer, context), viewer);

    with_album_count_including_appearances(only_album_artists(only_standard(query)), Some(viewer))?
        .order_by("artists.name")
        .get()
        .await
}

/// A page of standard artists with an album, sorted as the API asks.
pub async fn get_ordered(
    sort_column: &str,
    sort_direction: &str,
    limit: u64,
    offset: u64,
    viewer: &Viewer,
) -> laravel::Result<Vec<InUserContext<Artist>>> {
    let query = with_user_context(
        only_album_artists(only_standard(table())),
        viewer,
        UserContext::default(),
    );

    sort(query, sort_column, sort_direction)?
        .order_by("artists.id")
        .offset(offset)
        .limit(limit)
        .get()
        .await
}

/// `loadCount('albums')`: how many albums each artist owns — their `albums` relation, whatever
/// the viewer may see — by artist id. Artists without albums are left out.
pub async fn count_own_albums(artist_ids: &[impl AsRef<str>]) -> laravel::Result<BTreeMap<String, i64>> {
    let ids: Vec<String> = artist_ids.iter().map(|id| id.as_ref().to_owned()).collect();
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }

    let rows: Vec<AlbumCount> = db::table("albums")
        .filter(col("albums.artist_id").is_in(ids))
        .group_by(["albums.artist_id"])
        .select(["albums.artist_id"])
        .add_select([db::raw!("COUNT(*)").alias("album_count")])
        .get()
        .await?;

    Ok(rows.into_iter().map(|row| (row.artist_id, row.album_count)).collect())
}

/// Up to `limit` of the standard artists the viewer may see matching `keywords`, in the search engine's order.
pub async fn search(keywords: &str, limit: usize, viewer: &Viewer) -> laravel::Result<Vec<InUserContext<Artist>>> {
    let ids: Vec<String> = Artist::search_keys(keywords, SEARCH_CANDIDATE_LIMIT)
        .await?
        .iter()
        .map(ToString::to_string)
        .collect();
    let mut rows = get_many(&ids, true, viewer).await?;
    rows.truncate(limit);

    Ok(rows)
}

/// A page of 60 standard artists with an album, sorted as the API asks; with `favorites_only`, of
/// the viewer's favorites.
pub async fn paginate(
    sort_column: &str,
    sort_direction: &str,
    strategy: &Strategy,
    favorites_only: bool,
    viewer: &Viewer,
) -> laravel::Result<Page<InUserContext<Artist>>> {
    let context = UserContext {
        favorites_only,
        ..Default::default()
    };
    let keys = sort_keys(sort_column, sort_direction)?;
    let query = only_album_artists(only_standard(with_user_context(table(), viewer, context)));

    pagination::apply(strategy, query, keys, "artists", "artists.id", 60).await
}
