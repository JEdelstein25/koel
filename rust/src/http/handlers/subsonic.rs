//! The Subsonic endpoints Rust serves (app/Http/Controllers/Subsonic), dispatched by
//! `app::http::subsonic`, which authenticated `user`.

use laravel::http::header::HeaderValue;
use laravel::http::{Response, header};
use serde_json::json;

use crate::http::subsonic::{SubsonicError, SubsonicRequest, response};
use crate::media::image::ImageStorage;
use crate::models::{Role, User};
use crate::policies::UserPolicy;
use crate::repositories::users;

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
    let file_name = file_name.unwrap_or_default();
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
