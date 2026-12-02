//! app/Services/FavoriteService.php: a user's favorite songs, albums, artists, podcasts and radio
//! stations, in the order the user arranges them (`position`).
//!
//! PHP fires `SongFavoriteToggled`, `MultipleSongsLiked` and `MultipleSongsUnliked` for songs
//! only; they're [`crate::events`] here, dispatched after the writes.

use laravel::db::{self, col, values};
use laravel::model::create;

use crate::enums::Placement;
use crate::events::{MultipleSongsLiked, MultipleSongsUnliked, SongFavoriteToggled};
use crate::models::{Favorite, Favoriteable, Song, User};

/// The rows `batch_favorite` upserts per statement.
pub const UPSERT_CHUNK_SIZE: usize = 1_000;

/// Unfavorites the entity when the user favorites it, and favorites it at the end of the user's
/// list otherwise, returning the new favorite.
pub async fn toggle_favorite(favoriteable: &dyn Favoriteable, user: &User) -> laravel::Result<Option<Favorite>> {
    let deleted = favorites_of(favoriteable)
        .filter(col("user_id").eq(user.id))
        .delete()
        .await?;

    let favorite = if deleted == 0 {
        let position = next_position(user).await?;
        Some(
            create!(Favorite {
                user_id: user.id,
                favoriteable_type: favoriteable.favoriteable_type(),
                favoriteable_id: favoriteable.favoriteable_id().to_owned(),
                position: position,
            })
            .await?,
        )
    } else {
        None
    };

    if let Some(song) = favoriteable.as_song() {
        SongFavoriteToggled {
            song: song.clone(),
            favorite: favorite.is_some(),
            user: user.clone(),
        }
        .dispatch()
        .await?;
    }

    Ok(favorite)
}

/// Favorites the entities, in their order, at the end of the user's list. One the user already
/// favorites moves there too, with a new `created_at`, as PHP's upsert of every column does.
pub async fn batch_favorite(entities: &[&dyn Favoriteable], user: &User) -> laravel::Result<()> {
    batch_favorite_in_chunks(entities, user, UPSERT_CHUNK_SIZE).await
}

/// [`batch_favorite`] with `chunk_size` rows per upsert, as PHP's `FavoriteService` constructor
/// takes it.
pub async fn batch_favorite_in_chunks(
    entities: &[&dyn Favoriteable],
    user: &User,
    chunk_size: usize,
) -> laravel::Result<()> {
    let first = next_position(user).await?;
    let now = crate::models::now();

    db::transaction(async |_| {
        for (chunk_index, chunk) in entities.chunks(chunk_size.max(1)).enumerate() {
            let rows: Vec<_> = chunk
                .iter()
                .enumerate()
                .map(|(index, entity)| {
                    values! {
                        user_id: user.id,
                        favoriteable_type: entity.favoriteable_type(),
                        favoriteable_id: entity.favoriteable_id(),
                        created_at: now,
                        position: first + (chunk_index * chunk_size + index) as i64,
                    }
                })
                .collect();

            db::table("favorites")
                .upsert(
                    rows,
                    ["favoriteable_type", "favoriteable_id", "user_id"],
                    [
                        "user_id",
                        "favoriteable_type",
                        "favoriteable_id",
                        "created_at",
                        "position",
                    ],
                )
                .await?;
        }

        Ok(())
    })
    .await?;

    let songs = songs_among(entities);
    if !songs.is_empty() {
        MultipleSongsLiked {
            songs,
            user: user.clone(),
        }
        .dispatch()
        .await?;
    }

    Ok(())
}

/// Unfavorites the entities.
pub async fn batch_undo_favorite(entities: &[&dyn Favoriteable], user: &User) -> laravel::Result<()> {
    // PHP groups by morph alias in the order each first appears.
    let mut grouped: Vec<(_, Vec<&str>)> = Vec::new();
    for entity in entities {
        let kind = entity.favoriteable_type();
        match grouped.iter_mut().find(|(existing, _)| *existing == kind) {
            Some((_, ids)) => ids.push(entity.favoriteable_id()),
            None => grouped.push((kind, vec![entity.favoriteable_id()])),
        }
    }

    db::transaction(async |_| {
        for (kind, ids) in &grouped {
            db::table("favorites")
                .filter(col("user_id").eq(user.id))
                .filter(col("favoriteable_type").eq(*kind))
                .filter(col("favoriteable_id").is_in(ids))
                .delete()
                .await?;
        }

        Ok(())
    })
    .await?;

    let songs = songs_among(entities);
    if !songs.is_empty() {
        MultipleSongsUnliked {
            songs,
            user: user.clone(),
        }
        .dispatch()
        .await?;
    }

    Ok(())
}

/// Moves the user's favorites with `moving_ids`, in that order, before or after `target`. The
/// ids are bound as the request gave them, as PHP binds them (an integer stays an integer).
pub async fn move_favorites(
    user: &User,
    moving_ids: &[db::Value<'static>],
    target: &str,
    placement: Placement,
) -> laravel::Result<()> {
    db::transaction(async |_| {
        // Like PHP, any of the user's favorites with that id, of any type.
        let target_position: Option<i64> = db::table("favorites")
            .filter(col("user_id").eq(user.id))
            .filter(col("favoriteable_id").eq(target))
            .value("position")
            .await?;
        // PHP compares `position` with a null it found nothing for, which the query builder
        // refuses (a 500): the request's `exists` can match a number that this text doesn't.
        let Some(target_position) = target_position else {
            return Err(laravel::Error::msg("Illegal operator and value combination."));
        };
        let before = placement == Placement::Before;

        // Opens a gap for the moving items...
        let after_target = if before {
            col("position").ge(target_position)
        } else {
            col("position").gt(target_position)
        };
        db::table("favorites")
            .filter(col("user_id").eq(user.id))
            .filter(after_target)
            .filter(col("favoriteable_id").is_not_in(moving_ids.to_vec()))
            .increment("position", moving_ids.len() as i64)
            .await?;

        // ...and places them in it.
        let first = if before { target_position } else { target_position + 1 };
        for (position, id) in (first..).zip(moving_ids) {
            db::table("favorites")
                .filter(col("user_id").eq(user.id))
                .filter(col("favoriteable_id").eq(id.clone()))
                .update(values! { position: position })
                .await?;
        }

        Ok(())
    })
    .await
}

/// Moves every user's favorite of `source` to `target`, dropping those of users who already
/// favorite the target, as merging albums or artists does.
pub async fn transfer_favorites(source: &dyn Favoriteable, target: &dyn Favoriteable) -> laravel::Result<()> {
    let users_favoriting_target: Vec<i64> = favorites_of(target).pluck("user_id").await?;

    favorites_of(source)
        .filter(col("user_id").is_not_in(users_favoriting_target))
        .update(values! { favoriteable_id: target.favoriteable_id() })
        .await?;

    favorites_of(source).delete().await?;

    Ok(())
}

/// `$favoriteable->favorites()`.
fn favorites_of(favoriteable: &dyn Favoriteable) -> db::Builder {
    db::table("favorites")
        .filter(col("favoriteable_type").eq(favoriteable.favoriteable_type()))
        .filter(col("favoriteable_id").eq(favoriteable.favoriteable_id()))
}

/// One past the user's highest position, or 0.
async fn next_position(user: &User) -> laravel::Result<i64> {
    let max: Option<i64> = db::table("favorites")
        .filter(col("user_id").eq(user.id))
        .max("position")
        .await?;

    Ok(max.map_or(0, |max| max + 1))
}

fn songs_among(entities: &[&dyn Favoriteable]) -> Vec<Song> {
    entities.iter().filter_map(|entity| entity.as_song().cloned()).collect()
}
