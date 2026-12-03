//! `UploadSongController`: `POST api/upload` (`#[DisabledInDemo]`, which the route's middleware
//! applies).
//!
//! As in PHP, the form request is validated (422) before the `upload` policy (403) and the
//! storage's `assertSupported`. The file is moved to `artifact_path('tmp/<ULID>/<name>')` and handed
//! to `HandleSongUploadJob`: run inline, the route answers with the song and album; queued, it
//! answers `202` and the job broadcasts them.

use laravel::http::{Request, Response, UploadedFile};
use laravel::prelude::*;
use laravel::validation::{InvalidInput, invalid};
use serde_json::{Map, Value, json};

use crate::config::koel::Koel;
use crate::helpers::{TestableIdentifier, Ulid, artifact_path, php};
use crate::http::resources::{self, ResourceContext, load_album_relations};
use crate::http::{normalize_input, php_json, php_query};
use crate::jobs::{self, HandlePresignedSongUpload, HandleSongUpload};
use crate::media::storage::{self, StorageError};
use crate::media::upload::{DuplicateSongUpload, SongUploadFailed};
use crate::models::{Song, User};
use crate::policies::UserPolicy;
use crate::queries::Viewer;
use crate::repositories::{albums, songs};
use crate::rules::{SupportedAudioFile, is_supported_audio_file_name};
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

/// `PresignUploadController`: `POST api/upload/presign` (`#[DisabledInDemo]`, which the route's
/// middleware applies).
///
/// As in PHP, the form request is validated (422, [`validate_presign`]) before the `upload` policy
/// (403) and the storage's `assertSupported`, which leaves out the storage's `501` when it can't
/// presign. The answer is `PresignedUpload::toArray`: the pending key, the PUT URL, the headers to
/// send and when the URL expires.
pub async fn presign(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let (file_name, file_size) = validate_presign(&request)?;
    user.authorize(UserPolicy::upload, ()).await?;
    let storage = storage::configured()?;
    storage.assert_supported().await?;
    let Some(presigning) = storage.as_presigning() else {
        return Err(laravel::abort_with(
            501,
            "This storage does not support presigned uploads.",
        ));
    };

    let presigned = presigning.presign_upload(&file_name, file_size, &user).await?;

    Ok(php_json(&presigned.to_json()))
}

/// `CompletePresignedUploadController`: `POST api/upload/complete {key}` (`#[DisabledInDemo]`,
/// which the route's middleware applies).
///
/// As in PHP, the form request is validated (422) before the `upload` policy (403), the storage's
/// `assertSupported` and its `501`. Then the key must be the user's pending upload (403), the
/// location must be free (409), the object must be within `presigned_max_size` (413), and moving
/// it out of `pending/` must succeed (a failure is the `400` of
/// `SongUploadFailedException`). Then `HandlePresignedSongUploadJob`: run inline, the route
/// answers with the song and album (or the duplicate's `409`, or the upload's `400`); queued, it
/// answers `202` and the job broadcasts the outcome.
pub async fn complete(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let key = validate_complete(&request)?;
    user.authorize(UserPolicy::upload, ()).await?;
    let storage = storage::configured()?;
    storage.assert_supported().await?;
    let Some(presigning) = storage.as_presigning() else {
        return Err(laravel::abort_with(
            501,
            "This storage does not support presigned uploads.",
        ));
    };

    if !presigning.owns_upload_key(&key, &user) {
        return Err(laravel::abort_with(403, ""));
    }

    let location = presigning.location_from_key(&key);

    if songs::find_one_by_path(&location).await?.is_some() {
        return Err(laravel::abort_with(409, "This upload has already been completed."));
    }

    if presigning.size_of_upload(&key).await? > laravel::config().section::<Koel>().presigned_upload_max_size {
        return Err(laravel::abort_with(413, "The uploaded file is too large."));
    }

    if let Err(move_error) = presigning.move_upload_out_of_pending(&key).await {
        // PHP's `moveUploadOutOfPending` throws `SongUploadFailedException`, which renders its own
        // `400` and is unreported (`ShouldntReport`).
        tracing::error!(exception = %move_error, "{move_error}");

        return Ok(SongUploadFailed::from_message(Some("The uploaded file could not be stored.")).render());
    }

    if jobs::should_queue() {
        jobs::dispatch(HandlePresignedSongUpload {
            location: location.clone(),
            upload_key: key,
            uploader_id: user.id,
        })
        .await?;

        return Ok(StatusCode::ACCEPTED.into_response());
    }

    // PHP's `Dispatcher` runs the job inline and hands the caller its song, and its `failed` hook
    // before re-raising any error.
    match HandlePresignedSongUpload::upload(storage.as_ref(), &location, &user).await {
        Ok(song) => {
            let (song, album) = upload_response(&song, &user).await?;

            Ok(php_json(&json!({ "song": song, "album": album, "upload_key": null })))
        }
        Err(error) => {
            HandlePresignedSongUpload::on_failed(false, storage.as_ref(), &location, &key, Some(&user), &error).await?;

            if let Some(duplicate) = error.downcast_ref::<DuplicateSongUpload>() {
                return Ok(duplicate.render());
            }
            if let Some(failed) = error.downcast_ref::<SongUploadFailed>() {
                return Ok(failed.render());
            }

            Err(error)
        }
    }
}

/// `$request->all()`: the body's fields, then the query string's for the keys the body doesn't
/// have.
fn all_input(request: &Request) -> laravel::Result<Map<String, Value>> {
    let mut input: Map<String, Value> = request.parse()?;
    for (key, value) in php_query(request) {
        input.entry(key).or_insert(value);
    }

    Ok(input)
}

/// A field after `TrimStrings` and `ConvertEmptyStringsToNull`.
fn field(input: &Map<String, Value>, key: &str) -> Option<Value> {
    normalize_input(input.get(key).cloned())
}

/// Whether a value is empty for PHP's `required` rule: an empty list, or an object, which JSON
/// decodes into one.
fn is_empty(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

/// `PresignUploadRequest`'s rules as PHP's validator runs them on `file_name` and `file_size`:
/// `required` alone answers for an empty value, and no rule skips a later one's failure.
///
/// `SupportedAudioFileName` casts its value to text, so a non-empty list or object is PHP's
/// `Error` ("Array to string conversion", a 500) where a number, `true` or `false` fails `string`
/// and then the extension check.
fn validate_presign(request: &Request) -> laravel::Result<(String, u64)> {
    let input = all_input(request)?;
    let mut errors = InvalidInput::new();

    let file_name = match field(&input, "file_name") {
        None | Some(Value::Null) => {
            errors.add("file_name", "The file name field is required.");
            None
        }
        Some(value) if is_empty(&value) => {
            errors.add("file_name", "The file name field is required.");
            None
        }
        Some(Value::String(text)) => {
            if text.chars().count() > 255 {
                errors.add("file_name", "The file name may not be greater than 255 characters.");
            }
            if !is_supported_audio_file_name(&text) {
                errors.add("file_name", "Unsupported audio file");
            }
            Some(text)
        }
        Some(Value::Array(_) | Value::Object(_)) => return Err(laravel::Error::msg("Array to string conversion")),
        Some(_) => {
            errors.add("file_name", "The file name must be a string.");
            errors.add("file_name", "Unsupported audio file");
            None
        }
    };

    let file_size = match field(&input, "file_size") {
        None | Some(Value::Null) => {
            errors.add("file_size", "The file size field is required.");
            None
        }
        Some(value) if is_empty(&value) => {
            errors.add("file_size", "The file size field is required.");
            None
        }
        Some(value) => {
            let number = php::numeric(&value);
            let integer = php::filter_int(&value);
            if number.is_none() {
                errors.add("file_size", "The file size must be a number.");
            }
            if integer.is_none() {
                errors.add("file_size", "The file size must be an integer.");
            }

            // Laravel's `getSize`: the value when it's numeric, else an array's count or the
            // text's length. `true` is "1" and `false` is "".
            let size = match (&value, number) {
                (_, Some(number)) => number,
                (Value::Array(items), None) => items.len() as f64,
                (Value::Object(fields), None) => fields.len() as f64,
                (Value::Bool(true), None) => 1.0,
                (Value::String(text), None) => text.chars().count() as f64,
                _ => 0.0,
            };
            if size < 1.0 {
                errors.add("file_size", "The file size must be at least 1.");
            }
            let max = laravel::config().section::<Koel>().presigned_upload_max_size;
            if size > max as f64 {
                errors.add("file_size", format!("The file size may not be greater than {max}."));
            }

            match integer {
                Some(size) if errors.is_empty() => Some(size as u64),
                _ => None,
            }
        }
    };

    if !errors.is_empty() {
        return Err(errors.into());
    }

    match (file_name, file_size) {
        (Some(file_name), Some(file_size)) => Ok((file_name, file_size)),
        // A field's rules are skipped once `required` failed, so the 422 above answered.
        _ => unreachable!("a missing file name or file size answered with a 422"),
    }
}

/// `CompletePresignedUploadRequest`'s rules as PHP's validator runs them on `key`: `required`,
/// then `string`, each field's rules stopped by a `required` failure.
fn validate_complete(request: &Request) -> laravel::Result<String> {
    let input = all_input(request)?;
    let mut errors = InvalidInput::new();

    let key = match field(&input, "key") {
        Some(Value::String(key)) => Some(key),
        None | Some(Value::Null) => {
            errors.add("key", "The key field is required.");
            None
        }
        Some(value) if is_empty(&value) => {
            errors.add("key", "The key field is required.");
            None
        }
        Some(_) => {
            errors.add("key", "The key must be a string.");
            None
        }
    };

    match key {
        Some(key) => Ok(key),
        None => Err(errors.into()),
    }
}
