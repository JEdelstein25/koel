//! app/Jobs/HandlePresignedSongUploadJob.php: processes a file a presigned upload moved out of the
//! bucket's `pending/` directory, through the storage `STORAGE_DRIVER` picks. Queued, it broadcasts
//! the song and album, the duplicate, or the failure to the uploader, whose browser waits for them
//! after the route's `202`; run inline, the route answers with them instead. Like PHP's
//! `SerializesModels`, the payload names the uploader, who the job loads when it runs.

use laravel::queue::{Attempt, Queueable, job};

use crate::events::{SongUploadDuplicated, SongUploadFailed, SongUploaded};
use crate::http::handlers::upload::upload_response;
use crate::http::resources::duplicate_upload;
use crate::media::upload::{DuplicateSongUpload, SongUploadFailed as UploadFailure};
use crate::media::{storage, upload};
use crate::models::{Song, User};

#[derive(Queueable)]
pub struct HandlePresignedSongUpload {
    pub location: String,
    pub upload_key: String,
    pub uploader_id: i64,
}

#[job(name = "koel.handle-presigned-song-upload")]
impl HandlePresignedSongUpload {
    async fn handle(self, attempt: &Attempt) -> laravel::Result<()> {
        let uploader = User::find_or_fail(self.uploader_id).await?;
        let storage = storage::configured()?;

        Self::run(
            storage.as_ref(),
            &self.location,
            &self.upload_key,
            &uploader,
            super::was_queued(attempt),
        )
        .await?;

        Ok(())
    }

    async fn failed(self, attempt: &Attempt, error: &laravel::Error) -> laravel::Result<()> {
        let storage = storage::configured()?;
        let uploader = User::find(self.uploader_id).await?;

        Self::on_failed(
            super::was_queued(attempt),
            storage.as_ref(),
            &self.location,
            &self.upload_key,
            uploader.as_ref(),
            error,
        )
        .await
    }

    /// The job's work: `UploadService::handleStoredUpload` on the configured storage, from the
    /// local copy the storage makes of the location.
    ///
    /// # Errors
    ///
    /// Fails as [`upload::handle_stored_upload`] does.
    pub async fn upload(storage: &dyn storage::SongStorage, location: &str, uploader: &User) -> laravel::Result<Song> {
        let reference = storage::UploadReference {
            location: location.to_owned(),
            local_path: storage.local_path(location).await?,
            original_file_name: storage.original_file_name(location),
        };

        upload::handle_stored_upload(storage, &reference, uploader).await
    }

    /// The job's `handle` shared with the route's synchronous run: processes the upload at
    /// `location`, broadcasting the song (or the duplicate) to the uploader only when it was
    /// queued, as PHP's `Dispatcher` runs it inline otherwise. Returns the song, or `None` for a
    /// duplicate a queued run reported instead.
    ///
    /// # Errors
    ///
    /// Fails as the upload does; a duplicate when it wasn't queued, as PHP re-throws it.
    pub async fn run(
        storage: &dyn storage::SongStorage,
        location: &str,
        upload_key: &str,
        uploader: &User,
        was_queued: bool,
    ) -> laravel::Result<Option<Song>> {
        let song = Self::upload(storage, location, uploader).await;

        match song {
            Ok(song) => {
                if was_queued {
                    let (song_json, album_json) = upload_response(&song, uploader).await?;
                    let owner = match song.owner_id {
                        Some(id) if id != uploader.id => User::find_or_fail(id).await?,
                        _ => uploader.clone(),
                    };
                    SongUploaded::new(
                        owner.public_id.clone().unwrap_or_default(),
                        song_json,
                        album_json,
                        Some(upload_key.to_owned()),
                    )
                    .dispatch()
                    .await?;
                }

                Ok(Some(song))
            }
            Err(error) => {
                if was_queued && let Some(duplicate) = error.downcast_ref::<DuplicateSongUpload>() {
                    SongUploadDuplicated::new(
                        uploader.public_id.clone().unwrap_or_default(),
                        upload_key,
                        duplicate_upload(&duplicate.upload, duplicate.existing_song()),
                    )
                    .dispatch()
                    .await?;

                    return Ok(None);
                }

                Err(error)
            }
        }
    }

    /// The job's `failed`: deletes the stored upload unless a song or a pending duplicate keeps it
    /// (PHP's `rescue` ignores that failure), and, when the run was queued, tells the uploader why
    /// it failed.
    ///
    /// # Errors
    ///
    /// Fails when broadcasting fails; a discarded upload's errors are only reported.
    pub async fn on_failed(
        was_queued: bool,
        storage: &dyn storage::SongStorage,
        location: &str,
        upload_key: &str,
        uploader: Option<&User>,
        error: &laravel::Error,
    ) -> laravel::Result<()> {
        if let Err(discard_error) = upload::discard_failed_stored_upload(storage, location).await {
            tracing::error!(exception = %discard_error, "{discard_error}");
        }

        if !was_queued {
            return Ok(());
        }

        let Some(uploader) = uploader else {
            return Ok(());
        };

        let message = error
            .downcast_ref::<UploadFailure>()
            .map(|failure| failure.user_facing_message().to_owned())
            .unwrap_or_else(|| UploadFailure::GENERIC_USER_FACING_MESSAGE.to_owned());

        SongUploadFailed::new(uploader.public_id.clone().unwrap_or_default(), upload_key, message)
            .dispatch()
            .await?;

        Ok(())
    }
}
