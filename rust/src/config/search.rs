//! Search: config/scout.php. koel's Rust backend searches with Laravel Rust's `database` engine
//! whatever `SCOUT_DRIVER` names (`tntsearch`, PHP's default, `meilisearch` or `algolia`), so
//! existing `.env` files keep working; Meilisearch and Algolia are deferred (#210, #222).

use laravel::config::search::{EngineConfig, Search};
use laravel::config::{self, Env, Section};

#[derive(Clone, Debug, Section)]
pub struct Scout {
    /// PHP's search engine.
    #[env("SCOUT_DRIVER", default = "tntsearch")]
    pub driver: String,
}

#[config::section]
fn search(env: &Env) -> Search {
    Search {
        engine: EngineConfig::Database,
        ..Search::from_env(env)
    }
}

/// Logs, once at boot, that a `SCOUT_DRIVER` naming a search service is searched on the database.
/// TNTSearch, PHP's default, keeps its index on the server, as the database engine needs none.
pub fn log_driver(scout: &Scout) {
    if !["tntsearch", "database", "collection"].contains(&scout.driver.to_ascii_lowercase().as_str()) {
        tracing::warn!(
            driver = scout.driver,
            "SCOUT_DRIVER names a search service koel's Rust backend doesn't support yet; searching the database instead"
        );
    }
}
