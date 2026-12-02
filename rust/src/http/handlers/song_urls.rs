//! `FetchSongPlayUrlController` and `FetchSongDownloadUrlController`: the signed URLs the Vue app
//! plays and downloads a song from.

use laravel::http::{Request, Response};
use laravel::prelude::*;
use laravel::validation::InvalidInput;

use crate::http::errors::route_model_not_found;
use crate::http::{QueryParam, query_boolean, query_param};
use crate::models::{Song, User, UuidKey};
use crate::policies::SongPolicy;
use crate::services::streamer::audio_url_signer;

/// `NativelyPlayableLosslessFormat`'s values.
const LOSSLESS_FORMATS: [&str; 4] = ["flac", "alac", "wav", "aiff"];

/// `GET api/songs/{song}/play-url?transcode=&lossless[]=`: `{url}`, the signed `song.play` URL.
/// As in PHP, an unknown song is a `404` before the query is validated
/// (`FetchSongPlayUrlRequest`), and the access check comes after it.
pub async fn play(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(song) = Song::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Song", &id);
    };
    let lossless = validate_play_url(&request)?;
    user.authorize(SongPolicy::access, &song).await?;

    let lossless: Vec<(&str, &str)> = lossless.iter().map(|(key, format)| (key.as_str(), *format)).collect();
    let url = audio_url_signer::sign_song_play_url(&song, &user, query_boolean(&request, "transcode"), &lossless);

    Ok(crate::http::php_json(&serde_json::json!({ "url": url })))
}

/// `GET api/songs/{song}/download-url`: `{url}`, the signed `songs.download` URL. PHP registers
/// the route only when `ALLOW_DOWNLOAD` is on, and so does `app::routes::api`.
pub async fn download(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(song) = Song::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Song", &id);
    };
    user.authorize(SongPolicy::download, &song).await?;

    let url = audio_url_signer::sign_song_download_url(&song, &user);

    Ok(crate::http::php_json(&serde_json::json!({ "url": url })))
}

/// `FetchSongPlayUrlRequest`'s rules (`transcode` sometimes|boolean, `lossless` sometimes|array,
/// `lossless.*` an enum value) on the query, after koel's `TrimStrings` and
/// `ConvertEmptyStringsToNull`. Returns the formats with their array keys.
fn validate_play_url(request: &Request) -> laravel::Result<Vec<(String, &'static str)>> {
    let mut errors = InvalidInput::new();

    let transcode = query_param(request, "transcode");
    if !matches!(&transcode, QueryParam::Missing)
        && !matches!(&transcode, QueryParam::Text(value) if value == "0" || value == "1")
    {
        errors.add("transcode", "The transcode field must be true or false.");
    }

    let mut formats = Vec::new();
    match lossless_param(request) {
        Lossless::Missing => {}
        Lossless::NotArray => {
            errors.add("lossless", "The lossless must be an array.");
        }
        Lossless::Array(entries) => {
            for (key, value) in entries {
                match value.and_then(|value| LOSSLESS_FORMATS.into_iter().find(|format| *format == value)) {
                    Some(format) => formats.push((key, format)),
                    None => {
                        errors.add(
                            format!("lossless.{key}"),
                            format!("The selected lossless.{key} is invalid."),
                        );
                    }
                }
            }
        }
    }

    if errors.is_empty() {
        Ok(formats)
    } else {
        Err(errors.into())
    }
}

/// The `lossless` query parameter as PHP's `parse_str` reads it.
enum Lossless {
    Missing,
    /// A string or a blank value.
    NotArray,
    /// The array's entries in order, by key; a blank value or a nested array is `None`.
    Array(Vec<(String, Option<String>)>),
}

fn lossless_param(request: &Request) -> Lossless {
    let mut param = Lossless::Missing;
    let Some(query) = request.uri().query() else {
        return param;
    };

    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        let Some((base, rest)) = key.split_once('[') else {
            if key.replace(['.', ' '], "_") == "lossless" {
                param = Lossless::NotArray;
            }
            continue;
        };
        // A `[` without its `]` makes PHP read the name with an underscore instead.
        let Some((index, after)) = rest.split_once(']') else {
            continue;
        };
        if base != "lossless" {
            continue;
        }

        let entries = match &mut param {
            Lossless::Array(entries) => entries,
            _ => {
                param = Lossless::Array(Vec::new());
                let Lossless::Array(entries) = &mut param else {
                    unreachable!()
                };
                entries
            }
        };
        let key = if index.is_empty() {
            // `[]` appends after the largest integer key.
            entries
                .iter()
                .filter_map(|(key, _)| integer_key(key))
                .max()
                .map_or(0, |max| max + 1)
                .to_string()
        } else {
            index.to_owned()
        };
        let value = match after.starts_with('[') {
            true => None,
            false => Some(crate::http::trim_input(&value).to_owned()).filter(|value| !value.is_empty()),
        };

        match entries.iter_mut().find(|(existing, _)| *existing == key) {
            Some(entry) => entry.1 = value,
            None => entries.push((key, value)),
        }
    }

    param
}

/// A key PHP stores as an integer: a decimal without leading zeros or a plus sign.
fn integer_key(key: &str) -> Option<i64> {
    let number: i64 = key.parse().ok()?;
    (number.to_string() == key).then_some(number)
}
