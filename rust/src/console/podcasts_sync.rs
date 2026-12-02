//! `koel:podcasts:sync`: app/Console/Commands/SyncPodcastsCommand.php. PHP's parallel path starts
//! one `koel:podcasts:sync-chunk` process per chunk (ParallelPodcastSync); here the chunks run
//! concurrently in the command's own task, and the hidden chunk command is gone (#94's decision).

use futures_util::stream::{self, Stream, StreamExt};
use laravel::console::{Console, command};
use laravel::task;
use laravel::time::ToSpan;

use super::output::ArtisanOutput;
use crate::config::koel::Koel;
use crate::models::Podcast;
use crate::services::podcast_service;

/// `koel.sync.podcast_jobs`, which koel's config never sets, so PHP always falls back to 4.
const DEFAULT_JOBS: usize = 4;

/// ParallelPodcastSync's `WORKER_TIMEOUT_SECONDS`: how long one chunk may run.
const CHUNK_TIMEOUT_SECONDS: i64 = 300;

/// Synchronize podcasts.
#[command("koel:podcasts:sync")]
pub async fn podcasts_sync(
    /// Number of podcasts to sync in parallel.
    #[arg(short = 'J', long)]
    jobs: Option<usize>,
    console: &mut Console,
) -> laravel::Result<u8> {
    if !laravel::config().section::<Koel>().podcasts_enabled {
        console.info_line("Podcasts are disabled.");

        return Ok(0);
    }

    let podcasts = Podcast::query().get().await?;

    if podcasts.is_empty() {
        console.info_line("No podcasts to sync.");

        return Ok(0);
    }

    let jobs = jobs
        .filter(|jobs| *jobs > 0)
        .unwrap_or(DEFAULT_JOBS)
        .clamp(1, podcasts.len());

    if jobs == 1 {
        sync_sequentially(podcasts, console).await;
    } else {
        sync_in_parallel(podcasts, jobs, console).await;
    }

    Ok(0)
}

async fn sync_sequentially(podcasts: Vec<Podcast>, console: &mut Console) {
    for podcast in podcasts {
        console.info_line(format!("Checking \"{}\" for new content…", podcast.title));

        if !podcast_service::is_podcast_obsolete(&podcast).await {
            console.warn_line("└── The podcast feed has not been updated recently, skipping.");
            continue;
        }

        console.info_line("└── Synchronizing episodes…");

        if let Err(error) = podcast_service::refresh_podcast(podcast).await {
            tracing::error!("{error:?}");
        }
    }
}

async fn sync_in_parallel(podcasts: Vec<Podcast>, jobs: usize, console: &mut Console) {
    console.info_line(format!(
        "Syncing {} podcast(s) with {jobs} parallel workers.",
        podcasts.len()
    ));

    // `array_chunk($ids, ceil(count / jobs))`, so there may be fewer chunks than jobs.
    let chunk_size = podcasts.len().div_ceil(jobs);
    let mut podcasts = podcasts.into_iter().peekable();
    let mut chunks = Vec::new();
    while podcasts.peek().is_some() {
        chunks.push(sync_chunk(podcasts.by_ref().take(chunk_size).collect()).boxed());
    }

    // Each result is reported as its chunk produces it, as PHP reads the workers' output lines.
    let mut results = stream::select_all(chunks);
    while let Some(result) = results.next().await {
        match result {
            Outcome::Synced(title) => console.info_line(format!("Synced \"{title}\"")),
            Outcome::Skipped(title) => console.warn_line(format!("Skipped \"{title}\" (feed not updated recently)")),
            Outcome::Failed(title, error) => console.error_line(format!("Error syncing \"{title}\": {error}")),
        }
    }
}

enum Outcome {
    Synced(String),
    Skipped(String),
    /// The podcast's title (empty for a chunk that timed out, as PHP reports a failed worker) and
    /// the error.
    Failed(String, String),
}

/// SyncPodcastsChunkCommand: each podcast in turn is skipped when it isn't obsolete and refreshed
/// otherwise, with errors logged and reported. When the chunk runs out of time, its remaining
/// podcasts are dropped and one error reports it.
fn sync_chunk(podcasts: Vec<Podcast>) -> impl Stream<Item = Outcome> {
    let chunk = stream::iter(podcasts).then(async |podcast| {
        let title = podcast.title.clone();

        if !podcast_service::is_podcast_obsolete(&podcast).await {
            return Outcome::Skipped(title);
        }

        match podcast_service::refresh_podcast(podcast).await {
            // PHP prints the model refreshPodcast updated, so the feed's new title.
            Ok(refreshed) => Outcome::Synced(refreshed.title),
            Err(error) => {
                tracing::error!("{error:?}");
                Outcome::Failed(title, error.to_string())
            }
        }
    });

    // One deadline for the whole chunk, as the worker process had.
    let deadline = Box::pin(task::sleep(CHUNK_TIMEOUT_SECONDS.seconds()));
    stream::unfold(
        (Box::pin(chunk), deadline, false),
        |(mut chunk, mut deadline, done)| async move {
            if done {
                return None;
            }

            tokio::select! {
                next = chunk.next() => next.map(|result| (result, (chunk, deadline, false))),
                () = &mut deadline => Some((
                    Outcome::Failed(
                        String::new(),
                        format!("Worker timed out after {CHUNK_TIMEOUT_SECONDS} seconds"),
                    ),
                    (chunk, deadline, true),
                )),
            }
        },
    )
}
