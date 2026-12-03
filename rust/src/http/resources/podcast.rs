//! `PodcastResource` and `PodcastResourceCollection`, which is an array of them.

use serde_json::Value;

use super::{Fields, Row, serialize_date};
use crate::models::{Podcast, PodcastUser};

/// `PodcastResource` with its subscription data: the podcast, with the viewer's favorite status
/// and rating when the query selected them, and the viewer's `subscription` to it, which PHP reads
/// from the `subscribers` relation.
pub fn podcast(row: &impl Row<Podcast>, subscription: &PodcastUser) -> Value {
    let podcast = row.model();

    let mut data = Fields::default();
    data.put("type", "podcasts")
        .put("id", podcast.id.to_string())
        .put("url", podcast.url.as_str())
        .put("title", podcast.title.as_str())
        .put("image", podcast.image.as_str())
        .put("link", podcast.link.as_str())
        .put("description", podcast.description.as_str())
        .put("author", podcast.author.as_deref())
        .put("favorite", row.favorite())
        .put("rating", row.rating())
        .put("subscribed_at", serialize_date(subscription.created))
        .put("last_played_at", serialize_date(subscription.updated))
        .put(
            "state",
            serde_json::to_value(&subscription.state.0).expect("a podcast state serializes"),
        );

    data.into_value()
}
