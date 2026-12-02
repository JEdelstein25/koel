use laravel::config::redis::{ConnectionConfig, Redis};
use laravel::config::{self, Env};

/// Reads the `REDIS_*` keys of koel's config/database.php: `REDIS_URL`, or else `REDIS_HOST`,
/// `REDIS_PORT`, `REDIS_USERNAME` and `REDIS_PASSWORD`, with `REDIS_DB` (0) for the `default`
/// connection and `REDIS_CACHE_DB` (1) for the `cache` connection.
#[config::section]
fn redis(env: &Env) -> Redis {
    let mut redis = Redis::from_env(env);
    if env.get::<String>("REDIS_URL").is_some() {
        return redis;
    }

    let host = env.get::<String>("REDIS_HOST").unwrap_or_else(|| "127.0.0.1".into());
    let port = env.get::<u16>("REDIS_PORT").unwrap_or(6379);
    let credentials = match (env.get::<String>("REDIS_USERNAME"), env.get::<String>("REDIS_PASSWORD")) {
        (None, None) => String::new(),
        (username, password) => format!(
            "{}:{}@",
            encode(&username.unwrap_or_default()),
            encode(&password.unwrap_or_default())
        ),
    };
    let url = format!("redis://{credentials}{host}:{port}");
    let connection = |database| ConnectionConfig {
        database: Some(database),
        ..ConnectionConfig::new(&url)
    };

    redis
        .add_connection("default", connection(env.get("REDIS_DB").unwrap_or(0)))
        .add_connection("cache", connection(env.get("REDIS_CACHE_DB").unwrap_or(1)));

    redis
}

/// Percent-encodes a URL's user or password.
fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => char::from(byte).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}
