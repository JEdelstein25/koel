//! app/Jobs/FetchEncyclopediaInformationJob.php, FetchAlbumInformationJob.php and
//! FetchArtistInformationJob.php: fill in an album's or artist's information that a request left
//! to the queue because no MusicBrainz request slot was free.
//!
//! Each job waits up to 30 seconds for slots, all its MusicBrainz requests together, so it stays
//! inside a worker's timeout, and releases itself for a minute when that isn't enough, up to 10
//! attempts. Like PHP's `ShouldBeUnique`, only one job per album or artist waits on the queue: the
//! dispatcher holds a cache lock (`encyclopedia_service::unique_lock_name`), which the job releases
//! when it ends or fails for good, and not when it releases itself.

use std::time::Duration;

use laravel::cache;
use laravel::prelude::*;
use laravel::queue::{Attempt, Queueable, job};

use crate::models::{Album, Artist};
use crate::services::integrations::encyclopedia_service::{self, unique_lock_name};
use crate::services::integrations::musicbrainz_rate_limiter::{MusicBrainzBusy, MusicBrainzRateLimiter};

const SLOT_WAIT: Duration = Duration::from_secs(30);

#[derive(Queueable)]
pub struct FetchAlbumInformation {
    pub album: Album,
    /// The owner of the unique lock the dispatcher took, which the job releases when it ends.
    pub unique_lock_owner: String,
}

#[job(name = "koel.fetch-album-information", tries = 10)]
impl FetchAlbumInformation {
    /// `uniqueId()`: the album's ID.
    pub fn unique_id(&self) -> String {
        format!("fetch-album-information:{}", self.album.id)
    }

    async fn handle(self, attempt: &Attempt) -> laravel::Result<()> {
        let mut album = self.album.clone();
        let fetched =
            wait_for_slots(encyclopedia_service::get_album_information_or_throw_if_musicbrainz_is_busy(&mut album))
                .await
                .map(drop);

        finish(attempt, fetched, &self.unique_id(), &self.unique_lock_owner).await
    }

    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        release_unique_lock(&self.unique_id(), &self.unique_lock_owner).await
    }
}

#[derive(Queueable)]
pub struct FetchArtistInformation {
    pub artist: Artist,
    /// The owner of the unique lock the dispatcher took, which the job releases when it ends.
    pub unique_lock_owner: String,
}

#[job(name = "koel.fetch-artist-information", tries = 10)]
impl FetchArtistInformation {
    /// `uniqueId()`: the artist's ID.
    pub fn unique_id(&self) -> String {
        format!("fetch-artist-information:{}", self.artist.id)
    }

    async fn handle(self, attempt: &Attempt) -> laravel::Result<()> {
        let mut artist = self.artist.clone();
        let fetched =
            wait_for_slots(encyclopedia_service::get_artist_information_or_throw_if_musicbrainz_is_busy(&mut artist))
                .await
                .map(drop);

        finish(attempt, fetched, &self.unique_id(), &self.unique_lock_owner).await
    }

    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        release_unique_lock(&self.unique_id(), &self.unique_lock_owner).await
    }
}

/// Lets the lookups inside wait for MusicBrainz request slots up to 30 seconds in all.
async fn wait_for_slots<T>(lookup: impl Future<Output = laravel::Result<T>>) -> laravel::Result<T> {
    laravel::resolve::<MusicBrainzRateLimiter>()
        .await?
        .wait_for_request_slots_up_to(SLOT_WAIT, lookup)
        .await
}

/// Releases the job for a minute when MusicBrainz stayed busy; otherwise the job is over (or
/// fails, to be retried), and a job that's over gives its unique lock back.
async fn finish(attempt: &Attempt, fetched: laravel::Result<()>, unique_id: &str, owner: &str) -> laravel::Result<()> {
    match fetched {
        Err(error) if error.is::<MusicBrainzBusy>() => {
            attempt.release(1.minutes());
            Ok(())
        }
        Err(error) => Err(error),
        Ok(()) => release_unique_lock(unique_id, owner).await,
    }
}

async fn release_unique_lock(unique_id: &str, owner: &str) -> laravel::Result<()> {
    cache::restore_lock(&unique_lock_name(unique_id), owner)?
        .release()
        .await?;

    Ok(())
}
