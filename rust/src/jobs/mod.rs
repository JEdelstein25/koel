//! Queued jobs.
//!
//! Jobs go to `QUEUE_CONNECTION` (`sync`, `database`, `redis` or `sqs`, as in config/queue.php),
//! on the queue `config::queue::RUST_QUEUE`, never PHP's: PHP and Rust workers share the `jobs`
//! table and the Redis server while both backends run, and neither can run the other's payloads.
//! Jobs that fail for good land in PHP's `failed_jobs` table.

mod album_covers;
mod analyze_song_audio;
pub mod database;
mod delete_podcast_if_no_subscribers;
mod delete_song_files;
mod delete_transcode_files;
mod delete_user;
mod extract_song_folder_structure;
mod fetch_encyclopedia_information;
mod handle_presigned_song_upload;
mod handle_song_upload;
mod run_command;
mod scrobble;
mod transcode_song;

pub use album_covers::{GenerateAlbumSmallCover, GenerateAlbumThumbnail};
pub use analyze_song_audio::AnalyzeSongAudio;
pub use delete_podcast_if_no_subscribers::DeletePodcastIfNoSubscribers;
pub use delete_song_files::DeleteSongFiles;
pub use delete_transcode_files::DeleteTranscodeFiles;
pub use delete_user::DeleteUser;
pub use extract_song_folder_structure::ExtractSongFolderStructure;
pub use fetch_encyclopedia_information::{FetchAlbumInformation, FetchArtistInformation};
pub use handle_presigned_song_upload::HandlePresignedSongUpload;
pub use handle_song_upload::HandleSongUpload;
pub use run_command::RunCommand;
pub use scrobble::Scrobble;
pub use transcode_song::{CreateSongPreview, TranscodeSong, transcode_job_timeout};

use laravel::config::queue::ConnectionConfig;
use laravel::db::{Builder, values};
use laravel::event::{Event, listener};
use laravel::queue::Attempt;
use laravel::queue::events::JobFailed;
use laravel::time::Timestamp;

/// Whether koel's `Dispatcher` (app/Services/Dispatcher.php) queues jobs: only when a queue other
/// than `sync` is set and broadcasting is on (neither `log` nor `null`), since a queued job's
/// result reaches the browser only by broadcast. Otherwise it runs them inline, so the caller can
/// use the result.
pub fn should_queue() -> bool {
    let config = laravel::config();

    config.queue.default != "sync" && !matches!(config.broadcasting.default.as_str(), "log" | "null")
}

/// `Dispatcher::dispatch`: queues the job when [`should_queue`], otherwise runs it now.
///
/// # Errors
///
/// Fails when the job can't be queued, or when it runs now and fails.
pub async fn dispatch<J: laravel::queue::Job>(job: J) -> laravel::Result<()> {
    if should_queue() {
        laravel::queue::dispatch(job).await?;

        Ok(())
    } else {
        laravel::queue::dispatch_sync(job).await
    }
}

/// Whether a worker took the job from a queue, as PHP's `QueuedJob::wasQueued()` says. It's
/// `false` when the job ran inline (the `sync` connection or `dispatch_sync`): the caller then
/// returns the result over HTTP, and broadcasting it too would deliver it twice.
pub fn was_queued(attempt: &Attempt) -> bool {
    !matches!(
        laravel::config().queue.connections.get(attempt.connection()),
        None | Some(ConnectionConfig::Sync)
    )
}

/// Keeps a job that failed for good in PHP's `failed_jobs` table, keyed by its `uuid`.
async fn record_failure(
    failed_jobs: &Builder,
    uuid: &str,
    connection: &str,
    queue: &str,
    payload: &str,
    exception: &str,
) -> laravel::Result<()> {
    failed_jobs
        .clone()
        .insert(values! {
            uuid: uuid,
            connection: connection,
            queue: queue,
            payload: payload,
            exception: exception,
            failed_at: Timestamp::now(),
        })
        .await?;

    Ok(())
}

/// Keeps jobs that failed on the `redis` and `sqs` connections in `failed_jobs`. Their drivers
/// would hand them to the framework's failed job store, whose columns PHP's table doesn't have,
/// so that store is off (`FailedJobs::Discard`). The worker doesn't pass the payload to this
/// event, so these rows hold the job's name and ID rather than its data. The `database` driver
/// records its own failures, payload included, before this event fires.
#[listener]
pub async fn record_failed_job(event: Event<JobFailed>) -> laravel::Result<()> {
    let failed_jobs = laravel::db::table("failed_jobs");
    let uuid = event.job.id.to_string();
    if failed_jobs
        .clone()
        .filter(laravel::db::col("uuid").eq(&uuid))
        .exists()
        .await?
    {
        return Ok(());
    }

    let payload = serde_json::json!({
        "uuid": uuid,
        "displayName": event.job.name,
        "job": event.job.name,
        "attempts": event.job.attempt,
    });
    record_failure(
        &failed_jobs,
        &uuid,
        &event.job.connection,
        &event.job.queue,
        &payload.to_string(),
        &event.error.to_string(),
    )
    .await
}
