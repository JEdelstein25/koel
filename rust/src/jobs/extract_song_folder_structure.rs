use laravel::queue::{Queueable, job};

use crate::models::Song;
use crate::services::media_browser::MediaBrowser;

/// app/Jobs/ExtractSongFolderStructureJob.php, for scans whose jobs are queued. A scan that runs
/// them inline calls its own [`MediaBrowser`] instead, which remembers the folders across songs.
#[derive(Queueable)]
pub struct ExtractSongFolderStructure {
    pub song: Song,
}

#[job(name = "koel.extract-song-folder-structure")]
impl ExtractSongFolderStructure {
    async fn handle(mut self) -> laravel::Result<()> {
        MediaBrowser::default()
            .maybe_create_folder_structure_for_song(&mut self.song)
            .await
    }
}
