use std::str::FromStr;

use laravel::config::database::{ConnectionConfig, Database};
use laravel::config::{self, Env};
use laravel::db::sqlx::mysql::{MySqlConnectOptions, MySqlSslMode};
use laravel::db::sqlx::postgres::PgConnectOptions;
use laravel::db::sqlx::sqlite::SqliteConnectOptions;

/// The connections config/database.php defines, except `sqlsrv`, which Laravel Rust has no driver
/// for. Every one is defined, as in PHP, so `DB_QUEUE_CONNECTION` and `DB_CACHE_CONNECTION` may name
/// any of them.
const CONNECTIONS: [&str; 8] = [
    "sqlite",
    "sqlite-persistent",
    "sqlite-e2e",
    "mysql",
    "mysql-ci",
    "mariadb",
    "pgsql",
    "pgsql-ci",
];

/// Reads the same `DB_*` keys and defaults as koel's config/database.php. `DATABASE_URL` (or
/// `DB_URL`) replaces the separate keys of the default connection when set...
///
/// Times are written in whole seconds, as PHP writes them: koel's time columns hold seconds, and a
/// database rounds a finer value, sometimes into the next second.
#[config::section]
fn database(env: &Env) -> Database {
    let mut database = Database {
        default: env.get("DB_CONNECTION").unwrap_or_else(|| "mysql".into()),
        ..Database::default()
    };

    for name in CONNECTIONS {
        database.add_connection(name, connection(name, env).time_precision(0));
    }
    if let Some(url) = env.get::<String>("DB_URL") {
        database.add_connection(database.default.clone(), ConnectionConfig::new(url).time_precision(0));
    }
    database.apply_env(env);

    database
}

fn connection(name: &str, env: &Env) -> ConnectionConfig {
    match name {
        "sqlite" => sqlite(env, "../database/database.sqlite"),
        "sqlite-persistent" => sqlite(env, "../database/koel.sqlite"),
        "sqlite-e2e" => sqlite(env, "../database/e2e.sqlite"),
        "mysql" => non_strict(ConnectionConfig::mysql(with_ssl_ca(
            mysql(env, "127.0.0.1", "forge", "forge", ""),
            env,
        ))),
        "mysql-ci" => non_strict(ConnectionConfig::mysql(mysql(
            env,
            "127.0.0.1",
            "koel",
            "mysql",
            "mysql",
        ))),
        "mariadb" => non_strict(ConnectionConfig::mariadb(with_ssl_ca(
            mysql(env, "127.0.0.1", "laravel", "root", ""),
            env,
        ))),
        "pgsql" => ConnectionConfig::postgres(postgres(env, "127.0.0.1", "forge", "forge", "")),
        "pgsql-ci" => ConnectionConfig::postgres(postgres(env, "localhost", "koel", "postgres", "postgres")),
        _ => unreachable!("`{name}` is not one of koel's connections"),
    }
}

/// SQLite enforces foreign keys, which `ON DELETE CASCADE` depends on. PHP's AppServiceProvider
/// turns them on for every SQLite connection, whatever `DB_FOREIGN_KEYS` says.
fn sqlite(env: &Env, default_path: &str) -> ConnectionConfig {
    let path = env.get::<String>("DB_DATABASE").unwrap_or_else(|| default_path.into());

    if path == ":memory:" {
        let options = SqliteConnectOptions::from_str("sqlite::memory:")
            .expect("the in-memory SQLite URL is valid")
            .foreign_keys(true);

        return ConnectionConfig::sqlite(options).max_connections(1);
    }

    ConnectionConfig::sqlite(SqliteConnectOptions::new().filename(path).foreign_keys(true))
}

fn mysql(env: &Env, host: &str, database: &str, username: &str, password: &str) -> MySqlConnectOptions {
    let mut options = MySqlConnectOptions::new()
        .host(&env.get::<String>("DB_HOST").unwrap_or_else(|| host.into()))
        .port(env.get("DB_PORT").unwrap_or(3306))
        .database(&env.get::<String>("DB_DATABASE").unwrap_or_else(|| database.into()))
        .username(&env.get::<String>("DB_USERNAME").unwrap_or_else(|| username.into()))
        .password(&env.get::<String>("DB_PASSWORD").unwrap_or_else(|| password.into()))
        .charset(&env.get::<String>("DB_CHARSET").unwrap_or_else(|| "utf8mb4".into()))
        .collation(
            &env.get::<String>("DB_COLLATION")
                .unwrap_or_else(|| "utf8mb4_unicode_ci".into()),
        );

    if let Some(socket) = env.get::<String>("DB_SOCKET") {
        options = options.socket(socket);
    }

    options
}

/// `MYSQL_ATTR_SSL_CA` makes PDO connect over TLS and check the server's certificate against that
/// CA. The `mysql` and `mariadb` connections read it; `mysql-ci` doesn't.
fn with_ssl_ca(options: MySqlConnectOptions, env: &Env) -> MySqlConnectOptions {
    match env.get::<String>("MYSQL_ATTR_SSL_CA") {
        Some(ca) => options.ssl_mode(MySqlSslMode::VerifyCa).ssl_ca(ca),
        None => options,
    }
}

/// koel's MySQL connections set `strict => false`, for which Laravel replaces the session's
/// `sql_mode` with `NO_ENGINE_SUBSTITUTION`, so out-of-range or too-long values are adjusted with a
/// warning instead of failing the query.
fn non_strict(connection: ConnectionConfig) -> ConnectionConfig {
    connection.initialize("SET SESSION sql_mode = 'NO_ENGINE_SUBSTITUTION'")
}

fn postgres(env: &Env, host: &str, database: &str, username: &str, password: &str) -> PgConnectOptions {
    PgConnectOptions::new()
        .host(&env.get::<String>("DB_HOST").unwrap_or_else(|| host.into()))
        .port(env.get("DB_PORT").unwrap_or(5432))
        .database(&env.get::<String>("DB_DATABASE").unwrap_or_else(|| database.into()))
        .username(&env.get::<String>("DB_USERNAME").unwrap_or_else(|| username.into()))
        .password(&env.get::<String>("DB_PASSWORD").unwrap_or_else(|| password.into()))
}
