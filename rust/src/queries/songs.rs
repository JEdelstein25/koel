//! `SongBuilder`: queries of `songs`, which hold songs and podcast episodes.

use laravel::db::sqlx::AssertSqlSafe;
use laravel::db::{self, Builder, Condition, col};
use laravel::model::ModelList;

use super::{InUserContext, Viewer, descending};
use crate::enums::PlayableType;
use crate::helpers::simple_hash;
use crate::models::Song;
use crate::repositories::pagination::SortKey;

/// `SongBuilder::SORT_COLUMNS_NORMALIZE_MAP`: the sort names the API takes, and their columns.
pub const SORT_COLUMNS_NORMALIZE_MAP: [(&str, &str); 13] = [
    ("title", "songs.title_sort"),
    ("songs.title", "songs.title_sort"),
    ("track", "songs.track"),
    ("length", "songs.length"),
    ("created_at", "songs.created_at"),
    ("disc", "songs.disc"),
    ("year", "songs.year"),
    ("artist_name", "songs.artist_name"),
    ("album_name", "songs.album_name"),
    ("podcast_title", "podcasts.title"),
    ("podcast_author", "podcasts.author"),
    ("genre", "genres.name"),
    ("rating", "user_ratings.rating"),
];

/// The columns a song query sorts by. `disc` normalizes to `songs.disc`, which isn't one, so PHP
/// and this module both refuse it.
const VALID_SORT_COLUMNS: [&str; 12] = [
    "songs.title_sort",
    "songs.track",
    "songs.length",
    "songs.year",
    "songs.created_at",
    "songs.artist_name",
    "songs.album_name",
    "podcasts.title",
    "podcasts.author",
    "genres.name",
    "user_ratings.rating",
    "favorite",
];

/// Every column of `songs`, as `Song::query()` selects, for scopes that add columns.
pub fn table() -> Builder {
    db::table("songs").select(["songs.*"])
}

/// `Song::query(type: ...)`: only songs, or only podcast episodes.
pub fn of_type<M>(query: Builder<M>, kind: PlayableType) -> Builder<M> {
    match kind {
        PlayableType::Song => query.filter(col("songs.podcast_id").is_null()),
        PlayableType::PodcastEpisode => query.filter(col("songs.podcast_id").is_not_null()),
    }
}

/// The song at `path`, looked up by its indexed hash.
pub fn where_path<M>(query: Builder<M>, path: &str) -> Builder<M> {
    query.filter(col("songs.path_hash").eq(simple_hash(Some(path))) & col("songs.path").eq(path))
}

pub fn where_path_in<M>(query: Builder<M>, paths: &[impl AsRef<str>]) -> Builder<M> {
    let hashes: Vec<String> = paths.iter().map(|path| simple_hash(Some(path.as_ref()))).collect();
    let paths: Vec<String> = paths.iter().map(|path| path.as_ref().to_owned()).collect();

    query.filter(col("songs.path_hash").is_in(hashes) & col("songs.path").is_in(paths))
}

/// The songs a scan didn't find, when the scan found anything at all.
pub fn missing_from_scan<M>(query: Builder<M>, scan_id: &str) -> Builder<M> {
    let valid_files_of_scan = || {
        db::table("scanned_files")
            .filter(col("scanned_files.scan_id").eq(scan_id))
            .filter(col("scanned_files.type").is_in(["Success", "Skipped"]))
    };

    query.filter(db::exists(valid_files_of_scan())).filter(!db::exists(
        valid_files_of_scan().filter(col("scanned_files.path_hash").eq(col("songs.path_hash"))),
    ))
}

/// The songs under the directory `path`. As in PHP, `%` and `_` in the path match any characters,
/// and the match is case-sensitive on PostgreSQL only.
pub fn in_directory<M>(query: Builder<M>, path: &str) -> Builder<M> {
    let path = path.trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B']);
    let pattern = if path.ends_with('/') {
        format!("{path}%")
    } else {
        format!("{path}/%")
    };

    query.filter(db::raw!("songs.path LIKE {pattern}"))
}

/// The songs without a genre.
pub fn genreless<M>(query: Builder<M>) -> Builder<M> {
    query
        .left_join("genre_song", col("genre_song.song_id").eq(col("songs.id")))
        .filter(col("genre_song.song_id").is_null())
}

/// The songs on the local file system: no cloud storage, and not podcast episodes.
pub fn stored_locally<M>(query: Builder<M>) -> Builder<M> {
    query.filter((col("songs.storage").is_null() | col("songs.storage").eq("")) & col("songs.podcast_id").is_null())
}

/// The songs the viewer may play. In the Community edition that's every song; in Plus, their
/// own songs, plus public songs of others in their organization when they include public media,
/// plus the episodes of the podcasts they subscribe to.
pub fn accessible<M>(query: Builder<M>, viewer: &Viewer) -> Builder<M> {
    if viewer.edition.is_community() {
        return query;
    }

    let user_id = viewer.user_id;

    query
        .left_join(
            "podcasts as podcasts_a11y",
            col("songs.podcast_id").eq(col("podcasts_a11y.id")),
        )
        .left_join(
            "podcast_user as podcast_user_a11y",
            col("podcasts_a11y.id").eq(col("podcast_user_a11y.podcast_id"))
                & col("podcast_user_a11y.user_id").eq(user_id),
        )
        // Episodes must belong to a podcast the user subscribes to.
        .filter(!(col("songs.podcast_id").is_not_null() & col("podcast_user_a11y.podcast_id").is_null()))
        .filter(col("songs.podcast_id").is_not_null() | owned_or_shared(viewer))
}

fn owned_or_shared(viewer: &Viewer) -> Condition {
    let owned = col("songs.owner_id").eq(viewer.user_id);
    if !viewer.includes_public_media {
        return owned;
    }

    let owner_in_organization = db::table("users")
        .filter(col("songs.owner_id").eq(col("users.id")))
        .filter(col("organization_id").eq(viewer.organization_id.as_str()))
        .filter(col("songs.owner_id").ne(viewer.user_id));

    owned | (col("songs.is_public").eq(true) & db::exists(owner_in_organization))
}

/// Leaves out the songs the viewer hid (Plus).
pub fn where_not_hidden<M>(query: Builder<M>, viewer: &Viewer) -> Builder<M> {
    if viewer.edition.is_community() {
        return query;
    }

    query.filter(!db::exists(
        db::table("hidden_songs")
            .filter(col("hidden_songs.song_id").eq(col("songs.id")))
            .filter(col("hidden_songs.user_id").eq(viewer.user_id)),
    ))
}

/// What `with_user_context` adds.
#[derive(Clone, Copy, Debug)]
pub struct UserContext {
    pub favorite_status: bool,
    /// Only the viewer's favorites.
    pub favorites_only: bool,
    pub play_count: bool,
}

impl Default for UserContext {
    fn default() -> Self {
        Self {
            favorite_status: true,
            favorites_only: false,
            play_count: true,
        }
    }
}

/// `SongBuilder::withUserContext`: the songs the viewer may play, with their favorite status,
/// play count, hidden status (Plus) and rating. Read the rows into [`InUserContext<Song>`], and
/// pass them through [`load_analysis`] for the loudness PHP loads with them in Plus.
pub fn with_user_context(query: Builder, viewer: &Viewer, context: UserContext) -> Builder {
    let user_id = viewer.user_id;

    accessible(query, viewer)
        .when(context.favorite_status, |query| {
            super::with_favorite_status(query, "songs.id", "playable", viewer, context.favorites_only)
        })
        .when(context.play_count, |query| {
            query
                .left_join(
                    "interactions",
                    col("interactions.song_id").eq(col("songs.id")) & col("interactions.user_id").eq(user_id),
                )
                .add_select([db::raw!("COALESCE(interactions.play_count, 0)").alias("play_count")])
                .add_select(["interactions.last_played_at"])
        })
        .when(viewer.edition.is_plus(), |query| {
            query.add_select([db::table("hidden_songs")
                .select([db::raw!("COUNT(*)")])
                .filter(col("hidden_songs.song_id").eq(col("songs.id")))
                .filter(col("hidden_songs.user_id").eq(user_id))
                .alias("hidden")])
        })
        .scope(|query| super::with_rating_subquery(query, "songs.id", "playable", viewer))
}

/// Loads each song's analysis in Plus, as `withUserContext` eager-loads it. PHP leaves out the
/// waveform column; the model reads every column.
pub async fn load_analysis(
    rows: Vec<InUserContext<Song>>,
    viewer: &Viewer,
) -> laravel::Result<Vec<InUserContext<Song>>> {
    if viewer.edition.is_community() {
        return Ok(rows);
    }

    let (mut songs, rows): (Vec<Song>, Vec<InUserContext<()>>) = rows.into_iter().map(|row| row.take_model()).unzip();
    songs.load(Song::analysis).await?;

    Ok(rows
        .into_iter()
        .zip(songs)
        .map(|(row, song)| row.with_model(song))
        .collect())
}

/// `SongBuilder::sort`: orders by each of `columns`, the API's names or the columns they stand
/// for, in `direction`, with the tie-breakers PHP adds. Sorting by rating needs the viewer.
pub fn sort<M>(
    query: Builder<M>,
    columns: &[&str],
    direction: &str,
    viewer: Option<&Viewer>,
) -> laravel::Result<Builder<M>> {
    let keys = sort_keys(columns, direction)?;
    let query = sort_joins(query, columns, viewer)?;

    Ok(keys.iter().fold(query, |query, key| {
        let order = db::raw!(AssertSqlSafe(key.expression.clone()));
        query.order_by(if key.descending { order.desc() } else { order.asc() })
    }))
}

/// The joins `sort` adds for `columns`: the podcast for its title or author, and the viewer's
/// rating as `user_ratings`.
pub fn sort_joins<M>(query: Builder<M>, columns: &[&str], viewer: Option<&Viewer>) -> laravel::Result<Builder<M>> {
    let mut query = query;
    if columns.contains(&"podcast_title") || columns.contains(&"podcast_author") {
        query = query.left_join("podcasts", col("songs.podcast_id").eq(col("podcasts.id")));
    }
    if columns.contains(&"rating") {
        let viewer = viewer.ok_or_else(|| laravel::Error::msg("User must be set to sort by rating."))?;
        query = query.left_join(
            "ratings as user_ratings",
            col("user_ratings.rateable_id").eq(col("songs.id"))
                & col("user_ratings.rateable_type").eq("playable")
                & col("user_ratings.user_id").eq(viewer.user_id),
        );
    }

    Ok(query)
}

/// The keys `sort` orders by, named as PHP's orderings name them, which is what a cursor
/// stores. PHP selects the rating and the genre as `user_rating_score` and `genre_sort_name` and
/// orders by those; a paginated query selects them too (see [`SortKey::select`]).
pub fn sort_keys(columns: &[&str], direction: &str) -> laravel::Result<Vec<SortKey>> {
    let mut keys = Vec::new();
    for column in columns {
        let column = super::sort_column(&SORT_COLUMNS_NORMALIZE_MAP, &VALID_SORT_COLUMNS, column)?;
        let desc = descending(direction)?;
        let by = |name: &str| SortKey::column(name, desc);
        let then = |name: &str| SortKey::column(name, false);

        keys.extend(match column {
            "user_ratings.rating" => vec![
                SortKey::alias("user_rating_score", "COALESCE(user_ratings.rating, 0)", desc, true),
                then("songs.title_sort"),
            ],
            "genres.name" => vec![
                SortKey::alias(
                    "genre_sort_name",
                    "COALESCE((SELECT MIN(genres.name) FROM genres INNER JOIN genre_song ON genre_song.genre_id = genres.id WHERE genre_song.song_id = songs.id), '')",
                    desc,
                    true,
                ),
                then("songs.title_sort"),
            ],
            "favorite" => vec![SortKey::alias(
                "favorite",
                "CASE WHEN favorites.created_at IS NULL THEN false ELSE true END",
                desc,
                false,
            )],
            "songs.track" => vec![by("songs.disc"), by("songs.track"), then("songs.title_sort")],
            "songs.artist_name" => vec![
                by(column),
                then("songs.album_name"),
                then("songs.disc"),
                then("songs.track"),
                then("songs.title_sort"),
            ],
            "songs.album_name" => vec![
                by(column),
                then("songs.album_id"),
                then("songs.disc"),
                then("songs.track"),
                then("songs.title_sort"),
            ],
            _ => vec![by(column)],
        });
    }

    Ok(keys)
}
