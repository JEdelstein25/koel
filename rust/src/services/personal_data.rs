//! Section #6's part of deleting a user (`UserObserver::deleting`'s
//! `PlaylistService::deletePlaylistsByUser`, and what PHP leaves to the database).

use laravel::cache;

use crate::enums::ListeningPeriod;
use crate::models::{Favorite, User};
use crate::repositories::themes;
use crate::services::listening_statistics_service::{plays_changed_at_key, statistics_key};
use crate::services::{playlist_service, theme_service};

/// Deletes the user's playlists, favorites, themes and listening-statistics cache entries. User
/// deletion calls it in its transaction before it deletes the `users` row; the row's foreign keys
/// cascade to the rest of the user's activity: interactions, plays, ratings, queue state, hidden
/// songs, playlist folders, their collaborations on other users' playlists and the songs they
/// added to those (`playlist_song.user_id` cascades too, so those songs go, as in PHP).
///
/// Unlike PHP, it also deletes the user's favorites, whose foreign key doesn't cascade and makes
/// PHP's user deletion fail, and the image files of their themes, which PHP's cascade leaves
/// behind.
pub async fn delete_personal_data_for_user(user: &User) -> laravel::Result<()> {
    playlist_service::delete_playlists_by_user(user).await?;

    Favorite::query().filter(Favorite::user_id.eq(user.id)).delete().await?;

    for theme in themes::get_all_by_user(user.id).await? {
        theme_service::delete_theme(theme).await?;
    }

    cache::forget(&plays_changed_at_key(user.id)).await?;

    for period in ListeningPeriod::ALL {
        cache::forget(&statistics_key(user.id, period)).await?;
    }

    Ok(())
}
