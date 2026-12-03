//! `GenreRepository`: genres and the songs (not episodes) the viewer may play in each.

use std::collections::BTreeMap;

use laravel::db::{self, AnyRow, Builder, FromRow, Selection, col};

use crate::enums::PlayableType;
use crate::models::Genre;
use crate::queries::{Viewer, number, songs};

pub use crate::values::GenreSummary;

impl FromRow for GenreSummary {
    fn from_row(row: &AnyRow) -> laravel::Result<Self> {
        Ok(Self {
            public_id: row.try_get("public_id")?,
            name: row.try_get("name")?,
            song_count: row.try_get("song_count")?,
            length: number(row, "length")?,
        })
    }
}

/// The songs the viewer may play, as `Song::query(type: SONG, user: ...)->accessible()`.
fn accessible_songs(viewer: &Viewer) -> Builder {
    songs::accessible(songs::of_type(db::table("songs"), PlayableType::Song), viewer)
}

fn genreless_songs(viewer: &Viewer) -> Builder {
    accessible_songs(viewer)
        .left_join("genre_song", col("songs.id").eq(col("genre_song.song_id")))
        .filter(col("genre_song.genre_id").is_null())
}

fn totals() -> [Selection; 2] {
    [
        db::raw!("COUNT(songs.id)").alias("song_count"),
        db::raw!("SUM(songs.length)").alias("length"),
    ]
}

/// A genre whose name contains `name`.
pub async fn search_by_name(name: &str) -> laravel::Result<Option<Genre>> {
    Genre::query()
        .filter(col("name").like(format!("%{name}%")))
        .first()
        .await
}

/// `findOneBy(['name' => $name])`: the first genre named exactly `name`.
pub async fn find_one_by_name(name: &str) -> laravel::Result<Option<Genre>> {
    Genre::query().filter(col("name").eq(name)).first().await
}

/// Every genre the viewer has songs in, by name, after the "No Genre" entry when they have songs
/// without one.
pub async fn get_all_summaries(viewer: &Viewer) -> laravel::Result<Vec<GenreSummary>> {
    let mut summaries: Vec<GenreSummary> = accessible_songs(viewer)
        .join("genre_song", col("songs.id").eq(col("genre_song.song_id")))
        .join("genres", col("genre_song.genre_id").eq(col("genres.id")))
        .group_by(["genres.id", "genres.name", "genres.public_id"])
        .order_by("genres.name")
        .select(["genres.public_id", "genres.name"])
        .add_select(totals())
        .get()
        .await?;

    let no_genre = get_summary_for_no_genre(viewer).await?;
    if no_genre.song_count > 0 {
        summaries.insert(0, no_genre);
    }

    Ok(summaries)
}

/// How many albums the viewer has songs of in each genre, by public id, "No Genre" included.
pub async fn get_album_counts_by_genre(viewer: &Viewer) -> laravel::Result<BTreeMap<String, i64>> {
    let mut counts: BTreeMap<String, i64> = accessible_songs(viewer)
        .join("genre_song", col("songs.id").eq(col("genre_song.song_id")))
        .join("genres", col("genre_song.genre_id").eq(col("genres.id")))
        .group_by(["genres.public_id"])
        .select(["genres.public_id"])
        .add_select([db::raw!("COUNT(DISTINCT songs.album_id)").alias("album_count")])
        .get::<(String, i64)>()
        .await?
        .into_iter()
        .collect();

    let genreless: Option<i64> = genreless_songs(viewer)
        .select([db::raw!("COUNT(DISTINCT songs.album_id)").alias("album_count")])
        .value("album_count")
        .await?;
    counts.insert(Genre::NO_GENRE_PUBLIC_ID.to_owned(), genreless.unwrap_or(0));

    Ok(counts)
}

/// The viewer's songs in `genre`.
pub async fn get_summary_for_genre(genre: &Genre, viewer: &Viewer) -> laravel::Result<GenreSummary> {
    let row: Totals = accessible_songs(viewer)
        .join("genre_song", col("songs.id").eq(col("genre_song.song_id")))
        .filter(col("genre_song.genre_id").eq(genre.id))
        .select(totals())
        .sole()
        .await?;

    Ok(GenreSummary {
        public_id: genre.public_id.clone(),
        name: genre.name.clone(),
        song_count: row.song_count,
        length: row.length,
    })
}

/// The viewer's songs without a genre.
pub async fn get_summary_for_no_genre(viewer: &Viewer) -> laravel::Result<GenreSummary> {
    let row: Totals = genreless_songs(viewer).select(totals()).sole().await?;

    Ok(GenreSummary {
        public_id: Genre::NO_GENRE_PUBLIC_ID.to_owned(),
        name: Genre::NO_GENRE_NAME.to_owned(),
        song_count: row.song_count,
        length: row.length,
    })
}

struct Totals {
    song_count: i64,
    length: f64,
}

impl FromRow for Totals {
    fn from_row(row: &AnyRow) -> laravel::Result<Self> {
        Ok(Self {
            song_count: row.try_get("song_count")?,
            length: number(row, "length")?,
        })
    }
}
