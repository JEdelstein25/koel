//! `FetchSongWaveformController`: a song's waveform from its analysis, behind `#[RequiresPlus]` and
//! the route's `cache.headers:private;no_cache;etag`.

use laravel::http::{Method, Request, Response, StatusCode, header};
use laravel::prelude::*;
use serde_json::json;

use crate::http::errors::{self, route_model_not_found};
use crate::http::middleware::refuse_unless_plus;
use crate::models::{Song, SongAnalysis, User, UuidKey};
use crate::policies::SongPolicy;

/// `GET api/songs/{song}/waveform` (the song a UUID, see `app::http::proxy::php_unless_song_uuid`).
///
/// PHP binds the song (404) before `RestrictPlusFeatures` runs, so an unknown song gets the model's
/// 404 in either edition, and the Plus gate is checked here rather than with `requires_plus`.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(song) = Song::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "Song", &id);
    };
    if let Some(refused) = refuse_unless_plus(&request, 404).await? {
        return Ok(refused);
    }
    user.authorize(SongPolicy::access, &song).await?;

    let Some(analysis) = SongAnalysis::find(song.id).await? else {
        return errors::abort(&request, 404);
    };

    Ok(with_cache_headers(
        &request,
        crate::helpers::json_encode(&json!({ "waveform": analysis.waveform })),
    ))
}

/// Laravel's `SetCacheHeaders` with `private;no_cache;etag` on a JSON body: `Cache-Control:
/// no-cache, private`, the body's `xxh128` as a strong ETag, and Symfony's `isNotModified`, which
/// answers `304` without a body or content headers when `If-None-Match` names that ETag (weak or
/// strong) or `*`. A `HEAD` response has no body by then (Symfony's `prepare`), so it gets no ETag.
fn with_cache_headers(request: &Request, body: String) -> Response {
    if request.method() == Method::HEAD {
        return Response::new((
            [
                (header::CACHE_CONTROL, "no-cache, private"),
                (header::CONTENT_TYPE, "application/json"),
            ],
            body,
        ));
    }

    let etag = format!("\"{:032x}\"", xxhash_rust::xxh3::xxh3_128(body.as_bytes()));
    let not_modified = request
        .header("if-none-match")
        .unwrap_or_default()
        .split(',')
        .map(|tag| tag.trim())
        .filter(|tag| !tag.is_empty())
        .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag);

    let headers = [
        (header::CACHE_CONTROL, "no-cache, private".to_owned()),
        (header::ETAG, etag),
    ];
    if not_modified {
        return Response::new((StatusCode::NOT_MODIFIED, headers));
    }

    Response::new((headers, [(header::CONTENT_TYPE, "application/json")], body))
}
