//! app/Services/RatingService.php: a user's 1 to 5 rating of a song, album, artist or podcast.

use laravel::db::{self, col, values};

use crate::models::{Rateable, User};

/// Sets the user's rating of the entity: 0 removes it, 1 to 5 adds or replaces it.
pub async fn set_rating(rateable: &impl Rateable, user: &User, rating: i64) -> laravel::Result<()> {
    if !(0..=5).contains(&rating) {
        return Err(laravel::Error::msg(format!(
            "Expected a value between 0 and 5. Got: {rating}"
        )));
    }

    if rating == 0 {
        ratings_of(rateable).filter(col("user_id").eq(user.id)).delete().await?;
        return Ok(());
    }

    let now = crate::models::now();
    db::table("ratings")
        .upsert(
            values! {
                user_id: user.id,
                rateable_id: rateable.rateable_id(),
                rateable_type: rateable.rateable_type(),
                rating: rating,
                created_at: now,
                updated_at: now,
            },
            ["user_id", "rateable_id", "rateable_type"],
            ["rating", "updated_at"],
        )
        .await?;

    Ok(())
}

/// Moves every user's rating from `source` to `target`, dropping those of users who already rate
/// the target.
pub async fn transfer_ratings(source: &impl Rateable, target: &impl Rateable) -> laravel::Result<()> {
    let users_rating_target: Vec<i64> = ratings_of(target).pluck("user_id").await?;

    let mut moving = ratings_of(source);
    if !users_rating_target.is_empty() {
        moving = moving.filter(col("user_id").is_not_in(users_rating_target));
    }
    // Eloquent's `update` also touches `updated_at`.
    moving
        .update(values! { rateable_id: target.rateable_id(), updated_at: crate::models::now() })
        .await?;

    ratings_of(source).delete().await?;

    Ok(())
}

/// `$rateable->ratings()`.
fn ratings_of(rateable: &impl Rateable) -> db::Builder {
    db::table("ratings")
        .filter(col("rateable_id").eq(rateable.rateable_id()))
        .filter(col("rateable_type").eq(rateable.rateable_type()))
}
