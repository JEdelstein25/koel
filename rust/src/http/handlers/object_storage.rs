//! `LambdaSongController` (routed as `S3SongController`) under `ObjectStorageAuthenticate`: the
//! legacy S3 + Lambda flow, in which an AWS Lambda function reads the tags of a file uploaded to a
//! bucket and calls `POST api/os/s3/song` to create or update its song, or `DELETE api/os/s3/song`
//! to delete it.
//!
//! The input is read as PHP reads it: `$request->bucket` and friends come from the body or, failing
//! that, the query string (after `TrimStrings` and `ConvertEmptyStringsToNull`), and each tag is
//! coerced the way the controller's casts and `createSongEntry`'s typed parameters coerce it. A
//! value PHP can't pass to a parameter, such as a missing album, fails the request with a 500.

use laravel::http::{NoContent, Request, Response};
use laravel::validation::InvalidInput;
use serde_json::{Map, Value, json};

use crate::helpers::php;
use crate::http::resources::serialize_date;
use crate::http::{QueryParam, php_json, query_param, trim_input};
use crate::media::storage::{LambdaCover, LambdaSongEntry, S3LambdaStorage};
use crate::models::{Album, Artist, Song, User, UserPreferences};

#[laravel::input]
pub struct LambdaInput {
    bucket: Option<Value>,
    key: Option<Value>,
    tags: Option<Value>,
    #[serde(rename = "appKey")]
    app_key: Option<Value>,
}

/// `POST api/os/s3/song {bucket, key, tags}`: creates or updates the song at
/// `s3://<bucket>/<key>`, then answers with the song as PHP's model serializes it.
pub async fn put(request: Request) -> laravel::Result<Response> {
    let input = authenticated_input(&request)?;
    validate(&input, true)?;

    let tags = input
        .tags
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let tag = |name: &str| tags.get(name);
    // `Arr::get($tags, $name, $default)`: a tag that is present, even as null, is its own value.
    let entry = LambdaSongEntry {
        bucket: string_argument(input.bucket.as_ref())?,
        key: string_argument(input.key.as_ref())?,
        artist_name: string_argument(Some(tag("artist").unwrap_or(&Value::String(String::new()))))?,
        album_name: string_argument(tag("album"))?,
        album_artist_name: php::trim(&trim_argument(tag("albumartist"))?).to_owned(),
        cover: cover_argument(tag("cover"))?,
        title: php::trim(&trim_argument(tag("title"))?).to_owned(),
        #[allow(clippy::cast_precision_loss, reason = "PHP passes the (int) to a float parameter")]
        duration: int_cast(tag("duration")) as f64,
        track: i32::try_from(int_cast(tag("track"))).map_err(|error| laravel::Error::msg(error.to_string()))?,
        lyrics: string_cast(tag("lyrics"))?,
    };

    let (song, previous) = S3LambdaStorage::new().create_song_entry(entry).await?;

    let body = match previous {
        None => created_song(&song),
        Some(previous) => updated_song(&song.path, previous).await?,
    };

    Ok(php_json(&body))
}

/// `DELETE api/os/s3/song {bucket, key}`: deletes the song at `s3://<bucket>/<key>`, or answers
/// 404 when there's none.
pub async fn remove(request: Request) -> laravel::Result<NoContent> {
    let input = authenticated_input(&request)?;
    validate(&input, false)?;

    let (bucket, key) = (
        string_argument(input.bucket.as_ref())?,
        string_argument(input.key.as_ref())?,
    );
    let path = Song::path_from_s3_bucket_and_key(&bucket, &key);
    if crate::repositories::songs::find_one_by_path(&path).await?.is_none() {
        return Err(laravel::abort(404));
    }
    S3LambdaStorage::new().delete_song_entry(&bucket, &key).await?;

    Ok(NoContent)
}

/// `ObjectStorageAuthenticate`, then the input. `$request->get('appKey')` reads the query string
/// first and the body only when the query has no `appKey`; it must be APP_KEY exactly.
fn authenticated_input(request: &Request) -> laravel::Result<LambdaInput> {
    let mut input: LambdaInput = request.parse()?;
    input.bucket = normalize(input.bucket.take());
    input.key = normalize(input.key.take());
    input.tags = normalize(input.tags.take());

    let app_key = laravel::config().app.key.clone();
    let given = match query_param(request, "appKey") {
        QueryParam::Missing => normalize(input.app_key.take()),
        QueryParam::Text(text) => Some(Value::String(text)),
        QueryParam::Null => None,
        QueryParam::Array => Some(Value::Array(Vec::new())),
    };
    let authenticated = match (&given, &app_key) {
        (Some(Value::String(given)), Some(key)) => given == key,
        (None, None) => true,
        _ => false,
    };
    if !authenticated {
        return Err(laravel::abort(401));
    }

    // `$request->all()`: the body, then the query string for what the body doesn't have.
    for (field, slot) in [("bucket", &mut input.bucket), ("key", &mut input.key)] {
        if slot.is_none() {
            *slot = match query_param(request, field) {
                QueryParam::Missing | QueryParam::Null => None,
                QueryParam::Text(text) => Some(Value::String(text)),
                QueryParam::Array => Some(Value::Array(vec![Value::Null])),
            };
        }
    }

    Ok(input)
}

/// `PutSongRequest` (`bucket`, `key`, and a numeric `tags.duration`, all required) or
/// `RemoveSongRequest` (`bucket` and `key`). A field that fails `required` gets no other error.
fn validate(input: &LambdaInput, with_duration: bool) -> laravel::Result<()> {
    let mut errors = InvalidInput::new();
    for (field, value) in [("bucket", &input.bucket), ("key", &input.key)] {
        if !present(value.as_ref()) {
            errors.add(field, format!("The {field} field is required."));
        }
    }
    if with_duration {
        let duration = input.tags.as_ref().and_then(|tags| tags.get("duration"));
        if !present(duration) {
            errors.add("tags.duration", "The tags.duration field is required.");
        } else if duration.and_then(php::numeric).is_none() {
            errors.add("tags.duration", "The tags.duration must be a number.");
        }
    }

    if errors.is_empty() { Ok(()) } else { Err(errors.into()) }
}

/// Laravel's `validateRequired`.
fn present(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(fields)) => !fields.is_empty(),
        Some(_) => true,
    }
}

/// koel's `TrimStrings` and `ConvertEmptyStringsToNull`, through nested values.
fn normalize(value: Option<Value>) -> Option<Value> {
    fn walk(value: Value) -> Value {
        match value {
            Value::String(text) => match trim_input(&text) {
                "" => Value::Null,
                trimmed => Value::String(trimmed.to_owned()),
            },
            Value::Array(items) => Value::Array(items.into_iter().map(walk).collect()),
            Value::Object(fields) => Value::Object(fields.into_iter().map(|(key, value)| (key, walk(value))).collect()),
            other => other,
        }
    }

    value.map(walk)
}

/// The `TypeError` PHP throws passing a value to a parameter it doesn't fit.
fn type_error() -> laravel::Error {
    laravel::Error::msg("TypeError: the value doesn't fit createSongEntry's parameter")
}

/// A value passed to a `string` parameter in PHP's coercive mode: scalars become text, while null
/// and arrays are a `TypeError`.
fn string_argument(value: Option<&Value>) -> laravel::Result<String> {
    match value {
        None | Some(Value::Null | Value::Array(_) | Value::Object(_)) => Err(type_error()),
        Some(value) => string_cast(Some(value)),
    }
}

/// `trim($value)`'s argument: as [`string_argument`], except that null is `""` (a deprecation).
fn trim_argument(value: Option<&Value>) -> laravel::Result<String> {
    match value {
        None | Some(Value::Null) => Ok(String::new()),
        value => string_argument(value),
    }
}

/// `(string) $value`. An array's "Array to string conversion" warning fails the request.
fn string_cast(value: Option<&Value>) -> laravel::Result<String> {
    Ok(match value {
        None | Some(Value::Null | Value::Bool(false)) => String::new(),
        Some(Value::Bool(true)) => "1".to_owned(),
        Some(Value::Number(number)) => match number.as_i64() {
            Some(integer) => integer.to_string(),
            None => php::float_to_string(number.as_f64().unwrap_or_default()),
        },
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(_) | Value::Object(_)) => return Err(laravel::Error::msg("Array to string conversion")),
    })
}

/// `(int) $value`.
fn int_cast(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::String(text)) => php::intval(text),
        Some(value) => php::int(value),
        None => 0,
    }
}

/// The `?array $cover` argument: `None` unless it's a non-empty array, whose `data` is read once
/// the album exists.
fn cover_argument(value: Option<&Value>) -> laravel::Result<Option<LambdaCover>> {
    let data = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(items)) if items.is_empty() => return Ok(None),
        Some(Value::Object(fields)) if fields.is_empty() => return Ok(None),
        Some(Value::Object(fields)) => fields.get("data"),
        Some(Value::Array(_)) => None,
        Some(_) => return Err(type_error()),
    };

    Ok(Some(match data {
        None => LambdaCover::Unreadable("Undefined array key \"data\"".to_owned()),
        // `base64_decode(null)` decodes `""`.
        Some(Value::Null) => LambdaCover::Data(String::new()),
        Some(Value::Array(_) | Value::Object(_)) => LambdaCover::Unreadable(type_error().to_string()),
        Some(data) => LambdaCover::Data(string_cast(Some(data))?),
    }))
}

/// A new song as PHP's `response()->json($song)` renders it: the attributes `createSongEntry` set,
/// the ones its observers added, and the episode metadata the search index read.
fn created_song(song: &Song) -> Value {
    json!({
        "album_id": song.album_id.as_ref().map(ToString::to_string),
        "artist_id": song.artist_id.as_ref().map(ToString::to_string),
        "title": song.title(),
        "length": song.length,
        "track": song.track,
        "lyrics": song.lyrics(),
        "owner_id": song.owner_id,
        "is_public": song.is_public,
        "storage": song.storage.value(),
        "title_sort": song.title_sort,
        "id": song.id.to_string(),
        "created_at": serialize_date(song.created),
        "episode_metadata": song.episode_metadata,
    })
}

/// An updated song as PHP renders it: every visible column with its new value, and the relations
/// `Song::$with` loaded before the update (the previous album, artist and owner). PHP's encoding
/// fails, answering 500, when the owner's `preferences` aren't valid JSON, such as NULL: their
/// cast's `json_decode` leaves an error that `JsonResponse` then reports.
async fn updated_song(path: &str, previous: Song) -> laravel::Result<Value> {
    let song = crate::repositories::songs::find_one_by_path(path)
        .await?
        .ok_or_else(|| laravel::Error::msg("The updated song is gone."))?;

    let owner = match previous.owner_id {
        Some(id) => User::find(id).await?,
        None => None,
    };
    if let Some(owner) = &owner
        && owner
            .preferences
            .as_deref()
            .is_none_or(|text| serde_json::from_str::<Value>(text).is_err())
    {
        return Err(laravel::Error::msg("Syntax error"));
    }

    let album = match previous.album_id.clone() {
        Some(id) => Album::find(id).await?,
        None => None,
    };
    let album = match album {
        Some(album) => {
            let artist = match album.artist_id.clone() {
                Some(id) => Artist::find(id).await?,
                None => None,
            };
            Some(album_array(&album, artist.as_ref()))
        }
        None => None,
    };
    let artist = match previous.artist_id.clone() {
        Some(id) => Artist::find(id).await?.map(|artist| artist_array(&artist)),
        None => None,
    };
    let genres: Vec<Value> = previous
        .genres()
        .get()
        .await?
        .into_iter()
        .map(|genre| {
            json!({
                "id": genre.id,
                "public_id": genre.public_id,
                "name": genre.name,
                "pivot": { "song_id": song.id.to_string(), "genre_id": genre.id },
            })
        })
        .collect();
    let owner = owner.map(|owner| user_array(&owner)).transpose()?;

    let mut fields = Map::new();
    let mut set = |key: &str, value: Value| {
        fields.insert(key.to_owned(), value);
    };
    set("id", json!(song.id.to_string()));
    set("album_id", json!(song.album_id.as_ref().map(ToString::to_string)));
    set("title", json!(song.title()));
    set("title_sort", json!(song.title_sort));
    set("length", json!(song.length));
    set("track", json!(song.track));
    set("track_label", json!(song.track_label));
    set("disc", json!(song.disc));
    set("lyrics", json!(song.lyrics()));
    set("hash", json!(song.hash));
    set("created_at", serialize_date(song.created));
    set("artist_id", json!(song.artist_id.as_ref().map(ToString::to_string)));
    set("year", json!(song.year));
    set("owner_id", json!(song.owner_id));
    set("is_public", json!(song.is_public));
    set("storage", json!(song.storage.value()));
    set("podcast_id", json!(song.podcast_id.as_ref().map(ToString::to_string)));
    set("episode_guid", json!(song.episode_guid));
    set("episode_metadata", json!(song.episode_metadata));
    set("folder_id", json!(song.folder_id.as_ref().map(ToString::to_string)));
    set("mime_type", json!(song.mime_type));
    set("artist_name", json!(song.artist_name));
    set("album_name", json!(song.album_name));
    set("file_size", json!(song.file_size));
    set("mbid", json!(song.mbid));
    set("album", album.unwrap_or(Value::Null));
    set("artist", artist.unwrap_or(Value::Null));
    set("podcast", Value::Null);
    set("genres", Value::Array(genres));
    set("owner", owner.unwrap_or(Value::Null));

    Ok(Value::Object(fields))
}

/// `Album::toArray()` with its artist: `updated_at` hidden, `is_compilation` appended.
fn album_array(album: &Album, artist: Option<&Artist>) -> Value {
    json!({
        "artist_id": album.artist_id.as_ref().map(ToString::to_string),
        "name": album.name(),
        "cover": album.cover,
        "created_at": serialize_date(album.created),
        "year": album.year,
        "id": album.id.to_string(),
        "user_id": album.user_id,
        "artist_name": album.artist_name,
        "mbid": album.mbid,
        "description": album.description,
        "small_cover": album.small_cover,
        "is_compilation": artist.is_some_and(Artist::is_various),
        "artist": artist.map(artist_array),
    })
}

/// `Artist::toArray()`: the timestamps hidden.
fn artist_array(artist: &Artist) -> Value {
    json!({
        "name": artist.name(),
        "image": artist.image,
        "id": artist.id.to_string(),
        "user_id": artist.user_id,
        "mbid": artist.mbid,
        "description": artist.description,
    })
}

/// `User::toArray()`: secrets and most timestamps hidden, preferences decoded, `avatar` appended.
fn user_array(user: &User) -> laravel::Result<Value> {
    Ok(json!({
        "id": user.id,
        "organization_id": user.organization_id,
        "public_id": user.public_id,
        "name": user.name,
        "email": user.email,
        "preferences": UserPreferences::from_column(user.preferences.as_deref())?,
        "invitation_token": user.invitation_token,
        // Not a cast column: the raw attribute.
        "invited_at": user.invited_at.map(|time| time.strftime("%Y-%m-%d %H:%M:%S").to_string()),
        "invited_by_id": user.invited_by_id,
        "avatar": user.avatar_url(),
        "sso_provider": user.sso_provider,
        "sso_id": user.sso_id,
        "deletion_requested_at": serialize_date(user.deletion_requested_at),
    }))
}
