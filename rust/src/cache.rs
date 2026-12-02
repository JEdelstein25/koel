//! koel's `encyclopedia` cache store (config/cache.php): artist and album information from
//! Last.fm, MusicBrainz, Wikipedia and the like, kept in the `encyclopedia_cache` table so that
//! clearing the default cache doesn't refetch it all.
//!
//! The table is PHP's, with `expiration` in Unix seconds, which Laravel Rust's `database` driver
//! (timestamps) can't use, so the store has a driver of its own. Rust writes every key under
//! [`KEY_PREFIX`] in front of the cache prefix: PHP stores `serialize()`d values under the same
//! cache prefix (`koel_cache_`), and neither side could read the other's.
//!
//! Read it with `laravel::cache::store(app::cache::ENCYCLOPEDIA)`.

use std::time::Duration;

use laravel::cache::Store;
use laravel::db::{self, col, values};

/// The store's name.
pub const ENCYCLOPEDIA: &str = "encyclopedia";

/// In front of every key Rust writes, so PHP never reads a Rust value.
pub const KEY_PREFIX: &str = "rust:";

const TABLE: &str = "encyclopedia_cache";

pub struct EncyclopediaStore;

fn now() -> i64 {
    laravel::now().timestamp().as_second()
}

fn expiration(ttl: Duration) -> i64 {
    now().saturating_add(i64::try_from(ttl.as_secs()).unwrap_or(i64::MAX))
}

fn key(key: &str) -> String {
    format!("{KEY_PREFIX}{key}")
}

fn values() -> db::Builder {
    db::table(TABLE)
}

impl Store for EncyclopediaStore {
    async fn get(&self, key: &str) -> laravel::Result<Option<String>> {
        values()
            .filter(col("key").eq(self::key(key)))
            .filter(col("expiration").gt(now()))
            .value("value")
            .await
    }

    async fn put(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<()> {
        values()
            .upsert(
                values! { key: self::key(key), value: value, expiration: expiration(ttl) },
                ["key"],
                ["value", "expiration"],
            )
            .await?;

        Ok(())
    }

    async fn add(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<bool> {
        let key = self::key(key);
        values()
            .filter(col("key").eq(&key))
            .filter(col("expiration").le(now()))
            .delete()
            .await?;

        Ok(values()
            .insert_or_ignore(values! { key: key, value: value, expiration: expiration(ttl) })
            .await?
            > 0)
    }

    async fn increment(&self, key: &str, by: i64) -> laravel::Result<Option<i64>> {
        let Some(current) = self.get(key).await? else {
            return Ok(None);
        };
        let current: i64 = current
            .parse()
            .map_err(|_| laravel::Error::msg(format!("the cached value of `{key}` isn't an integer")))?;
        let next = current
            .checked_add(by)
            .ok_or_else(|| laravel::Error::msg(format!("incrementing `{key}` overflows")))?;

        values()
            .filter(col("key").eq(self::key(key)))
            .update(values! { value: next.to_string() })
            .await?;

        Ok(Some(next))
    }

    async fn forget(&self, key: &str) -> laravel::Result<bool> {
        let existed = self.get(key).await?.is_some();
        values().filter(col("key").eq(self::key(key))).delete().await?;

        Ok(existed)
    }

    /// Removes Rust's values only; PHP's stay.
    async fn flush(&self) -> laravel::Result<()> {
        values()
            .filter(col("key").like(format!("{KEY_PREFIX}%")))
            .delete()
            .await?;

        Ok(())
    }
}
