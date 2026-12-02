//! `PodcastRepository`. Each podcast comes with the viewer's favorite status and rating, and
//! their subscription, which PHP eager-loads as the `subscribers` relation limited to them.

use laravel::db::col;

use super::SEARCH_CANDIDATE_LIMIT;
use super::order_by_array;
use crate::models::search::SearchKeys;
use crate::models::{Podcast, PodcastUser};
use crate::queries::podcasts::{subscribed, table, with_user_context};
use crate::queries::{InUserContext, Viewer, get_where_in_chunks};

/// A podcast with the viewer's context and subscription.
#[derive(Clone, Debug)]
pub struct PodcastForUser {
    pub podcast: InUserContext<Podcast>,
    /// The viewer's subscription, with its playback state.
    pub subscription: Option<PodcastUser>,
}

impl std::ops::Deref for PodcastForUser {
    type Target = InUserContext<Podcast>;

    fn deref(&self) -> &InUserContext<Podcast> {
        &self.podcast
    }
}

/// `podcasts` with the viewer's subscription to each.
async fn with_subscriptions(
    podcasts: Vec<InUserContext<Podcast>>,
    viewer: &Viewer,
) -> laravel::Result<Vec<PodcastForUser>> {
    let ids: Vec<String> = podcasts.iter().map(|podcast| podcast.id.to_string()).collect();
    let mut subscriptions = PodcastUser::query()
        .filter(col("user_id").eq(viewer.user_id))
        .filter(col("podcast_id").is_in(ids))
        .get()
        .await?;

    Ok(podcasts
        .into_iter()
        .map(|podcast| {
            let subscription = subscriptions
                .iter()
                .position(|subscription| subscription.podcast_id == podcast.id)
                .map(|index| subscriptions.swap_remove(index));
            PodcastForUser { podcast, subscription }
        })
        .collect())
}

pub async fn find_one_by_url(url: &str) -> laravel::Result<Option<Podcast>> {
    Podcast::query().filter(col("url").eq(url)).first().await
}

/// The podcast, subscribed to or not.
pub async fn get_one(id: &str, viewer: &Viewer) -> laravel::Result<PodcastForUser> {
    let podcast = with_user_context(table(), viewer, false)
        .filter(col("podcasts.id").eq(id))
        .sole()
        .await?;

    Ok(with_subscriptions(vec![podcast], viewer).await?.remove(0))
}

/// The podcasts the viewer subscribes to; with `favorites_only`, only those they favorited.
pub async fn get_all_subscribed_by_user(favorites_only: bool, viewer: &Viewer) -> laravel::Result<Vec<PodcastForUser>> {
    let podcasts = subscribed(with_user_context(table(), viewer, favorites_only), viewer)
        .get()
        .await?;

    with_subscriptions(podcasts, viewer).await
}

pub async fn count_subscribed_by_user(viewer: &Viewer) -> laravel::Result<u64> {
    subscribed(Podcast::query(), viewer).count().await
}

/// The `count` podcasts the viewer subscribed to last.
pub async fn get_recently_subscribed_by_user(count: u64, viewer: &Viewer) -> laravel::Result<Vec<PodcastForUser>> {
    let podcasts = subscribed(with_user_context(table(), viewer, false), viewer)
        .order_by(col("podcast_user.created_at").desc())
        .limit(count)
        .get()
        .await?;

    with_subscriptions(podcasts, viewer).await
}

/// Those of the podcasts with `ids` the viewer subscribes to.
pub async fn get_many(
    ids: &[impl AsRef<str>],
    preserve_order: bool,
    viewer: &Viewer,
) -> laravel::Result<Vec<PodcastForUser>> {
    let query = subscribed(with_user_context(table(), viewer, false), viewer).distinct();
    let podcasts = get_where_in_chunks(&query, "podcasts.id", ids).await?;
    let podcasts = if preserve_order {
        order_by_array(podcasts, ids, |podcast: &InUserContext<Podcast>| podcast.id.to_string())
    } else {
        podcasts
    };

    with_subscriptions(podcasts, viewer).await
}

/// Up to `limit` of the podcasts the viewer subscribes to matching `keywords`, in the search engine's order.
pub async fn search(keywords: &str, limit: usize, viewer: &Viewer) -> laravel::Result<Vec<PodcastForUser>> {
    let ids: Vec<String> = Podcast::search_keys(keywords, SEARCH_CANDIDATE_LIMIT)
        .await?
        .iter()
        .map(ToString::to_string)
        .collect();
    let mut rows = get_many(&ids, true, viewer).await?;
    rows.truncate(limit);

    Ok(rows)
}
