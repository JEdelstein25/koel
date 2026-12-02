use laravel::queue::{Queueable, job};

use crate::media::analysis::AudioAnalyzer;
use crate::media::storage;
use crate::models::Song;

/// app/Jobs/AnalyzeSongAudioJob.php: analyzes a local copy of the song's file from its storage,
/// deleting the copy afterwards when the storage made a temporary one. Its timeout outlasts
/// ffmpeg's (`analysis::TIMEOUT_SECONDS`) by 30 seconds. A song deleted before the job runs
/// deletes the job, as PHP's `#[DeleteWhenMissingModels]` does.
#[derive(Queueable)]
pub struct AnalyzeSongAudio {
    pub song: Song,
}

#[job(name = "koel.analyze-song-audio", timeout = 330.seconds())]
impl AnalyzeSongAudio {
    async fn handle(self) -> laravel::Result<()> {
        self.analyze(&AudioAnalyzer::from_config()).await
    }
}

impl AnalyzeSongAudio {
    /// The job's work, with the analyzer given.
    ///
    /// # Errors
    ///
    /// Fails when the storage can't give a local copy or the analysis fails.
    pub async fn analyze(&self, analyzer: &AudioAnalyzer) -> laravel::Result<()> {
        let storage = storage::make(self.song.storage)?;
        let local_path = storage.local_path(&self.song.path).await?;

        let result = analyzer.analyze_song(&self.song, &local_path).await;

        if storage.must_delete_temporary_local_file_after_upload() {
            let _ = std::fs::remove_file(&local_path);
        }

        result
    }
}
