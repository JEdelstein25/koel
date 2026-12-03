//! app/Services/Upload/DuplicateUploadService.php, app/Exceptions/DuplicateSongUploadException.php
//! and app/Http/Resources/DuplicateUploadResource.php.
//!
//! An upload whose file the uploader already has is kept as a [`DuplicateUpload`] row for them to
//! resolve: [`detect_duplicate`] runs in the upload flow before the scan, [`keep`] scans a kept
//! duplicate's file into a song as the upload's, and [`discard`] queues [`DeleteSongFiles`] for the
//! files and removes the rows.

use std::fmt;

use laravel::cache;
use laravel::model::create;
use laravel::time::ToSpan;

use crate::http::php_json;
use crate::http::resources::duplicate_upload;
use crate::jobs::DeleteSongFiles;
use crate::media::scanning::tags::{self, file_hash as xxh128_file_hash};
use crate::media::scanning::thread;
use crate::media::storage::{SongFileInfo, SongStorage, UploadReference};
use crate::media::upload::SongUploadFailed;
use crate::models::{DuplicateUpload, Song, User};
use crate::repositories::{duplicate_uploads, songs};
use crate::services::library_summary_service;
use crate::services::license;
use crate::services::song_service::SongService;

/// `DuplicateUploadService::KEEP_LOCK_SECONDS`.
const KEEP_LOCK_SECONDS: i64 = 600;

/// `DuplicateSongUploadException`: the upload duplicates a song the user already has. Like PHP's
/// exception it carries the row it created, which its `render` turns into the `409` body.
#[derive(Debug)]
pub struct DuplicateSongUpload {
    pub upload: DuplicateUpload,
    existing_song: Option<Song>,
    message: String,
}

impl fmt::Display for DuplicateSongUpload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DuplicateSongUpload {}

impl DuplicateSongUpload {
    /// `create`: the exception's message names the uploaded file.
    fn new(file_path: &str, existing_song: Option<Song>, upload: DuplicateUpload) -> Self {
        Self {
            upload,
            existing_song,
            message: format!("\"{}\" already exists in your library.", basename(file_path)),
        }
    }

    /// The song the upload duplicates, when the uploader already had one.
    pub fn existing_song(&self) -> Option<&Song> {
        self.existing_song.as_ref()
    }

    /// `render`: the duplicate upload as JSON with `409`.
    pub fn render(&self) -> laravel::http::Response {
        let mut response = php_json(&duplicate_upload(&self.upload, self.existing_song()));
        *response.status_mut() = laravel::http::StatusCode::CONFLICT;

        response
    }
}

/// `detectDuplicate`: when the uploader's `detectDuplicateUploads` preference is on and they
/// already have a song with the file's xxh128 or legacy md5 hash, records the duplicate and
/// raises [`DuplicateSongUpload`].
///
/// # Errors
///
/// Fails as the row's create does, and with [`DuplicateSongUpload`] for a duplicate.
pub async fn detect_duplicate(
    storage: &dyn SongStorage,
    reference: &UploadReference,
    uploader: &User,
) -> laravel::Result<()> {
    if !uploader.decoded_preferences()?.detect_duplicate_uploads {
        return Ok(());
    }

    // PHP hashes the file twice, as xxh128 (`ScanInformation::FILE_HASH_ALGORITHM`) and as the
    // legacy md5, and looks the owner's songs up by either. A hash PHP can't read binds as `false`
    // and so never matches a song; a failed read here skips it.
    let hashes: Vec<String> = [
        xxh128_file_hash(&reference.local_path).ok(),
        tags::md5_file_hash(&reference.local_path).ok(),
    ]
    .into_iter()
    .flatten()
    .collect();

    let Some(existing_song) = songs::find_by_any_hash(&hashes, uploader.id).await? else {
        return Ok(());
    };

    let duplicate = create!(DuplicateUpload {
        user_id: uploader.id,
        existing_song_id: Some(existing_song.id.clone()),
        location: reference.location.clone(),
        file_name: Some(reference.original_file_name.clone()),
        storage: storage.storage_type(),
    })
    .await?;

    Err(DuplicateSongUpload::new(&reference.local_path.to_string_lossy(), Some(existing_song), duplicate).into())
}

/// `keep`: scans each upload's file into the uploader's library, under the upload's per-ID lock so
/// two keeps of the same upload don't both run. Uploads whose row was deleted meanwhile, or whose
/// lock is held, are skipped.
///
/// # Errors
///
/// Fails as the database, cache or storage does, or as [`SongUploadFailed`] when a scan fails.
pub async fn keep(storage: &dyn SongStorage, uploads: &[DuplicateUpload]) -> laravel::Result<Vec<Song>> {
    let mut kept = Vec::new();

    for upload in uploads {
        let lock = cache::lock(
            &format!("keep-duplicate-upload.{}", upload.id),
            KEEP_LOCK_SECONDS.seconds(),
        )?;
        // Under the lock the row may have been deleted already; `None` then, and no song.
        let kept_song = lock
            .get(async || {
                Ok(
                    if duplicate_uploads::find_one(&upload.id.to_string()).await?.is_some() {
                        Some(keep_one(storage, upload).await?)
                    } else {
                        None
                    },
                )
            })
            .await?;

        if let Some(Some(song)) = kept_song {
            kept.push(song);
        }
    }

    Ok(kept)
}

/// `keepOne`: scans the stored file as a song of the upload's user, under its stored file name or
/// the storage's original name, marks the library changed and deletes the row.
///
/// # Errors
///
/// Fails as [`SongUploadFailed`] when the scan fails, and as the database, cache or storage
/// otherwise.
async fn keep_one(storage: &dyn SongStorage, upload: &DuplicateUpload) -> laravel::Result<Song> {
    let local_file_path = storage.local_path(&upload.location).await?;
    let file_name = upload
        .file_name
        .clone()
        .unwrap_or_else(|| storage.original_file_name(&upload.location));
    let owner = User::find_or_fail(upload.user_id).await?;
    let location = upload.location.clone();
    let storage_type = storage.storage_type();
    let edition = license::edition().await?;

    let scan = thread::run({
        let local_file_path = local_file_path.clone();
        move || async move {
            SongService::new()
                .scan_and_store(&local_file_path, &location, &file_name, &owner, storage_type, edition)
                .await
        }
    })
    .await;

    // PHP's `finally`: the temporary local copy goes either way.
    if storage.must_delete_temporary_local_file_after_upload() {
        let _ = std::fs::remove_file(&local_file_path);
    }

    let song = match scan {
        Ok(song) => song,
        Err(error) => return Err(SongUploadFailed::from_error(error).into()),
    };

    library_summary_service::mark_library_changed().await?;
    upload.clone().delete().await?;

    Ok(song)
}

/// `discard`: queues [`DeleteSongFiles`] for each upload's file and deletes the rows.
///
/// # Errors
///
/// Fails when the job can't be dispatched (or run, on the sync queue) or a row can't be deleted.
pub async fn discard(uploads: Vec<DuplicateUpload>) -> laravel::Result<()> {
    let files = uploads
        .iter()
        .map(|upload| SongFileInfo::from_location(&upload.location, upload.storage))
        .collect();

    crate::jobs::dispatch(DeleteSongFiles { files }).await?;

    for upload in uploads {
        upload.delete().await?;
    }

    Ok(())
}

/// PHP's `basename()`: the last path component, trailing slashes aside.
fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');

    trimmed.rsplit('/').next().unwrap_or(trimmed)
}
