//! Test applications and their databases.
//!
//! Every test that takes an `Application` gets one from [`create`], whose database is
//! [`fresh_database`]: empty, with koel's final schema and seed rows. A test that needs the data
//! the last PHP release wrote names [`php_final_fixture`] instead:
//! `#[laravel::test(app = app::testing::php_final_fixture)]`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use laravel::Application;
use laravel::config::database::Source;
use laravel::db::sqlx::sqlite::SqliteConnectOptions;
use laravel::db::sqlx::{self, ConnectOptions as _};
use laravel::db::{SchemaDumps, seeder};
use laravel::foundation::ApplicationBuilder;
use laravel::http::client;

pub fn create() -> Application {
    configure().create()
}

pub fn configure() -> ApplicationBuilder {
    fresh_database(base())
}

fn base() -> ApplicationBuilder {
    crate::configure().for_testing(env!("CARGO_MANIFEST_DIR")).with_envs([
        ("APP_ENV", "testing"),
        ("APP_DEBUG", "true"),
        ("CACHE_DRIVER", "array"),
        // koel's default when no broadcaster is set up, whatever .env says...
        ("BROADCAST_CONNECTION", "null"),
    ])
}

/// Gives each test an empty database with koel's final schema and seed rows, on the engine
/// `DB_CONNECTION` names, the way a fresh `php artisan migrate --seed` leaves it.
///
/// This is the only place that knows where the schema comes from. Until the Rust baseline
/// migration (#81) replaces this body, it is the PHP fixture dump without the rows of the
/// non-seed tables, followed by the Rust migrations.
pub fn fresh_database(builder: ApplicationBuilder) -> ApplicationBuilder {
    builder.with_schema(dumps(Rows::Seed)).refresh_database()
}

/// Sends this thread's `tracing` events to `layer` until the guard drops, as the app's logger sends
/// every thread's, for tests that read what koel logs or reports.
///
/// `tracing` caches whether each callsite is wanted for the whole process, and while only one
/// subscriber of this kind exists it asks the current thread's alone: a test thread without one that
/// reached a callsite first, such as the framework's request and error lines, would turn it off for
/// this thread too. A second subscriber, which stays idle, makes it ask every subscriber.
pub fn log_to(
    layer: impl tracing_subscriber::Layer<tracing_subscriber::Registry> + Send + Sync + 'static,
) -> tracing::subscriber::DefaultGuard {
    use tracing_subscriber::layer::SubscriberExt as _;

    static ASK_EVERY_SUBSCRIBER: OnceLock<tracing::Dispatch> = OnceLock::new();
    ASK_EVERY_SUBSCRIBER.get_or_init(|| tracing::Dispatch::new(tracing_subscriber::registry()));

    tracing::subscriber::set_default(tracing_subscriber::registry().with(layer))
}

/// An application whose database holds everything in the PHP fixture dump
/// (`tests/fixtures/php-final`): two users with Crypt-encrypted preferences, songs, a playlist
/// with a collaborator, favorites, a podcast and a radio station. `APP_KEY` is the key PHP
/// encrypted them with.
pub fn php_final_fixture() -> Application {
    base()
        .with_env("APP_KEY", php_fixture_app_key())
        .with_schema(dumps(Rows::All))
        .refresh_database()
        .seed_once(php_final)
        .create()
}

/// An application like [`create`]'s, with an empty database, whose `APP_KEY` is the one the PHP
/// fixtures were encrypted with, for tests that load rows PHP wrote.
pub fn fresh_with_php_fixture_key() -> Application {
    fresh_database(base().with_env("APP_KEY", php_fixture_app_key())).create()
}

/// The `APP_KEY` in `tests/fixtures/php-final/fixture.env`.
pub fn php_fixture_app_key() -> String {
    let env =
        std::fs::read_to_string(fixture("fixture.env")).expect("tests/fixtures/php-final/fixture.env is readable");

    env.lines()
        .find_map(|line| line.strip_prefix("APP_KEY="))
        .expect("fixture.env sets APP_KEY")
        .to_owned()
}

/// Seeds nothing: it gives [`php_final_fixture`]'s databases names of their own, such as
/// `koel_php_final_1`, so they aren't rebuilt each time a fresh database test borrows them.
#[seeder]
async fn php_final() -> laravel::Result<()> {
    Ok(())
}

/// The legacy PHP checkout, for checks that PHP reads what Rust wrote. It's `None` where PHP or
/// the checkout is missing, as in Rust CI, and those checks return early then.
pub fn legacy_php() -> Option<PathBuf> {
    let checkout = PathBuf::from("/home/user/workspace/koel-legacy");
    let php = std::process::Command::new("php")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());

    (php && checkout.join("artisan").is_file()).then_some(checkout)
}

/// A fake `200` response whose body is the PHP test fixture at `tests/fixtures/<path>` in the
/// repository root, such as `ipinfo/lite-data.json`, sent as `application/json` when the file
/// ends in `.json`. Chain `.status(404)` and friends for other answers, and register it with
/// `client::fake().with(pattern, ..)`. Panics when the file is missing.
pub fn http_fixture(path: &str) -> client::FakeResponse {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/fixtures")
        .join(path);
    let body = std::fs::read(&file).unwrap_or_else(|error| panic!("{} is readable: {error}", file.display()));
    let response = client::response().body(body);

    if path.ends_with(".json") {
        response.header("content-type", "application/json")
    } else {
        response
    }
}

/// A faked request's query string as a map, for asserting parameters regardless of their order.
/// A repeated name keeps its last value, as PHP's `$_GET` does.
pub fn sent_query(request: &client::Request) -> BTreeMap<String, String> {
    url::Url::parse(request.url())
        .map(|url| url.query_pairs().into_owned().collect())
        .unwrap_or_default()
}

/// A faked request's URL without its query string.
pub fn sent_path(request: &client::Request) -> &str {
    request.url().split_once('?').map_or(request.url(), |(path, _)| path)
}

/// The tables whose rows a freshly migrated and seeded PHP database has.
pub const SEED_TABLES: [&str; 6] = [
    "migrations",
    "organizations",
    "permissions",
    "role_has_permissions",
    "roles",
    "settings",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rows {
    /// Only the seed tables' rows, as after `migrate --seed`.
    Seed,
    /// Every row in the fixture.
    All,
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/php-final")
        .join(name)
}

/// One schema dump per koel connection name, each its engine's fixture.
fn dumps(rows: Rows) -> SchemaDumps {
    static SEED: OnceLock<SchemaDumps> = OnceLock::new();
    static ALL: OnceLock<SchemaDumps> = OnceLock::new();
    let cell = match rows {
        Rows::Seed => &SEED,
        Rows::All => &ALL,
    };

    cell.get_or_init(|| {
        let sqlite = leak(sqlite_dump(rows));
        let mariadb = leak(mariadb_dump(rows));
        let postgres = leak(postgres_dump(rows));
        SchemaDumps::__new(&[
            ("sqlite-schema.sql", sqlite),
            ("sqlite-persistent-schema.sql", sqlite),
            ("sqlite-e2e-schema.sql", sqlite),
            ("mysql-schema.sql", mariadb),
            ("mysql-ci-schema.sql", mariadb),
            ("mariadb-schema.sql", mariadb),
            ("pgsql-schema.sql", postgres),
            ("pgsql-ci-schema.sql", postgres),
        ])
    })
    .clone()
}

fn leak(dump: String) -> &'static [u8] {
    Box::leak(dump.into_boxed_str()).as_bytes()
}

fn is_seed_table(table: &str) -> bool {
    SEED_TABLES.contains(&table)
}

/// The two seed rows the fixture's populated data changed: the default organization got an owner
/// and `media_path` a value.
fn seed_row_fixups(quote: char, table_prefix: &str) -> String {
    let q = |name: &str| format!("{quote}{name}{quote}");
    format!(
        "UPDATE {table_prefix}{organizations} SET {owner_id} = NULL;\n\
         UPDATE {table_prefix}{settings} SET {value} = '\"\"' WHERE {key} = 'media_path';\n",
        organizations = q("organizations"),
        owner_id = q("owner_id"),
        settings = q("settings"),
        value = q("value"),
        key = q("key"),
    )
}

/// `mariadb.sql`, without the inserts into non-seed tables and without the tables'
/// `AUTO_INCREMENT` counters, which InnoDB sets again from the rows it inserts.
fn mariadb_dump(rows: Rows) -> String {
    let dump = std::fs::read_to_string(fixture("mariadb.sql")).expect("mariadb.sql is readable");
    if rows == Rows::All {
        return dump;
    }

    let mut out = String::with_capacity(dump.len());
    let mut skipping = false;
    for line in dump.lines() {
        if skipping {
            skipping = !line.ends_with(';');
            continue;
        }
        if let Some(rest) = line.strip_prefix("INSERT INTO `")
            && !is_seed_table(rest.split('`').next().unwrap_or_default())
        {
            skipping = !line.ends_with(';');
            continue;
        }
        match line.split_once(" AUTO_INCREMENT=") {
            Some((before, after)) if line.starts_with(") ENGINE=") => {
                out.push_str(before);
                out.push_str(after.trim_start_matches(|c: char| c.is_ascii_digit()));
            }
            _ => out.push_str(line),
        }
        out.push('\n');
    }
    out.push_str(&seed_row_fixups('`', ""));

    out
}

/// `postgres.sql`, without the data of non-seed tables or the values of their sequences. The
/// seed row fixups go right after the data, before the foreign keys are added and checked.
fn postgres_dump(rows: Rows) -> String {
    let dump = std::fs::read_to_string(fixture("postgres.sql")).expect("postgres.sql is readable");
    if rows == Rows::All {
        return dump;
    }

    let sequence_tables: Vec<(&str, &str)> = dump
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("ALTER SEQUENCE public.")?;
            let (sequence, owner) = rest.split_once(" OWNED BY public.")?;
            Some((sequence, owner.split('.').next()?))
        })
        .collect();
    let sequence_table = |sequence: &str| {
        sequence_tables
            .iter()
            .find(|(name, _)| *name == sequence)
            .map(|(_, table)| *table)
    };

    let mut lines = Vec::new();
    let mut after_data = 0;
    let mut skipping = false;
    for line in dump.lines() {
        if skipping {
            skipping = line != "\\.";
            continue;
        }
        if let Some(rest) = line.strip_prefix("COPY public.")
            && !is_seed_table(rest.split(' ').next().unwrap_or_default())
        {
            skipping = true;
            continue;
        }
        if let Some(rest) = line.strip_prefix("SELECT pg_catalog.setval('public.")
            && !sequence_table(rest.split('\'').next().unwrap_or_default()).is_some_and(is_seed_table)
        {
            continue;
        }
        lines.push(line);
        if line == "\\." {
            after_data = lines.len();
        }
    }

    let fixups = seed_row_fixups('"', "public.");
    lines.insert(after_data, &fixups);
    lines.join("\n") + "\n"
}

/// `koel.sqlite` as SQL, which the schema dump loader runs: its tables, the rows `rows` keeps, then
/// its indexes and triggers. The rows go in one transaction that checks foreign keys when it
/// commits, so their order doesn't matter and the connection's own `foreign_keys` setting stays.
fn sqlite_dump(rows: Rows) -> String {
    let path = fixture("koel.sqlite");
    let read = async move {
        let mut connection = SqliteConnectOptions::new()
            .filename(path)
            .read_only(true)
            .connect()
            .await?;
        let tables: Vec<(String, String)> = sqlx::query_as(
            "SELECT name, sql FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY rowid",
        )
        .fetch_all(&mut connection)
        .await?;

        let mut sql = String::new();
        for (_, create) in &tables {
            sql.push_str(create);
            sql.push_str(";\n");
        }
        sql.push_str("BEGIN;\nPRAGMA defer_foreign_keys = ON;\n");
        for (table, _) in tables
            .iter()
            .filter(|(table, _)| rows == Rows::All || is_seed_table(table))
        {
            let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?1) ORDER BY cid")
                .bind(table)
                .fetch_all(&mut connection)
                .await?;
            let values = columns
                .iter()
                .map(|column| format!("quote(\"{column}\")"))
                .collect::<Vec<_>>()
                .join(" || ',' || ");
            let select = format!("SELECT 'INSERT INTO \"{table}\" VALUES(' || {values} || ');' FROM \"{table}\"");
            let inserts: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(select))
                .fetch_all(&mut connection)
                .await?;
            for insert in inserts {
                sql.push_str(&insert);
                sql.push('\n');
            }
        }
        if rows == Rows::Seed {
            sql.push_str(&seed_row_fixups('"', ""));
        }
        sql.push_str("COMMIT;\n");
        let others: Vec<String> = sqlx::query_scalar(
            "SELECT sql FROM sqlite_master WHERE type IN ('index', 'trigger', 'view') AND sql IS NOT NULL ORDER BY rowid",
        )
        .fetch_all(&mut connection)
        .await?;
        for create in others {
            sql.push_str(&create);
            sql.push_str(";\n");
        }

        Ok::<_, sqlx::Error>(sql)
    };

    // Tests build their applications inside an async runtime, which can't block on another future.
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime starts")
            .block_on(read)
    })
    .join()
    .expect("reading koel.sqlite doesn't panic")
    .expect("koel.sqlite is readable")
}

/// A database that the Rust app and the legacy PHP app both use, for checks that each reads what
/// the other wrote. It starts as the PHP fixture dump, on the engine `DB_CONNECTION` names. Unlike a
/// test's own database, its writes commit, so two tests mustn't share a name.
pub struct SharedDatabase {
    legacy: PathBuf,
    /// The keys that point the Rust app at this database.
    rust_keys: Vec<(&'static str, String)>,
    /// The PHP app's `DB_*` keys.
    php_keys: Vec<(&'static str, String)>,
}

impl SharedDatabase {
    /// Replaces any database named `name` with the PHP fixture dump. `None` where
    /// [`legacy_php`] finds no PHP.
    ///
    /// # Panics
    ///
    /// Panics when the database can't be loaded.
    pub fn create(name: &str) -> Option<Self> {
        let legacy = legacy_php()?;
        let probe = base().create();
        let config = probe.config();
        let connection = config.database.default.clone();
        let source = &config.database.connections[&connection].source;
        let server = |url: String| url::Url::parse(&url.replacen("mariadb://", "mysql://", 1)).expect("a server URL");
        let from_url = matches!(source, Source::Url(_));
        let (engine, url) = match source {
            Source::Sqlite(_) => ("sqlite", None),
            Source::MySql(options) | Source::MariaDb(options) => ("mysql", Some(server(options.to_url_lossy().into()))),
            Source::Postgres(options) => ("pgsql", Some(server(options.to_url_lossy().into()))),
            Source::Url(url) if url.starts_with("sqlite") => ("sqlite", None),
            Source::Url(url) if url.starts_with("postgres") => ("pgsql", Some(server(url.clone()))),
            Source::Url(url) => ("mysql", Some(server(url.clone()))),
            _ => panic!("koel runs on SQLite, MySQL, MariaDB and PostgreSQL"),
        };

        let database = match &url {
            None => {
                let file = std::env::temp_dir().join(format!("{name}.sqlite"));
                std::fs::copy(fixture("koel.sqlite"), &file).expect("koel.sqlite copies");
                file.display().to_string()
            }
            Some(url) => {
                load_dump(engine, url, name);
                name.to_owned()
            }
        };

        // A URL in `DATABASE_URL` or `DB_URL` wins over `DB_DATABASE`.
        let rust_keys = if from_url {
            let url = match &url {
                None => format!("sqlite://{database}"),
                Some(url) => {
                    let mut url = url.clone();
                    url.set_path(name);
                    url.to_string()
                }
            };
            vec![("DATABASE_URL", url.clone()), ("DB_URL", url)]
        } else {
            vec![("DB_CONNECTION", connection), ("DB_DATABASE", database.clone())]
        };

        let mut php_keys = vec![("DB_CONNECTION", engine.to_owned()), ("DB_DATABASE", database)];
        if let Some(url) = &url {
            php_keys.extend([
                ("DB_HOST", url.host_str().unwrap_or("127.0.0.1").to_owned()),
                ("DB_PORT", url.port().map(|port| port.to_string()).unwrap_or_default()),
                ("DB_USERNAME", url.username().to_owned()),
                ("DB_PASSWORD", url.password().unwrap_or_default().to_owned()),
            ]);
            php_keys.retain(|(_, value)| !value.is_empty());
        }

        Some(Self {
            legacy,
            rust_keys,
            php_keys,
        })
    }

    /// A Rust application on this database, with the `APP_KEY` [`php`](Self::php) gives PHP.
    pub fn app(&self) -> Application {
        self.configure().create()
    }

    /// The builder of [`SharedDatabase::app`], for a test that adds to it, such as its own routes.
    pub fn configure(&self) -> ApplicationBuilder {
        base()
            .with_env("APP_KEY", php_fixture_app_key())
            .with_envs(self.rust_keys.clone())
    }

    /// Runs the PHP script `script` in the legacy checkout on this database, with `stdin` as its
    /// input, and returns what it prints.
    ///
    /// # Panics
    ///
    /// Panics when the script fails.
    pub fn php(&self, script: &Path, args: &[&str], stdin: &str) -> String {
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let app_key = php_fixture_app_key();
        let mut child = Command::new("php")
            .current_dir(&self.legacy)
            .arg(script)
            .args(args)
            .envs(self.php_keys.iter().map(|(key, value)| (*key, value.as_str())))
            .envs([
                ("APP_KEY", app_key.as_str()),
                ("CACHE_STORE", "array"),
                ("CACHE_DRIVER", "array"),
                // koel's default when no broadcaster is set up, whatever .env says...
                ("BROADCAST_CONNECTION", "null"),
                ("SCOUT_DRIVER", "null"),
                ("QUEUE_CONNECTION", "sync"),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("php starts");
        child
            .stdin
            .take()
            .expect("php's stdin is piped")
            .write_all(stdin.as_bytes())
            .expect("php reads its input");
        let output = child.wait_with_output().expect("php runs");
        assert!(
            output.status.success(),
            "{} failed: {}{}",
            script.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        String::from_utf8(output.stdout).expect("php prints UTF-8")
    }
}

/// Loads the fixture dump into a new database `name` on the server at `url`, with the `mariadb`
/// or `psql` client.
fn load_dump(engine: &str, url: &url::Url, name: &str) {
    use std::process::{Command, Stdio};

    let host = url.host_str().unwrap_or("127.0.0.1");
    let port = url.port().map(|port| port.to_string());
    let password = url.password().unwrap_or_default();
    let run = |command: &mut Command, input: Option<PathBuf>| {
        if let Some(input) = input {
            command.stdin(std::fs::File::open(input).expect("the dump is readable"));
        } else {
            command.stdin(Stdio::null());
        }
        let output = command.output().expect("the database client runs");
        assert!(
            output.status.success(),
            "loading the dump into `{name}` failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };

    if engine == "pgsql" {
        let psql = || {
            let mut command = Command::new("psql");
            command
                .args(["-X", "-q", "-v", "ON_ERROR_STOP=1", "-h", host, "-U", url.username()])
                .args(port.iter().flat_map(|port| ["-p", port.as_str()]))
                .env("PGPASSWORD", password);
            command
        };
        run(
            psql()
                .args(["-d", "postgres", "-c"])
                .arg(format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)")),
            None,
        );
        run(
            psql()
                .args(["-d", "postgres", "-c"])
                .arg(format!("CREATE DATABASE \"{name}\"")),
            None,
        );
        run(psql().args(["-d", name]), Some(fixture("postgres.sql")));
    } else {
        let mariadb = || {
            let client = if Command::new("mariadb").arg("--version").output().is_ok() {
                "mariadb"
            } else {
                "mysql"
            };
            let mut command = Command::new(client);
            command
                .args(["-h", host, "-u", url.username()])
                .args(port.iter().flat_map(|port| ["-P", port.as_str()]))
                .env("MYSQL_PWD", password);
            command
        };
        run(
            mariadb()
                .arg("-e")
                .arg(format!("DROP DATABASE IF EXISTS `{name}`; CREATE DATABASE `{name}`")),
            None,
        );
        run(mariadb().arg(name), Some(fixture("mariadb.sql")));
    }
}
