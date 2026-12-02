//! app/Services/ListeningStatisticsService.php: so far only the "plays changed at" marker that
//! play registration writes and the statistics cache keys on (#158 ports the statistics).
//!
//! The marker lives in Rust's own cache, which PHP doesn't read (section #6's stats cache risk,
//! #167), so play registration and the statistics move to Rust together.

use laravel::cache;
use laravel::time::ToSpan;

use crate::helpers::cache_key;
use crate::models::User;

/// PHP's `Cache::forever`, which is ten years.
const FOREVER_SECONDS: i64 = 315_360_000;

/// The cache key of the user's marker.
pub fn plays_changed_at_key(user_id: i64) -> String {
    cache_key(&[&"plays changed at", &user_id])
}

/// `markPlaysChanged`: records now, in microseconds since the epoch, as when the user's plays
/// last changed.
///
/// # Errors
///
/// Fails when the cache fails.
pub async fn mark_plays_changed(user: &User) -> laravel::Result<()> {
    let now = laravel::now().timestamp().as_microsecond();

    cache::put(&plays_changed_at_key(user.id), now, FOREVER_SECONDS.seconds()).await
}
