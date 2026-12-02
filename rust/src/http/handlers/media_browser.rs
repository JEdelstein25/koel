//! The media browser controllers (app/Http/Controllers/API/MediaBrowser): folders and the songs in
//! them. Each route is `#[RequiresPlus]`, so it runs behind
//! [`requires_plus`](crate::http::middleware::requires_plus).
//!
//! An unknown folder id is the media root, as PHP's `findOneByPublicId` gives `null` for it.

use laravel::http::{Request, Response};
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use serde_json::{Value, json};

use crate::enums::SongStorageType;
use crate::http::resources::{self, ResourceContext};
use crate::models::{Folder, User};
use crate::policies::FolderPolicy;
use crate::queries::Viewer;
use crate::repositories::folders;
use crate::repositories::songs::{self, LIST_SIZE_LIMIT, SongRow};
use crate::services::license;
use crate::services::media_browser::SubfolderView;

/// `GET api/browse/folders?folder=` (`FetchSubfoldersController`): the folder, the folders above
/// it and its subfolders.
pub async fn subfolders(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let folder = browsable_folder(&user, crate::http::query_input(&request, "folder")).await?;
    let view = SubfolderView::of(folder, user.id).await?;
    let render = |folder: &Folder| resources::folder(folder, view.uploader(folder), Some(user.id));

    Ok(crate::http::php_json(&json!({
        "current": view.current.as_ref().map_or(Value::Null, render),
        "ancestors": view.ancestors.iter().map(render).collect::<Vec<_>>(),
        "subfolders": view.subfolders.iter().map(render).collect::<Vec<_>>(),
    })))
}

/// `GET api/browse/songs?folder=&cursor=` (`PaginateFolderSongsController`): a cursor page of the
/// local songs directly in the folder.
pub async fn paginate_songs(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    // PaginateFolderSongsRequest: both are `sometimes|nullable|string`, so only an array fails.
    let mut errors = InvalidInput::new();
    for name in ["cursor", "folder"] {
        if has_array_input(&request, name) {
            errors.add(name, format!("The {name} field must be a string."));
        }
    }
    if !errors.is_empty() {
        return Err(errors.into());
    }

    let folder = browsable_folder(&user, crate::http::query_input(&request, "folder")).await?;
    let edition = license::edition().await?;
    let viewer = Viewer::new(&user, edition).await?;
    let cursor = crate::http::query_input(&request, "cursor");

    let page = songs::paginate_in_folder(
        cursor.as_deref(),
        folder.as_ref().map(|folder| folder.id.as_str()),
        &viewer,
    )
    .await?;
    let data = song_files(&page.items, &user, edition).await?;

    Ok(crate::http::php_json(&resources::cursor_paginated(
        &page,
        data,
        &request.url(),
    )))
}

/// `GET api/songs/in-folder?folder=` (`FetchFolderSongsController`): up to 500 songs directly in
/// the folder, by path.
pub async fn songs_in_folder(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let folder = browsable_folder(&user, crate::http::query_input(&request, "folder")).await?;
    let edition = license::edition().await?;
    let viewer = Viewer::new(&user, edition).await?;

    let rows = songs::get_in_folder(
        folder.as_ref().map(|folder| folder.id.as_str()),
        LIST_SIZE_LIMIT,
        &viewer,
    )
    .await?;

    Ok(crate::http::php_json(&Value::Array(
        song_files(&rows, &user, edition).await?,
    )))
}

#[laravel::input]
#[validate(authenticated)]
pub struct SongsByFolders {
    /// One folder id or a list of them (`Arr::wrap`).
    folders: Option<Value>,
}

/// `POST api/songs/by-folders {folders}` (`FetchRecursiveFolderSongsController`): up to 500 songs
/// in the folders the user may browse and the folders below them, by path. Other folders are left
/// out rather than refused.
pub async fn songs_by_folders(
    Authenticated(user): Authenticated<User>,
    Valid(input): Valid<SongsByFolders>,
) -> laravel::Result<Response> {
    let ids: Vec<String> = match input.folders {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.iter().filter_map(id_text).collect(),
        Some(other) => id_text(&other).into_iter().collect(),
    };
    let edition = license::edition().await?;
    let viewer = Viewer::new(&user, edition).await?;

    let found = folders::get_by_public_ids(&ids, user.id).await?;
    let paths: Vec<Option<&str>> = found.iter().map(|folder| Some(folder.path.as_str())).collect();
    let rows = songs::get_under_paths(&paths, LIST_SIZE_LIMIT, false, &viewer).await?;

    Ok(crate::http::php_json(&Value::Array(
        song_files(&rows, &user, edition).await?,
    )))
}

/// The folder with the public id, if any, once `FolderPolicy::browse` allows it.
async fn browsable_folder(user: &User, id: Option<String>) -> laravel::Result<Option<Folder>> {
    let folder = folders::find_one_by_public_id(id.as_deref()).await?;
    if let Some(folder) = &folder {
        user.authorize(FolderPolicy::browse, folder).await?;
    }

    Ok(folder)
}

/// `SongFileResource::collection`. PHP's resource asserts each song is stored locally and fails
/// the request otherwise.
async fn song_files(rows: &[SongRow], user: &User, edition: crate::enums::Edition) -> laravel::Result<Vec<Value>> {
    if rows.iter().any(|row| row.model.storage != SongStorageType::Local) {
        return Err(laravel::Error::msg("Expected a value to be true. Got: false"));
    }

    let context = ResourceContext::for_user(user, edition).await?;

    Ok(rows.iter().map(|row| resources::song_file(row, &context)).collect())
}

/// Whether the query string sends `name` as an array (`name[]=..` or `name[key]=..`).
fn has_array_input(request: &Request, name: &str) -> bool {
    let Some(query) = request.uri().query() else {
        return false;
    };

    url::form_urlencoded::parse(query.as_bytes()).any(|(key, _)| {
        key.strip_prefix(name)
            .is_some_and(|rest| rest.starts_with('[') && rest.contains(']'))
    })
}

/// A folder id as PHP's `whereIn` binds it: strings and numbers.
fn id_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}
