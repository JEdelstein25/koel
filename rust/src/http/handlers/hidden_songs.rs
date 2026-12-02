//! `FetchHiddenSongsController`, `HideSongsController` and `UnhideSongsController` (all
//! `#[RequiresPlus]`): the songs a user hid from their library.
//!
//! Hiding and unhiding validate `ChangeSongsHiddenStatusRequest` (422), load the songs regardless
//! of access and authorize `access` on each (403), then answer 204.

use laravel::db::{self, Driver, col};
use laravel::http::{NoContent, Request, Response};
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde_json::Value;

use crate::helpers::php;
use crate::http::resources;
use crate::models::{Song, User};
use crate::policies::SongPolicy;
use crate::repositories::songs;
use crate::services::hidden_song_service;

/// `GET api/songs/hidden`: `SongResource::collection` of the songs the user hid, most recently
/// hidden first.
pub async fn index(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let (viewer, context) = super::viewing(&user).await?;
    let rows = songs::get_hidden(&viewer).await?;

    Ok(crate::http::php_json(&Value::Array(
        rows.iter().map(|row| resources::song(row, &context)).collect(),
    )))
}

/// `POST api/songs/hide {songs}`.
pub async fn hide(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let songs = accessible_songs(&user, &request).await?;
    hidden_song_service::hide_songs(&songs, &user).await?;

    Ok(NoContent.into_response())
}

/// `POST api/songs/unhide {songs}`.
pub async fn unhide(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let songs = accessible_songs(&user, &request).await?;
    hidden_song_service::unhide_songs(&songs, &user).await?;

    Ok(NoContent.into_response())
}

/// `ChangeSongsHiddenStatusRequest`, whose rules [`song_ids`] checks the way PHP does.
#[laravel::input]
#[validate(authenticated)]
pub struct ChangeSongsHiddenStatus {
    songs: Option<Value>,
}

/// The requested songs once validated, each authorized with `SongPolicy::access`. They load
/// with the ids bound as PHP binds them (see [`binding`]), as `findMany` does.
async fn accessible_songs(user: &User, request: &Request) -> laravel::Result<Vec<Song>> {
    let ids = song_ids(request).await?;
    let songs = songs::get_many_regardless_of_access(ids).await?;
    for song in &songs {
        user.authorize(SongPolicy::access, song).await?;
    }

    Ok(songs)
}

/// `songs: [required, array, exists:songs,id]`, answering with the ids to bind. `exists` checks
/// each item of a list (or each value of a JSON object, which PHP decodes to an array).
pub(crate) async fn song_ids(request: &Request) -> laravel::Result<Vec<db::Value<'static>>> {
    let input: ChangeSongsHiddenStatus = request.validate().await?;
    let mut errors = InvalidInput::new();

    match validate_song_ids(input.songs, db::table("songs"), &mut errors).await? {
        Some(ids) => Ok(ids),
        None => Err(errors.into()),
    }
}

/// `songs: [required, array, exists]` against `query`'s `id`: the ids to bind, or `None` with the
/// field's error added to `errors`.
pub(crate) async fn validate_song_ids(
    songs: Option<Value>,
    query: db::Builder,
    errors: &mut InvalidInput,
) -> laravel::Result<Option<Vec<db::Value<'static>>>> {
    let Some(value) = required(songs) else {
        errors.add("songs", "The songs field is required.");
        return Ok(None);
    };

    // `exists` runs only while the field has no error (`hasNotFailedPreviousRuleIfPresenceRule`).
    let items: Vec<Value> = match value {
        Value::Array(items) => items,
        Value::Object(fields) => fields.into_iter().map(|(_, item)| item).collect(),
        _ => {
            errors.add("songs", "The songs must be an array.");
            return Ok(None);
        }
    };

    let items: Vec<&Value> = items.iter().collect();
    let ids = exists(&items, query, "id").await?;
    if ids.is_none() {
        errors.add("songs", "The selected songs is invalid.");
    }

    Ok(ids)
}

/// The value when it passes `required`: not null, blank text or an empty array.
pub(crate) fn required(value: Option<Value>) -> Option<Value> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.trim().is_empty() => None,
        Some(Value::Array(items)) if items.is_empty() => None,
        Some(Value::Object(fields)) if fields.is_empty() => None,
        Some(value) => Some(value),
    }
}

/// Laravel's `exists` of an array value (the items of a list, or the values of an object): the
/// ids `whereIn` binds when every distinct item is found in `column` of `query`, `None` when one
/// isn't.
///
/// `validateExists` expects as many distinct ids as `array_unique` leaves, which compares the
/// items as text: a list item fails that (a 500), except in a list of one, which `array_unique`
/// returns as it is. `whereIn` then accepts a list item only if it holds exactly one value, and
/// binds every value inside it.
pub(crate) async fn exists(
    items: &[&Value],
    query: db::Builder,
    column: &str,
) -> laravel::Result<Option<Vec<db::Value<'static>>>> {
    let (expected, ids) = where_in_bindings(items)?;
    let found = if ids.is_empty() {
        0
    } else {
        query
            .filter(col(column).is_in(ids.clone()))
            .distinct()
            .pluck::<String>(column)
            .await?
            .len()
    };

    Ok((found >= expected).then_some(ids))
}

/// How many distinct ids `array_unique` leaves of an array value's items, and what `whereIn`
/// binds for them (see [`exists`]), or PHP's 500 for a list item it can't take.
pub(crate) fn where_in_bindings(items: &[&Value]) -> laravel::Result<(usize, Vec<db::Value<'static>>)> {
    let (expected, ids) = match items {
        [only] => {
            if let Some(inner) = children(only)
                && inner.len() != 1
            {
                return Err(laravel::Error::msg(
                    "Nested arrays may not be passed to whereIn method.",
                ));
            }
            (1, flatten(only))
        }
        many => {
            if many.iter().any(|item| children(item).is_some()) {
                return Err(laravel::Error::msg("Array to string conversion"));
            }
            let mut unique: Vec<String> = many.iter().map(|item| php_text(item)).collect();
            unique.sort();
            unique.dedup();
            (unique.len(), many.to_vec())
        }
    };

    Ok((expected, bindings(&ids)?))
}

/// The values bound as Laravel binds them on the default connection (see [`binding`]).
pub(crate) fn bindings(values: &[&Value]) -> laravel::Result<Vec<db::Value<'static>>> {
    let driver = db::default_connection()?.driver();
    Ok(values.iter().filter_map(|value| binding(value, driver)).collect())
}

/// The items of a list or the values of an object.
pub(crate) fn children(value: &Value) -> Option<Vec<&Value>> {
    match value {
        Value::Array(items) => Some(items.iter().collect()),
        Value::Object(fields) => Some(fields.values().collect()),
        _ => None,
    }
}

/// `Arr::flatten`: every scalar in the value.
pub(crate) fn flatten(value: &Value) -> Vec<&Value> {
    match children(value) {
        Some(items) => items.into_iter().flat_map(flatten).collect(),
        None => vec![value],
    }
}

/// A scalar as PHP's `(string)` makes it.
pub(crate) fn php_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => match number.as_i64() {
            Some(integer) => integer.to_string(),
            None => php::float_to_string(number.as_f64().unwrap_or_default()),
        },
        Value::Bool(true) => "1".to_owned(),
        _ => String::new(),
    }
}

/// A value bound as Laravel binds it: an integer or a boolean as an integer, which MySQL and
/// MariaDB compare with an id as numbers (`1` matches an id starting `01a`), anything else as
/// text. PostgreSQL types every binding from the column, so it gets the text. A null matches
/// nothing.
pub(crate) fn binding(value: &Value, driver: Driver) -> Option<db::Value<'static>> {
    let integer = match value {
        Value::Null => return None,
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => number.as_i64(),
        _ => None,
    };

    Some(match integer {
        Some(integer) if driver != Driver::Postgres => db::Value::BigInteger(Some(integer)),
        Some(integer) => db::Value::Text(Some(integer.to_string().into())),
        None => db::Value::Text(Some(php_text(value).into())),
    })
}
