//! `PlayController`: `GET play/{songId}/{transcode?}/{bitRate?}`, behind `audio.auth`, streams a
//! song with the [`Streamer`]. The bit rate in the path is accepted and ignored: a forced transcode
//! uses the user's `transcode_quality`.

use laravel::http::{Redirect, Request, Response};
use laravel::prelude::*;
use laravel::validation::InvalidInput;

use crate::http::errors::{expects_json, model_not_found};
use crate::models::{Song, User, UuidKey};
use crate::policies::SongPolicy;
use crate::services::streamer::{LosslessFormat, RequestedStreamingConfig, Streamer};

pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params((song_id, transcode, _bit_rate)): Params<(String, Option<String>, Option<String>)>,
    request: Request,
) -> laravel::Result<Response> {
    // `SongPlayRequest`, resolved before the controller runs.
    let lossless = match lossless_formats(&request) {
        Ok(formats) => formats,
        Err(errors) if expects_json(&request) => return Err(errors.into()),
        // A browser goes back where it came from, with the errors in a session it doesn't have.
        Err(_) => {
            return Ok(Response::new(Redirect::to(super::itunes::previous_url(&request))));
        }
    };

    let Some(song) = Song::find(UuidKey::new(song_id.clone())).await? else {
        return model_not_found(&request, "Song", &song_id);
    };
    // Episodes stream through the podcast adapter, which PHP has, along with their access check
    // (PHP loads the podcast first).
    if song.is_episode() {
        return Ok(crate::http::proxy::forward(request).await);
    }
    user.authorize(SongPolicy::access, &song).await?;

    // `?bool $transcode`: PHP casts the segment, so any segment but `0` forces a transcode.
    let transcode = transcode.is_some_and(|segment| segment != "0");
    let config = RequestedStreamingConfig {
        transcode,
        bit_rate: if transcode {
            Some(user.decoded_preferences()?.transcode_quality)
        } else {
            None
        },
        // Accepted and read by no adapter.
        start_time: crate::http::query_input(&request, "time")
            .and_then(|time| time.parse().ok())
            .unwrap_or_default(),
        client_lossless_formats: lossless,
        stream_original: false,
    };

    Streamer::new(song, Some(config)).await?.stream(request).await
}

/// `lossless` as `SongPlayRequest` validates it (`sometimes`, `array`, each a
/// `NativelyPlayableLosslessFormat`) and `$request->enums()` reads it.
fn lossless_formats(request: &Request) -> Result<Vec<LosslessFormat>, InvalidInput> {
    enum Input {
        Missing,
        Scalar,
        Array(Vec<(String, Option<String>)>),
    }

    // PHP's `parse_str`: `lossless=..` is a string, `lossless[]=..` and `lossless[key]=..` an array;
    // the last of them decides which. A nested key (`lossless[a][b]`) makes an element that isn't
    // a string (`None`).
    let mut input = Input::Missing;
    for (key, value) in url::form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes()) {
        let Some(rest) = key.strip_prefix("lossless") else {
            continue;
        };
        if rest.is_empty() {
            input = Input::Scalar;
            continue;
        }
        let Some((index, nested)) = rest.strip_prefix('[').and_then(|rest| rest.split_once(']')) else {
            continue;
        };
        let elements = match &mut input {
            Input::Array(elements) => elements,
            _ => {
                input = Input::Array(Vec::new());
                let Input::Array(elements) = &mut input else {
                    unreachable!()
                };
                elements
            }
        };
        let index = if index.is_empty() {
            let next = elements
                .iter()
                .filter_map(|(key, _)| key.parse::<u64>().ok())
                .max()
                .map_or(0, |max| max + 1);
            next.to_string()
        } else {
            index.to_owned()
        };
        let value = nested.is_empty().then(|| crate::http::trim_input(&value).to_owned());
        match elements.iter_mut().find(|(key, _)| *key == index) {
            Some(element) => element.1 = value,
            None => elements.push((index, value)),
        }
    }

    let mut errors = InvalidInput::new();
    let elements = match input {
        Input::Missing => return Ok(Vec::new()),
        Input::Scalar => {
            errors.add("lossless", "The lossless field must be an array.");
            return Err(errors);
        }
        Input::Array(elements) => elements,
    };

    let mut formats = Vec::new();
    for (index, value) in elements {
        match value.as_deref().and_then(LosslessFormat::try_from_value) {
            Some(format) => formats.push(format),
            None => {
                errors.add(
                    format!("lossless.{index}"),
                    format!("The selected lossless.{index} is invalid."),
                );
            }
        }
    }

    if errors.is_empty() { Ok(formats) } else { Err(errors) }
}
