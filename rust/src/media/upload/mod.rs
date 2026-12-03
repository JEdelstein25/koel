//! Uploads: app/Services/Upload/UploadService and app/Exceptions/SongUploadFailedException.
//!
//! An upload is stored through the storage driver, scanned from its local copy and written as the
//! uploader's song. A failure after the file was stored undoes the upload and becomes a
//! [`SongUploadFailed`], which `POST api/upload` answers with a `400`.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::enums::SongStorageType;
use crate::media::scanning::tags::UnreadableMediaFile;
use crate::media::scanning::thread;
use crate::media::storage::{SongFileInfo, SongStorage, UploadReference};
use crate::models::{Song, User};
use crate::repositories::{duplicate_uploads, songs};
use crate::services::library_summary_service;
use crate::services::license;
use crate::services::song_service::SongService;

mod duplicate;
pub use duplicate::{DuplicateSongUpload, detect_duplicate, discard, keep};

/// `SongUploadFailedException`: what a user sees when an upload can't be processed.
#[derive(Debug)]
pub struct SongUploadFailed {
    message: String,
    /// The error the upload failed with, when it wasn't given as a message.
    cause: Option<laravel::Error>,
}

impl SongUploadFailed {
    /// The user-facing message of `SongUploadFailedException::GENERIC_USER_FACING_MESSAGE`.
    pub const GENERIC_USER_FACING_MESSAGE: &'static str = "The file could not be processed.";

    /// `make($throwable)`: wraps the error, reporting it as PHP's `report($e)` does.
    pub fn from_error(error: laravel::Error) -> Self {
        tracing::error!(exception = %error, "{error}");

        Self {
            message: error.to_string(),
            cause: Some(error),
        }
    }

    /// `make($message)`: a failure with a message for the user; `None` is PHP's unknown error.
    pub fn from_message(message: Option<&str>) -> Self {
        Self {
            message: message
                .unwrap_or("An unknown error occurred while uploading the song.")
                .to_owned(),
            cause: None,
        }
    }

    /// `getUserFacingMessage`: the message itself when the failure was given as one or the file
    /// couldn't be read, otherwise the generic message, so storage and database errors stay
    /// hidden.
    pub fn user_facing_message(&self) -> &str {
        match &self.cause {
            Some(cause) if !cause.is::<UnreadableMediaFile>() => Self::GENERIC_USER_FACING_MESSAGE,
            _ => &self.message,
        }
    }

    /// `render`: `{"message": ...}` with `400`.
    pub fn render(&self) -> laravel::http::Response {
        let mut response = crate::http::php_json(&serde_json::json!({ "message": self.user_facing_message() }));
        *response.status_mut() = laravel::http::StatusCode::BAD_REQUEST;

        response
    }
}

impl fmt::Display for SongUploadFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SongUploadFailed {}

/// `handleUpload`: stores the file at `file_path` through `storage`, then processes it as
/// [`handle_stored_upload`] does.
///
/// # Errors
///
/// Fails as the storage does when the file can't be stored (such as without a media path), and
/// with a [`SongUploadFailed`] when it was stored but couldn't be processed.
pub async fn handle_upload(storage: &dyn SongStorage, file_path: &Path, uploader: &User) -> laravel::Result<Song> {
    let reference = storage.store_uploaded_file(file_path, uploader).await?;

    handle_stored_upload(storage, &reference, uploader).await
}

/// `handleStoredUpload`: detects a duplicate of the uploader's songs, then scans the stored file's
/// local copy into the uploader's song and marks the library changed. On any failure except a
/// [`DuplicateSongUpload`] the upload is undone and the error becomes a [`SongUploadFailed`].
/// Either way, a temporary local copy is deleted when the storage made one.
///
/// # Errors
///
/// Fails with a [`SongUploadFailed`], or with a [`DuplicateSongUpload`], which PHP re-throws as
/// its own exception: the upload stays stored, for the duplicate routes to keep or discard.
pub async fn handle_stored_upload(
    storage: &dyn SongStorage,
    reference: &UploadReference,
    uploader: &User,
) -> laravel::Result<Song> {
    let detection = detect_duplicate(storage, reference, uploader).await;
    if let Err(error) = detection {
        if storage.must_delete_temporary_local_file_after_upload() {
            let _ = std::fs::remove_file(&reference.local_path);
        }

        if !error.is::<DuplicateSongUpload>() {
            // PHP's `undoUpload` throwing would replace the failure; it then stays unreported.
            match storage.undo_upload(reference).await {
                Ok(()) => return Err(SongUploadFailed::from_error(error).into()),
                Err(undo_error) => return Err(undo_error),
            }
        }

        return Err(error);
    }

    let result = scan_and_store(reference, uploader, storage.storage_type()).await;
    let result = match result {
        Ok(song) => library_summary_service::mark_library_changed().await.map(|()| song),
        Err(error) => Err(error),
    };

    let result = match result {
        Ok(song) => Ok(song),
        Err(error) => {
            // PHP's `undoUpload` throwing would replace the failure; it then stays unreported.
            match storage.undo_upload(reference).await {
                Ok(()) => Err(SongUploadFailed::from_error(error).into()),
                Err(undo_error) => Err(undo_error),
            }
        }
    };

    if storage.must_delete_temporary_local_file_after_upload() {
        // `File::delete` ignores a file that's already gone.
        let _ = std::fs::remove_file(&reference.local_path);
    }

    result
}

/// `discardFailedStoredUpload`: deletes a stored upload at `location` unless a song or a pending
/// duplicate upload already points at it.
///
/// # Errors
///
/// Fails when the database lookup or storage deletion fails.
pub async fn discard_failed_stored_upload(storage: &dyn SongStorage, location: &str) -> laravel::Result<()> {
    let kept =
        songs::find_one_by_path(location).await?.is_some() || duplicate_uploads::exists_at_location(location).await?;

    if kept {
        return Ok(());
    }

    let info = SongFileInfo::from_location(location, storage.storage_type());
    storage.delete(&info.location, false).await
}

/// `ScansAndStoresSong::scanAndStore` on a scan thread (#245), which carries the request's audit
/// scope onto the scan thread so the song's writes are audited as PHP audits them.
async fn scan_and_store(
    reference: &UploadReference,
    uploader: &User,
    storage: SongStorageType,
) -> laravel::Result<Song> {
    let local_path: PathBuf = reference.local_path.clone();
    let location = reference.location.clone();
    let original_file_name = reference.original_file_name.clone();
    let owner = uploader.clone();
    let edition = license::edition().await?;

    thread::run(move || async move {
        SongService::new()
            .scan_and_store(&local_path, &location, &original_file_name, &owner, storage, edition)
            .await
    })
    .await
}
