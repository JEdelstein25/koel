//! `DownloadSongController`: `GET download/songs?songs[]={id}`, behind `audio.auth`. PHP registers
//! the route only when `ALLOW_DOWNLOAD` is on, and so does `app::routes::web`.

use laravel::db::{self, col};
use laravel::http::{Redirect, Request, Response};
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde_json::{Map, Value};

use super::hidden_songs::{children, php_text, where_in_bindings};
use crate::http::errors::{self, expects_json};
use crate::http::trim_input;
use crate::models::{Song, User, UuidKey};
use crate::policies::SongPolicy;
use crate::services::download_service;

pub async fn show(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    // `DownloadSongRequest`: `songs` is `required|array|size:1`.
    let element = match validate(query_value(&request, "songs")) {
        Ok(element) => element,
        Err(errors) if expects_json(&request) => return Err(errors.into()),
        // A browser goes back where it came from, with the errors in a session it doesn't have.
        Err(_) => return Ok(Response::new(Redirect::to(super::itunes::previous_url(&request)))),
    };
    // `$request->songs[0]`: an array of one item under another key has no item 0.
    let Some(id) = element else {
        return Err(laravel::Error::msg("Undefined array key 0"));
    };

    // `Song::query()->findOrFail($request->songs[0])`, not scoped to the user.
    let song = match id {
        Value::Null => return errors::model_not_found(&request, "Song", ""),
        Value::String(id) => match Song::find(UuidKey::new(id.clone())).await? {
            Some(song) => song,
            None => return errors::model_not_found(&request, "Song", &id),
        },
        list => return find_many(&user, &request, &list).await,
    };
    user.authorize(SongPolicy::download, &song).await?;

    match download_service::get_downloadable(&song).await? {
        Some(downloadable) => downloadable.to_response(&request).await,
        None => errors::abort(&request, 404),
    }
}

/// The rules of `DownloadSongRequest`, in Laravel's order and wording: `required` stops the
/// others, then `array` and `size:1`, which sizes text by its characters but words its message for
/// an array. `Ok` holds item `0` of
/// the array, `None` when it has none.
fn validate(songs: Option<Value>) -> Result<Option<Value>, InvalidInput> {
    let mut errors = InvalidInput::new();
    match songs {
        None | Some(Value::Null) => {
            errors.add("songs", "The songs field is required.");
        }
        Some(Value::Array(items)) if items.len() == 1 => return Ok(items.into_iter().next()),
        Some(Value::Object(mut fields)) if fields.len() == 1 => return Ok(fields.remove("0")),
        Some(Value::Array(_) | Value::Object(_)) => {
            errors.add("songs", "The songs must contain 1 items.");
        }
        // The message's type comes from the rules (`array`), the size from the text's characters.
        Some(other) => {
            errors.add("songs", "The songs must be an array.");
            if php_text(&other).chars().count() != 1 {
                errors.add("songs", "The songs must contain 1 items.");
            }
        }
    }

    Err(errors)
}

/// `findOrFail` of an array item (`songs[0][]=..`): `findMany`, a `404` naming what `array_diff`
/// leaves unless it finds one song per distinct item, and otherwise a collection no policy
/// takes, so only `Gate::after` (admins) passes `authorize('download', ..)`, and
/// `getDownloadable(Song $song)` then refuses it.
async fn find_many(user: &User, request: &Request, list: &Value) -> laravel::Result<Response> {
    let items = children(list).unwrap_or_default();
    let (expected, ids) = where_in_bindings(&items)?;
    let found: Vec<String> = if ids.is_empty() {
        Vec::new()
    } else {
        db::table("songs").filter(col("id").is_in(ids)).pluck("id").await?
    };

    if found.len() != expected {
        if items.iter().any(|item| children(item).is_some()) {
            return Err(laravel::Error::msg("Array to string conversion"));
        }
        let missing: Vec<String> = items
            .iter()
            .map(|item| php_text(item))
            .filter(|id| !found.contains(id))
            .collect();
        // `setModel` names no id only when the list is empty, which `array_diff` never leaves here.
        let message = format!("No query results for model [App\\Models\\Song] {}", missing.join(", "));
        return if expects_json(request) {
            Err(laravel::abort_with(404, message))
        } else {
            Ok(errors::not_found_page(&message))
        };
    }

    if !user.gate_after(None).await? {
        return Err(laravel::abort_with(403, "This action is unauthorized."));
    }
    Err(laravel::Error::msg(
        "App\\Services\\DownloadService::getDownloadable(): Argument #1 ($song) must be of type \
         App\\Models\\Song, Illuminate\\Database\\Eloquent\\Collection given",
    ))
}

/// The query parameter `name` as PHP's `$request->input($name)` reads it: `parse_str`'s arrays
/// (`name[]=..`, `name[key][]=..`; the last of repeated keys wins, a value under a key replaces
/// an array there and an array a value), each value trimmed and `null` when blank (koel's
/// `TrimStrings` and `ConvertEmptyStringsToNull`).
fn query_value(request: &Request, name: &str) -> Option<Value> {
    let mut root = Map::new();
    for (key, value) in url::form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes()) {
        let (base, rest) = match key.split_once('[') {
            Some((base, rest)) if rest.contains(']') => (base, Some(rest)),
            _ => (key.as_ref(), None),
        };
        if base.trim_start().replace(['.', ' '], "_") != name {
            continue;
        }

        let mut segments = Vec::new();
        let mut rest = rest;
        while let Some(inside) = rest {
            let Some((segment, after)) = inside.split_once(']') else {
                break;
            };
            segments.push(segment);
            rest = after.strip_prefix('[');
        }

        let value = match trim_input(&value) {
            "" => Value::Null,
            value => Value::String(value.to_owned()),
        };
        let mut target = &mut root;
        let mut key = name.to_owned();
        for segment in segments {
            let node = target.entry(key).or_insert(Value::Null);
            if !node.is_object() {
                *node = Value::Object(Map::new());
            }
            target = node.as_object_mut().expect("just made an object");
            key = if segment.is_empty() {
                next_index(target).to_string()
            } else {
                segment.to_owned()
            };
        }
        target.insert(key, value);
    }

    root.remove(name).map(into_lists)
}

/// PHP's next index of an array: one past its largest integer key, or `0`.
fn next_index(array: &Map<String, Value>) -> i64 {
    array
        .keys()
        .filter_map(|key| key.parse::<i64>().ok().filter(|index| index.to_string() == *key))
        .max()
        .map_or(0, |max| max + 1)
}

/// An array keyed `0..n` in order is a list.
fn into_lists(value: Value) -> Value {
    let Value::Object(fields) = value else {
        return value;
    };
    let is_list = fields.keys().enumerate().all(|(index, key)| *key == index.to_string());
    let values = fields.into_iter().map(|(key, value)| (key, into_lists(value)));

    if is_list {
        Value::Array(values.map(|(_, value)| value).collect())
    } else {
        Value::Object(values.collect())
    }
}
