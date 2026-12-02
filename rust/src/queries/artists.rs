//! `ArtistBuilder`: queries of `artists`.

use laravel::db::{self, Builder, Driver, col};

use super::{Viewer, albums, descending, order};
use crate::models::Artist;
use crate::repositories::pagination::SortKey;

/// `ArtistBuilder::SORT_COLUMNS_NORMALIZE_MAP`.
pub const SORT_COLUMNS_NORMALIZE_MAP: [(&str, &str); 3] = [
    ("name", "artists.name"),
    ("created_at", "artists.created_at"),
    ("rating", "rating"),
];

/// The columns an artist query sorts by; `favorite` and `rating` are the columns
/// [`with_user_context`] selects.
const VALID_SORT_COLUMNS: [&str; 4] = ["artists.name", "artists.created_at", "favorite", "rating"];

/// Every column of `artists`, for scopes that add columns.
pub fn table() -> Builder {
    db::table("artists").select(["artists.*"])
}

/// Leaves out the Unknown Artist and Various Artists.
pub fn only_standard<M>(query: Builder<M>) -> Builder<M> {
    query.filter(col("artists.name").is_not_in([Artist::UNKNOWN_NAME, Artist::VARIOUS_NAME]))
}

/// The artists with an album of their own.
pub fn only_album_artists<M>(query: Builder<M>) -> Builder<M> {
    query.filter(db::exists(
        db::table("albums").filter(col("artists.id").eq(col("albums.artist_id"))),
    ))
}

/// Counts each artist's own albums plus the albums (such as compilations) they appear on, as
/// `albums_count`. With a viewer, only the albums they may open.
pub fn with_album_count_including_appearances(query: Builder, viewer: Option<&Viewer>) -> laravel::Result<Builder> {
    let limit = viewer.and_then(albums::accessible_condition);
    let own_albums = db::table("albums")
        .select([db::raw!("COUNT(*)")])
        .filter(limit.clone())
        .filter(col("albums.artist_id").eq(col("artists.id")));

    // Both count the same albums; PHP picks the faster plan per engine.
    let appeared_on_albums = if db::default_connection()?.driver() == Driver::Postgres {
        db::table("albums")
            .select([db::raw!("COUNT(*)")])
            .filter(limit)
            .filter(
                col("albums.id").is_in(
                    db::table("songs as appearance_songs")
                        .select(["appearance_songs.album_id"])
                        .filter(col("appearance_songs.artist_id").eq(col("artists.id"))),
                ),
            )
            .filter(col("albums.artist_id").ne(col("artists.id")))
    } else {
        db::table("songs as appearance_songs")
            .select([db::raw!("COUNT(DISTINCT albums.id)")])
            .join("albums", col("albums.id").eq(col("appearance_songs.album_id")))
            .filter(limit)
            .filter(col("appearance_songs.artist_id").eq(col("artists.id")))
            .filter(col("albums.artist_id").ne(col("artists.id")))
    };

    Ok(query.add_select([(db::expr(own_albums) + db::expr(appeared_on_albums)).alias("albums_count")]))
}

/// The artists the viewer may see: every artist in the Community edition; in Plus, their own,
/// plus, when they include public media, the artists of a public song, or of an album with a
/// public song, that someone else in their organization shares.
pub fn accessible<M>(query: Builder<M>, viewer: &Viewer) -> Builder<M> {
    if viewer.edition.is_community() {
        return query;
    }

    let owned = col("artists.user_id").eq(viewer.user_id);
    if !viewer.includes_public_media {
        return query.filter(owned);
    }

    let shared = |query: Builder| {
        query
            .join("users", col("songs.owner_id").eq(col("users.id")))
            .filter(col("songs.is_public").eq(true))
            .filter(col("users.organization_id").eq(viewer.organization_id.as_str()))
            .filter(col("songs.owner_id").ne(viewer.user_id))
    };
    let shared_song = shared(
        db::table("songs")
            .select([db::raw!("1")])
            .filter(col("songs.artist_id").eq(col("artists.id"))),
    );
    let shared_album_song = shared(
        db::table("albums")
            .select([db::raw!("1")])
            .join("songs", col("songs.album_id").eq(col("albums.id")))
            .filter(col("albums.artist_id").eq(col("artists.id"))),
    );

    query.filter(owned | db::exists(shared_song) | db::exists(shared_album_song))
}

/// The viewer's plays of each artist's songs as `play_count`. With `played_only`, only the
/// artists they played.
pub fn with_play_count(query: Builder, viewer: &Viewer, played_only: bool) -> Builder {
    let play_counts = db::table("interactions")
        .join(
            "songs as songs_for_playcount",
            col("songs_for_playcount.id").eq(col("interactions.song_id")),
        )
        .filter(col("interactions.user_id").eq(viewer.user_id))
        .filter(col("interactions.play_count").gt(0))
        .group_by(["songs_for_playcount.artist_id"])
        .select(["songs_for_playcount.artist_id"])
        .add_select([db::raw!("SUM(interactions.play_count)").alias("play_count")]);
    let source = db::sub(play_counts, "artist_play_counts");
    let on = col("artist_play_counts.artist_id").eq(col("artists.id"));
    let query = if played_only {
        query.join(source, on)
    } else {
        query.left_join(source, on)
    };

    query.add_select([db::raw!("COALESCE(artist_play_counts.play_count, 0)").alias("play_count")])
}

/// `ArtistBuilder::sort`.
pub fn sort<M>(query: Builder<M>, column: &str, direction: &str) -> laravel::Result<Builder<M>> {
    let column = super::sort_column(&SORT_COLUMNS_NORMALIZE_MAP, &VALID_SORT_COLUMNS, column)?;

    Ok(query.order_by(order(column, descending(direction)?)))
}

/// The albums with a cover of an artist without an image, that the viewer may open.
fn album_covers_of_artist_without_image(query: Builder, viewer: &Viewer) -> Builder {
    query
        .filter(albums::accessible_condition(viewer))
        .filter(col("albums.artist_id").eq(col("artists.id")))
        .filter(col("albums.cover").ne(""))
        .filter(col("artists.image").is_null() | col("artists.image").eq(""))
}

/// For artists without an image, the cover of the viewer's most played album as `album_cover`,
/// falling back to the most recently added album with a cover.
pub fn with_album_cover(query: Builder, viewer: &Viewer) -> Builder {
    let cover = album_covers_of_artist_without_image(db::table("albums").select(["albums.cover"]), viewer)
        .left_join(
            "songs as album_cover_songs",
            col("album_cover_songs.album_id").eq(col("albums.id")),
        )
        .left_join(
            "interactions as album_cover_interactions",
            col("album_cover_interactions.song_id").eq(col("album_cover_songs.id"))
                & col("album_cover_interactions.user_id").eq(viewer.user_id),
        )
        .group_by(["albums.id", "albums.cover", "albums.created_at"])
        .order_by(db::raw!("COALESCE(SUM(album_cover_interactions.play_count), 0)").desc())
        .order_by(col("albums.created_at").desc())
        // PHP stops at the date, so among albums added together it picks any (section #3's
        // decision: the id decides here, and the parity check ignores the field).
        .order_by("albums.id")
        .limit(1);

    query.add_select([cover.alias("album_cover")])
}

/// Whether the artist would get an `album_cover`, as `has_album_cover`, without ranking albums.
pub fn with_album_cover_presence(query: Builder, viewer: &Viewer) -> Builder {
    let presence = album_covers_of_artist_without_image(db::table("albums").select([db::raw!("1")]), viewer).limit(1);

    query.add_select([presence.alias("has_album_cover")])
}

/// What `with_user_context` adds.
#[derive(Clone, Copy, Debug)]
pub struct UserContext {
    pub favorite_status: bool,
    pub favorites_only: bool,
    pub play_count: bool,
    pub album_cover: bool,
}

impl Default for UserContext {
    fn default() -> Self {
        Self {
            favorite_status: true,
            favorites_only: false,
            play_count: false,
            album_cover: true,
        }
    }
}

/// `ArtistBuilder::withUserContext`: the artists the viewer may see, with their favorite
/// status, play count, rating and album cover.
pub fn with_user_context(query: Builder, viewer: &Viewer, context: UserContext) -> Builder {
    accessible(query, viewer)
        .when(context.favorite_status, |query| {
            super::with_favorite_status(query, "artists.id", "artist", viewer, context.favorites_only)
        })
        .when(context.play_count, |query| with_play_count(query, viewer, false))
        .scope(|query| super::with_rating_join(query, "artists", "artist", viewer))
        .when(context.album_cover, |query| with_album_cover(query, viewer))
}

/// The key [`sort`] orders by, named as PHP's ordering names it, which is what a cursor stores.
/// `favorite` and `rating` are the aliases [`with_user_context`] selects.
pub fn sort_keys(column: &str, direction: &str) -> laravel::Result<Vec<SortKey>> {
    let column = super::sort_column(&SORT_COLUMNS_NORMALIZE_MAP, &VALID_SORT_COLUMNS, column)?;
    let desc = descending(direction)?;

    Ok(vec![match column {
        "favorite" => SortKey::alias(
            "favorite",
            "CASE WHEN favorites.created_at IS NULL THEN false ELSE true END",
            desc,
            false,
        ),
        "rating" => SortKey::alias("rating", "COALESCE(artist_ratings.rating, 0)", desc, false),
        column => SortKey::column(column, desc),
    }])
}
