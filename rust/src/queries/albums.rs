//! `AlbumBuilder`: queries of `albums`.

use laravel::db::{self, Builder, Condition, col};

use super::{Viewer, descending, order};
use crate::models::{Album, Artist};
use crate::repositories::pagination::SortKey;

/// `AlbumBuilder::SORT_COLUMNS_NORMALIZE_MAP`.
pub const SORT_COLUMNS_NORMALIZE_MAP: [(&str, &str); 6] = [
    ("name", "albums.name"),
    ("year", "albums.year"),
    ("created_at", "albums.created_at"),
    ("artist_name", "albums.artist_name"),
    ("length", "length"),
    ("rating", "rating"),
];

/// The columns an album query sorts by; `favorite`, `length` and `rating` are the columns
/// [`with_user_context`] selects.
const VALID_SORT_COLUMNS: [&str; 7] = [
    "albums.name",
    "albums.year",
    "albums.created_at",
    "albums.artist_name",
    "favorite",
    "length",
    "rating",
];

/// Every column of `albums`, for scopes that add columns.
pub fn table() -> Builder {
    db::table("albums").select(["albums.*"])
}

/// Leaves out the Unknown Album.
pub fn only_standard<M>(query: Builder<M>) -> Builder<M> {
    query.filter(col("albums.name").ne(Album::UNKNOWN_NAME))
}

/// Leaves out the Unknown Album and the albums of the Unknown Artist.
pub fn only_identifiable<M>(query: Builder<M>) -> Builder<M> {
    only_standard(query).filter(col("albums.artist_name").ne(Artist::UNKNOWN_NAME))
}

/// The albums the viewer may open: every album in the Community edition; in Plus, their own,
/// plus the albums with a public song someone else in their organization shares when they
/// include public media.
pub fn accessible<M>(query: Builder<M>, viewer: &Viewer) -> Builder<M> {
    query.filter(accessible_condition(viewer))
}

/// `AlbumBuilder::limitToAlbumsAccessibleByUser`, as a condition on `albums`. `None` in the
/// Community edition.
pub fn accessible_condition(viewer: &Viewer) -> Option<Condition> {
    if viewer.edition.is_community() {
        return None;
    }

    let owned = col("albums.user_id").eq(viewer.user_id);
    if !viewer.includes_public_media {
        return Some(owned);
    }

    let shared_song = db::table("songs")
        .select([db::raw!("1")])
        .join("users", col("songs.owner_id").eq(col("users.id")))
        .filter(col("songs.album_id").eq(col("albums.id")))
        .filter(col("songs.is_public").eq(true))
        .filter(col("users.organization_id").eq(viewer.organization_id.as_str()))
        .filter(col("songs.owner_id").ne(viewer.user_id));

    Some(owned | db::exists(shared_song))
}

/// The viewer's plays of each album's songs as `play_count`. With `played_only`, only the albums
/// they played.
pub fn with_play_count(query: Builder, viewer: &Viewer, played_only: bool) -> Builder {
    let play_counts = db::table("interactions")
        .join(
            "songs as songs_for_playcount",
            col("songs_for_playcount.id").eq(col("interactions.song_id")),
        )
        .filter(col("interactions.user_id").eq(viewer.user_id))
        .filter(col("interactions.play_count").gt(0))
        .group_by(["songs_for_playcount.album_id"])
        .select(["songs_for_playcount.album_id"])
        .add_select([db::raw!("SUM(interactions.play_count)").alias("play_count")]);
    let source = db::sub(play_counts, "album_play_counts");
    let on = col("album_play_counts.album_id").eq(col("albums.id"));
    let query = if played_only {
        query.join(source, on)
    } else {
        query.left_join(source, on)
    };

    query.add_select([db::raw!("COALESCE(album_play_counts.play_count, 0)").alias("play_count")])
}

/// What `with_user_context` adds.
#[derive(Clone, Copy, Debug)]
pub struct UserContext {
    pub favorite_status: bool,
    pub favorites_only: bool,
    pub play_count: bool,
}

impl Default for UserContext {
    fn default() -> Self {
        Self {
            favorite_status: true,
            favorites_only: false,
            play_count: false,
        }
    }
}

/// `AlbumBuilder::withUserContext`: the albums the viewer may open, with their favorite status,
/// play count, total `length`, `last_played_at` and rating.
pub fn with_user_context(query: Builder, viewer: &Viewer, context: UserContext) -> Builder {
    let length = db::table("songs")
        .select([db::raw!("COALESCE(SUM(length), 0)")])
        .filter(col("songs.album_id").eq(col("albums.id")));
    let last_played = db::table("interactions")
        .select([db::raw!("MAX(interactions.last_played_at)")])
        .join(
            "songs as songs_for_last_played",
            col("songs_for_last_played.id").eq(col("interactions.song_id")),
        )
        .filter(col("songs_for_last_played.album_id").eq(col("albums.id")))
        .filter(col("interactions.user_id").eq(viewer.user_id));

    accessible(query, viewer)
        .when(context.favorite_status, |query| {
            super::with_favorite_status(query, "albums.id", "album", viewer, context.favorites_only)
        })
        .when(context.play_count, |query| with_play_count(query, viewer, false))
        .add_select([length.alias("length"), last_played.alias("last_played_at")])
        .scope(|query| super::with_rating_join(query, "albums", "album", viewer))
}

/// `AlbumBuilder::sort`.
pub fn sort<M>(query: Builder<M>, column: &str, direction: &str) -> laravel::Result<Builder<M>> {
    let column = super::sort_column(&SORT_COLUMNS_NORMALIZE_MAP, &VALID_SORT_COLUMNS, column)?;
    let query = query.order_by(order(column, descending(direction)?));

    Ok(match column {
        "albums.artist_name" | "albums.year" | "favorite" => query.order_by("albums.name"),
        _ => query,
    })
}

/// The keys [`sort`] orders by, named as PHP's orderings name them, which is what a cursor stores.
/// `favorite`, `length` and `rating` are the aliases [`with_user_context`] selects.
pub fn sort_keys(column: &str, direction: &str) -> laravel::Result<Vec<SortKey>> {
    let column = super::sort_column(&SORT_COLUMNS_NORMALIZE_MAP, &VALID_SORT_COLUMNS, column)?;
    let desc = descending(direction)?;
    let leading = match column {
        "favorite" => SortKey::alias(
            "favorite",
            "CASE WHEN favorites.created_at IS NULL THEN false ELSE true END",
            desc,
            false,
        ),
        "length" => SortKey::alias(
            "length",
            "SELECT COALESCE(SUM(length), 0) FROM songs WHERE songs.album_id = albums.id",
            desc,
            false,
        ),
        "rating" => SortKey::alias("rating", "COALESCE(album_ratings.rating, 0)", desc, false),
        column => SortKey::column(column, desc),
    };

    Ok(match column {
        "albums.artist_name" | "albums.year" | "favorite" => vec![leading, SortKey::column("albums.name", false)],
        _ => vec![leading],
    })
}
