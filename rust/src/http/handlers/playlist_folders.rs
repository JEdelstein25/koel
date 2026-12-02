//! `PlaylistFolderController` and `PlaylistFolderPlaylistController`: the user's playlist folders,
//! and filing playlists in them.
//!
//! PHP binds the route's folder (404), then validates the form request (422), then authorizes
//! `own` (403), so the handlers take the request and do the same in that order. The form requests'
//! rules run as PHP's validator runs them: every rule of a field, reporting each failure, except
//! that a field's `exists` check is skipped once it has failed another rule.
//!
//! The resource routes PHP registers without a controller method (showing a folder, and listing,
//! showing or updating a folder's playlist) answer PHP's 500 and stay in PHP.

use laravel::db::{self, col};
use laravel::http::{NoContent, Request, Response, StatusCode};
use laravel::prelude::*;
use laravel::validation::{InvalidInput, Sometimes};
use serde_json::{Value, json};

use crate::helpers::php;
use crate::http::errors::route_model_not_found;
use crate::http::resources::serialize_date;
use crate::models::{PlaylistFolder, User, UuidKey};
use crate::policies::PlaylistFolderPolicy;
use crate::repositories::playlist_folders;
use crate::services::license;
use crate::services::playlist_folder_service::{self as service, FolderChanges};

/// `PlaylistFolderResource`.
pub(crate) fn resource(folder: &PlaylistFolder) -> Value {
    json!({
        "type": "playlist-folders",
        "id": folder.id.as_str(),
        "name": folder.name,
        "parent_id": folder.parent_id.as_ref().map(UuidKey::as_str),
        "user_id": folder.user_id,
        "created_at": serialize_date(folder.created),
    })
}

/// `GET api/playlist-folders`: the user's folders.
pub async fn index(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let folders = playlist_folders::get_all_owned_by(user.id).await?;

    Ok(crate::http::php_json(&Value::Array(
        folders.iter().map(resource).collect(),
    )))
}

/// `PlaylistFolderStoreRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct StoreFolder {
    name: Option<Value>,
    parent_id: Option<Value>,
}

/// `PlaylistFolderUpdateRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct UpdateFolder {
    name: Sometimes<Option<Value>>,
    parent_id: Sometimes<Option<Value>>,
}

/// `POST api/playlist-folders {name, parent_id?}`: a new folder, `201`.
pub async fn store(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input: StoreFolder = request.validate().await?;
    let mut errors = InvalidInput::new();
    let name = check_name(&mut errors, input.name.as_ref());
    let parent_id = check_parent_id(&mut errors, input.parent_id.as_ref(), &user).await?;
    if !errors.is_empty() {
        return Err(errors.into());
    }

    let name = name.expect("a valid name");
    let folder = service::create_folder(&user, &name, parent_id.as_deref()).await?;

    let mut response = crate::http::php_json(&resource(&folder));
    *response.status_mut() = StatusCode::CREATED;
    Ok(response)
}

/// `PUT|PATCH api/playlist-folders/{playlistFolder} {name?, parent_id?}`: renames or moves the
/// folder.
pub async fn update(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(mut folder) = PlaylistFolder::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "PlaylistFolder", &id);
    };

    let input: UpdateFolder = request.validate().await?;
    let mut errors = InvalidInput::new();
    let name = match &input.name {
        Sometimes::Missing => None,
        Sometimes::Present(name) => check_name(&mut errors, name.as_ref()),
    };
    let parent_id = match &input.parent_id {
        Sometimes::Missing => None,
        Sometimes::Present(parent_id) => Some(check_parent_id(&mut errors, parent_id.as_ref(), &user).await?),
    };
    if !errors.is_empty() {
        return Err(errors.into());
    }

    user.authorize(PlaylistFolderPolicy::own, &folder).await?;

    service::update_folder(&mut folder, FolderChanges { name, parent_id }).await?;

    Ok(crate::http::php_json(&resource(&folder)))
}

/// `DELETE api/playlist-folders/{playlistFolder}`.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(folder) = PlaylistFolder::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "PlaylistFolder", &id);
    };
    user.authorize(PlaylistFolderPolicy::own, &folder).await?;

    service::delete_folder(folder).await?;

    Ok(NoContent.into_response())
}

/// `PlaylistFolderPlaylistRequest`.
#[laravel::input]
#[validate(authenticated)]
pub struct FolderPlaylists {
    playlists: Option<Value>,
}

/// `POST api/playlist-folders/{playlistFolder}/playlists {playlists}`: files the playlists in the
/// folder.
pub async fn add_playlists(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(folder) = PlaylistFolder::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "PlaylistFolder", &id);
    };
    let playlists = playlists(&request, &user).await?;
    user.authorize(PlaylistFolderPolicy::own, &folder).await?;

    service::add_playlists_to_folder(&folder, &playlists).await?;

    Ok(NoContent.into_response())
}

/// `DELETE api/playlist-folders/{playlistFolder}/playlists {playlists}`: moves the playlists out
/// of the folder, to the top level.
pub async fn remove_playlists(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(folder) = PlaylistFolder::find(UuidKey::new(id.clone())).await? else {
        return route_model_not_found(&request, "PlaylistFolder", &id);
    };
    let playlists = playlists(&request, &user).await?;
    user.authorize(PlaylistFolderPolicy::own, &folder).await?;

    service::move_playlists_to_root_level(&folder, &playlists).await?;

    Ok(NoContent.into_response())
}

/// Laravel's `required`: `null`, blank text and an empty array fail.
fn is_empty(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => text.trim().is_empty(),
        Some(Value::Array(items)) => items.is_empty(),
        Some(Value::Object(fields)) => fields.is_empty(),
        _ => false,
    }
}

/// `name`: `required`, `string`, `max:191`. The name when it passes.
fn check_name(errors: &mut InvalidInput, name: Option<&Value>) -> Option<String> {
    if is_empty(name) {
        errors.add("name", "The name field is required.");
        return None;
    }
    let name = name.expect("not empty");

    if !name.is_string() {
        errors.add("name", "The name must be a string.");
    }
    // Laravel's `getSize` without a `numeric` rule: an array's count, else the text's length.
    let size = match name {
        Value::Array(items) => items.len(),
        Value::Object(fields) => fields.len(),
        value => php::string(value).unwrap_or_default().chars().count(),
    };
    if size > 191 {
        errors.add("name", "The name may not be greater than 191 characters.");
    }

    match name {
        Value::String(text) if size <= 191 => Some(text.clone()),
        _ => None,
    }
}

/// `parent_id`: `nullable`, `uuid`, and `exists` among the user's folders. The id when it passes
/// and isn't `null`.
async fn check_parent_id(
    errors: &mut InvalidInput,
    parent_id: Option<&Value>,
    user: &User,
) -> laravel::Result<Option<String>> {
    let Some(Value::String(parent_id)) = parent_id.filter(|value| !value.is_null()) else {
        if parent_id.is_some_and(|value| !value.is_null()) {
            errors.add("parent_id", "The parent id field must be a valid UUID.");
        }
        return Ok(None);
    };

    if !is_uuid(parent_id) {
        errors.add("parent_id", "The parent id field must be a valid UUID.");
        return Ok(None);
    }

    let exists = db::table("playlist_folders")
        .filter(col("id").eq(parent_id.as_str()))
        .filter(col("user_id").eq(user.id))
        .exists()
        .await?;
    if !exists {
        errors.add("parent_id", "The selected parent id is invalid.");
        return Ok(None);
    }

    Ok(Some(parent_id.clone()))
}

/// `Str::isUuid`: `8-4-4-4-12` hex digits in either case.
fn is_uuid(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();

    groups.iter().map(|group| group.len()).eq([8, 4, 4, 4, 12])
        && groups
            .iter()
            .all(|group| group.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// `PlaylistFolderPlaylistRequest`'s `playlists`: `required`, `array`, `AllPlaylistsAreAccessibleBy`
/// and `exists`, then `Arr::wrap`. `exists` never fails on its own: it runs only once the others
/// pass, and every playlist the user has exists.
async fn playlists(request: &Request, user: &User) -> laravel::Result<Vec<String>> {
    let input: FolderPlaylists = request.validate().await?;
    let mut errors = InvalidInput::new();

    if is_empty(input.playlists.as_ref()) {
        errors.add("playlists", "The playlists field is required.");
        return Err(errors.into());
    }
    let value = input.playlists.expect("not empty");

    if !matches!(value, Value::Array(_) | Value::Object(_)) {
        errors.add("playlists", "The playlists must be an array.");
    }

    // `Arr::wrap`, then `array_diff` against the keys, which compares the values as text.
    let wrapped: Vec<&Value> = match &value {
        Value::Array(items) => items.iter().collect(),
        Value::Object(fields) => fields.values().collect(),
        value => vec![value],
    };
    let mut ids = Vec::with_capacity(wrapped.len());
    for item in wrapped {
        if matches!(item, Value::Array(_) | Value::Object(_)) {
            // PHP's `array_diff` warns, which Laravel turns into an exception.
            return Err(laravel::Error::msg("Array to string conversion"));
        }
        ids.push(php::string(item).unwrap_or_default());
    }

    // `$user->playlists`: every playlist the user has a role in, which in Plus already includes
    // the ones they collaborate on.
    let accessible: Vec<String> = db::table("playlist_user")
        .filter(col("user_id").eq(user.id))
        .pluck("playlist_id")
        .await?;
    if ids.iter().any(|id| !accessible.contains(id)) {
        errors.add(
            "playlists",
            if license::is_plus().await? {
                "Not all playlists are accessible by the user"
            } else {
                "Not all playlists belong to the user"
            },
        );
    }

    if errors.is_empty() { Ok(ids) } else { Err(errors.into()) }
}
