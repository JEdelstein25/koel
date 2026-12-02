use laravel::queue::{Queueable, job};

use crate::services::transcoding::{TranscodeFileInfo, TranscodingStrategy};

/// app/Jobs/DeleteTranscodeFilesJob.php: deletes each transcode through the strategy of its song's
/// storage. A file that can't be deleted (including those of strategies Rust doesn't have yet,
/// #39) is logged and the rest still are; the job doesn't fail.
#[derive(Queueable)]
pub struct DeleteTranscodeFiles {
    pub files: Vec<TranscodeFileInfo>,
}

#[job(name = "koel.delete-transcode-files")]
impl DeleteTranscodeFiles {
    async fn handle(self) -> laravel::Result<()> {
        for file in &self.files {
            if let Err(error) =
                TranscodingStrategy::make(file.storage).delete_transcode_file(&file.location, file.storage)
            {
                tracing::error!(
                    location = %file.location,
                    storage = ?file.storage,
                    exception = %error,
                    "Failed to remove transcode file"
                );
            }
        }

        Ok(())
    }
}
