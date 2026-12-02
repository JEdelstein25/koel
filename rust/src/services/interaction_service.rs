//! app/Services/InteractionService.php: a user's play of a song or podcast episode.

use laravel::model::{FoundOrCreated, create, update};

use super::listening_statistics_service;
use crate::models::{Interaction, Play, Song, User};

/// `increasePlayCount`: logs a play of a song (not of an episode), then counts it on the user's
/// interaction with the playable, creating that on the first play. Also says whether the
/// interaction is new, which PHP's resource answers with `201`.
///
/// # Errors
///
/// Fails when the database or the cache fails.
pub async fn increase_play_count(playable: &Song, user: &User) -> laravel::Result<FoundOrCreated<Interaction>> {
    let now = crate::models::now();

    if !playable.is_episode() {
        create!(Play {
            user_id: user.id,
            song_id: playable.id.clone(),
            played_at: now,
        })
        .await?;

        listening_statistics_service::mark_plays_changed(user).await?;
    }

    let mut interaction = Interaction::first_or_create(
        Interaction::song_id.eq(playable.id.clone()) & Interaction::user_id.eq(user.id),
        create!(Interaction { .. }),
    )
    .found_or_created()
    .await?;

    let model = match &mut interaction {
        FoundOrCreated::Found(model) | FoundOrCreated::Created(model) => model,
    };
    update!(model { last_played_at: Some(now), play_count += 1 }).await?;

    Ok(interaction)
}
