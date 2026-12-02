//! Section #6's part of deleting a user (`UserObserver::deleting`'s
//! `PlaylistService::deletePlaylistsByUser`, and what PHP leaves to the database).

use laravel::cache;
use laravel::db::{self, col};

use crate::helpers::cache_key;
use crate::media::image::ImageStorage;
use crate::models::{Favorite, Playlist, PlaylistRole, User};
use crate::repositories::themes;

/// `ListeningPeriod`'s values, the last part of a listening-statistics cache key.
const LISTENING_PERIODS: [&str; 4] = ["week", "month", "year", "all"];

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
    // One by one, so each playlist's cover goes with it (`Written::IMAGES`).
    let owned = Playlist::query()
        .filter(
            col("id").is_in(
                db::table("playlist_user")
                    .select(["playlist_id"])
                    .filter(col("user_id").eq(user.id))
                    .filter(col("role").eq(PlaylistRole::Owner)),
            ),
        )
        .get()
        .await?;

    for playlist in owned {
        playlist.delete().await?;
    }

    Favorite::query().filter(Favorite::user_id.eq(user.id)).delete().await?;

    for theme in themes::get_all_by_user(user.id).await? {
        let bg_image = theme.decoded_properties().bg_image;

        // ThemeObserver::deleted, failures ignored as its `rescue_if` does.
        if !bg_image.is_empty() {
            let deleted = match laravel::resolve::<ImageStorage>().await {
                Ok(storage) => storage.delete(&[Some(&bg_image), theme.thumbnail.as_deref()]).await,
                Err(error) => Err(error),
            };

            if let Err(error) = deleted {
                tracing::debug!("couldn't delete the images of theme {}: {error}", theme.id);
            }
        }

        theme.delete().await?;
    }

    cache::forget(&cache_key(&[&"plays changed at", &user.id])).await?;

    for period in LISTENING_PERIODS {
        cache::forget(&cache_key(&[&"listening statistics", &user.id, &period])).await?;
    }

    Ok(())
}
