//! `PlayRepository`: a user's listening statistics, from their `plays`.

use indexmap::IndexMap;
use laravel::db::sqlx::AssertSqlSafe;
use laravel::db::{self, AnyRow, Builder, Driver, FromRow, col};
use laravel::time::civil::DateTime;

use crate::queries::number;

const TOP_LIMIT: u64 = 10;
const TOP_LIST_LIMIT: u64 = 12;

/// `ListeningSummary`.
#[derive(Clone, Debug, PartialEq)]
pub struct ListeningSummary {
    pub plays: i64,
    /// In seconds.
    pub listening_time: f64,
    pub song_count: i64,
    pub artist_count: i64,
}

/// A genre the user listened to, and for how long in seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct GenreListening {
    pub id: String,
    pub name: String,
    pub listening_time: f64,
}

/// The plays in one hour, and how long they lasted in seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct HourlyListening {
    pub plays: i64,
    pub listening_time: f64,
}

fn query_for_user(user_id: i64, since: Option<DateTime>, until: Option<DateTime>) -> Builder {
    db::table("plays")
        .filter(col("plays.user_id").eq(user_id))
        .filter(since.map(|since| col("plays.played_at").ge(since)))
        .filter(until.map(|until| col("plays.played_at").lt(until)))
}

fn with_songs(query: Builder) -> Builder {
    query.join("songs", col("songs.id").eq(col("plays.song_id")))
}

/// The hour of `column` as `Y-m-d H:00:00`.
fn utc_hour_expression(column: &str) -> laravel::Result<String> {
    Ok(match db::default_connection()?.driver() {
        Driver::Postgres => format!("to_char(date_trunc('hour', {column}), 'YYYY-MM-DD HH24:00:00')"),
        Driver::Sqlite => format!("strftime('%Y-%m-%d %H:00:00', {column})"),
        _ => format!("DATE_FORMAT({column}, '%Y-%m-%d %H:00:00')"),
    })
}

/// `Y-m-d H:i:s` in UTC as an ISO 8601 string ending in `Z`, as Carbon's `toIso8601ZuluString`.
fn zulu(hour: &str) -> String {
    format!("{}Z", hour.replacen(' ', "T", 1))
}

pub async fn get_summary(
    user_id: i64,
    since: Option<DateTime>,
    until: Option<DateTime>,
) -> laravel::Result<ListeningSummary> {
    with_songs(query_for_user(user_id, since, until))
        .select([
            db::raw!("COUNT(*)").alias("play_count"),
            db::raw!("COALESCE(SUM(songs.length), 0)").alias("listening_time"),
            db::raw!("COUNT(DISTINCT plays.song_id)").alias("song_count"),
            db::raw!("COUNT(DISTINCT songs.artist_id)").alias("artist_count"),
        ])
        .sole()
        .await
}

impl FromRow for ListeningSummary {
    fn from_row(row: &AnyRow) -> laravel::Result<Self> {
        Ok(Self {
            plays: row.try_get("play_count")?,
            listening_time: number(row, "listening_time")?,
            song_count: row.try_get("song_count")?,
            artist_count: row.try_get("artist_count")?,
        })
    }
}

/// The user's most played songs and their plays, most played first.
pub async fn get_top_song_ids(user_id: i64, since: Option<DateTime>) -> laravel::Result<IndexMap<String, i64>> {
    Ok(query_for_user(user_id, since, None)
        .group_by(["plays.song_id"])
        .select(["plays.song_id as ranked_id"])
        .add_select([db::raw!("COUNT(*)").alias("play_count")])
        .order_by(col("play_count").desc())
        .limit(TOP_LIST_LIMIT)
        .get::<(String, i64)>()
        .await?
        .into_iter()
        .collect())
}

/// The artists the user listened to longest, and for how long in seconds, longest first.
pub async fn get_top_artist_ids(user_id: i64, since: Option<DateTime>) -> laravel::Result<IndexMap<String, f64>> {
    ids_by_listening_time(user_id, since, "songs.artist_id").await
}

/// The albums the user listened to longest, and for how long in seconds, longest first.
pub async fn get_top_album_ids(user_id: i64, since: Option<DateTime>) -> laravel::Result<IndexMap<String, f64>> {
    ids_by_listening_time(user_id, since, "songs.album_id").await
}

struct Ranked {
    id: String,
    listening_time: f64,
}

impl FromRow for Ranked {
    fn from_row(row: &AnyRow) -> laravel::Result<Self> {
        Ok(Self {
            id: row.try_get("ranked_id")?,
            listening_time: number(row, "listening_time")?,
        })
    }
}

async fn ids_by_listening_time(
    user_id: i64,
    since: Option<DateTime>,
    column: &str,
) -> laravel::Result<IndexMap<String, f64>> {
    Ok(with_songs(query_for_user(user_id, since, None))
        .group_by([column])
        .select([format!("{column} as ranked_id")])
        .add_select([db::raw!("SUM(songs.length)").alias("listening_time")])
        .order_by(col("listening_time").desc())
        .limit(TOP_LIMIT)
        .get::<Ranked>()
        .await?
        .into_iter()
        .map(|ranked| (ranked.id, ranked.listening_time))
        .collect())
}

/// For each of `artist_ids`, the cover of the artist's album the user listened to longest.
pub async fn get_most_listened_album_covers(
    user_id: i64,
    since: Option<DateTime>,
    artist_ids: &[impl AsRef<str>],
) -> laravel::Result<IndexMap<String, String>> {
    let artist_ids: Vec<&str> = artist_ids.iter().map(AsRef::as_ref).collect();
    let rows: Vec<(String, String)> = with_songs(query_for_user(user_id, since, None))
        .join("albums", col("albums.id").eq(col("songs.album_id")))
        .filter(col("songs.artist_id").is_in(artist_ids))
        .filter(col("albums.cover").ne(""))
        .group_by(["songs.artist_id", "albums.id", "albums.cover"])
        .select(["songs.artist_id", "albums.cover"])
        .order_by(db::raw!("SUM(songs.length)").desc())
        .get()
        .await?;

    let mut covers = IndexMap::new();
    for (artist_id, cover) in rows {
        covers.entry(artist_id).or_insert(cover);
    }

    Ok(covers)
}

/// The genres the user listened to longest, longest first.
pub async fn get_top_genres(user_id: i64, since: Option<DateTime>) -> laravel::Result<Vec<GenreListening>> {
    let play_counts_per_song = query_for_user(user_id, since, None)
        .group_by(["plays.song_id"])
        .select(["plays.song_id"])
        .add_select([db::raw!("COUNT(*)").alias("play_count")]);

    db::table(db::sub(play_counts_per_song, "song_plays"))
        .join("songs", col("songs.id").eq(col("song_plays.song_id")))
        .join("genre_song", col("genre_song.song_id").eq(col("song_plays.song_id")))
        .join("genres", col("genres.id").eq(col("genre_song.genre_id")))
        .group_by(["genres.public_id", "genres.name"])
        .select(["genres.public_id", "genres.name"])
        .add_select([db::raw!("SUM(songs.length * song_plays.play_count)").alias("listening_time")])
        .order_by(col("listening_time").desc())
        .limit(TOP_LIST_LIMIT)
        .get()
        .await
}

impl FromRow for GenreListening {
    fn from_row(row: &AnyRow) -> laravel::Result<Self> {
        Ok(Self {
            id: row.try_get("public_id")?,
            name: row.try_get("name")?,
            listening_time: number(row, "listening_time")?,
        })
    }
}

/// The user's plays per UTC hour, keyed by the hour as an ISO 8601 string, earliest first.
pub async fn get_hourly_listening(
    user_id: i64,
    since: Option<DateTime>,
) -> laravel::Result<IndexMap<String, HourlyListening>> {
    let hour = utc_hour_expression("plays.played_at")?;

    Ok(with_songs(query_for_user(user_id, since, None))
        .select([
            db::raw!(AssertSqlSafe(hour)).alias("played_hour"),
            db::raw!("COUNT(*)").alias("play_count"),
            db::raw!("COALESCE(SUM(songs.length), 0)").alias("listening_time"),
        ])
        .group_by(["played_hour"])
        .order_by("played_hour")
        .get::<Hour>()
        .await?
        .into_iter()
        .map(|hour| {
            (
                zulu(&hour.played_hour),
                HourlyListening {
                    plays: hour.play_count,
                    listening_time: hour.listening_time,
                },
            )
        })
        .collect())
}

struct Hour {
    played_hour: String,
    play_count: i64,
    listening_time: f64,
}

impl FromRow for Hour {
    fn from_row(row: &AnyRow) -> laravel::Result<Self> {
        Ok(Self {
            played_hour: row.try_get("played_hour")?,
            play_count: row.try_get("play_count")?,
            listening_time: number(row, "listening_time")?,
        })
    }
}

/// The UTC hours the user played anything in, as ISO 8601 strings.
pub async fn get_played_hours(user_id: i64) -> laravel::Result<Vec<String>> {
    let hour = utc_hour_expression("plays.played_at")?;
    let hours: Vec<String> = query_for_user(user_id, None, None)
        .select([db::raw!(AssertSqlSafe(hour)).alias("played_hour")])
        .distinct()
        .pluck("played_hour")
        .await?;

    Ok(hours.iter().map(|hour| zulu(hour)).collect())
}

pub async fn count_songs_first_played_since(user_id: i64, since: DateTime) -> laravel::Result<u64> {
    count_first_played_since(user_id, since, "songs.id").await
}

pub async fn count_artists_first_played_since(user_id: i64, since: DateTime) -> laravel::Result<u64> {
    count_first_played_since(user_id, since, "songs.artist_id").await
}

async fn count_first_played_since(user_id: i64, since: DateTime, column: &str) -> laravel::Result<u64> {
    let first_plays = with_songs(db::table("plays"))
        .filter(col("plays.user_id").eq(user_id))
        .group_by([column])
        .select([column])
        .having(col("plays.played_at").min().ge(since));

    db::table(db::sub(first_plays, "first_plays")).count().await
}
