//! The repositories of app/Repositories as read-only query modules. Each function takes the
//! viewer or user it works for explicitly, where PHP falls back to `auth()->user()`.

use std::collections::HashMap;

use futures_util::stream::{self, BoxStream, StreamExt, TryStreamExt};
use laravel::db::{Builder, col};

pub mod albums;
pub mod artists;
pub mod duplicate_uploads;
pub mod folders;
pub mod genres;
pub mod organizations;
pub mod pagination;
pub mod playlist_folders;
pub mod playlists;
pub mod plays;
pub mod podcasts;
pub mod radio_stations;
pub mod scanned_files;
pub mod settings;
pub mod songs;
pub mod themes;
pub mod transcodes;
pub mod users;

/// `Repository::SEARCH_CANDIDATE_LIMIT`: how many matches a search asks the engine for before it
/// applies the access rules.
pub const SEARCH_CANDIDATE_LIMIT: u64 = 1000;

/// `Repository::pluckFromRandomHash`: up to `limit` ids from a random point of the uniformly
/// distributed `hash_column`, wrapping around to its start, so the database doesn't sort every
/// matching row randomly.
pub async fn pluck_from_random_hash(
    query: Builder,
    hash_column: &str,
    id_column: &str,
    limit: u64,
) -> laravel::Result<Vec<String>> {
    // 32 random hex digits, as PHP's bin2hex(random_bytes(16)); a v4 UUID fixes six bits that
    // don't move the starting point noticeably.
    let random_hash = laravel::str::uuid().simple().to_string();

    let mut ids: Vec<String> = query
        .clone()
        .filter(col(hash_column).ge(random_hash.as_str()))
        .order_by(hash_column)
        .limit(limit)
        .pluck(id_column)
        .await?;
    let before: Vec<String> = query
        .filter(col(hash_column).lt(random_hash.as_str()))
        .order_by(hash_column)
        .limit(limit)
        .pluck(id_column)
        .await?;

    ids.extend(before);
    ids.truncate(usize::try_from(limit)?);

    Ok(ids)
}

/// The `orderByArray` collection macro: `rows` in the order their key has in `ids`, the rows whose
/// key isn't there first, as PHP's `sortBy` puts a null position.
pub fn order_by_array<T>(rows: Vec<T>, ids: &[impl AsRef<str>], key: impl Fn(&T) -> String) -> Vec<T> {
    let mut positions = HashMap::new();
    for id in ids {
        let next = positions.len();
        positions.entry(id.as_ref().to_owned()).or_insert(next);
    }

    let mut rows: Vec<(Option<usize>, T)> = rows
        .into_iter()
        .map(|row| (positions.get(&key(&row)).copied(), row))
        .collect();
    rows.sort_by_key(|(position, _)| *position);

    rows.into_iter().map(|(_, row)| row).collect()
}

/// `$collection->shuffle()`: `items` in a random order.
pub fn shuffle<T>(items: Vec<T>) -> Vec<T> {
    let mut keyed: Vec<(u128, T)> = items
        .into_iter()
        .map(|item| (laravel::str::uuid().as_u128(), item))
        .collect();
    keyed.sort_by_key(|(key, _)| *key);

    keyed.into_iter().map(|(_, item)| item).collect()
}

/// `lazyById` on a string key, which Laravel Rust's `lazy_by_id` doesn't take: the rows of
/// `query`, a thousand at a time in `column` order, each chunk after the last key read.
pub fn lazy_by_string_key<M>(
    query: Builder<M>,
    column: &'static str,
    key: fn(&M) -> String,
) -> BoxStream<'static, laravel::Result<M>>
where
    M: laravel::model::Model + Send + 'static,
{
    const CHUNK: u64 = 1000;

    let chunks = stream::try_unfold(Some(None::<String>), move |after| {
        let query = query.clone();
        async move {
            let Some(after) = after else {
                return Ok(None);
            };
            let rows = query
                .when_some(after, |query, after| query.filter(col(column).gt(after)))
                .order_by(column)
                .limit(CHUNK)
                .get()
                .await?;
            let next = (rows.len() as u64 == CHUNK).then(|| rows.last().map(key));

            Ok::<_, laravel::Error>(Some((stream::iter(rows.into_iter().map(Ok)), next)))
        }
    });

    chunks.try_flatten().boxed()
}
