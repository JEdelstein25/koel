//! `PodcastBuilder`: queries of `podcasts`.

use laravel::db::{self, Builder, col};

use super::Viewer;

/// Every column of `podcasts`, for scopes that add columns.
pub fn table() -> Builder {
    db::table("podcasts").select(["podcasts.*"])
}

/// The podcasts the viewer subscribes to.
pub fn subscribed<M>(query: Builder<M>, viewer: &Viewer) -> Builder<M> {
    query.join(
        "podcast_user",
        col("podcasts.id").eq(col("podcast_user.podcast_id")) & col("podcast_user.user_id").eq(viewer.user_id),
    )
}

/// `PodcastBuilder::withUserContext`: each podcast with the viewer's favorite status and
/// rating. With `favorites_only`, only the podcasts they favorited.
pub fn with_user_context(query: Builder, viewer: &Viewer, favorites_only: bool) -> Builder {
    let query = super::with_favorite_status(query, "podcasts.id", "podcast", viewer, favorites_only);

    super::with_rating_subquery(query, "podcasts.id", "podcast", viewer)
}
