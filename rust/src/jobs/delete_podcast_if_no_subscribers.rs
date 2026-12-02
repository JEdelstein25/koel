use laravel::queue::{Queueable, job};

use crate::models::{Podcast, UuidKey};
use crate::services::podcast_service;

/// Deletes a podcast nobody subscribes to any more, as app/Listeners/DeletePodcastIfNoSubscribers.php
/// does when a user unsubscribes (`UserUnsubscribedFromPodcast`). Its episodes go with it through
/// the `songs.podcast_id` cascade.
#[derive(Queueable)]
pub struct DeletePodcastIfNoSubscribers {
    pub podcast_id: UuidKey,
}

#[job(name = "koel.delete-podcast-if-no-subscribers")]
impl DeletePodcastIfNoSubscribers {
    async fn handle(self) -> laravel::Result<()> {
        // A podcast already gone has nothing left to delete. PHP's queued listener fails instead,
        // as it can't restore the model.
        let Some(podcast) = Podcast::find(self.podcast_id).await? else {
            return Ok(());
        };

        if podcast_service::subscriber_count(&podcast).await? == 0 {
            podcast_service::delete_podcast(podcast).await?;
        }

        Ok(())
    }
}
