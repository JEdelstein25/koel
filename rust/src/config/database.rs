use std::str::FromStr;

use laravel::config::database::{ConnectionConfig, Database};
use laravel::config::{self, Env};
use laravel::db::sqlx::mysql::MySqlConnectOptions;
use laravel::db::sqlx::postgres::PgConnectOptions;
use laravel::db::sqlx::sqlite::SqliteConnectOptions;

/// Reads the same `DB_*` keys and defaults as koel's config/database.php. `DATABASE_URL` (or
/// `DB_URL`) replaces the separate keys when set...
#[config::section]
fn database(env: &Env) -> Database {
    let mut database = Database {
        default: env.get("DB_CONNECTION").unwrap_or_else(|| "mysql".into()),
        ..Database::default()
    };

    let connection = match env.get::<String>("DB_URL") {
        Some(url) => Some(ConnectionConfig::new(url)),
        None => connection(&database.default, env),
    };
    if let Some(connection) = connection {
        database.add_connection(database.default.clone(), connection);
    }
    database.apply_env(env);

    database
}

fn connection(name: &str, env: &Env) -> Option<ConnectionConfig> {
    let connection = match name {
        "sqlite" => sqlite(env, "../database/database.sqlite"),
        "sqlite-persistent" => sqlite(env, "../database/koel.sqlite"),
        "sqlite-e2e" => sqlite(env, "../database/e2e.sqlite"),
        "mysql" => ConnectionConfig::mysql(mysql(env, "127.0.0.1", "forge", "forge", "")),
        "mysql-ci" => ConnectionConfig::mysql(mysql(env, "127.0.0.1", "koel", "mysql", "mysql")),
        "mariadb" => ConnectionConfig::mariadb(mysql(env, "127.0.0.1", "laravel", "root", "")),
        "pgsql" => ConnectionConfig::postgres(postgres(env, "127.0.0.1", "forge", "forge", "")),
        "pgsql-ci" => ConnectionConfig::postgres(postgres(env, "localhost", "koel", "postgres", "postgres")),
        _ => return None,
    };

    Some(connection)
}

fn sqlite(env: &Env, default_path: &str) -> ConnectionConfig {
    let path = env.get::<String>("DB_DATABASE").unwrap_or_else(|| default_path.into());

    if path == ":memory:" {
        let options = SqliteConnectOptions::from_str("sqlite::memory:").expect("the in-memory SQLite URL is valid");

        return ConnectionConfig::sqlite(options).max_connections(1);
    }

    ConnectionConfig::sqlite(SqliteConnectOptions::new().filename(path))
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

fn postgres(env: &Env, host: &str, database: &str, username: &str, password: &str) -> PgConnectOptions {
    PgConnectOptions::new()
        .host(&env.get::<String>("DB_HOST").unwrap_or_else(|| host.into()))
        .port(env.get("DB_PORT").unwrap_or(5432))
        .database(&env.get::<String>("DB_DATABASE").unwrap_or_else(|| database.into()))
        .username(&env.get::<String>("DB_USERNAME").unwrap_or_else(|| username.into()))
        .password(&env.get::<String>("DB_PASSWORD").unwrap_or_else(|| password.into()))
}
