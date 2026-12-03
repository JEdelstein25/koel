//! The duplicate upload routes: `GET`/`POST`/`DELETE api/duplicate-uploads` and
//! `POST`/`DELETE api/duplicate-uploads/{duplicateUpload}`
//! (FetchDuplicateUploadsController, KeepDuplicateUploadController, KeepAllDuplicateUploadsController,
//! DiscardDuplicateUploadController and DiscardAllDuplicateUploadsController, each `#[DisabledInDemo]`).
//!
//! As PHP's middleware order does, the one-item routes bind the upload (`404` when unknown), then
//! the demo check refuses (`403`, an admin passes), then the `own` policy answers (`403`).

use laravel::http::{NoContent, Request, Response};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::http::errors::route_model_not_found;
use crate::http::handlers::upload::upload_response;
use crate::http::middleware::refuse_in_demo;
use crate::http::php_json;
use crate::http::resources::duplicate_upload;
use crate::media::storage;
use crate::media::upload::{self, keep as keep_uploads};
use crate::models::User;
use crate::policies::DuplicateUploadPolicy;
use crate::repositories::duplicate_uploads;

/// `GET api/duplicate-uploads`: the signed-in user's duplicate uploads.
pub async fn index(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let uploads = duplicate_uploads::get_all_for_user(user.id).await?;

    Ok(php_json(&json!(
        uploads
            .iter()
            .map(|upload| {
                let song = upload.existing_song.try_loaded().and_then(|song| song.as_ref());
                duplicate_upload(upload, song)
            })
            .collect::<Vec<Value>>()
    )))
}

/// `POST api/duplicate-uploads/{duplicateUpload}`: keeps the duplicate, answering with its song and
/// album, or `404` when the row was gone (kept elsewhere under the lock).
pub async fn keep(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(upload) = duplicate_uploads::find_one(&id).await? else {
        return route_model_not_found(&request, "DuplicateUpload", &id);
    };
    refuse_in_demo(&request, 403, true).await?;
    user.authorize(DuplicateUploadPolicy::own, &upload).await?;

    let songs = match keep_uploads(storage::configured()?.as_ref(), &[upload]).await {
        Ok(songs) => songs,
        // A failed scan is `SongUploadFailedException`, which renders its own `400`.
        Err(error) => {
            if let Some(failed) = error.downcast_ref::<upload::SongUploadFailed>() {
                return Ok(failed.render());
            }

            return Err(error);
        }
    };
    let Some(song) = songs.first() else {
        return Err(laravel::abort_with(404, ""));
    };

    let (song, album) = upload_response(song, &user).await?;

    Ok(php_json(&json!({ "song": song, "album": album, "upload_key": null })))
}

/// `POST api/duplicate-uploads`: keeps all of the user's duplicate uploads, answering with their
/// songs and albums.
pub async fn keep_all(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    refuse_in_demo(&request, 403, true).await?;

    let uploads = duplicate_uploads::get_all_for_user(user.id).await?;
    // A failed scan is `SongUploadFailedException`, which renders its own `400` and abandons the
    // rest, as PHP's controller does.
    let songs = match keep_uploads(storage::configured()?.as_ref(), &uploads).await {
        Ok(songs) => songs,
        Err(error) => {
            if let Some(failed) = error.downcast_ref::<upload::SongUploadFailed>() {
                return Ok(failed.render());
            }

            return Err(error);
        }
    };

    let mut uploads = Vec::with_capacity(songs.len());
    for song in &songs {
        let (song, album) = upload_response(song, &user).await?;
        uploads.push(json!({ "song": song, "album": album, "upload_key": null }));
    }

    Ok(php_json(&Value::Array(uploads)))
}

/// `DELETE api/duplicate-uploads/{duplicateUpload}`: discards the duplicate, deleting its file.
pub async fn discard(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(upload) = duplicate_uploads::find_one(&id).await? else {
        return route_model_not_found(&request, "DuplicateUpload", &id);
    };
    refuse_in_demo(&request, 403, true).await?;
    user.authorize(DuplicateUploadPolicy::own, &upload).await?;

    upload::discard(vec![upload]).await?;

    Ok(NoContent.into_response())
}

/// `DELETE api/duplicate-uploads`: discards all of the user's duplicate uploads, deleting their
/// files.
pub async fn discard_all(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    refuse_in_demo(&request, 403, true).await?;

    upload::discard(duplicate_uploads::get_all_for_user(user.id).await?).await?;

    Ok(NoContent.into_response())
}
