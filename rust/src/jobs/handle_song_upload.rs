use std::path::PathBuf;

use laravel::queue::{Attempt, Queueable, job};
use serde_json::Value;

use crate::events::SongUploaded;
use crate::http::handlers::upload::upload_response;
use crate::media::{storage, upload};
use crate::models::{Song, User};

/// app/Jobs/HandleSongUploadJob.php: processes a file `POST api/upload` moved to the artifacts
/// path, through the storage `STORAGE_DRIVER` picks. Queued, it broadcasts the song and album to
/// the uploader, whose browser waits for them after the route's `202`; run inline, the route
/// answers with them instead. Like PHP's `SerializesModels`, the payload names the uploader, who
/// the job loads when it runs.
#[derive(Queueable)]
pub struct HandleSongUpload {
    pub file_path: PathBuf,
    pub uploader_id: i64,
}

#[job(name = "koel.handle-song-upload")]
impl HandleSongUpload {
    async fn handle(self, attempt: &Attempt) -> laravel::Result<()> {
        let uploader = User::find_or_fail(self.uploader_id).await?;
        let song = Self::upload(&self.file_path, &uploader).await?;

        if super::was_queued(attempt) {
            let (song_json, album_json) = upload_response(&song, &uploader).await?;
            let owner = match song.owner_id {
                Some(id) if id != uploader.id => User::find_or_fail(id).await?,
                _ => uploader,
            };
            broadcast(&owner, song_json, album_json, None).await?;
        }

        Ok(())
    }
}

impl HandleSongUpload {
    /// The job's work: `UploadService::handleUpload` on the configured storage.
    ///
    /// # Errors
    ///
    /// Fails as [`upload::handle_upload`] does.
    pub async fn upload(file_path: &std::path::Path, uploader: &User) -> laravel::Result<Song> {
        upload::handle_upload(storage::configured()?.as_ref(), file_path, uploader).await
    }
}

/// `SongUploadResponse` on the owner's channel. `upload_key` is set for a presigned upload.
async fn broadcast(owner: &User, song: Value, album: Value, upload_key: Option<String>) -> laravel::Result<()> {
    SongUploaded::new(owner.public_id.clone().unwrap_or_default(), song, album, upload_key)
        .dispatch()
        .await?;

    Ok(())
}
