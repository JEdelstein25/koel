use laravel::config::cache::{Cache, StoreConfig};
use laravel::config::{self, Env};

/// Reads koel's `CACHE_DRIVER`, which defaults to `file`. Laravel Rust has no file store, so `file`
/// and `array` keep values in memory until the cache task gives them a shared store...
#[config::section]
fn cache(env: &Env) -> Cache {
    let mut cache = Cache::from_env(env);
    cache.default = env
        .get("CACHE_DRIVER")
        .or_else(|| env.get("CACHE_STORE"))
        .unwrap_or_else(|| "file".into());

    cache
        .add_store("file", StoreConfig::Memory)
        .add_store("array", StoreConfig::Memory)
        .add_store("null", StoreConfig::Discard);

    cache
}
