//! The Subsonic endpoints Rust serves (app/Http/Controllers/Subsonic), dispatched by
//! `app::http::subsonic`, which authenticated `user`.

use laravel::http::header::HeaderValue;
use laravel::http::{Method, Redirect, Request, Response, StatusCode, header};
use laravel::prelude::*;
use serde_json::json;

use crate::config::koel::Koel;
use crate::helpers::{php, resource_path};
use crate::http::subsonic::{Input, SubsonicError, SubsonicRequest, response};
use crate::media::image::ImageStorage;
use crate::models::{Playlist, Podcast, Role, Song, User, UuidKey};
use crate::policies::{PlaylistPolicy, SongPolicy, UserPolicy};
use crate::queries::Viewer;
use crate::repositories::{albums, artists, songs, users};
use crate::rules::{is_int_text, is_numeric};
use crate::services::streamer::{RequestedStreamingConfig, Streamer, local};
use crate::services::{download_service, license};

/// `PingController`.
pub async fn ping(request: &SubsonicRequest) -> laravel::Result<Response> {
    Ok(response::ok(&request.format(), json!({})))
}

/// `GetLicenseController`: always valid, for the user's email.
pub async fn get_license(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    Ok(response::ok(
        &request.format(),
        json!({ "license": { "valid": true, "email": user.email } }),
    ))
}

/// `GetMusicFoldersController`: koel has one library.
pub async fn get_music_folders(request: &SubsonicRequest) -> laravel::Result<Response> {
    Ok(response::ok(
        &request.format(),
        json!({ "musicFolders": { "musicFolder": [{ "id": 1, "name": "Music" }] } }),
    ))
}

/// `GetOpenSubsonicExtensionsController`.
pub async fn get_open_subsonic_extensions(request: &SubsonicRequest) -> laravel::Result<Response> {
    Ok(response::ok(
        &request.format(),
        json!({
            "openSubsonicExtensions": [
                { "name": "apiKeyAuthentication", "versions": [1] },
                { "name": "songLyrics", "versions": [1] },
            ],
        }),
    ))
}

/// `GetNowPlayingController`: koel doesn't track what's playing, so it's always empty.
pub async fn get_now_playing(request: &SubsonicRequest) -> laravel::Result<Response> {
    Ok(response::ok(&request.format(), json!({ "nowPlaying": {} })))
}

/// `GetUserController`: the user themselves, or, for a user who may manage users, another user of
/// their organization.
pub async fn get_user(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let username = username(request)?;

    let target = if user.email == username {
        user.clone()
    } else {
        if !UserPolicy::manage(user).await? {
            return Err(laravel::abort(403));
        }

        users::find_one_by_email_in_organization(username, &user.organization_id)
            .await?
            .ok_or_else(|| laravel::abort(404))?
    };

    Ok(response::ok(
        &request.format(),
        json!({ "user": user_resource(&target).await? }),
    ))
}

/// `GetAvatarController`: the raw avatar file of a user of the same organization, with the headers
/// of Laravel's `FilesystemAdapter::response`.
pub async fn get_avatar(request: &SubsonicRequest, user: &User) -> laravel::Result<Response> {
    let target = users::find_one_by_email_in_organization(username(request)?, &user.organization_id)
        .await?
        .ok_or_else(|| laravel::abort(404))?;

    if !target.has_custom_avatar() {
        return Err(SubsonicError::data_not_found(Some("Avatar not set.")).into());
    }

    let file_name = target.avatar.as_deref();
    let storage = laravel::resolve::<ImageStorage>().await?;
    let Some(bytes) = storage.get(file_name).await? else {
        return Err(SubsonicError::data_not_found(Some("Avatar file not found.")).into());
    };

    image_response(file_name.unwrap_or_default(), bytes).await
}

/// Laravel's `FilesystemAdapter::response` for an image: its bytes with its type, length and an
/// `inline` disposition.
async fn image_response(file_name: &str, bytes: laravel::storage::Bytes) -> laravel::Result<Response> {
    let content_type = ImageStorage::mime_type(file_name).await?;

    let length = bytes.len();
    let mut response = Response::new(axum::body::Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::try_from(content_type)?);
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::try_from(format!("inline; filename={}", disposition_value(file_name)))?,
    );

    Ok(response)
}

/// Symfony's `HeaderUtils::quote`: a token as is, anything else quoted.
fn disposition_value(file_name: &str) -> String {
    let is_token = !file_name.is_empty()
        && file_name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte));
    if is_token {
        return file_name.to_owned();
    }

    format!("\"{}\"", file_name.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `GetUserRequest`: `username` is a required string.
fn username(request: &SubsonicRequest) -> laravel::Result<&str> {
    request
        .string("username")
        .ok_or_else(|| SubsonicError::required_parameter_missing(None).into())
}

/// app/Http/Responses/Subsonic/Resources/UserResource.php.
async fn user_resource(user: &User) -> laravel::Result<serde_json::Value> {
    let role = user.role().await?;
    let is_admin = role == Role::Admin;
    let can_manage = is_admin || role == Role::Manager;

    Ok(json!({
        "username": user.email,
        "email": user.email,
        "scrobblingEnabled": true,
        "adminRole": is_admin,
        "settingsRole": true,
        "downloadRole": true,
        "uploadRole": can_manage,
        "playlistRole": true,
        "coverArtRole": can_manage,
        "commentRole": false,
        "podcastRole": true,
        "streamRole": true,
        "jukeboxRole": false,
        "shareRole": false,
    }))
}

/// `StreamController`: the song through section #5's [`Streamer`]. `maxBitRate` transcodes at that
/// bit rate unless `format` is `raw`, which never transcodes; `timeOffset` is read by no adapter.
pub async fn stream(request: &SubsonicRequest, user: &User, http: Request) -> laravel::Result<Response> {
    let id = validate_stream_request(request)?;
    let song = find_song(id, user).await?;
    user.authorize(SongPolicy::access, &song).await?;

    // `$request->integer('maxBitRate') ?: null`.
    let max_bit_rate = match request.input("maxBitRate") {
        Some(Input::Text(text)) => text.trim().parse::<i64>().ok(),
        Some(Input::Number(number)) => number.as_i64().or_else(|| number.as_f64().map(|float| float as i64)),
        _ => None,
    }
    .filter(|bit_rate| *bit_rate != 0);
    let wants_original = request.string("format") == Some("raw");
    let start_time = match request.input("timeOffset") {
        Some(Input::Text(text)) => text.trim().parse().unwrap_or_default(),
        Some(Input::Number(number)) => number.as_f64().unwrap_or_default(),
        _ => 0.0,
    };

    let config = RequestedStreamingConfig {
        transcode: max_bit_rate.is_some() && !wants_original,
        bit_rate: max_bit_rate,
        start_time,
        client_lossless_formats: Vec::new(),
        stream_original: wants_original,
    };

    let response = Streamer::new(song, Some(config)).await?.stream(http).await?;
    // A file that isn't there is the streamer's `abort(404)`, which a browser sees as koel's 404
    // page and a Subsonic client as code 70.
    if response.status() == StatusCode::NOT_FOUND {
        return Err(laravel::abort(404));
    }

    Ok(response)
}

/// `DownloadController`: the original file through section #5's download service, when
/// `ALLOW_DOWNLOAD` is on (code 50 otherwise).
pub async fn download(request: &SubsonicRequest, user: &User, http: Request) -> laravel::Result<Response> {
    let id = validate_id(request)?;
    if !laravel::config().section::<Koel>().allow_download {
        return Err(laravel::abort(403));
    }

    let song = find_song(id, user).await?;
    user.authorize(SongPolicy::access, &song).await?;

    match download_service::get_downloadable(&song).await? {
        Some(downloadable) => downloadable.to_response(&http).await,
        None => Err(laravel::abort(404)),
    }
}

/// `GetCoverArtController`: the id as an album, an artist, a podcast or a playlist, in that order.
/// A podcast's image is a redirect; any other image is the stored file with its name as the
/// ETag, or koel's default cover when there's no file.
pub async fn get_cover_art(request: &SubsonicRequest, user: &User, http: Request) -> laravel::Result<Response> {
    let id = validate_id(request)?;
    let viewer = Viewer::new(user, license::edition().await?).await?;

    let file_name = if let Some(album) = albums::find_one(id, &viewer).await? {
        album.model.cover
    } else if let Some(artist) = artists::find_one(id, &viewer).await? {
        artist
            .model
            .image
            .filter(|image| php::truthy(image))
            .or(artist.album_cover)
    } else if let Some(podcast) = Podcast::find(UuidKey::new(id)).await? {
        if php::truthy(&podcast.image) {
            return Ok(Response::new(Redirect::to(podcast.image)));
        }
        None
    } else if let Some(playlist) = Playlist::find(UuidKey::new(id)).await? {
        user.authorize(PlaylistPolicy::access, &playlist).await?;
        playlist.cover
    } else {
        return Err(SubsonicError::data_not_found(Some("Cover art not found.")).into());
    };

    let storage = laravel::resolve::<ImageStorage>().await?;
    let Some(bytes) = storage.get(file_name.as_deref()).await? else {
        return local::file_response(&resource_path("assets/img/covers/default.png"), &http).await;
    };
    let file_name = file_name.unwrap_or_default();

    // `setEtag($fileName)` and `isNotModified($request)`, which answers only GET and HEAD.
    let etag = if file_name.starts_with('"') {
        file_name.clone()
    } else {
        format!("\"{file_name}\"")
    };
    let cacheable = matches!(*http.method(), Method::GET | Method::HEAD);
    let not_modified = cacheable
        && http
            .header("if-none-match")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag.strip_prefix("W/").unwrap_or(&etag));

    let mut response = image_response(&file_name, bytes).await?;
    response
        .headers_mut()
        .insert(header::ETAG, HeaderValue::try_from(etag)?);
    if not_modified {
        // `setNotModified`: no body and none of the content headers.
        let (mut parts, _) = response.into_http().into_parts();
        parts.status = StatusCode::NOT_MODIFIED;
        for name in [header::CONTENT_TYPE, header::CONTENT_LENGTH] {
            parts.headers.remove(name);
        }
        return Ok(Response::from_http(axum::http::Response::from_parts(
            parts,
            axum::body::Body::empty(),
        )));
    }

    Ok(response)
}

/// `IdRequest`: `id` is a required string.
fn validate_id(request: &SubsonicRequest) -> laravel::Result<&str> {
    request
        .string("id")
        .ok_or_else(|| SubsonicError::required_parameter_missing(None).into())
}

/// `StreamRequest`: `IdRequest`'s rules, with `maxBitRate` a whole number at least 0 and
/// `timeOffset` a number at least 0 when present (a present but empty value fails them), and
/// `format` text.
fn validate_stream_request(request: &SubsonicRequest) -> laravel::Result<&str> {
    let id = validate_id(request);
    let number = |name: &str, integer: bool| match request.input(name) {
        None => true,
        Some(Input::Text(text)) => {
            is_numeric(text)
                && (!integer || is_int_text(text))
                && text.trim().parse::<f64>().is_ok_and(|value| value >= 0.0)
        }
        Some(Input::Number(number)) => {
            let value = number.as_f64().unwrap_or_default();
            (!integer || value.fract() == 0.0) && value >= 0.0
        }
        Some(_) => false,
    };
    let format = matches!(request.input("format"), None | Some(Input::Text(_)));

    if number("maxBitRate", true) && number("timeOffset", false) && format {
        id
    } else {
        Err(SubsonicError::required_parameter_missing(None).into())
    }
}

/// `SongRepository::getOne`: the song when the user may see it, else a 404 (code 70).
async fn find_song(id: &str, user: &User) -> laravel::Result<Song> {
    let viewer = Viewer::new(user, license::edition().await?).await?;

    songs::get_one_accessible_without_relations(id, &viewer).await
}
