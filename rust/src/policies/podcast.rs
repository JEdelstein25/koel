//! app/Policies/PodcastPolicy.php.

use laravel::auth::policy;

use crate::models::{Podcast, User};

pub struct PodcastPolicy;

#[policy]
impl PodcastPolicy {
    pub async fn access(user: &User, podcast: &Podcast) -> laravel::Result<bool> {
        user.subscribed_to_podcast(&podcast.id).await
    }

    /// Subscribing to a new podcast: anyone but a guest.
    pub async fn create(user: &User) -> laravel::Result<bool> {
        Ok(!user.is_guest().await?)
    }

    pub async fn view(user: &User, podcast: &Podcast) -> laravel::Result<bool> {
        user.subscribed_to_podcast(&podcast.id).await
    }
}
