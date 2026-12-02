// koel's schema and seed rows as the last PHP release (v10.0.0, b5a0069) leaves them, which its 134
// migrations built. On an empty database it creates them from `database/baseline/<engine>.sql`
// (regenerate those with `database/baseline/generate.py`), PHP's `migrations` table included, and
// records PHP's migrations there so neither backend runs them again. A database PHP already migrated
// lists all 134 and gets no changes here; the Rust migrations after this one, such as
// musicbrainz_rate_limit, then run if its log doesn't list them. A database from an older release
// lists only some, and this refuses it: the baseline can't replay PHP's data migrations.
//
// Laravel Rust's migrator keeps its log in a `migrations` table of the same name and shape as
// PHP's (id, migration, batch), so both backends share one log.
use std::collections::HashSet;

use laravel::db::sqlx::AssertSqlSafe;
use laravel::db::{AnyConnection, Driver};

const PHP_MIGRATIONS: &str = include_str!("../baseline/php-migrations.txt");
const LAST_PHP_RELEASE: &str = "v10.0.0";

pub async fn migrate(db: &AnyConnection) -> laravel::Result<()> {
    let logged: Vec<(String, i64)> = db
        .query("SELECT migration, batch FROM migrations ORDER BY id")
        .use_write_connection()
        .select()
        .await?
        .iter()
        .map(|row| Ok((row.try_get("migration")?, row.try_get("batch")?)))
        .collect::<laravel::Result<_>>()?;
    let names: HashSet<&str> = logged.iter().map(|(name, _)| name.as_str()).collect();
    let release: Vec<&str> = PHP_MIGRATIONS.lines().collect();
    let found = release.iter().filter(|name| names.contains(**name)).count();

    if found == release.len() {
        return Ok(());
    }
    if found > 0 {
        return Err(laravel::Error::msg(format!(
            "this database was migrated by an older koel release: its `migrations` table lists {found} of the {} \
             migrations of koel {LAST_PHP_RELEASE}, the last PHP release. Upgrade it with koel {LAST_PHP_RELEASE} \
             first (`php artisan koel:init`), then run this again.",
            release.len()
        )));
    }
    if db.schema().has_table("users").await? {
        return Err(laravel::Error::msg(format!(
            "this database has koel's tables but its `migrations` table lists none of koel's migrations, so koel \
             can't tell which release created it. Upgrade it with koel {LAST_PHP_RELEASE} (`php artisan koel:init`), \
             then run this again."
        )));
    }

    let script = match db.driver() {
        Driver::Sqlite => include_str!("../baseline/sqlite.sql"),
        Driver::MySql | Driver::MariaDb => include_str!("../baseline/mariadb.sql"),
        Driver::Postgres => include_str!("../baseline/postgres.sql"),
    };
    // Both values are made of digits, letters, `-`, `:` and spaces, safe inside the script's quotes.
    let now = crate::models::now().strftime("%Y-%m-%d %H:%M:%S").to_string();
    let organization = laravel::str::ulid().to_string().to_lowercase();
    let script = script.replace("{now}", &now).replace("{organization}", &organization);

    db.transaction(async |tx| {
        // The script replaces the `migrations` table the migrator created with PHP's, so put back
        // what it had logged.
        tx.query(AssertSqlSafe(script)).unprepared().await?;
        for (name, batch) in &logged {
            laravel::db::query!(tx, "INSERT INTO migrations (migration, batch) VALUES ({name}, {batch})")
                .insert()
                .await?;
        }
        Ok(())
    })
    .await?;

    // PostgreSQL refuses statements pooled connections prepared on the replaced `migrations` table.
    if db.driver() == Driver::Postgres {
        db.disconnect();
    }

    Ok(())
}
