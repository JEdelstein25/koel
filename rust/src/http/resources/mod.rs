//! The library's API resources (app/Http/Resources): the JSON shapes of songs, episodes, albums,
//! artists, genres, folders, library statistics, excerpt search results and users, which most
//! other features return too.
//!
//! Each resource is a function from a row to a [`serde_json::Value`] whose keys are in PHP's order,
//! with PHP's conditional keys and value types. Send it with [`crate::helpers::json_encode`], which
//! writes it as Laravel's JSON responses do (`\/`, `\uXXXX`, whole floats as integers).
//!
//! What PHP reads from the request, `auth()` and the `License` facade, a resource takes as a
//! [`ResourceContext`]: the edition, and either the viewing user or the embed being rendered (the
//! `embeds.payload` route). Rows come with or without the viewer's columns: an
//! [`InUserContext`] row has them, and a bare model renders as a PHP model that didn't select them
//! (a `null` favorite, a 0 rating).
//!
//! Relations must be loaded as PHP's models eager-load them: [`load_song_relations`] for songs
//! (the analysis too in Plus) and [`load_album_relations`] for albums. A collection is an array of
//! its items.

mod album;
mod artist;
pub mod duplicate_upload;
pub mod embed;
mod library;
mod playlist;
mod podcast;
mod radio_station;
mod song;
mod theme;
mod user;

use std::sync::Arc;

use laravel::time::civil::DateTime;
use serde_json::{Map, Value, json};

pub use album::{album, load_album_relations};
pub use artist::artist;
pub use duplicate_upload::duplicate_upload;
pub use library::{excerpt_search, folder, genre, library_statistic};
pub use playlist::{embedded_playlist, playlist};
pub use podcast::podcast;
pub use radio_station::radio_station;
pub use song::{Collaboration, collaborative_song, load_song_relations, song, song_file};
pub use theme::theme;
pub use user::{user, user_prospect};

use crate::config::integrations::MusicBrainz;
use crate::enums::Edition;
use crate::models::{Album, Artist, Permission, Podcast, Song, User};
use crate::queries::InUserContext;
use crate::repositories::pagination::{CursorPage, Page};
use crate::services::queue_service::QueueStateView;

/// Who a resource renders for, which PHP reads from the request, `auth()` and the `License`
/// facade.
#[derive(Clone)]
pub struct ResourceContext {
    pub edition: Edition,
    pub viewing: Viewing,
    /// `MusicBrainzService::enabled()`, which shows `mbid`.
    pub musicbrainz_enabled: bool,
}

#[derive(Clone)]
pub enum Viewing {
    /// An API response for a signed-in user.
    User {
        id: i64,
        /// Whether the user may manage songs, which lets them edit any album and artist in the
        /// Community edition.
        manages_songs: bool,
    },
    /// The `embeds.payload` route, which leaves out the viewer's fields and adds each song's
    /// signed stream URL.
    Embed(EmbedPlayback),
}

/// The signed `embeds.stream` URL of a song in the embed being rendered, which PHP signs with
/// `URL::temporarySignedRoute` for a day.
#[derive(Clone)]
pub struct EmbedPlayback(pub Arc<dyn Fn(&Song) -> String + Send + Sync>);

impl ResourceContext {
    /// For an API response to `user`.
    pub async fn for_user(user: &User, edition: Edition) -> laravel::Result<Self> {
        Ok(Self {
            edition,
            viewing: Viewing::User {
                id: user.id,
                manages_songs: user.has_permission_to(Permission::ManageSongs).await?,
            },
            musicbrainz_enabled: musicbrainz_enabled(),
        })
    }

    /// For an embed payload, with `stream_url` signing each song's stream URL.
    pub fn embedding(edition: Edition, stream_url: impl Fn(&Song) -> String + Send + Sync + 'static) -> Self {
        Self {
            edition,
            viewing: Viewing::Embed(EmbedPlayback(Arc::new(stream_url))),
            musicbrainz_enabled: musicbrainz_enabled(),
        }
    }

    pub(crate) fn embedding_mode(&self) -> bool {
        matches!(self.viewing, Viewing::Embed(_))
    }

    /// The viewing user's id; `None` when embedding, where nothing reads it.
    pub(crate) fn user_id(&self) -> Option<i64> {
        match self.viewing {
            Viewing::User { id, .. } => Some(id),
            Viewing::Embed(_) => None,
        }
    }

    /// `AlbumPolicy::edit` and `ArtistPolicy::edit`: never an unknown or various album or artist;
    /// in the Community edition, any other for a user who manages songs; in Plus, the owner's.
    pub(crate) fn can_edit(&self, is_standard: bool, owner_id: Option<i64>) -> bool {
        let Viewing::User { id, manages_songs } = self.viewing else {
            return false;
        };
        if !is_standard {
            return false;
        }
        if manages_songs && self.edition.is_community() {
            return true;
        }

        owner_id == Some(id) && self.edition.is_plus()
    }
}

fn musicbrainz_enabled() -> bool {
    laravel::config().section::<MusicBrainz>().enabled
}

/// A row with or without the viewer's columns, which a resource reads from PHP's model
/// attributes.
pub trait Row<M> {
    fn model(&self) -> &M;
    /// `None` when the query didn't select it, which PHP renders as `null`.
    fn favorite(&self) -> Option<bool>;
    fn rating(&self) -> i64;
    fn play_count(&self) -> i64;
    fn hidden(&self) -> bool;
    /// An album's total length.
    fn length(&self) -> f64;
    /// An artist's stand-in album cover.
    fn album_cover(&self) -> Option<&str>;
}

impl<M> Row<M> for InUserContext<M> {
    fn model(&self) -> &M {
        &self.model
    }

    fn favorite(&self) -> Option<bool> {
        Some(self.favorite)
    }

    fn rating(&self) -> i64 {
        self.rating
    }

    fn play_count(&self) -> i64 {
        self.play_count
    }

    fn hidden(&self) -> bool {
        self.hidden
    }

    fn length(&self) -> f64 {
        self.length
    }

    fn album_cover(&self) -> Option<&str> {
        self.album_cover.as_deref()
    }
}

macro_rules! bare_row {
    ($($model:ty),*) => {$(
        impl Row<$model> for $model {
            fn model(&self) -> &$model {
                self
            }

            fn favorite(&self) -> Option<bool> {
                None
            }

            fn rating(&self) -> i64 {
                0
            }

            fn play_count(&self) -> i64 {
                0
            }

            fn hidden(&self) -> bool {
                false
            }

            fn length(&self) -> f64 {
                0.0
            }

            fn album_cover(&self) -> Option<&str> {
                None
            }
        }
    )*};
}

bare_row!(Song, Album, Artist, Podcast);

/// A JSON object built in key order, leaving out the keys PHP's `when` and `unless` drop.
#[derive(Default)]
pub(crate) struct Fields(Map<String, Value>);

impl Fields {
    pub(crate) fn put(&mut self, key: &str, value: impl Into<Value>) -> &mut Self {
        self.0.insert(key.to_owned(), value.into());
        self
    }

    /// `$this->when($condition, ...)`.
    pub(crate) fn put_when(&mut self, condition: bool, key: &str, value: impl FnOnce() -> Value) -> &mut Self {
        if condition {
            self.put(key, value());
        }
        self
    }

    pub(crate) fn into_value(self) -> Value {
        Value::Object(self.0)
    }
}

/// A resource collection of a cursor page, as Laravel's `PaginatedResourceResponse` sends it: the
/// rendered `data`, then `links` and `meta`. `path` is the request's URL without its query
/// (`Paginator::resolveCurrentPath()`); the page links add only the cursor, as `cursorPaginate`
/// keeps no other query parameters.
pub fn cursor_paginated<T>(page: &CursorPage<T>, data: Vec<Value>, path: &str) -> Value {
    let link = |cursor: Option<String>| cursor.map_or(Value::Null, |cursor| format!("{path}?cursor={cursor}").into());

    serde_json::json!({
        "data": data,
        "links": {
            "first": null,
            "last": null,
            "prev": link(page.prev_cursor()),
            "next": link(page.next_cursor()),
        },
        "meta": {
            "path": path,
            "per_page": page.per_page,
            "next_cursor": page.next_cursor(),
            "prev_cursor": page.prev_cursor(),
        },
    })
}

/// A cast of a model attribute that a cursor value may go through (Eloquent's `int`, `float` and
/// `boolean`).
#[derive(Clone, Copy, Debug)]
pub enum Cast {
    Int,
    Float,
    Bool,
}

/// The casts of `Song` that apply to its sort columns.
pub const SONG_CASTS: &[(&str, Cast)] = &[
    ("length", Cast::Float),
    ("track", Cast::Int),
    ("disc", Cast::Int),
    ("year", Cast::Int),
    ("file_size", Cast::Int),
    ("mtime", Cast::Int),
    ("is_public", Cast::Bool),
    ("favorite", Cast::Bool),
    ("hidden", Cast::Bool),
];

/// The casts of `Album` and `Artist` that apply to their sort columns.
pub const ALBUM_CASTS: &[(&str, Cast)] = &[("favorite", Cast::Bool)];
pub const ARTIST_CASTS: &[(&str, Cast)] = ALBUM_CASTS;

/// A resource collection of a paginator, as Laravel's `PaginatedResourceResponse` renders it:
/// the items under `data`, then `links` and `meta`. `path` is the request's URL without its query
/// (`Paginator::resolveCurrentPath`); the links carry only the page or cursor, not the request's
/// other parameters.
///
/// The collection swaps the paginator's models for resources before it builds the cursors, so
/// `StoredValueCursorPaginator` no longer sees models and Laravel reads each value through the
/// model's `casts` (`$item[$name] ?? $item[Str::afterLast($name, '.')]`): MySQL's YEAR column,
/// stored as text, goes out as a number and a favorite as a boolean.
pub fn paginated(page: Page<Value>, path: &str, casts: &[(&str, Cast)]) -> Value {
    let link = |name: &str, value: &str| format!("{path}?{name}={value}");
    let page = page.cast_cursors(|name, value| {
        let attribute = name.rsplit('.').next().unwrap_or(name);
        match casts.iter().find(|(cast, _)| *cast == attribute) {
            Some((_, cast)) if !value.is_null() => cast_value(*cast, &value),
            _ => value,
        }
    });

    match page {
        Page::Offset(page) => {
            let (from, to) = (page.from(), page.to());
            let current = page.current_page;
            json!({
                "data": page.items,
                "links": {
                    "first": link("page", "1"),
                    "last": null,
                    "prev": (current > 1).then(|| link("page", &(current - 1).to_string())),
                    "next": page.has_more.then(|| link("page", &(current + 1).to_string())),
                },
                "meta": {
                    "current_page": current,
                    "current_page_url": link("page", &current.to_string()),
                    "from": from,
                    "path": path,
                    "per_page": page.per_page,
                    "to": to,
                },
            })
        }
        Page::Cursor(mut page) => {
            let data = std::mem::take(&mut page.items);
            cursor_paginated(&page, data, path)
        }
    }
}

/// PHP's `(int)`, `(float)` and `(bool)` of a value PDO read.
fn cast_value(cast: Cast, value: &Value) -> Value {
    match cast {
        Cast::Int => Value::from(crate::helpers::php::int(value)),
        Cast::Float => match value {
            Value::String(text) => Value::from(text.trim().parse::<f64>().unwrap_or_default()),
            value => Value::from(value.as_f64().unwrap_or_default()),
        },
        Cast::Bool => Value::from(crate::helpers::php::truthy_value(value)),
    }
}

/// `QueueStateResource`: the user's saved queue as the Vue app restores it.
pub fn queue_state(state: &QueueStateView, context: &ResourceContext) -> Value {
    json!({
        "type": "queue-states",
        "songs": state.songs.iter().map(|row| song(row, context)).collect::<Vec<_>>(),
        "current_song": state.current_song.as_ref().map(|row| song(row, context)),
        "playback_position": state.playback_position,
    })
}

/// A date as Laravel serializes it to JSON: ISO 8601 in UTC with microseconds, such as
/// `2026-01-02T03:04:05.000000Z`.
pub fn serialize_date(time: Option<DateTime>) -> Value {
    time.map_or(Value::Null, |time| {
        Value::from(format!(
            "{}.{:06}Z",
            time.strftime("%Y-%m-%dT%H:%M:%S"),
            time.subsec_nanosecond() / 1000
        ))
    })
}

/// `image_storage_url($file)` as JSON.
pub(crate) fn image_url(file_name: Option<&str>) -> Value {
    crate::helpers::image_storage_url(file_name).into()
}

/// PHP's `$a ?: $b` on optional strings.
pub(crate) fn or_else<'a>(value: Option<&'a str>, fallback: Option<&'a str>) -> Option<&'a str> {
    value.filter(|value| crate::helpers::php::truthy(value)).or(fallback)
}
