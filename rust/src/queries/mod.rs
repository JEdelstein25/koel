//! The query builders of app/Builders: which rows a user may see, the user's favorites, ratings
//! and plays alongside each row, and sorting by the columns the API accepts.
//!
//! Every query that depends on who asks takes a [`Viewer`]: the user and the [`Edition`] koel runs
//! as, both passed explicitly. PHP reads them from `auth()->user()` and the `License` facade, which
//! the Subsonic API's handlers must not rely on (the finding on #9).
//!
//! The scopes that only filter or join take any query, a model query such as `Song::query()` or a
//! table query such as [`songs::table`], and return it. The ones that add columns, such as
//! [`songs::with_user_context`], take a table query, whose rows read into [`InUserContext`].

use std::collections::HashSet;

use laravel::db::sqlx::AssertSqlSafe;
use laravel::db::{self, AnyRow, Builder, FromRow, col};
use laravel::numeric::Decimal;
use laravel::time::civil::DateTime;

use crate::enums::Edition;
use crate::models::User;

pub mod albums;
pub mod artists;
pub mod podcasts;
pub mod radio_stations;
pub mod smart_playlists;
pub mod songs;
pub mod users;

/// `MacroProvider::WHERE_IN_CHUNK_SIZE`.
pub const WHERE_IN_CHUNK_SIZE: usize = 500;

/// Who a query runs for: the user and the edition, which PHP's builders read from their scoped
/// user and the `License` facade.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Viewer {
    pub user_id: i64,
    pub organization_id: String,
    /// `User::shouldIncludePublicMedia()`: guests always, others by their preference.
    pub includes_public_media: bool,
    pub edition: Edition,
}

impl Viewer {
    pub async fn new(user: &User, edition: Edition) -> laravel::Result<Self> {
        Ok(Self {
            user_id: user.id,
            organization_id: user.organization_id.clone(),
            includes_public_media: user.should_include_public_media().await?,
            edition,
        })
    }
}

/// A sort direction, `asc` or `desc` in any case, as the builders' `Assert::oneOf` accepts.
pub(crate) fn descending(direction: &str) -> laravel::Result<bool> {
    match direction.to_lowercase().as_str() {
        "asc" => Ok(false),
        "desc" => Ok(true),
        _ => Err(invalid_sort(direction)),
    }
}

pub(crate) fn invalid_sort(value: &str) -> laravel::Error {
    laravel::Error::msg(format!("`{value}` is not a valid sort column or direction"))
}

/// `column` normalized through `map`, when it's then one of `valid`.
pub(crate) fn sort_column(
    map: &[(&str, &'static str)],
    valid: &[&'static str],
    column: &str,
) -> laravel::Result<&'static str> {
    let normalized = map
        .iter()
        .find(|(from, _)| *from == column)
        .map_or(column, |(_, to)| to);

    valid
        .iter()
        .find(|valid| **valid == normalized)
        .copied()
        .ok_or_else(|| invalid_sort(column))
}

pub(crate) fn order(column: &str, descending: bool) -> db::Order {
    if descending {
        col(column).desc()
    } else {
        col(column).asc()
    }
}

/// The distinct values in their first order, in chunks of [`WHERE_IN_CHUNK_SIZE`].
fn chunks<V: AsRef<str>>(values: &[V]) -> Vec<Vec<String>> {
    let mut seen = HashSet::new();
    let unique: Vec<String> = values
        .iter()
        .map(|value| value.as_ref().to_owned())
        .filter(|value| seen.insert(value.clone()))
        .collect();

    unique.chunks(WHERE_IN_CHUNK_SIZE).map(<[String]>::to_vec).collect()
}

/// One copy of `query` per chunk of the distinct `values`, each limited to `column` in its chunk:
/// `getWhereInChunks` and `countWhereInChunks`, which keep the `in` lists short.
pub fn where_in_chunks<M, V: AsRef<str>>(query: &Builder<M>, column: &str, values: &[V]) -> Vec<Builder<M>> {
    chunks(values)
        .into_iter()
        .map(|chunk| query.clone().filter(col(column).is_in(chunk)))
        .collect()
}

/// The rows of `query` whose `column` is one of `values`, a chunk at a time.
pub async fn get_where_in_chunks<T: FromRow, V: AsRef<str>>(
    query: &Builder,
    column: &str,
    values: &[V],
) -> laravel::Result<Vec<T>> {
    let mut rows = Vec::new();
    for chunk in where_in_chunks(query, column, values) {
        rows.extend(chunk.get::<T>().await?);
    }

    Ok(rows)
}

/// How many rows of `query` have a `column` among `values`, a chunk at a time.
pub async fn count_where_in_chunks<M, V: AsRef<str>>(
    query: &Builder<M>,
    column: &str,
    values: &[V],
) -> laravel::Result<u64> {
    let mut count = 0;
    for chunk in where_in_chunks(query, column, values) {
        count += chunk.count().await?;
    }

    Ok(count)
}

/// `FavoriteableBuilder::withFavoriteStatus`: joins the viewer's favorite of each row, whose key
/// is `key`, and selects `favorite` and `favorited_at`. With `favorites_only`, only the rows the
/// viewer favorited.
pub(crate) fn with_favorite_status(
    query: Builder,
    key: &str,
    morph: &str,
    viewer: &Viewer,
    favorites_only: bool,
) -> Builder {
    let on = col("favorites.favoriteable_id").eq(col(key))
        & col("favorites.favoriteable_type").eq(morph)
        & col("favorites.user_id").eq(viewer.user_id);
    let query = if favorites_only {
        query.join("favorites", on)
    } else {
        query.left_join("favorites", on)
    };

    query
        .add_select([db::raw!("(CASE WHEN favorites.created_at IS NULL THEN false ELSE true END)").alias("favorite")])
        .add_select(["favorites.created_at as favorited_at"])
}

/// `FavoriteableBuilder::withRatingSubquery`: the viewer's rating of each row as `rating`.
pub(crate) fn with_rating_subquery(query: Builder, key: &str, morph: &str, viewer: &Viewer) -> Builder {
    query.add_select([db::table("ratings")
        .select([db::raw!("COALESCE(MAX(rating), 0)")])
        .filter(col("rateable_type").eq(morph))
        .filter(col("user_id").eq(viewer.user_id))
        .filter(col("rateable_id").eq(col(key)))
        .alias("rating")])
}

/// `FavoriteableBuilder::withRatingJoin`: joins the viewer's rating as `<morph>_ratings` and
/// selects it as `rating`. PHP also groups by it when the query is grouped; no query here is.
pub(crate) fn with_rating_join(query: Builder, table: &str, morph: &str, viewer: &Viewer) -> Builder {
    let alias = format!("{morph}_ratings");

    query
        .left_join(
            format!("ratings as {alias}"),
            col(format!("{alias}.rateable_id")).eq(col(format!("{table}.id")))
                & col(format!("{alias}.rateable_type")).eq(morph)
                & col(format!("{alias}.user_id")).eq(viewer.user_id),
        )
        .add_select([db::raw!(AssertSqlSafe(format!("COALESCE({alias}.rating, 0)"))).alias("rating")])
}

/// A model with the columns a `with_user_context` query adds for the viewer. A column the query
/// didn't select keeps its default.
#[derive(Clone, Debug)]
pub struct InUserContext<M> {
    pub model: M,
    /// Whether the viewer favorited it, and when.
    pub favorite: bool,
    pub favorited_at: Option<DateTime>,
    /// The viewer's rating, 0 when unrated.
    pub rating: i64,
    /// The viewer's plays, of the song or of the album's or artist's songs.
    pub play_count: i64,
    pub last_played_at: Option<DateTime>,
    /// Whether the viewer hid the song (Plus).
    pub hidden: bool,
    /// An album's total length in seconds.
    pub length: f64,
    /// For an artist without an image, the cover of an album to show instead.
    pub album_cover: Option<String>,
    pub has_album_cover: bool,
    /// An artist's albums, including those they appear on.
    pub albums_count: i64,
}

impl<M> InUserContext<M> {
    /// The model, and the rest without it.
    pub fn take_model(self) -> (M, InUserContext<()>) {
        let rest = InUserContext {
            model: (),
            favorite: self.favorite,
            favorited_at: self.favorited_at,
            rating: self.rating,
            play_count: self.play_count,
            last_played_at: self.last_played_at,
            hidden: self.hidden,
            length: self.length,
            album_cover: self.album_cover,
            has_album_cover: self.has_album_cover,
            albums_count: self.albums_count,
        };

        (self.model, rest)
    }
}

impl InUserContext<()> {
    pub fn with_model<M>(self, model: M) -> InUserContext<M> {
        InUserContext {
            model,
            favorite: self.favorite,
            favorited_at: self.favorited_at,
            rating: self.rating,
            play_count: self.play_count,
            last_played_at: self.last_played_at,
            hidden: self.hidden,
            length: self.length,
            album_cover: self.album_cover,
            has_album_cover: self.has_album_cover,
            albums_count: self.albums_count,
        }
    }
}

impl<M> std::ops::Deref for InUserContext<M> {
    type Target = M;

    fn deref(&self) -> &M {
        &self.model
    }
}

impl<M: FromRow> FromRow for InUserContext<M> {
    fn from_row(row: &AnyRow) -> laravel::Result<Self> {
        let names = row.column_names();
        let has = |name: &str| names.contains(&name);
        let flag = |name: &str| -> laravel::Result<bool> {
            if !has(name) {
                return Ok(false);
            }
            // CASE and COUNT give an integer on MySQL and SQLite, and CASE a boolean on PostgreSQL.
            Ok(match row.try_get::<Option<i64>>(name) {
                Ok(value) => value.is_some_and(|value| value != 0),
                Err(_) => row.try_get::<Option<bool>>(name)?.unwrap_or(false),
            })
        };
        let optional =
            |name: &str| -> laravel::Result<Option<i64>> { if has(name) { row.try_get(name) } else { Ok(None) } };

        Ok(Self {
            model: M::from_row(row)?,
            favorite: flag("favorite")?,
            favorited_at: if has("favorited_at") {
                row.try_get("favorited_at")?
            } else {
                None
            },
            rating: optional("rating")?.unwrap_or(0),
            play_count: optional("play_count")?.unwrap_or(0),
            last_played_at: if has("last_played_at") {
                row.try_get("last_played_at")?
            } else {
                None
            },
            hidden: flag("hidden")?,
            length: if has("length") { number(row, "length")? } else { 0.0 },
            album_cover: if has("album_cover") {
                row.try_get("album_cover")?
            } else {
                None
            },
            has_album_cover: flag("has_album_cover")?,
            albums_count: optional("albums_count")?.unwrap_or(0),
        })
    }
}

/// A sum of a float column, which PostgreSQL and MySQL may return as a decimal.
pub(crate) fn number(row: &AnyRow, name: &str) -> laravel::Result<f64> {
    if let Ok(value) = row.try_get::<Option<f64>>(name) {
        return Ok(value.unwrap_or(0.0));
    }

    Ok(row
        .try_get::<Option<Decimal>>(name)?
        .and_then(|value| value.to_string().parse().ok())
        .unwrap_or(0.0))
}
