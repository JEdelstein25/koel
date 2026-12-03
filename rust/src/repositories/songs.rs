//! `SongRepository`: the songs and podcast episodes a user lists, plays and searches.
//!
//! Functions that depend on who asks take a [`Viewer`]; PHP falls back to `auth()->user()`.
//! Rows come back with the viewer's context ([`SongRow`]) and the relations PHP's `Song` loads by
//! default (album and its artist, artist, podcast, genres, owner), plus the analysis in Plus,
//! unless PHP's query asks for no eager loads. A smart playlist's rules become SQL in
//! [`smart_playlists`].

use futures_util::stream::BoxStream;
use laravel::db::{self, AnyRow, Builder, Condition, Driver, FromRow, col};
use laravel::model::{ModelList, ModelNotFound, Relation};
use laravel::time::civil::DateTime;

use super::pagination::{self, CursorPage, Page, SortKey, Strategy};
use super::{SEARCH_CANDIDATE_LIMIT, lazy_by_string_key, order_by_array, pluck_from_random_hash, shuffle};
use crate::enums::PlayableType;
use crate::models::search::SearchKeys;
use crate::models::{Album, Playlist, SmartPlaylistRuleGroup, Song};
use crate::queries::songs::{self as query, UserContext};
use crate::queries::{self, InUserContext, Viewer, WHERE_IN_CHUNK_SIZE, smart_playlists};

/// A song in the viewer's context.
pub type SongRow = InUserContext<Song>;

/// `SongRepository::LIST_SIZE_LIMIT`.
pub const LIST_SIZE_LIMIT: u64 = 500;

/// Songs per page of `paginate`, `paginate_by_genre` and `paginate_in_folder`.
pub const PER_PAGE: u64 = 50;

/// `Song::query(type, user)->withUserContext()`.
fn in_context(viewer: &Viewer, kind: Option<PlayableType>) -> Builder {
    of_type(
        query::with_user_context(query::table(), viewer, UserContext::default()),
        kind,
    )
}

/// `Song::query(type, user)->select('songs.id')->accessible()`.
fn accessible_ids(viewer: &Viewer, kind: Option<PlayableType>) -> Builder {
    of_type(query::accessible(db::table("songs").select(["songs.id"]), viewer), kind)
}

fn of_type(query: Builder, kind: Option<PlayableType>) -> Builder {
    match kind {
        Some(kind) => query::of_type(query, kind),
        None => query,
    }
}

/// What `Song::query()` loads with every song: `$with` and, in Plus, the analysis.
pub async fn hydrate(rows: Vec<SongRow>, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    let rows = query::load_analysis(rows, viewer).await?;
    let (songs, rows): (Vec<Song>, Vec<InUserContext<()>>) = rows.into_iter().map(|row| row.take_model()).unzip();
    let songs = load_models(songs).await?;

    Ok(rows
        .into_iter()
        .zip(songs)
        .map(|(row, song)| row.with_model(song))
        .collect())
}

/// `whereIn`: PHP's `0 = 1` for an empty list, which SQL's `in ()` doesn't allow.
fn is_in(column: &str, values: &[String]) -> Condition {
    if values.is_empty() {
        db::raw!("0 = 1").into()
    } else {
        col(column).is_in(values.to_vec())
    }
}

async fn get(query: Builder, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    hydrate(query.get().await?, viewer).await
}

async fn first(query: Builder, viewer: &Viewer) -> laravel::Result<Option<SongRow>> {
    let rows = hydrate(query.limit(1).get().await?, viewer).await?;
    Ok(rows.into_iter().next())
}

/// PHP's `Song::$with`. The owner comes without the roles and permissions PHP's `User` loads.
async fn load_models(mut songs: Vec<Song>) -> laravel::Result<Vec<Song>> {
    songs
        .load((
            Song::album.with(Album::artist),
            Song::artist,
            Song::podcast,
            Song::genres,
            Song::owner,
        ))
        .await?;
    Ok(songs)
}

pub async fn find_one_by_path(path: &str) -> laravel::Result<Option<Song>> {
    let song = query::where_path(Song::query(), path).first().await?;
    Ok(load_models(song.into_iter().collect()).await?.pop())
}

pub async fn find_mtime_by_path(path: &str) -> laravel::Result<Option<i64>> {
    query::where_path(db::table("songs"), path).value("songs.mtime").await
}

/// `lazyGetIdsByOwner`: the owner's song ids, in id order.
pub async fn get_ids_by_owner(owner_id: i64) -> laravel::Result<Vec<String>> {
    db::table("songs")
        .filter(col("songs.owner_id").eq(owner_id))
        .order_by("songs.id")
        .pluck("songs.id")
        .await
}

/// `getManyForFileRemoval`. PHP selects only the id, path, storage, album and artist; the model
/// reads every column.
pub async fn get_many_for_file_removal(ids: &[String]) -> laravel::Result<Vec<Song>> {
    Song::query().filter(is_in("songs.id", ids)).get().await
}

/// `getManyRegardlessOfAccess`: `findMany`, with the ids bound as the caller gives them.
pub async fn get_many_regardless_of_access(ids: Vec<db::Value<'static>>) -> laravel::Result<Vec<Song>> {
    load_models(Song::query().filter(col("songs.id").is_in(ids)).get().await?).await
}

pub async fn get_many_by_paths(paths: &[impl AsRef<str>]) -> laravel::Result<Vec<Song>> {
    load_models(query::where_path_in(Song::query(), paths).get().await?).await
}

pub async fn get_labeled_tracks_on_disc(album_id: &str, disc: i32) -> laravel::Result<Vec<Song>> {
    Song::query()
        .filter(col("songs.album_id").eq(album_id))
        .filter(col("disc").eq(disc))
        .filter(col("track_label").is_not_null())
        .get()
        .await
}

pub async fn find_by_any_hash(hashes: &[impl AsRef<str>], owner_id: i64) -> laravel::Result<Option<Song>> {
    let hashes: Vec<String> = hashes.iter().map(|hash| hash.as_ref().to_owned()).collect();
    let song = Song::query()
        .filter(is_in("hash", &hashes))
        .filter(col("owner_id").eq(owner_id))
        .first()
        .await?;

    Ok(load_models(song.into_iter().collect()).await?.pop())
}

pub async fn find_one_by_artist_and_title(
    artist: Option<&str>,
    title: Option<&str>,
    viewer: &Viewer,
) -> laravel::Result<Option<SongRow>> {
    let title = title.filter(|title| !title.is_empty());
    let artist = artist.filter(|artist| !artist.is_empty());
    if title.is_none() && artist.is_none() {
        return Ok(None);
    }

    let query = in_context(viewer, Some(PlayableType::Song))
        .when_some(title, |query, title| query.filter(col("songs.title").eq(title)))
        .when_some(artist, |query, artist| {
            query.filter(db::exists(
                db::table("artists")
                    .filter(col("songs.artist_id").eq(col("artists.id")))
                    .filter(col("name").eq(artist)),
            ))
        });

    first(query, viewer).await
}

pub async fn has_locally_stored_songs() -> laravel::Result<bool> {
    query::stored_locally(db::table("songs")).exists().await
}

pub async fn get_recently_added(count: u64, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    let ids: Vec<String> = accessible_ids(viewer, Some(PlayableType::Song))
        .order_by(col("songs.created_at").desc())
        .limit(count)
        .pluck("songs.id")
        .await?;

    get_many(&ids, true, viewer).await
}

pub async fn get_most_played(count: u64, viewer: &Viewer, kind: Option<PlayableType>) -> laravel::Result<Vec<SongRow>> {
    get(
        in_context(viewer, kind)
            .filter(col("interactions.play_count").gt(0))
            .order_by(col("interactions.play_count").desc())
            .limit(count),
        viewer,
    )
    .await
}

/// The songs the viewer never played, then the least played. PHP orders the unplayed ones in
/// no particular way, so neither does this.
pub async fn get_least_played(
    count: u64,
    viewer: &Viewer,
    kind: Option<PlayableType>,
) -> laravel::Result<Vec<SongRow>> {
    let mut ids: Vec<String> = accessible_ids(viewer, kind)
        .filter(!db::exists(
            db::table("interactions")
                .filter(col("interactions.song_id").eq(col("songs.id")))
                .filter(col("interactions.user_id").eq(viewer.user_id))
                .filter(col("interactions.play_count").gt(0)),
        ))
        .limit(count)
        .pluck("songs.id")
        .await?;

    let remaining = count.saturating_sub(ids.len() as u64);
    if remaining > 0 {
        let least_played: Vec<String> = accessible_ids(viewer, kind)
            .join(
                "interactions",
                col("interactions.song_id").eq(col("songs.id")) & col("interactions.user_id").eq(viewer.user_id),
            )
            .filter(col("interactions.play_count").gt(0))
            .order_by("interactions.play_count")
            .limit(remaining)
            .pluck("songs.id")
            .await?;
        ids.extend(least_played);
    }

    get_many(&ids, true, viewer).await
}

pub async fn get_recently_played(
    count: u64,
    viewer: &Viewer,
    kind: Option<PlayableType>,
) -> laravel::Result<Vec<SongRow>> {
    get(
        in_context(viewer, kind)
            .filter(col("interactions.play_count").gt(0))
            .order_by(col("interactions.last_played_at").desc())
            .limit(count),
        viewer,
    )
    .await
}

/// A page of the viewer's songs sorted by `sort_columns` (the API's names), 50 a page.
pub async fn paginate(
    sort_columns: &[&str],
    sort_direction: &str,
    strategy: &Strategy,
    viewer: &Viewer,
) -> laravel::Result<Page<SongRow>> {
    paginate_query(
        in_context(viewer, Some(PlayableType::Song)),
        sort_columns,
        sort_direction,
        strategy,
        viewer,
    )
    .await
}

/// A page of the songs in a genre, or of the songs without one when `genre_id` is none.
pub async fn paginate_by_genre(
    genre_id: Option<i64>,
    sort_columns: &[&str],
    sort_direction: &str,
    strategy: &Strategy,
    viewer: &Viewer,
) -> laravel::Result<Page<SongRow>> {
    paginate_query(
        in_genre(in_context(viewer, Some(PlayableType::Song)), genre_id),
        sort_columns,
        sort_direction,
        strategy,
        viewer,
    )
    .await
}

async fn paginate_query(
    query: Builder,
    sort_columns: &[&str],
    sort_direction: &str,
    strategy: &Strategy,
    viewer: &Viewer,
) -> laravel::Result<Page<SongRow>> {
    let keys = query::sort_keys(sort_columns, sort_direction)?;
    let query = query::sort_joins(query, sort_columns, Some(viewer))?;
    let page = pagination::apply(strategy, query, keys, "songs", "songs.id", PER_PAGE).await?;

    hydrate_page(page, viewer).await
}

async fn hydrate_page(page: Page<SongRow>, viewer: &Viewer) -> laravel::Result<Page<SongRow>> {
    Ok(match page {
        Page::Offset(mut page) => {
            page.items = hydrate(page.items, viewer).await?;
            Page::Offset(page)
        }
        Page::Cursor(mut page) => {
            page.items = hydrate(page.items, viewer).await?;
            Page::Cursor(page)
        }
    })
}

/// `whereRelation('genres', 'genres.id', $genre->id)`, or `genreless()` without a genre.
fn in_genre(query: Builder, genre_id: Option<i64>) -> Builder {
    match genre_id {
        Some(genre_id) => query.filter(db::exists(
            db::table("genres")
                .join("genre_song", col("genres.id").eq(col("genre_song.genre_id")))
                .filter(col("songs.id").eq(col("genre_song.song_id")))
                .filter(col("genres.id").eq(genre_id)),
        )),
        None => query::genreless(query),
    }
}

/// `songs.id in (select song_id from genre_song where genre_id = ?)`.
fn in_genre_pivot(query: Builder, genre_id: i64) -> Builder {
    query.filter(
        col("songs.id").is_in(
            db::table("genre_song")
                .select(["song_id"])
                .filter(col("genre_song.genre_id").eq(genre_id)),
        ),
    )
}

pub async fn get_for_queue(
    sort_columns: &[&str],
    sort_direction: &str,
    limit: u64,
    viewer: &Viewer,
) -> laravel::Result<Vec<SongRow>> {
    let query = query::where_not_hidden(in_context(viewer, Some(PlayableType::Song)), viewer);
    get(
        query::sort(query, sort_columns, sort_direction, Some(viewer))?.limit(limit),
        viewer,
    )
    .await
}

pub async fn get_ordered_by_id(limit: u64, offset: u64, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    let ids: Vec<String> = accessible_ids(viewer, Some(PlayableType::Song))
        .order_by("songs.id")
        .offset(offset)
        .limit(limit)
        .pluck("songs.id")
        .await?;

    get_many(&ids, true, viewer).await
}

pub async fn get_favorites(viewer: &Viewer, kind: Option<PlayableType>) -> laravel::Result<Vec<SongRow>> {
    let context = UserContext {
        favorites_only: true,
        ..UserContext::default()
    };

    get(
        of_type(query::with_user_context(query::table(), viewer, context), kind).order_by("favorites.position"),
        viewer,
    )
    .await
}

/// The songs the viewer hid, most recently hidden first.
pub async fn get_hidden(viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    get(
        in_context(viewer, Some(PlayableType::Song))
            .join("hidden_songs", col("hidden_songs.song_id").eq(col("songs.id")))
            .filter(col("hidden_songs.user_id").eq(viewer.user_id))
            .order_by(col("hidden_songs.created_at").desc()),
        viewer,
    )
    .await
}

pub async fn get_by_album(album_id: &str, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    get(
        in_context(viewer, None)
            .filter(col("songs.album_id").eq(album_id))
            .order_by("songs.disc")
            .order_by("songs.track")
            .order_by("songs.title_sort"),
        viewer,
    )
    .await
}

/// The media browser's page of the local songs directly in a folder (the media root without
/// one), by path, with Laravel's own `cursorPaginate`.
pub async fn paginate_in_folder(
    cursor: Option<&str>,
    folder_id: Option<&str>,
    viewer: &Viewer,
) -> laravel::Result<CursorPage<SongRow>> {
    let query = query::stored_locally(in_context(viewer, Some(PlayableType::Song)));
    let query = match folder_id {
        Some(folder_id) => query.filter(col("folder_id").eq(folder_id)),
        None => query.filter(col("folder_id").is_null()),
    };
    let keys = vec![SortKey::column("songs.path", false), SortKey::column("songs.id", false)];

    let mut page = pagination::cursor_paginate(query, keys, "songs", cursor, PER_PAGE).await?;
    page.items = hydrate(page.items, viewer).await?;

    Ok(page)
}

/// The artist's songs and the songs on the artist's albums.
pub async fn get_by_artist(artist_id: &str, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    let songs_on_artist_albums = db::table("songs")
        .select(["songs.id"])
        .join("albums", col("albums.id").eq(col("songs.album_id")))
        .filter(col("albums.artist_id").eq(artist_id));
    let song_ids = db::union([
        db::table("songs")
            .select(["songs.id"])
            .filter(col("songs.artist_id").eq(artist_id)),
        songs_on_artist_albums,
    ]);

    get(
        in_context(viewer, Some(PlayableType::Song))
            .filter(col("songs.id").is_in(song_ids))
            .order_by("songs.album_name")
            .order_by("songs.disc")
            .order_by("songs.track")
            .order_by("songs.title_sort"),
        viewer,
    )
    .await
}

/// Who added a song to a collaborative playlist, and when (Plus).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Collaborator {
    pub public_id: Option<String>,
    pub name: String,
    pub email: String,
    pub avatar: Option<String>,
}

/// A song in a playlist: in Plus, with its collaborator and when they added it.
#[derive(Clone, Debug)]
pub struct InPlaylist {
    pub song: SongRow,
    pub collaborator: Option<Collaborator>,
    pub added_at: Option<DateTime>,
}

impl FromRow for InPlaylist {
    fn from_row(row: &AnyRow) -> laravel::Result<Self> {
        let names = row.column_names();
        let collaborator = if names.contains(&"collaborator_email") {
            match row.try_get::<Option<String>>("collaborator_email")? {
                Some(email) => Some(Collaborator {
                    public_id: row.try_get("collaborator_public_id")?,
                    name: row.try_get::<Option<String>>("collaborator_name")?.unwrap_or_default(),
                    email,
                    avatar: row.try_get("collaborator_avatar")?,
                }),
                None => None,
            }
        } else {
            None
        };
        let added_at = if names.contains(&"added_at") {
            row.try_get("added_at")?
        } else {
            None
        };

        Ok(Self {
            song: SongRow::from_row(row)?,
            collaborator,
            added_at,
        })
    }
}

fn with_collaborators(query: Builder) -> Builder {
    query
        .join(
            "users as collaborators",
            col("playlist_song.user_id").eq(col("collaborators.id")),
        )
        .add_select([
            "collaborators.public_id as collaborator_public_id",
            "collaborators.name as collaborator_name",
            "collaborators.email as collaborator_email",
            "collaborators.avatar as collaborator_avatar",
            "playlist_song.created_at as added_at",
        ])
}

async fn hydrate_in_playlist(rows: Vec<InPlaylist>, viewer: &Viewer) -> laravel::Result<Vec<InPlaylist>> {
    let (songs, rest): (Vec<SongRow>, Vec<_>) = rows
        .into_iter()
        .map(|row| (row.song, (row.collaborator, row.added_at)))
        .unzip();

    Ok(hydrate(songs, viewer)
        .await?
        .into_iter()
        .zip(rest)
        .map(|(song, (collaborator, added_at))| InPlaylist {
            song,
            collaborator,
            added_at,
        })
        .collect())
}

/// `getByPlaylist`: a smart playlist's songs from its rules, or a standard one's in their order.
pub async fn get_by_playlist(playlist: &Playlist, viewer: &Viewer) -> laravel::Result<Vec<InPlaylist>> {
    if !playlist.is_smart() {
        return get_by_standard_playlist(&playlist.id.to_string(), viewer).await;
    }

    Ok(get_by_smart_playlist(playlist, viewer)
        .await?
        .into_iter()
        .map(|song| InPlaylist {
            song,
            collaborator: None,
            added_at: None,
        })
        .collect())
}

/// `getBySmartPlaylist`: the viewer's songs (no episodes, none they hid) that the rules match, by
/// title, at most [`LIST_SIZE_LIMIT`].
pub async fn get_by_smart_playlist(playlist: &Playlist, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    let query = smart_playlists::limit_to_rules(
        query::where_not_hidden(in_context(viewer, Some(PlayableType::Song)), viewer),
        smart_rules(playlist)?,
    )?;

    get(
        query
            .order_by("songs.title_sort")
            .order_by("songs.id")
            .limit(LIST_SIZE_LIMIT),
        viewer,
    )
    .await
}

/// What `getSmartPlaylistStats` returns: how many songs a smart playlist has, and their total
/// length in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SmartPlaylistStats {
    pub count: u64,
    pub length: f64,
}

/// `getSmartPlaylistStats`: counts and totals the songs `get_by_smart_playlist` returns, without
/// loading them.
pub async fn get_smart_playlist_stats(playlist: &Playlist, viewer: &Viewer) -> laravel::Result<SmartPlaylistStats> {
    let context = UserContext {
        favorite_status: false,
        ..UserContext::default()
    };
    let in_context = of_type(
        query::with_user_context(query::table(), viewer, context),
        Some(PlayableType::Song),
    );
    let matching =
        smart_playlists::limit_to_rules(query::where_not_hidden(in_context, viewer), smart_rules(playlist)?)?
            .select(["songs.length"])
            .order_by("songs.title_sort")
            .order_by("songs.id")
            .limit(LIST_SIZE_LIMIT);
    let matching = db::table(db::sub(matching, "matching_songs"));

    Ok(SmartPlaylistStats {
        count: matching.clone().count().await?,
        length: matching.sum::<f64>("length").await?.unwrap_or(0.0),
    })
}

/// The rule groups of a smart playlist; PHP's `NonSmartPlaylistException` for any other.
fn smart_rules(playlist: &Playlist) -> laravel::Result<&[SmartPlaylistRuleGroup]> {
    match playlist.rules.as_deref() {
        Some(groups) if !groups.is_empty() => Ok(groups),
        _ => Err(laravel::Error::msg(format!(
            "{} is not a smart playlist.",
            playlist.name
        ))),
    }
}

/// `getByStandardPlaylist`: the songs of a standard playlist in their order.
pub async fn get_by_standard_playlist(playlist_id: &str, viewer: &Viewer) -> laravel::Result<Vec<InPlaylist>> {
    let query = in_context(viewer, None)
        .left_join("playlist_song", col("songs.id").eq(col("playlist_song.song_id")))
        .left_join("playlists", col("playlists.id").eq(col("playlist_song.playlist_id")))
        .when(viewer.edition.is_plus(), with_collaborators)
        .filter(col("playlists.id").eq(playlist_id))
        .order_by("playlist_song.position");

    hydrate_in_playlist(query.get().await?, viewer).await
}

/// Several songs, with who added each to `playlist_id` in Plus.
pub async fn get_many_in_collaborative_context(
    playlist_id: &str,
    ids: &[String],
    viewer: &Viewer,
) -> laravel::Result<Vec<InPlaylist>> {
    let query = in_context(viewer, None).when(viewer.edition.is_plus(), |query| {
        with_collaborators(
            query
                .left_join(
                    "playlist_song",
                    col("songs.id").eq(col("playlist_song.song_id")) & col("playlist_song.playlist_id").eq(playlist_id),
                )
                .left_join("playlists", col("playlists.id").eq(col("playlist_song.playlist_id"))),
        )
    });

    hydrate_in_playlist(queries::get_where_in_chunks(&query, "songs.id", ids).await?, viewer).await
}

pub async fn get_random_in_genre_and_years(
    limit: u64,
    genre_id: Option<i64>,
    from_year: Option<i64>,
    to_year: Option<i64>,
    viewer: &Viewer,
) -> laravel::Result<Vec<SongRow>> {
    let query = query::where_not_hidden(accessible_ids(viewer, Some(PlayableType::Song)), viewer)
        .when_some(genre_id, in_genre_pivot)
        .when_some(from_year, |query, year| query.filter(col("songs.year").ge(year)))
        .when_some(to_year, |query, year| query.filter(col("songs.year").le(year)));
    let ids: Vec<String> = query
        .order_by(db::random().asc())
        .limit(limit)
        .pluck("songs.id")
        .await?;

    get_many(&ids, true, viewer).await
}

pub async fn get_random(limit: u64, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    let ids = pluck_from_random_hash(
        query::where_not_hidden(accessible_ids(viewer, Some(PlayableType::Song)), viewer),
        "songs.path_hash",
        "songs.id",
        limit,
    )
    .await?;

    get_many(&shuffle(ids), true, viewer).await
}

/// The ids of the user's songs that came from a library scan, not an upload.
pub async fn get_ids_of_scanned_songs_owned_by(user_id: i64) -> laravel::Result<Vec<String>> {
    query::stored_locally(db::table("songs").filter(col("owner_id").eq(user_id)))
        .filter(!col("path").like("%__KOEL_UPLOADS_%"))
        .pluck("id")
        .await
}

/// The songs with these ids the viewer may see, in their order with `preserve_order`.
pub async fn get_many(ids: &[String], preserve_order: bool, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    let rows: Vec<SongRow> = queries::get_where_in_chunks(&in_context(viewer, None), "songs.id", ids).await?;
    let rows = if preserve_order {
        order_by_array(rows, ids, |row| row.id.to_string())
    } else {
        rows
    };

    hydrate(rows, viewer).await
}

pub async fn count_accessible_by_ids(ids: &[String], viewer: &Viewer) -> laravel::Result<u64> {
    queries::count_where_in_chunks(&query::accessible(db::table("songs"), viewer), "songs.id", ids).await
}

/// [`get_many`], unordered, for distinct ids bound as PHP binds a decoded array's items, which
/// may be integers (`app::services::queue_service::where_in`).
pub async fn get_many_bound(ids: &[db::Value<'static>], viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    let mut rows = Vec::new();
    for chunk in ids.chunks(WHERE_IN_CHUNK_SIZE) {
        let query = in_context(viewer, None).filter(col("songs.id").is_in(chunk.to_vec()));
        rows.extend(query.get::<SongRow>().await?);
    }

    hydrate(rows, viewer).await
}

/// [`count_accessible_by_ids`] for distinct ids bound as PHP binds a decoded array's items.
pub async fn count_accessible_by_bound_ids(ids: &[db::Value<'static>], viewer: &Viewer) -> laravel::Result<u64> {
    let mut count = 0;
    for chunk in ids.chunks(WHERE_IN_CHUNK_SIZE) {
        count += query::accessible(db::table("songs"), viewer)
            .filter(col("songs.id").is_in(chunk.to_vec()))
            .count()
            .await?;
    }

    Ok(count)
}

/// The song in the viewer's context; fails with a 404 when there's none or the viewer may not
/// see it.
pub async fn get_one(id: &str, viewer: &Viewer) -> laravel::Result<SongRow> {
    find_one(id, viewer).await?.ok_or_else(|| {
        laravel::Error::from(ModelNotFound {
            model: "Song",
            key: Some(id.to_owned()),
        })
    })
}

pub async fn find_one(id: &str, viewer: &Viewer) -> laravel::Result<Option<SongRow>> {
    first(in_context(viewer, None).filter(col("songs.id").eq(id)), viewer).await
}

pub async fn get_one_without_relations(id: &str) -> laravel::Result<Song> {
    Song::query().filter(col("songs.id").eq(id)).first_or_fail().await
}

pub async fn get_one_accessible_without_relations(id: &str, viewer: &Viewer) -> laravel::Result<Song> {
    query::accessible(Song::query(), viewer)
        .filter(col("songs.id").eq(id))
        .first_or_fail()
        .await
}

pub async fn count_songs(viewer: &Viewer) -> laravel::Result<u64> {
    accessible_ids(viewer, Some(PlayableType::Song)).count().await
}

pub async fn get_total_song_length(viewer: &Viewer) -> laravel::Result<f64> {
    Ok(
        of_type(query::accessible(db::table("songs"), viewer), Some(PlayableType::Song))
            .sum::<f64>("length")
            .await?
            .unwrap_or(0.0),
    )
}

/// Songs in a genre (without one when `genre_id` is none) by title, or `limit` random ones.
pub async fn get_by_genre(
    genre_id: Option<i64>,
    limit: u64,
    random: bool,
    viewer: &Viewer,
    offset: u64,
) -> laravel::Result<Vec<SongRow>> {
    if random {
        return match genre_id {
            Some(genre_id) => get_random_by_genre(genre_id, limit, viewer).await,
            None => get_random_genreless(limit, viewer).await,
        };
    }

    get(
        in_genre(in_context(viewer, Some(PlayableType::Song)), genre_id)
            .order_by("songs.title_sort")
            .order_by("songs.id")
            .when(offset > 0, |query| query.offset(offset))
            .limit(limit),
        viewer,
    )
    .await
}

async fn get_random_by_genre(genre_id: i64, limit: u64, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    let ids: Vec<String> = in_genre_pivot(
        query::where_not_hidden(accessible_ids(viewer, Some(PlayableType::Song)), viewer),
        genre_id,
    )
    .order_by(db::random().asc())
    .limit(limit)
    .pluck("songs.id")
    .await?;

    get_many(&ids, true, viewer).await
}

async fn get_random_genreless(limit: u64, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    let mut ids = pick_genreless_ids_from_random_window(limit, viewer).await?;

    if (ids.len() as u64) < limit {
        ids = query::genreless(query::where_not_hidden(
            accessible_ids(viewer, Some(PlayableType::Song)),
            viewer,
        ))
        .order_by(db::random().asc())
        .limit(limit)
        .pluck("songs.id")
        .await?;
    }

    get_many(&ids, true, viewer).await
}

/// Genreless songs among `limit * 20` picked from a random point of the path hashes, so the
/// database doesn't sort every genreless song randomly.
async fn pick_genreless_ids_from_random_window(limit: u64, viewer: &Viewer) -> laravel::Result<Vec<String>> {
    let candidates = pluck_from_random_hash(
        query::where_not_hidden(accessible_ids(viewer, Some(PlayableType::Song)), viewer),
        "songs.path_hash",
        "songs.id",
        limit * 20,
    )
    .await?;

    let limit = usize::try_from(limit)?;
    let mut ids = Vec::new();
    for chunk in candidates.chunks(WHERE_IN_CHUNK_SIZE) {
        if ids.len() >= limit {
            break;
        }
        let genreless: Vec<String> = query::genreless(db::table("songs").select(["songs.id"]))
            .filter(col("songs.id").is_in(chunk.to_vec()))
            .pluck("songs.id")
            .await?;
        ids.extend(genreless);
    }
    ids.truncate(limit);

    Ok(shuffle(ids))
}

pub async fn get_episode_guids_by_podcast(podcast_id: &str) -> laravel::Result<Vec<Option<String>>> {
    db::table("songs")
        .filter(col("songs.podcast_id").eq(podcast_id))
        .pluck("episode_guid")
        .await
}

pub async fn get_episodes_by_podcast(podcast_id: &str, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    get(
        in_context(viewer, None)
            .filter(col("songs.podcast_id").eq(podcast_id))
            .order_by(col("songs.created_at").desc()),
        viewer,
    )
    .await
}

/// `whereHas('podcast.subscribers', users.id = ?)`.
fn subscribed_by(query: Builder, user_id: i64) -> Builder {
    query.filter(db::exists(
        db::table("podcasts")
            .filter(col("podcasts.id").eq(col("songs.podcast_id")))
            .filter(db::exists(
                db::table("users")
                    .join("podcast_user", col("users.id").eq(col("podcast_user.user_id")))
                    .filter(col("podcasts.id").eq(col("podcast_user.podcast_id")))
                    .filter(col("users.id").eq(user_id)),
            )),
    ))
}

pub async fn count_episodes_subscribed_by_user(user_id: i64) -> laravel::Result<u64> {
    subscribed_by(
        query::of_type(db::table("songs"), PlayableType::PodcastEpisode),
        user_id,
    )
    .count()
    .await
}

/// The total file size of the songs owned by the organization's users.
pub async fn get_total_song_file_size(organization_id: &str) -> laravel::Result<i64> {
    Ok(query::of_type(db::table("songs"), PlayableType::Song)
        .filter(db::exists(
            db::table("users")
                .filter(col("songs.owner_id").eq(col("users.id")))
                .filter(col("users.organization_id").eq(organization_id)),
        ))
        .sum::<i64>("songs.file_size")
        .await?
        .unwrap_or(0))
}

/// `lazyGetSongsWithoutFileSize`: the songs without a file size, a thousand at a time by id.
pub fn lazy_get_songs_without_file_size() -> BoxStream<'static, laravel::Result<Song>> {
    let query = query::of_type(Song::query(), PlayableType::Song).filter(col("songs.file_size").is_null());
    lazy_by_string_key(query, "songs.id", |song| song.id.to_string())
}

pub async fn count_songs_without_file_size() -> laravel::Result<u64> {
    query::of_type(db::table("songs"), PlayableType::Song)
        .filter(col("songs.file_size").is_null())
        .count()
        .await
}

fn without_preview<M>(query: db::Builder<M>) -> db::Builder<M> {
    query.filter(!db::exists(
        db::table("transcodes")
            .filter(col("songs.id").eq(col("transcodes.song_id")))
            .filter(col("transcodes.is_preview").eq(true)),
    ))
}

/// `lazyGetSongsWithoutPreview`: the songs without a preview transcode, a thousand at a time.
pub fn lazy_get_songs_without_preview() -> BoxStream<'static, laravel::Result<Song>> {
    lazy_by_string_key(
        without_preview(query::of_type(Song::query(), PlayableType::Song)),
        "songs.id",
        |song| song.id.to_string(),
    )
}

pub async fn count_songs_without_preview() -> laravel::Result<u64> {
    without_preview(query::of_type(db::table("songs"), PlayableType::Song))
        .count()
        .await
}

pub async fn get_newest_episodes_for_user(count: u64, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    get(
        subscribed_by(in_context(viewer, Some(PlayableType::PodcastEpisode)), viewer.user_id)
            .order_by(col("songs.created_at").desc())
            .limit(count),
        viewer,
    )
    .await
}

/// The songs directly in a folder (the media root without one), not in its subfolders.
pub async fn get_in_folder(folder_id: Option<&str>, limit: u64, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    let query = in_context(viewer, Some(PlayableType::Song)).limit(limit);
    let query = match folder_id {
        Some(folder_id) => query.filter(col("songs.folder_id").eq(folder_id)),
        None => query.filter(col("songs.folder_id").is_null()),
    };

    get(query.order_by("songs.path"), viewer).await
}

/// Up to `limit` songs in the folders at `paths` or below them, by path or in random order. An
/// empty path (or `/`) is the media root, which takes every song.
pub async fn get_under_paths(
    paths: &[Option<&str>],
    limit: u64,
    random: bool,
    viewer: &Viewer,
) -> laravel::Result<Vec<SongRow>> {
    let paths: Vec<&str> = paths
        .iter()
        .map(|path| path.unwrap_or_default().trim_matches('/'))
        .collect();
    if paths.is_empty() {
        return Ok(Vec::new());
    }

    let mut query = in_context(viewer, Some(PlayableType::Song));
    if !paths.contains(&"") {
        let folders = super::folders::get_by_paths(&paths, viewer.user_id).await?;
        let folder_ids: Vec<String> = folders.iter().map(|folder| folder.id.to_string()).collect();
        let ids = super::folders::get_ids_including_descendants(&folder_ids).await?;
        query = query.filter(is_in("songs.folder_id", &ids));
    }
    let query = if random {
        query.order_by(db::random())
    } else {
        query.order_by("songs.path")
    };

    get(query.limit(limit), viewer).await
}

/// Songs whose lyrics match: a full-text match on MySQL and PostgreSQL (its `english`
/// configuration, as Laravel's `whereFullText`), a substring on SQLite.
pub async fn search_by_lyrics(lyrics: &str, limit: u64, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    let query = in_context(viewer, Some(PlayableType::Song));
    let query = match db::default_connection()?.driver() {
        Driver::Sqlite => query.filter(col("songs.lyrics").like(format!("%{lyrics}%"))),
        Driver::Postgres => query.filter(db::raw!(
            "(to_tsvector('english', songs.lyrics)) @@ plainto_tsquery('english', {lyrics})"
        )),
        _ => query.filter(db::raw!(
            "match (songs.lyrics) against ({lyrics} in natural language mode)"
        )),
    };

    get(query.limit(limit), viewer).await
}

pub async fn get_similar(song: &Song, limit: u64, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    get_similar_to_many(std::slice::from_ref(song), limit, viewer).await
}

/// Up to `limit` other songs by the same artists or in the same genres, in random order.
pub async fn get_similar_to_many(songs: &[Song], limit: u64, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    if songs.is_empty() {
        return Ok(Vec::new());
    }

    let song_ids: Vec<String> = songs.iter().map(|song| song.id.to_string()).collect();
    let mut artist_ids: Vec<String> = Vec::new();
    for artist_id in songs.iter().filter_map(|song| song.artist_id.as_ref()) {
        if !artist_ids.contains(&artist_id.to_string()) {
            artist_ids.push(artist_id.to_string());
        }
    }
    let genre_ids: Vec<i64> = db::table("genre_song")
        .filter(col("song_id").is_in(song_ids.clone()))
        .distinct()
        .pluck("genre_id")
        .await?;

    let mut similar = is_in("songs.artist_id", &artist_ids);
    if !genre_ids.is_empty() {
        similar |= db::exists(
            db::table("genres")
                .join("genre_song", col("genres.id").eq(col("genre_song.genre_id")))
                .filter(col("songs.id").eq(col("genre_song.song_id")))
                .filter(col("genres.id").is_in(genre_ids)),
        );
    }

    let query = query::where_not_hidden(accessible_ids(viewer, Some(PlayableType::Song)), viewer)
        .filter(col("songs.id").is_not_in(song_ids))
        .filter(similar);
    let ids = pluck_from_random_hash(query, "songs.path_hash", "songs.id", limit).await?;

    get_many(&shuffle(ids), true, viewer).await
}

/// The first `limit` of the songs matching `keywords` that the viewer may see, best match first,
/// from up to [`SEARCH_CANDIDATE_LIMIT`] matches of the search engine.
pub async fn search(keywords: &str, limit: u64, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    let candidates: Vec<String> = Song::search_keys(keywords, SEARCH_CANDIDATE_LIMIT)
        .await?
        .iter()
        .map(ToString::to_string)
        .collect();

    search_among(&candidates, limit, viewer).await
}

/// `search` after the search engine: of the engine's `candidate_ids`, best first, the first
/// `limit` the viewer may see.
async fn search_among(candidate_ids: &[String], limit: u64, viewer: &Viewer) -> laravel::Result<Vec<SongRow>> {
    let accessible: Vec<String> = query::accessible(db::table("songs").select(["songs.id"]), viewer)
        .filter(is_in("songs.id", candidate_ids))
        .pluck("songs.id")
        .await?;
    let ids: Vec<String> = candidate_ids
        .iter()
        .filter(|id| accessible.contains(id))
        .take(usize::try_from(limit)?)
        .cloned()
        .collect();

    get_many(&ids, true, viewer).await
}
