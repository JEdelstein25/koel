use laravel::config::cache::{Cache, DatabaseStore, StoreConfig};
use laravel::config::{self, Env, Section};

/// Where PHP keeps its own cache (config/cache.php and the `redis` part of config/database.php),
/// so Rust can drop an entry PHP must recompute, such as `license_status` after a license is
/// activated or deactivated. PHP reads only `CACHE_DRIVER`.
#[derive(Clone, Debug, Section)]
pub struct PhpCache {
    #[env("CACHE_DRIVER", default = "file")]
    pub driver: String,
    /// The prefix phpredis puts in front of every key, `Str::slug(APP_NAME, '_') . '_database_'`
    /// when unset.
    #[env("REDIS_PREFIX")]
    pub redis_prefix: Option<String>,
    #[env("APP_NAME", default = "koel")]
    pub app_name: String,
}

/// Reads koel's `CACHE_DRIVER`, which defaults to `file`. Laravel Rust has `memory`, `database`
/// and `redis` stores, so PHP's other drivers map onto them: `file` and `memcached`, which every
/// process on the server shares, use the `database` store (the `cache` and `cache_locks` tables);
/// `apc` and `array`, which live in one process, use `memory`. Values aren't shared with PHP, whose
/// cache holds PHP-serialized values under another prefix...
#[config::section]
fn cache(env: &Env) -> Cache {
    let mut cache = Cache::from_env(env);
    cache.default = env
        .get("CACHE_DRIVER")
        .or_else(|| env.get("CACHE_STORE"))
        .unwrap_or_else(|| "file".into());

    // No background pruning, as in PHP, whose cache stores only drop an expired value when it's
    // read: Laravel Rust's prunes on a second connection after a write, which on SQLite takes the
    // write lock while the request's own transaction reads, and that transaction's first write
    // then fails with "database is locked" (busy_timeout doesn't apply to that deadlock).
    let database = DatabaseStore::from_env(env).without_pruning();
    cache
        .add_store("database", database.clone())
        .add_store("file", database.clone())
        .add_store("memcached", database)
        .add_store("apc", StoreConfig::Memory)
        .add_store("array", StoreConfig::Memory)
        .add_store("null", StoreConfig::Discard)
        .add_store(
            crate::cache::ENCYCLOPEDIA,
            StoreConfig::custom(crate::cache::ENCYCLOPEDIA),
        );

    cache
}
