//! Port of app/Services/Podcast/PodcastService.php: unsubscribing and deleting so far. The rest
//! comes with the podcast routes (#91).

use crate::jobs::DeletePodcastIfNoSubscribers;
use crate::models::{Podcast, PodcastUser, User};

/// Removes the user's subscription to the podcast, then queues the deletion of the podcast if
/// nobody subscribes to it any more, as PHP's `UserUnsubscribedFromPodcast` listener does.
pub async fn unsubscribe_user_from_podcast(user: &User, podcast: &Podcast) -> laravel::Result<()> {
    PodcastUser::query()
        .filter(PodcastUser::user_id.eq(user.id) & PodcastUser::podcast_id.eq(podcast.id.clone()))
        .delete()
        .await?;

    DeletePodcastIfNoSubscribers {
        podcast_id: podcast.id.clone(),
    }
    .dispatch()
    .await?;

    Ok(())
}

/// Unsubscribes the user from every podcast they subscribe to, as when the user is deleted.
pub async fn unsubscribe_user_from_all_podcasts(user: &User) -> laravel::Result<()> {
    let podcast_ids: Vec<_> = PodcastUser::query()
        .filter(PodcastUser::user_id.eq(user.id))
        .get()
        .await?
        .into_iter()
        .map(|subscription| subscription.podcast_id)
        .collect();
    if podcast_ids.is_empty() {
        return Ok(());
    }
    let podcasts = Podcast::query().filter(Podcast::id.is_in(podcast_ids)).get().await?;

    for podcast in &podcasts {
        unsubscribe_user_from_podcast(user, podcast).await?;
    }

    Ok(())
}

/// How many users subscribe to the podcast (`$podcast->subscribers()->count()`).
pub async fn subscriber_count(podcast: &Podcast) -> laravel::Result<u64> {
    PodcastUser::query()
        .filter(PodcastUser::podcast_id.eq(podcast.id.clone()))
        .count()
        .await
}

/// Deletes the podcast. Its episodes and subscriptions go with it through the database's cascades.
pub async fn delete_podcast(podcast: Podcast) -> laravel::Result<()> {
    podcast.delete().await?;

    Ok(())
}
