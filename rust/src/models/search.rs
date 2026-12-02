//! The models PHP makes searchable with Laravel Scout (`use Searchable`), on Laravel Rust's search:
//! Song, Album, Artist, Genre, Playlist, Podcast and RadioStation.
//!
//! koel searches with the `database` engine, whatever `SCOUT_DRIVER` says (see
//! [`config::search`](crate::config)). Each model marks the fields of PHP's
//! `toSearchableArray()`; Song and Album, whose artist only counts when it isn't Unknown or
//! Various Artists, build a document for that. The `database` engine matches the columns of those
//! fields with `LIKE '%terms%'`, so it finds every row whose field holds the terms, a superset of
//! TNTSearch's exact and whole-word matches (#226), but it reads columns, not documents. Where a
//! document's value differs from its column, [`SearchKeys::search_keys`] makes up the difference,
//! so callers search through it rather than `Model::search` directly.
//!
//! Laravel Rust syncs a searchable model after each `create!`, `update!` and `delete` (a no-op on
//! the `database` engine). Writes without model events, such as the scanner's and the podcast
//! episode sync's bulk inserts, call `laravel::search::sync` with their rows, as PHP's
//! `ScanIndexer` and `PodcastService` call `searchable()`.

use std::future::Future;

use laravel::db::{Builder, IntoCondition, col};
use laravel::search::{self, Searchable};

use super::{Album, Artist, Genre, Playlist, Podcast, RadioStation, Song, UlidKey, UuidKey};
use crate::helpers::json_encode;

/// The artists a song's or an album's search document leaves out.
const NON_STANDARD_ARTISTS: [&str; 2] = [Artist::UNKNOWN_NAME, Artist::VARIOUS_NAME];

/// A searchable model as koel's repositories search it.
pub trait SearchKeys: Searchable {
    /// The keys of up to `limit` rows whose search document matches `terms`, as PHP's
    /// `Model::search($terms)->take($limit)->keys()`.
    fn search_keys(terms: &str, limit: u64) -> impl Future<Output = laravel::Result<Vec<Self::Key>>> + Send;
}

macro_rules! search_keys {
    ($($model:ident),*) => {$(
        impl SearchKeys for $model {
            async fn search_keys(terms: &str, limit: u64) -> laravel::Result<Vec<Self::Key>> {
                $model::search(terms).limit(limit).keys().await
            }
        }
    )*};
}

search_keys!(Artist, Genre, Playlist, Podcast, RadioStation);

/// `Song::toSearchableArray()`'s text: the title (the file name when it's empty), the episode's
/// description when it has one, and the artist unless it's Unknown or Various Artists.
///
/// The `database` engine matches the `title`, `artist_name` and `episode_metadata` columns; the
/// last holds the description inside PHP's JSON.
#[derive(search::Document)]
pub struct SongDocument {
    #[search]
    pub title: String,
    #[search(text, filterable)]
    pub artist_name: Option<String>,
    #[search]
    pub episode_metadata: Option<String>,
}

impl From<&Song> for SongDocument {
    fn from(song: &Song) -> Self {
        Self {
            title: song.title(),
            artist_name: standard_artist(song.artist_name.as_deref()),
            episode_metadata: song
                .episode_metadata
                .description
                .clone()
                .filter(|text| !text.is_empty()),
        }
    }
}

impl SearchKeys for Song {
    /// The `database` engine also matches an Unknown or Various Artists song by its artist, a
    /// song with an empty title not by its file name, and an episode description with non-ASCII
    /// or `/` not at all (PHP's JSON escapes them). So the engine searches the songs whose artist
    /// counts, and a query adds the others that match by title or description, the untitled songs
    /// that match by path, and the descriptions that match escaped.
    async fn search_keys(terms: &str, limit: u64) -> laravel::Result<Vec<UuidKey>> {
        let terms = terms.trim();
        if terms.is_empty() {
            return Song::search(terms).limit(limit).keys().await;
        }

        let found = Song::search(terms)
            .filter(Song::artist_name.is_not_in(NON_STANDARD_ARTISTS))
            .limit(limit)
            .keys()
            .await?;

        let description = col("songs.episode_metadata");
        let escaped = json_escaped(terms);
        let mut rest = (Song::raw_title.contains(terms) | description.clone().contains(terms))
            & (Song::artist_name.is_null() | Song::artist_name.is_in(NON_STANDARD_ARTISTS))
            | Song::raw_title.eq("") & Song::path.contains(terms);
        if escaped != terms {
            rest |= description.contains(&escaped);
        }
        let rest = Song::query()
            .filter(rest.into_condition())
            .order_by(Song::id.desc())
            .limit(limit)
            .pluck(Song::id)
            .await?;

        Ok(merge(found, rest, limit))
    }
}

/// `Album::toSearchableArray()`'s text: the name, and the artist unless it's Unknown or Various
/// Artists.
#[derive(search::Document)]
pub struct AlbumDocument {
    #[search]
    pub name: String,
    #[search(text, filterable)]
    pub artist_name: Option<String>,
}

impl From<&Album> for AlbumDocument {
    fn from(album: &Album) -> Self {
        Self {
            name: album.name(),
            artist_name: standard_artist(album.artist_name.as_deref()),
        }
    }
}

impl SearchKeys for Album {
    /// As for songs, the engine searches the albums whose artist counts, and a query adds the
    /// others that match by name.
    async fn search_keys(terms: &str, limit: u64) -> laravel::Result<Vec<UlidKey>> {
        let terms = terms.trim();
        if terms.is_empty() {
            return Album::search(terms).limit(limit).keys().await;
        }

        let found = Album::search(terms)
            .filter(Album::artist_name.is_not_in(NON_STANDARD_ARTISTS))
            .limit(limit)
            .keys()
            .await?;
        let rest = Album::query()
            .filter(
                Album::raw_name.contains(terms)
                    & (Album::artist_name.is_null() | Album::artist_name.is_in(NON_STANDARD_ARTISTS)),
            )
            .order_by(Album::id.desc())
            .limit(limit)
            .pluck(Album::id)
            .await?;

        Ok(merge(found, rest, limit))
    }
}

fn standard_artist(name: Option<&str>) -> Option<String> {
    name.filter(|name| !name.is_empty() && !NON_STANDARD_ARTISTS.contains(name))
        .map(str::to_owned)
}

/// `terms` as PHP's `json_encode` writes them inside a JSON string.
fn json_escaped(terms: &str) -> String {
    let json = json_encode(&serde_json::Value::String(terms.to_owned()));
    json[1..json.len() - 1].to_owned()
}

/// The engine's keys, then the other keys, without repeats, up to `limit`.
fn merge<K: PartialEq>(mut found: Vec<K>, rest: Vec<K>, limit: u64) -> Vec<K> {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    for key in rest {
        if found.len() >= limit {
            break;
        }
        if !found.contains(&key) {
            found.push(key);
        }
    }
    found
}

impl Searchable for Song {}

impl Searchable for Album {}

/// PHP's `Artist::shouldBeSearchable()`: only standard artists, not Unknown (which an empty name
/// reads as) or Various Artists.
impl Searchable for Artist {
    fn indexed(query: Builder<Self>) -> Builder<Self> {
        query.filter(Artist::raw_name.is_not_in(["", Artist::UNKNOWN_NAME, Artist::VARIOUS_NAME]))
    }
}

impl Searchable for Genre {}

impl Searchable for Playlist {}

impl Searchable for Podcast {}

impl Searchable for RadioStation {}
