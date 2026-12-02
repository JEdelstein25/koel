use std::path::Path;
use std::str::FromStr;

use app::testing::SEED_TABLES;
use laravel::config::database::Source;
use laravel::db::sqlx::sqlite::SqliteConnectOptions;
use laravel::db::sqlx::{self, ConnectOptions as _};
use laravel::db::sqlx::mysql::MySqlConnectOptions;
use laravel::db::sqlx::postgres::PgConnectOptions;
use laravel::db::{self, Driver};
use laravel::testing::prelude::*;
use laravel::{cache, crypt};
use serde_json::Value;

#[laravel::test]
async fn the_connection_named_by_db_connection_answers(_app: Application) {
    let row = db::query!("SELECT 'koel' AS name").select_one().await.unwrap().unwrap();

    assert_eq!(row.try_get::<String>("name").unwrap(), "koel");
}

#[laravel::test]
async fn mysql_sessions_are_not_strict_like_phps(_app: Application) -> laravel::Result<()> {
    if !matches!(db::default_connection()?.driver(), Driver::MySql | Driver::MariaDb) {
        return Ok(());
    }

    let sql_mode = db::query!("SELECT @@SESSION.sql_mode").scalar::<String>().await?;

    assert_eq!(sql_mode.as_deref(), Some("NO_ENGINE_SUBSTITUTION"));

    Ok(())
}

#[laravel::test]
async fn a_fresh_database_has_koels_tables_and_only_its_seed_rows(_app: Application) -> laravel::Result<()> {
    let tables: Vec<String> = db::default_connection()?
        .schema()
        .tables()
        .await?
        .into_iter()
        .map(|table| table.name)
        .collect();
    for table in ["songs", "users", "audits", "playlists", "cache"] {
        assert!(
            tables.iter().any(|name| name == table),
            "no `{table}` table in {tables:?}"
        );
    }

    let admin = db::query!("SELECT guard_name FROM roles WHERE name = 'admin'")
        .scalar::<String>()
        .await?;
    assert_eq!(admin.as_deref(), Some("api"));
    let organization = db::query!("SELECT name, slug, owner_id FROM organizations")
        .select()
        .await?;
    assert_eq!(organization.len(), 1);
    assert_eq!(organization[0].try_get::<String>("name")?, "Koel");
    assert_eq!(organization[0].try_get::<String>("slug")?, "koel");
    assert_eq!(organization[0].try_get::<Option<i64>>("owner_id")?, None);
    assert_eq!(db::query!("SELECT COUNT(*) FROM users").scalar::<i64>().await?, Some(0));
    assert_eq!(db::query!("SELECT COUNT(*) FROM songs").scalar::<i64>().await?, Some(0));

    Ok(())
}

/// The snapshot #75 recorded right after `php artisan migrate --seed`, compared with the test's
/// database, which the Rust migrations built from nothing, starting with the baseline (#81).
#[laravel::test]
async fn a_fresh_database_matches_the_php_migrated_snapshot(app: Application) -> laravel::Result<()> {
    assert_matches_php_snapshot(&app, "fresh").await
}

/// The PHP fixture database after the Rust migrations ran on it: the baseline adopts it as it is,
/// and only the tables of the later Rust migrations are added.
#[laravel::test(app = app::testing::php_final_fixture)]
async fn migrating_a_php_database_adds_only_the_rust_tables(app: Application) -> laravel::Result<()> {
    assert_matches_php_snapshot(&app, "dump").await?;

    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/php-final/koel.sqlite");
    let mut php = SqliteConnectOptions::new().filename(fixture).read_only(true).connect().await?;
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(&mut php)
    .await?;
    // The snapshot compared the migration log, which also lists the Rust migrations.
    for table in tables.into_iter().filter(|table| table != "migrations") {
        let count = format!("SELECT COUNT(*) FROM {table}");
        let expected: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(count.clone())).fetch_one(&mut php).await?;
        let actual = db::default_connection()?.query(sqlx::AssertSqlSafe(count)).scalar::<i64>().await?;
        assert_eq!(actual, Some(expected), "rows of `{table}`");
    }

    Ok(())
}

/// A database PHP migrated only part of the way, from an older koel release, or that has koel's
/// tables without its migration log, is refused before anything changes.
#[laravel::test]
async fn the_baseline_refuses_a_database_from_an_older_release(app: Application) -> laravel::Result<()> {
    let baseline = "2026_12_01_000000_create_koel_schema";
    db::query!("DELETE FROM migrations WHERE migration IN ({baseline}, '2026_11_26_200441_add_title_sort_to_songs_table')")
        .delete()
        .await?;

    let result = app.command("migrate --force").await;

    result.assert_failed();
    let message = format!("{}{}", result.output(), result.error_output());
    assert!(message.contains("lists 133 of the 134 migrations of koel v10.0.0"), "{message}");
    assert!(message.contains("Upgrade it with koel v10.0.0 first"), "{message}");
    assert_eq!(
        db::query!("SELECT COUNT(*) FROM migrations WHERE migration = {baseline}")
            .scalar::<i64>()
            .await?,
        Some(0)
    );

    db::query!("DELETE FROM migrations").delete().await?;

    let result = app.command("migrate --force").await;

    result.assert_failed();
    let message = format!("{}{}", result.output(), result.error_output());
    assert!(message.contains("lists none of koel's migrations"), "{message}");
    assert_eq!(db::query!("SELECT COUNT(*) FROM migrations").scalar::<i64>().await?, Some(0));

    Ok(())
}

/// Compares the database with the snapshot #75 recorded of PHP's (`snapshot.<kind>.<engine>.json`),
/// using the same script. The Rust migrations' tables and rows, and the table that marks a test
/// database as built, are left out of the comparison; musicbrainz_rate_limit must hold its one row.
async fn assert_matches_php_snapshot(app: &Application, kind: &str) -> laravel::Result<()> {
    let connection = db::default_connection()?;
    let directory = tempfile::tempdir()?;
    let (engine, url) = match connection.driver() {
        Driver::Sqlite => {
            let file = directory.path().join("fresh.sqlite");
            let path = file.display().to_string();
            // A URI with its own mode, or SQLite writes the copy to memory like the database it copies.
            let target = format!("file:{path}?mode=rwc");
            db::query!("VACUUM INTO {target}").statement().await?;
            ("sqlite", format!("sqlite://{path}"))
        }
        Driver::MySql | Driver::MariaDb => {
            let database = db::query!("SELECT DATABASE()").scalar::<String>().await?.unwrap();
            ("mariadb", server_url(app, &database))
        }
        Driver::Postgres => {
            let database = db::query!("SELECT current_database()")
                .scalar::<String>()
                .await?
                .unwrap();
            ("postgres", server_url(app, &database))
        }
    };

    let rate_limit = db::query!("SELECT id, next_slot_at FROM musicbrainz_rate_limit")
        .select()
        .await?;
    assert_eq!(rate_limit.len(), 1);
    assert_eq!(rate_limit[0].try_get::<i64>("id")?, 1);
    assert_eq!(rate_limit[0].try_get::<i64>("next_slot_at")?, 0);

    let mut actual = snapshot(&url);
    let rust_migrations: Vec<String> =
        std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("database/migrations"))?
            .map(|entry| {
                entry
                    .unwrap()
                    .path()
                    .file_stem()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
    for table in ["cache", "cache_locks", "musicbrainz_rate_limit", "refreshed_database"] {
        actual["tables"].as_object_mut().unwrap().remove(table);
    }
    actual["seed_rows"]["migrations"]
        .as_array_mut()
        .unwrap()
        .retain(|row| !rust_migrations.iter().any(|name| row["migration"] == name.as_str()));

    let expected: Value = serde_json::from_str(&std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/php-final/snapshot.{kind}.{engine}.json")),
    )?)?;
    let names = |snapshot: &Value| {
        let mut names: Vec<_> = snapshot["tables"].as_object().unwrap().keys().cloned().collect();
        names.sort();
        names
    };
    assert_eq!(names(&actual), names(&expected));
    for (table, schema) in expected["tables"].as_object().unwrap() {
        assert_eq!(&actual["tables"][table], schema, "table `{table}` differs");
    }
    for table in SEED_TABLES {
        assert_eq!(
            actual["seed_rows"][table], expected["seed_rows"][table],
            "rows of `{table}` differ"
        );
    }
    assert_eq!(actual, expected);

    Ok(())
}

/// The URL of the server the default connection reaches, with the test's own database.
fn server_url(app: &Application, database: &str) -> String {
    let config = app.config();
    let source = &config.database.connections[&config.database.default].source;
    let mut url = match source {
        Source::MySql(options) | Source::MariaDb(options) => options.to_url_lossy(),
        Source::Postgres(options) => options.to_url_lossy(),
        Source::Url(url) if url.starts_with("postgres") => PgConnectOptions::from_str(url).unwrap().to_url_lossy(),
        Source::Url(url) => MySqlConnectOptions::from_str(&url.replacen("mariadb://", "mysql://", 1))
            .unwrap()
            .to_url_lossy(),
        _ => unreachable!("SQLite has no server"),
    };
    url.set_path(database);
    url.set_query(None);
    url.to_string()
}

/// `scripts/db-snapshot.py`'s snapshot of the database at `url`.
fn snapshot(url: &str) -> Value {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/db-snapshot.py");
    let output = std::process::Command::new("python3")
        .arg(script)
        .arg(url)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));

    serde_json::from_slice(&output.stdout).unwrap()
}

#[laravel::test]
async fn deleting_a_user_cascades_to_their_playlist_rows(_app: Application) -> laravel::Result<()> {
    if db::default_connection()?.driver() != Driver::Sqlite {
        return Ok(());
    }
    let organization = db::query!("SELECT id FROM organizations")
        .scalar::<String>()
        .await?
        .unwrap();
    db::query!(
        "INSERT INTO users (name, email, organization_id) VALUES ('Cascade', 'cascade@koel.test', {organization})"
    )
    .insert()
    .await?;
    let user = db::query!("SELECT id FROM users WHERE email = 'cascade@koel.test'")
        .scalar::<i64>()
        .await?
        .unwrap();
    db::query!("INSERT INTO playlists (id, name) VALUES ('playlist-1', 'Mine')")
        .insert()
        .await?;
    db::query!("INSERT INTO playlist_user (user_id, playlist_id, role) VALUES ({user}, 'playlist-1', 'owner')")
        .insert()
        .await?;

    db::query!("DELETE FROM users WHERE id = {user}").delete().await?;

    let memberships = db::query!("SELECT COUNT(*) FROM playlist_user WHERE user_id = {user}")
        .scalar::<i64>()
        .await?;
    assert_eq!(memberships, Some(0));

    Ok(())
}

#[laravel::test(app = app::testing::php_final_fixture)]
async fn the_php_final_fixture_holds_what_php_wrote(_app: Application) -> laravel::Result<()> {
    let emails = db::query!("SELECT email FROM users ORDER BY id").select().await?;
    let emails: Vec<String> = emails
        .iter()
        .map(|row| row.try_get("email"))
        .collect::<Result<_, _>>()?;
    assert_eq!(emails, ["admin@koel.test", "user@koel.test"]);
    let songs = db::query!("SELECT COUNT(*) FROM songs WHERE podcast_id IS NULL")
        .scalar::<i64>()
        .await?;
    assert_eq!(songs, Some(5));
    let owner = db::query!("SELECT owner_id FROM organizations").scalar::<i64>().await?;
    assert_eq!(owner, Some(1));
    let preferences = db::query!("SELECT preferences FROM users WHERE id = 1")
        .scalar::<String>()
        .await?
        .unwrap();
    let preferences: Value = serde_json::from_str(&preferences)?;
    let session_key = crypt::decrypt_string(preferences["lastfm_session_key"].as_str().unwrap())?;
    assert_eq!(session_key, "lastfm-session-key-of-admin");

    Ok(())
}

#[laravel::test]
async fn cache_values_round_trip_through_the_database_store(_app: Application) -> laravel::Result<()> {
    let store = cache::store("database")?;

    store
        .put("koel:round-trip", "through the cache table", 1.minutes())
        .await?;

    assert_eq!(
        store.get::<String>("koel:round-trip").await?.as_deref(),
        Some("through the cache table")
    );
    assert_eq!(db::query!("SELECT COUNT(*) FROM cache").scalar::<i64>().await?, Some(1));

    Ok(())
}

#[laravel::test]
async fn cache_values_round_trip_through_the_redis_store(_app: Application) -> laravel::Result<()> {
    let store = cache::store("redis")?;
    let key = format!("koel:round-trip:{}", std::process::id());

    store.put(&key, "through redis", 1.minutes()).await?;
    let value = store.get::<String>(&key).await?;
    store.forget(&key).await?;

    assert_eq!(value.as_deref(), Some("through redis"));

    Ok(())
}
