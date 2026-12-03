//! `ExcerptSearchController`, `SongSearchController`, `AlbumSearchController` and
//! `ArtistSearchController`.
//!
//! PHP's form requests validate the request's input, which for these GET routes is the query
//! string unless the content type is JSON, when the JSON body's values win
//! (`getInputSource()->all() + $this->query->all()`: a GET's input source is the JSON bag when
//! there is one, else the query bag). [`crate::http::query_param`] reads the query string as the
//! validator sees it, and [`json_field`] reads the body the same way. A `q` that reaches the
//! controller as something but a string is PHP's coercive typing: numbers and booleans become
//! their strings, an array or object throws the `TypeError` a debug-mode 500 shows. The excerpt
//! route's `SearchRequest` has only the `required` rule, so numbers and booleans pass it; the
//! list routes' `ListSearchRequest` also demands a string, so they 422 first.

use laravel::http::{Request, Response, header};
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde_json::{Number, Value, json};

use super::songs::collection;
use super::viewing;
use crate::helpers::php::float_repr;
use crate::http::resources;
use crate::http::{QueryParam, php_json, query_param, trim_input};
use crate::models::User;
use crate::services::search_service::{self, DEFAULT_EXCERPT_RESULT_LIMIT};

const REQUIRED_ERROR: &str = "The q field is required.";
const STRING_ERROR: &str = "The q must be a string.";
const BOOLEAN_ERROR: &str = "The favorites only field must be true or false.";

/// One field's input as PHP's validator and `$request->field` see it. The JSON body's key wins
/// over the query string's, and a JSON object is an array there, because `json_decode($body, true)`
/// makes objects arrays.
enum Field {
    Missing,
    Null,
    Text(String),
    Bool(bool),
    Number(Number),
    Array,
}

/// The JSON body's fields, when the content type is JSON: PHP reads the JSON bag as the input
/// source only for a JSON content type, and `(array) json_decode($body, true)` contributes no
/// named fields when the body isn't an object (an empty body, a scalar or a list decode to a
/// list). A body Laravel Rust couldn't parse never reaches a handler.
fn json_body_object(request: &Request) -> Option<serde_json::Map<String, Value>> {
    if !request.header(header::CONTENT_TYPE)?.contains("/json") {
        return None;
    }

    match serde_json::from_slice::<Value>(request.content()?.as_ref()) {
        Ok(Value::Object(fields)) => Some(fields),
        _ => None,
    }
}

/// The field `name`, body first, then the query string.
fn field(request: &Request, name: &str) -> Field {
    if let Some(body) = json_body_object(request)
        && let Some(value) = body.get(name)
    {
        return match value {
            Value::Null => Field::Null,
            Value::Bool(value) => Field::Bool(*value),
            Value::Number(number) => Field::Number(number.clone()),
            Value::String(text) => match trim_input(text) {
                "" => Field::Null,
                trimmed => Field::Text(trimmed.to_owned()),
            },
            // A JSON object is an array to PHP's `json_decode`, like a JSON list.
            Value::Array(_) | Value::Object(_) => Field::Array,
        };
    }

    match query_param(request, name) {
        QueryParam::Missing => Field::Missing,
        QueryParam::Null => Field::Null,
        QueryParam::Text(text) => Field::Text(text),
        QueryParam::Array => Field::Array,
    }
}

/// The number as an integer, when it is one: PHP's `json_decode` makes `1` an integer and `1.0` a
/// float, and the `boolean` rule's strict comparison only accepts the integer.
fn number_int(number: &Number) -> Option<i128> {
    number
        .as_i64()
        .map(i128::from)
        .or_else(|| number.as_u64().map(i128::from))
}

/// A number as PHP's `(string)` cast writes it, which the typed `string $keywords` parameter
/// receives: integers as they are, floats at 14 significant digits.
fn number_text(number: &Number) -> String {
    match (number_int(number), number.as_f64()) {
        (Some(_), _) => number.to_string(),
        (None, Some(float)) => float_repr(float, Some(14), 'E'),
        (None, None) => number.to_string(),
    }
}

/// `SearchRequest`: `q` required, and the controller's typed `string` parameter coerces what
/// passes it. The `TypeError` an array throws is PHP's, named for the calling controller's
/// method, file and line.
fn excerpt_keywords(request: &Request, method: &str, controller: &str, line: u32) -> laravel::Result<String> {
    match field(request, "q") {
        Field::Text(keywords) => Ok(keywords),
        Field::Missing | Field::Null => {
            let mut errors = InvalidInput::new();
            errors.add("q", REQUIRED_ERROR);
            Err(errors.into())
        }
        Field::Bool(true) => Ok("1".to_owned()),
        Field::Bool(false) => Ok(String::new()),
        Field::Number(number) => Ok(number_text(&number)),
        Field::Array => Err(laravel::Error::msg(type_error(method, controller, line))),
    }
}

/// The `TypeError` PHP throws passing an array into `SearchService`'s typed `string` parameter,
/// thrown at the calling controller's line. Only debug mode shows it; without debug PHP answers
/// its generic server error, as Laravel Rust does.
fn type_error(method: &str, controller: &str, line: u32) -> String {
    let file = laravel::config()
        .app
        .base_path
        .join("app/Http/Controllers/API")
        .join(controller);

    format!(
        "App\\Services\\SearchService::{method}(): Argument #1 ($keywords) must be of type string, array given, called in {} on line {line}",
        file.display()
    )
}

/// `ListSearchRequest`: `q` required and a string, `favorites_only` a boolean when given.
struct ListSearchInput {
    keywords: String,
    favorites_only: bool,
}

fn list_search_input(request: &Request) -> laravel::Result<ListSearchInput> {
    let mut errors = InvalidInput::new();

    let keywords = match field(request, "q") {
        Field::Text(keywords) => Some(keywords),
        Field::Missing | Field::Null => {
            errors.add("q", REQUIRED_ERROR);
            None
        }
        Field::Bool(_) | Field::Number(_) | Field::Array => {
            errors.add("q", STRING_ERROR);
            None
        }
    };

    // PHP's `boolean` rule accepts only the JSON booleans, the integers 1 and 0, and their
    // strings (a float `1.0` fails the strict comparison); a missing field skips it, and
    // `$request->boolean()` reads false.
    let favorites_only = match field(request, "favorites_only") {
        Field::Missing => Some(false),
        Field::Bool(value) => Some(value),
        Field::Text(value) if matches!(value.as_str(), "0" | "1") => Some(value == "1"),
        Field::Number(number) if matches!(number_int(&number), Some(0 | 1)) => Some(number_int(&number) == Some(1)),
        _ => {
            errors.add("favorites_only", BOOLEAN_ERROR);
            None
        }
    };

    match (keywords, favorites_only) {
        (Some(keywords), Some(favorites_only)) => Ok(ListSearchInput {
            keywords,
            favorites_only,
        }),
        _ => Err(errors.into()),
    }
}

/// `GET api/search`: the excerpt search.
pub async fn excerpt(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let keywords = excerpt_keywords(&request, "excerptSearch", "ExcerptSearchController.php", 14)?;

    let (viewer, context) = viewing(&user).await?;
    let result = search_service::excerpt_search(&keywords, DEFAULT_EXCERPT_RESULT_LIMIT, &viewer).await?;

    let songs: Vec<Value> = result
        .songs
        .iter()
        .map(|song| resources::song(song, &context))
        .collect();
    let artists: Vec<Value> = result
        .artists
        .iter()
        .map(|artist| resources::artist(artist, &context))
        .collect();
    let albums: Vec<Value> = resources::load_album_relations(result.albums)
        .await?
        .iter()
        .map(|album| resources::album(album, &context))
        .collect();
    let podcasts: Vec<Value> = result
        .podcasts
        .iter()
        .filter_map(|podcast| {
            let subscription = podcast.subscription.as_ref()?;
            Some(resources::podcast(&podcast.podcast, subscription))
        })
        .collect();
    let mut radio_stations = Vec::new();
    for station in &result.radio_stations {
        radio_stations.push(resources::radio_station(station, &user).await?);
    }

    Ok(php_json(&json!({
        "songs": songs,
        "artists": artists,
        "albums": albums,
        "podcasts": podcasts,
        "radio_stations": radio_stations,
    })))
}

/// `GET api/search/songs`: up to 500 songs, best match first.
pub async fn songs(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let keywords = excerpt_keywords(&request, "searchSongs", "SongSearchController.php", 17)?;

    let (viewer, context) = viewing(&user).await?;
    let rows = search_service::search_songs(&keywords, &viewer, search_service::DEFAULT_SONG_RESULT_LIMIT).await?;

    Ok(collection(&rows, &context))
}

/// `GET api/search/albums`: up to 100 albums, `favorites_only` filtered after the search.
pub async fn albums(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input = list_search_input(&request)?;

    let (viewer, context) = viewing(&user).await?;
    let rows = search_service::search_albums(&input.keywords, &viewer, input.favorites_only).await?;
    let rows = resources::load_album_relations(rows).await?;

    Ok(php_json(&Value::Array(
        rows.iter().map(|album| resources::album(album, &context)).collect(),
    )))
}

/// `GET api/search/artists`: up to 100 artists, `favorites_only` filtered after the search.
pub async fn artists(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input = list_search_input(&request)?;

    let (viewer, context) = viewing(&user).await?;
    let rows = search_service::search_artists(&input.keywords, &viewer, input.favorites_only).await?;

    Ok(php_json(&Value::Array(
        rows.iter().map(|artist| resources::artist(artist, &context)).collect(),
    )))
}
