//! `UploadSongController`: `POST api/upload` (`#[DisabledInDemo]`, which the route's middleware
//! applies).
//!
//! As in PHP, the form request is validated (422) before the `upload` policy (403) and the
//! storage's `assertSupported`. The file is moved to `artifact_path('tmp/<ULID>/<name>')` and handed
//! to `HandleSongUploadJob`: run inline, the route answers with the song and album; queued, it
//! answers `202` and the job broadcasts them.

use laravel::http::{Request, Response, UploadedFile};
use laravel::prelude::*;
use laravel::validation::invalid;
use serde_json::{Value, json};

use crate::helpers::{TestableIdentifier, Ulid, artifact_path};
use crate::http::resources::{self, ResourceContext, load_album_relations};
use crate::http::{normalize_input, php_json};
use crate::jobs::{self, HandleSongUpload};
use crate::media::storage::{self, StorageError};
use crate::media::upload::{DuplicateSongUpload, SongUploadFailed};
use crate::models::{Song, User};
use crate::policies::UserPolicy;
use crate::queries::Viewer;
use crate::repositories::{albums, songs};
use crate::rules::SupportedAudioFile;
use crate::services::license;

/// `file` as any input but a file: the body's (and query's) values, files left out.
#[laravel::input]
pub struct NonFileInput {
    file: Option<Value>,
}

/// `UploadSongRequest`, once `file` is a file or missing.
#[laravel::input]
#[validate(authenticated)]
pub struct UploadSong {
    #[validate(required, SupportedAudioFile)]
    file: UploadedFile,
}

/// `POST api/upload {file}`: the uploaded song and its album (`SongUploadResponse`), `202` when the
/// upload is queued, `403` without a media path for local storage, and `400` with the reason when
/// the file was stored but couldn't be processed.
pub async fn store(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let input = validate(&request).await?;
    user.authorize(UserPolicy::upload, ()).await?;
    storage::configured()?.assert_supported().await?;

    let file_path = move_upload(&input.file)?;

    if jobs::should_queue() {
        jobs::dispatch(HandleSongUpload {
            file_path,
            uploader_id: user.id,
        })
        .await?;

        return Ok(StatusCode::ACCEPTED.into_response());
    }

    let song = match HandleSongUpload::upload(&file_path, &user).await {
        Ok(song) => song,
        Err(error) => {
            if let Some(duplicate) = error.downcast_ref::<DuplicateSongUpload>() {
                return Ok(duplicate.render());
            }
            if let Some(failed) = error.downcast_ref::<SongUploadFailed>() {
                return Ok(failed.render());
            }
            // `MediaPathNotSetException` has no message.
            if error.downcast_ref::<StorageError>() == Some(&StorageError::MediaPathNotSet) {
                return Err(laravel::abort_with(403, ""));
            }
            return Err(error);
        }
    };

    let (song, album) = upload_response(&song, &user).await?;

    Ok(php_json(&json!({ "song": song, "album": album, "upload_key": null })))
}

/// `UploadSongRequest`'s rules as PHP's validator runs them on `file` after `TrimStrings` and
/// `ConvertEmptyStringsToNull`: an empty value (null, empty text or an empty list) fails `required`
/// alone, and any other value but a file fails `file` and then `SupportedAudioFile`'s
/// `getRealPath()` call, PHP's `Error` (a 500).
async fn validate(request: &Request) -> laravel::Result<UploadSong> {
    let given = request
        .parse::<NonFileInput>()
        .ok()
        .and_then(|input| normalize_input(input.file));

    match given {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) if items.is_empty() => invalid!(file => "The file field is required."),
        Some(Value::Object(fields)) if fields.is_empty() => invalid!(file => "The file field is required."),
        Some(_) => {
            return Err(laravel::Error::msg(
                "Error: Call to a member function getRealPath() on a non-file value",
            ));
        }
    }

    Ok(request.validate().await?)
}

/// `$request->file->move(artifact_path('tmp/' . Ulid::generate()), getClientOriginalName())`, then
/// the moved file's real path.
fn move_upload(file: &UploadedFile) -> laravel::Result<std::path::PathBuf> {
    let directory = artifact_path(Some(&format!("tmp/{}/", Ulid::generate())), true)?;
    let destination = directory.join(file.client_name());

    // The upload's temporary file is deleted after the request unless it was moved away.
    if std::fs::rename(file.path(), &destination).is_err() {
        std::fs::copy(file.path(), &destination)?;
    }

    Ok(std::fs::canonicalize(destination)?)
}

/// `SongUploadResponse::toArray()`'s song and album: the song as the uploader sees it, rendered
/// for its owner, and its album rendered for the album's owner.
///
/// # Errors
///
/// Fails when the song or album can't be loaded.
pub async fn upload_response(song: &Song, uploader: &User) -> laravel::Result<(Value, Value)> {
    let edition = license::edition().await?;
    let viewer = Viewer::new(uploader, edition).await?;

    let row = songs::find_one(song.id.as_str(), &viewer)
        .await?
        .ok_or_else(|| crate::http::errors::model_not_found_error("Song", song.id.as_str()))?;
    let owner = match row.model.owner_id {
        Some(id) if id != uploader.id => User::find_or_fail(id).await?,
        _ => uploader.clone(),
    };
    let song_json = resources::song(&row, &ResourceContext::for_user(&owner, edition).await?);

    let album_id = row.model.album_id.as_ref().map(|id| id.as_str()).unwrap_or_default();
    let albums = load_album_relations(vec![albums::get_one(album_id, &viewer).await?]).await?;
    let album = &albums[0];
    let album_owner = match album.model.user_id {
        Some(id) if id != owner.id => User::find_or_fail(id).await?,
        _ => owner.clone(),
    };
    let album_json = resources::album(album, &ResourceContext::for_user(&album_owner, edition).await?);

    Ok((song_json, album_json))
}
