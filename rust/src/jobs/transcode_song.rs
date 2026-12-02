use laravel::queue::{Queueable, job};
use laravel::time::SignedDuration;

use crate::config::koel::Streaming;
use crate::models::Song;
use crate::services::transcoding::TranscodingStrategy;

/// The jobs' `TIMEOUT_MARGIN_SECONDS`: how much longer than ffmpeg a job may run.
const TIMEOUT_MARGIN_SECONDS: u64 = 30;

/// What stands in for PHP's `$timeout = 0` (no limit): the worker always applies a timeout, so a
/// century.
const NO_TIMEOUT_SECONDS: u64 = 100 * 365 * 24 * 60 * 60;

/// The jobs' `$timeout`: `TRANSCODE_TIMEOUT` plus 30 seconds, or `None` (no limit) when it's 0.
pub fn transcode_job_timeout(transcode_timeout: u64) -> Option<u64> {
    (transcode_timeout > 0).then(|| transcode_timeout + TIMEOUT_MARGIN_SECONDS)
}

/// The timeout the worker gives both jobs. PHP fixes it when the job is made, from the same
/// `TRANSCODE_TIMEOUT` this reads when the worker runs it.
fn worker_timeout() -> SignedDuration {
    let transcode_timeout = laravel::config().section::<Streaming>().transcode_timeout;
    let seconds = transcode_job_timeout(transcode_timeout).unwrap_or(NO_TIMEOUT_SECONDS);

    SignedDuration::from_secs(i64::try_from(seconds).unwrap_or(i64::MAX))
}

/// app/Jobs/TranscodeSongJob.php: makes the song's transcode at `bit_rate` kb/s through its
/// storage's strategy. Like PHP's job (`SerializesModels` without `DeleteWhenMissingModels`), it
/// fails when the song is gone by the time it runs.
#[derive(Queueable)]
pub struct TranscodeSong {
    pub song: Song,
    pub bit_rate: i64,
}

#[job(name = "koel.transcode-song", timeout = worker_timeout(), fail_when_missing_models)]
impl TranscodeSong {
    async fn handle(self) -> laravel::Result<()> {
        TranscodingStrategy::make(self.song.storage)
            .get_transcode_location(&self.song, self.bit_rate, None)
            .await?;

        Ok(())
    }
}

/// app/Jobs/CreateSongPreviewJob.php: makes the song's preview through its storage's strategy.
#[derive(Queueable)]
pub struct CreateSongPreview {
    pub song: Song,
}

#[job(name = "koel.create-song-preview", timeout = worker_timeout(), fail_when_missing_models)]
impl CreateSongPreview {
    async fn handle(self) -> laravel::Result<()> {
        TranscodingStrategy::make(self.song.storage)
            .get_preview_location(&self.song, None)
            .await?;

        Ok(())
    }
}
