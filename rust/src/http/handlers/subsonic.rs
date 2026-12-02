//! The Subsonic endpoints Rust serves (app/Http/Controllers/Subsonic), dispatched by
//! `app::http::subsonic`, which authenticated `user`.

use laravel::http::Response;
use serde_json::json;

use crate::http::subsonic::{SubsonicRequest, response};
use crate::models::User;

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
