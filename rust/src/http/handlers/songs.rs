//! The song list, lookup, editing and deletion routes: `SongController` (index, show, update,
//! destroy), `FetchSongsByIdsController`, `FetchSongsForQueueController`, `AlbumSongController`,
//! `ArtistSongController`, `PublicizeSongsController` and `PrivatizeSongsController`.
//!
//! Every query gets the user and the edition explicitly, through a [`Viewer`].

use laravel::db::{self, col};
use laravel::http::{NoContent, Request, Response};
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde_json::{Value, json};

use super::hidden_songs::{required, song_ids, validate_song_ids};
use super::{list_path, list_request, viewing};
use crate::helpers::php;
use crate::http::errors::{model_not_found, route_model_not_found};
use crate::http::resources::{self, ResourceContext, load_album_relations};
use crate::http::{QueryParam, php_json, query_param};
use crate::models::{Album, Artist, Song, UlidKey, User, UuidKey};
use crate::policies::SongPolicy;
use crate::queries::songs::sort_keys;
use crate::repositories::songs::{self, SongRow};
use crate::repositories::{albums, artists};
use crate::services::song_service::{self, SongUpdateData};

pub(super) fn collection(rows: &[SongRow], context: &ResourceContext) -> Response {
    let items: Vec<Value> = rows.iter().map(|row| resources::song(row, context)).collect();
    php_json(&Value::Array(items))
}

/// The sort columns of a comma-separated `sort`, when every one normalizes to a column
/// `SongBuilder::sort` accepts. PHP answers 500 for any other; Rust answers 422 (section #3's
/// decision).
pub(super) fn sort_columns(sort: &str) -> Option<Vec<&str>> {
    let columns: Vec<&str> = sort.split(',').collect();
    sort_keys(&columns, "asc").is_ok().then_some(columns)
}

fn invalid_sort() -> laravel::Error {
    let mut errors = InvalidInput::new();
    errors.add("sort", "The selected sort is invalid.");
    errors.into()
}

/// `GET api/songs`: a page of the user's songs, by offset or, with `cursor`, by cursor
/// (`CursorPaginatedListRequest`).
pub async fn index(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let list = list_request(&request)?;
    let sort = list.sort.unwrap_or_else(|| "songs.title_sort".to_owned());
    let columns = sort_columns(&sort).ok_or_else(invalid_sort)?;
    let order = list.order.unwrap_or_else(|| "asc".to_owned());

    let (viewer, context) = viewing(&user).await?;
    let page = songs::paginate(&columns, &order, &list.strategy, &viewer)
        .await?
        .map(|row| resources::song(&row, &context));

    Ok(php_json(&resources::paginated(
        page,
        &list_path(&request),
        resources::SONG_CASTS,
    )))
}

/// `GET api/songs/{song}`: 403 when the user may not access the song.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(song) = Song::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Song", &id);
    };
    user.authorize(SongPolicy::access, &song).await?;

    let (viewer, context) = viewing(&user).await?;
    let Some(row) = songs::find_one(&id, &viewer).await? else {
        return model_not_found(&request, "Song", &id);
    };

    Ok(php_json(&resources::song(&row, &context)))
}

#[laravel::input]
pub struct ByIds {
    ids: Option<Value>,
}

/// `POST api/songs/by-ids`: the songs with these ids the user may see. PHP reads
/// `$request->input('ids', [])`, so a body without ids (or one that doesn't parse) lists none, and
/// ids that aren't a list fail `SongRepository::getMany`'s type with a 500.
pub async fn by_ids(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let ids = match request.parse::<ByIds>().ok().and_then(|input| input.ids) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(ids)) => ids,
        Some(_) => return Err(laravel::abort(500)),
    };
    let ids: Vec<String> = ids
        .into_iter()
        .filter_map(|id| match id {
            Value::String(id) => Some(id),
            Value::Number(id) => Some(id.to_string()),
            _ => None,
        })
        .collect();

    let (viewer, context) = viewing(&user).await?;
    let rows = songs::get_many(&ids, false, &viewer).await?;

    Ok(collection(&rows, &context))
}

/// `GET api/queue/fetch`: random songs with `order=rand`, otherwise the first `limit` songs in the
/// sort (`FetchSongsForQueueRequest`). The sort takes whatever `GET api/songs` takes, `favorite`
/// and comma-separated columns included, where PHP allows only one name of
/// `SORT_COLUMNS_NORMALIZE_MAP` (section #3's decision).
pub async fn queue(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let mut errors = InvalidInput::new();

    let order = match query_param(&request, "order") {
        QueryParam::Missing | QueryParam::Null => {
            errors.add("order", "The order field is required.");
            None
        }
        QueryParam::Text(order) if ["asc", "desc", "rand"].contains(&order.as_str()) => Some(order),
        _ => {
            errors.add("order", "The selected order is invalid.");
            None
        }
    };

    let limit = match query_param(&request, "limit") {
        QueryParam::Missing | QueryParam::Null => {
            errors.add("limit", "The limit field is required.");
            None
        }
        QueryParam::Array => {
            errors.add("limit", "The limit must be a number.");
            errors.add("limit", "The limit must be an integer.");
            None
        }
        QueryParam::Text(limit) => validate_limit(&limit, &mut errors),
    };

    let random = order.as_deref() == Some("rand");
    let sort = match query_param(&request, "sort") {
        QueryParam::Missing | QueryParam::Null if !random => {
            errors.add("sort", "The sort field is required unless order is in rand.");
            None
        }
        QueryParam::Missing => None,
        QueryParam::Text(sort) if sort_columns(&sort).is_some() => Some(sort),
        _ => {
            errors.add("sort", "The selected sort is invalid.");
            None
        }
    };

    let (true, Some(order), Some(limit)) = (errors.is_empty(), order, limit) else {
        return Err(errors.into());
    };

    let (viewer, context) = viewing(&user).await?;
    let rows = match sort {
        Some(sort) if !random => {
            let columns: Vec<&str> = sort.split(',').collect();
            songs::get_for_queue(&columns, &order, limit, &viewer).await?
        }
        _ => songs::get_random(limit, &viewer).await?,
    };

    Ok(collection(&rows, &context))
}

/// `limit`'s `numeric`, `integer` and `min:1`, with Laravel's messages. A value that passes is
/// the number PHP's controller reads.
fn validate_limit(limit: &str, errors: &mut InvalidInput) -> Option<u64> {
    if !is_php_numeric(limit) {
        errors.add("limit", "The limit must be a number.");
        errors.add("limit", "The limit must be an integer.");
        return None;
    }
    // `FILTER_VALIDATE_INT`: an optional sign and no leading zeros.
    let digits = limit.strip_prefix(['+', '-']).unwrap_or(limit);
    let integer = !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'));
    let value = integer.then(|| limit.parse::<i64>().ok()).flatten();
    let Some(value) = value else {
        errors.add("limit", "The limit must be an integer.");
        if limit.parse::<f64>().is_ok_and(|number| number < 1.0) {
            errors.add("limit", "The limit must be at least 1.");
        }
        return None;
    };
    if value < 1 {
        errors.add("limit", "The limit must be at least 1.");
        return None;
    }

    u64::try_from(value).ok()
}

/// PHP's `is_numeric` on a trimmed string: decimal digits with an optional sign, fraction and
/// exponent.
fn is_php_numeric(text: &str) -> bool {
    let text = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    let mantissa_ok = digits(whole) && digits(fraction) && !(whole.is_empty() && fraction.is_empty());
    let exponent_ok = exponent.is_none_or(|exponent| {
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        !exponent.is_empty() && digits(exponent)
    });

    mantissa_ok && exponent_ok
}

/// `GET api/albums/{album}/songs`.
pub async fn album(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    if Album::find(UlidKey::new(id.clone())).await?.is_none() {
        return route_model_not_found(&request, "Album", &id);
    }

    let (viewer, context) = viewing(&user).await?;
    Ok(collection(&songs::get_by_album(&id, &viewer).await?, &context))
}

/// `GET api/artists/{artist}/songs`.
pub async fn artist(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    if Artist::find(UlidKey::new(id.clone())).await?.is_none() {
        return route_model_not_found(&request, "Artist", &id);
    }

    let (viewer, context) = viewing(&user).await?;
    Ok(collection(&songs::get_by_artist(&id, &viewer).await?, &context))
}

/// `SongUpdateRequest`, whose rules [`update`] checks the way PHP does.
#[laravel::input]
#[validate(authenticated)]
pub struct UpdateSongs {
    data: Option<Value>,
    songs: Option<Value>,
}

/// `PUT api/songs {songs, data}`: edits the songs (`data: [required, array]`, `songs: [required,
/// array, exists:songs,id where podcast_id is null]`), after authorizing `edit` on each regardless
/// of access, and answers with the edited songs, the albums they're on, their artists (PHP plucks
/// a song attribute that doesn't exist for the album artists, so those come only as song artists)
/// and what the edit removed.
pub async fn update(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input: UpdateSongs = request.validate().await?;
    let mut errors = InvalidInput::new();

    let data = match required(input.data) {
        None => {
            errors.add("data", "The data field is required.");
            None
        }
        Some(data @ (Value::Array(_) | Value::Object(_))) => Some(data),
        Some(_) => {
            errors.add("data", "The data must be an array.");
            None
        }
    };
    let episodes_excluded = db::table("songs").filter(col("podcast_id").is_null());
    let ids = validate_song_ids(input.songs, episodes_excluded, &mut errors).await?;
    let (Some(data), Some(ids)) = (data, ids) else {
        return Err(errors.into());
    };

    for song in songs::get_many_regardless_of_access(ids.clone()).await? {
        user.authorize(SongPolicy::edit, &song).await?;
    }

    let (viewer, context) = viewing(&user).await?;
    let result = song_service::update_songs(&ids, update_data(&data)?, &viewer).await?;

    let album_ids: Vec<String> = result
        .updated_songs
        .iter()
        .filter_map(|row| row.album_id.as_ref().map(ToString::to_string))
        .collect();
    let artist_ids: Vec<String> = result
        .updated_songs
        .iter()
        .filter_map(|row| row.artist_id.as_ref().map(ToString::to_string))
        .collect();
    let albums = load_album_relations(albums::get_many(&album_ids, false, &viewer).await?).await?;
    let artists = artists::get_many(&artist_ids, false, &viewer).await?;

    Ok(php_json(&json!({
        "songs": result.updated_songs.iter().map(|row| resources::song(row, &context)).collect::<Vec<_>>(),
        "albums": albums.iter().map(|row| resources::album(row, &context)).collect::<Vec<_>>(),
        "artists": artists.iter().map(|row| resources::artist(row, &context)).collect::<Vec<_>>(),
        "removed": {
            "artist_ids": result.removed_artist_ids,
            "album_ids": result.removed_album_ids,
            "genre_ids": result.removed_genre_ids,
        },
    })))
}

/// `SongUpdateRequest::toDto`: text fields as PHP's `?string` parameters coerce them (a list is a
/// `TypeError`, so a 500), the album artist as `(string)` when the key is there (even null), and
/// the numbers as `(int)` casts.
fn update_data(data: &Value) -> laravel::Result<SongUpdateData> {
    let field = |key: &str| data.as_object().and_then(|fields| fields.get(key));
    let text = |key: &str| -> laravel::Result<Option<String>> {
        match field(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Array(_) | Value::Object(_)) => Err(laravel::abort(500)),
            Some(value) => Ok(Some(php_string(value))),
        }
    };
    let int = |key: &str| Some(field(key).map_or(0, php_int));

    Ok(SongUpdateData {
        title: text("title")?,
        artist_name: text("artist_name")?,
        album_name: text("album_name")?,
        album_artist_name: match field("album_artist_name") {
            None => None,
            // "Array to string conversion", a warning Laravel turns into an exception.
            Some(Value::Array(_) | Value::Object(_)) => return Err(laravel::abort(500)),
            Some(value) => Some(php_string(value)),
        },
        track: int("track"),
        disc: int("disc"),
        genre: text("genre")?,
        year: int("year"),
        lyrics: text("lyrics")?,
    })
}

/// PHP's `(string)` of a scalar.
fn php_string(value: &Value) -> String {
    match value {
        Value::Null | Value::Bool(false) => String::new(),
        Value::Bool(true) => "1".to_owned(),
        Value::Number(number) => match number.as_f64() {
            Some(float) if number.is_f64() && float.fract() == 0.0 && float.abs() < 1e15 => {
                format!("{}", float as i64)
            }
            _ => number.to_string(),
        },
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => "Array".to_owned(),
    }
}

/// PHP's `(int)`.
fn php_int(value: &Value) -> i64 {
    match value {
        Value::String(text) => php::intval(text),
        value => php::int(value),
    }
}

/// `DeleteSongsRequest`, whose rules [`destroy`] checks the way PHP does.
#[laravel::input]
#[validate(authenticated)]
pub struct DeleteSongs {
    songs: Option<Value>,
}

/// `DELETE api/songs {songs}`: deletes the songs (`songs: [required, array, exists:songs,id where
/// podcast_id is null]`) after authorizing `delete` on each regardless of access, and answers 204.
pub async fn destroy(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input: DeleteSongs = request.validate().await?;
    let mut errors = InvalidInput::new();
    let episodes_excluded = db::table("songs").filter(col("podcast_id").is_null());
    let Some(ids) = validate_song_ids(input.songs, episodes_excluded, &mut errors).await? else {
        return Err(errors.into());
    };

    for song in songs::get_many_regardless_of_access(ids.clone()).await? {
        user.authorize(SongPolicy::delete, &song).await?;
    }

    song_service::delete_songs(&ids).await?;

    Ok(NoContent.into_response())
}

/// `PUT api/songs/publicize {songs}` (Plus): makes the user's songs public; 403 when one isn't
/// theirs.
pub async fn publicize(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let songs = owned_songs(&user, &request).await?;
    song_service::mark_songs_as_public(&songs).await?;

    Ok(NoContent.into_response())
}

/// `PUT api/songs/privatize {songs}` (Plus): makes the user's songs private, except those in a
/// collaborative playlist, and answers with the ids it made private.
pub async fn privatize(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let songs = owned_songs(&user, &request).await?;

    Ok(php_json(&json!(song_service::mark_songs_as_private(&songs).await?)))
}

/// `ChangeSongsVisibilityRequest`'s songs (the same rules as hiding songs), each authorized with
/// `SongPolicy::own`.
async fn owned_songs(user: &User, request: &Request) -> laravel::Result<Vec<Song>> {
    let songs = songs::get_many_regardless_of_access(song_ids(request).await?).await?;
    for song in &songs {
        user.authorize(SongPolicy::own, song).await?;
    }

    Ok(songs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_validate_as_php_does() {
        let check = |limit: &str| {
            let mut errors = InvalidInput::new();
            let value = validate_limit(limit, &mut errors);
            (value, errors.is_empty())
        };

        assert_eq!(check("5"), (Some(5), true));
        assert_eq!(check("+2"), (Some(2), true));
        assert_eq!(check("05"), (None, false));
        assert_eq!(check("2.0"), (None, false));
        assert_eq!(check("1e1"), (None, false));
        assert_eq!(check("0"), (None, false));
        assert_eq!(check("-1"), (None, false));
        assert_eq!(check("abc"), (None, false));
        assert!(is_php_numeric(".5") && is_php_numeric("1.") && !is_php_numeric(".") && !is_php_numeric("1e"));
    }

    #[test]
    fn sorts_take_every_valid_column_once_normalized() {
        assert!(sort_columns("title").is_some());
        assert!(sort_columns("album_name,track").is_some());
        assert!(sort_columns("favorite").is_some());
        assert!(sort_columns("disc").is_none());
        assert!(sort_columns("title,").is_none());
    }
}
