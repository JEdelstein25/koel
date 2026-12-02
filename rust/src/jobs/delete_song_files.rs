use laravel::queue::{Queueable, job};

use crate::config::koel::Koel;
use crate::media::storage::{self, SongFileInfo};

/// app/Jobs/DeleteSongFilesJob.php: deletes each file from the storage `STORAGE_DRIVER` picks,
/// backing it up first when `BACKUP_ON_DELETE` is on. A file that can't be deleted is logged and
/// the rest still are; the job doesn't fail.
#[derive(Queueable)]
pub struct DeleteSongFiles {
    pub files: Vec<SongFileInfo>,
}

#[job(name = "koel.delete-song-files")]
impl DeleteSongFiles {
    async fn handle(self) -> laravel::Result<()> {
        let storage = storage::configured()?;
        let backup = laravel::config().section::<Koel>().backup_on_delete;

        for file in &self.files {
            if let Err(error) = storage.delete(&file.location, backup).await {
                tracing::error!(path = %file.location, exception = %error, "Failed to remove song file");
            }
        }

        Ok(())
    }
}
