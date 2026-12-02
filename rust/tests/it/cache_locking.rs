//! The database cache store must not write behind a request's back. Laravel Rust's store prunes
//! expired entries on a second connection after a write; on SQLite that takes the write lock while
//! the request's own deferred transaction holds a read lock, and the transaction's first write then
//! fails at once with "database is locked". PHP's cache stores never prune in the background.

use std::time::Duration;

use laravel::db;
use laravel::testing::prelude::*;

/// An application whose cache is koel's default `file` store (the database store) on a SQLite file
/// of its own, which, unlike a test's in-memory database, has more than one connection.
fn on_a_sqlite_file(directory: &tempfile::TempDir) -> Application {
    let database = directory.path().join("koel.sqlite");
    std::fs::write(&database, "").unwrap();

    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_ENV", "testing"),
            ("CACHE_DRIVER", "file"),
            ("DB_CONNECTION", "sqlite"),
            ("DB_DATABASE", database.to_str().unwrap()),
            // A `DATABASE_URL` or `DB_URL` in rust/.env would replace the two keys above.
            ("DATABASE_URL", &format!("sqlite://{}", database.display())),
            ("DB_URL", &format!("sqlite://{}", database.display())),
        ])
        .create()
}

#[laravel::test]
async fn a_cache_write_leaves_the_next_transaction_free_to_write() -> laravel::Result<()> {
    // Each round is a fresh process's first cache write, the only one Laravel Rust prunes after
    // within its interval; without the fix about half of them fail.
    for round in 0..10 {
        let directory = tempfile::tempdir().unwrap();
        on_a_sqlite_file(&directory)
            .scope(async || {
                db::query!("CREATE TABLE cache (key varchar PRIMARY KEY, value text, expiration integer)")
                    .statement()
                    .await?;
                db::query!("CREATE TABLE cache_locks (key varchar PRIMARY KEY, owner varchar, expiration integer)")
                    .statement()
                    .await?;
                db::query!("CREATE TABLE songs (title varchar)").statement().await?;
                db::query!("INSERT INTO cache VALUES ('koel:expired', 'stale', 0)").statement().await?;

                laravel::cache::put("koel_rust_license_status", "plus", 1.minutes()).await?;

                // A request's edit: a deferred transaction that reads, then writes.
                db::transaction(async |_| {
                    db::query!("SELECT COUNT(*) FROM songs").scalar::<i64>().await?;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    db::query!("INSERT INTO songs VALUES ('edited')").statement().await?;
                    Ok(())
                })
                .await
                .unwrap_or_else(|error| panic!("round {round}: {error}"));

                // Nothing pruned behind the request: the expired value stays until it's read, as in PHP.
                tokio::time::sleep(Duration::from_millis(100)).await;
                assert_eq!(
                    db::query!("SELECT COUNT(*) FROM cache WHERE key = 'koel:expired'").scalar::<i64>().await?,
                    Some(1)
                );
                assert_eq!(db::query!("SELECT COUNT(*) FROM cache_locks").scalar::<i64>().await?, Some(0));

                Ok::<(), laravel::Error>(())
            })
            .await?;
    }

    Ok(())
}
