//! Queue workers on PHP's tables and the daily schedule.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;

use app::config::queue::RUST_QUEUE;
use laravel::db::{self, col};
use laravel::queue::{Attempt, Queueable, job};
use laravel::testing::prelude::*;
use serde_json::Value;

/// Each run of `Remember`: its marker and whether `was_queued` said a worker took it.
static RUNS: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());

#[derive(Queueable)]
pub struct Remember {
    pub marker: String,
}

#[job]
impl Remember {
    async fn handle(self, attempt: &Attempt) {
        RUNS.lock().unwrap().push((self.marker, app::jobs::was_queued(attempt)));
    }
}

#[derive(Queueable)]
pub struct Explode {
    pub marker: String,
}

#[job]
impl Explode {
    async fn handle(self) -> laravel::Result<()> {
        Err(laravel::Error::msg(format!("{} exploded", self.marker)))
    }
}

fn runs_of(marker: &str) -> Vec<bool> {
    RUNS.lock()
        .unwrap()
        .iter()
        .filter(|(run, _)| run == marker)
        .map(|(_, queued)| *queued)
        .collect()
}

fn marker(name: &str) -> String {
    format!("{name}-{}", laravel::str::uuid())
}

fn on_database_queue() -> Application {
    app::testing::configure()
        .with_env("QUEUE_CONNECTION", "database")
        .create()
}

/// Redis database 7, so the test's queue doesn't meet a dev server's jobs.
fn on_redis_queue() -> Application {
    app::testing::configure()
        .with_envs([
            ("QUEUE_CONNECTION", "redis"),
            ("REDIS_HOST", "127.0.0.1"),
            ("REDIS_DB", "7"),
        ])
        .create()
}

fn on_beanstalkd_queue() -> Application {
    app::testing::configure()
        .with_env("QUEUE_CONNECTION", "beanstalkd")
        .create()
}

/// A failed_jobs row: connection, queue, payload, exception.
async fn failed_job(uuid: &str) -> laravel::Result<Option<(String, String, String, String)>> {
    db::table("failed_jobs")
        .select(["connection", "queue", "payload", "exception"])
        .filter(col("uuid").eq(uuid))
        .first()
        .await
}

#[laravel::test(app = on_database_queue)]
async fn the_database_queue_keeps_jobs_in_php_s_table_until_a_worker_runs_them(
    app: Application,
) -> laravel::Result<()> {
    let marker = marker("database");
    let before = now();
    Remember { marker: marker.clone() }.dispatch().await?;

    let (queue, payload, attempts, reserved_at, available_at, created_at): (
        String,
        String,
        i32,
        Option<i64>,
        i64,
        i64,
    ) = db::table("jobs")
        .select([
            "queue",
            "payload",
            "attempts",
            "reserved_at",
            "available_at",
            "created_at",
        ])
        .first()
        .await?
        .expect("the job waits in the jobs table");
    assert_eq!(queue, RUST_QUEUE, "never PHP's `default` queue");
    assert!(payload.contains(&marker), "{payload}");
    assert_eq!((attempts, reserved_at), (0, None));
    // PHP's columns hold Unix seconds, not timestamps.
    assert!((before..=now()).contains(&available_at), "{available_at}");
    assert_eq!(created_at, available_at);
    assert!(runs_of(&marker).is_empty(), "nothing ran it yet");

    app.command("queue:work database --stop-when-empty")
        .await
        .assert_successful();

    assert_eq!(runs_of(&marker), [true], "a worker ran it once, queued");
    app.assert_database_count("jobs", 0).await;

    Ok(())
}

#[laravel::test(app = on_database_queue)]
async fn a_job_that_fails_on_the_database_queue_lands_in_failed_jobs(app: Application) -> laravel::Result<()> {
    let marker = marker("database-failure");
    let id = Explode { marker: marker.clone() }.dispatch().await?;

    app.command("queue:work database --stop-when-empty").await;

    app.assert_database_count("jobs", 0).await;
    let (connection, queue, payload, exception) = failed_job(&id.to_string())
        .await?
        .expect("failed_jobs keeps the job under its ID");
    assert_eq!((connection.as_str(), queue.as_str()), ("database", RUST_QUEUE));
    assert!(payload.contains(&marker), "the payload is kept for a retry: {payload}");
    assert!(exception.contains(&format!("{marker} exploded")), "{exception}");

    Ok(())
}

#[laravel::test(app = on_redis_queue)]
async fn the_redis_queue_runs_jobs_and_keeps_failures_in_failed_jobs(app: Application) -> laravel::Result<()> {
    let ran = marker("redis");
    let failed = marker("redis-failure");
    Remember { marker: ran.clone() }.dispatch().await?;
    let id = Explode { marker: failed.clone() }.dispatch().await?;
    assert!(runs_of(&ran).is_empty(), "nothing ran it yet");

    app.command("queue:work redis --stop-when-empty").await;

    assert_eq!(runs_of(&ran), [true]);
    let (connection, queue, payload, exception) = failed_job(&id.to_string())
        .await?
        .expect("failed_jobs keeps the job under its ID");
    assert_eq!((connection.as_str(), queue.as_str()), ("redis", RUST_QUEUE));
    let payload: Value = serde_json::from_str(&payload)?;
    assert_eq!(payload["uuid"], id.to_string());
    assert!(exception.contains(&format!("{failed} exploded")), "{exception}");

    Ok(())
}

#[laravel::test]
async fn the_sync_connection_runs_jobs_inline_and_says_so(_app: Application) -> laravel::Result<()> {
    let dispatched = marker("sync");
    let inline = marker("dispatch-sync");

    Remember {
        marker: dispatched.clone(),
    }
    .dispatch()
    .await?;
    Remember { marker: inline.clone() }.dispatch_sync().await?;

    assert_eq!(runs_of(&dispatched), [false]);
    assert_eq!(runs_of(&inline), [false]);
    app_has_no_jobs().await
}

async fn app_has_no_jobs() -> laravel::Result<()> {
    assert_eq!(db::table("jobs").count().await?, 0);
    Ok(())
}

#[laravel::test(app = on_beanstalkd_queue)]
async fn beanstalkd_is_refused_with_a_clear_message(_app: Application) {
    let error = Remember {
        marker: marker("beanstalkd"),
    }
    .dispatch()
    .await
    .expect_err("there is no beanstalkd driver");

    assert!(error.to_string().contains("no beanstalkd queue driver"), "{error}");
}

fn scheduler_on() -> Application {
    app::testing::configure()
        .with_env("RUST_SCHEDULER_ENABLED", "true")
        .create()
}

fn scheduler_on_s3_without_podcasts() -> Application {
    app::testing::configure()
        .with_envs([
            ("RUST_SCHEDULER_ENABLED", "true"),
            ("STORAGE_DRIVER", "s3"),
            ("PODCASTS_ENABLED", "false"),
        ])
        .create()
}

fn scheduled(output: &str) -> Vec<(String, String)> {
    let tasks: Value = serde_json::from_str(output).expect("schedule:list --json prints JSON");
    tasks
        .as_array()
        .expect("a list of tasks")
        .iter()
        .map(|task| {
            (
                task["command"].as_str().unwrap_or_default().to_owned(),
                task["expression"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

#[laravel::test(app = scheduler_on)]
async fn the_schedule_holds_routes_console_php_s_six_daily_tasks(app: Application) {
    let listed = app.command("schedule:list --json").await;
    listed.assert_successful();

    let tasks = scheduled(listed.output());
    let commands: Vec<&str> = tasks.iter().map(|(command, _)| command.as_str()).collect();
    assert_eq!(
        commands,
        [
            "koel:scan",
            "koel:prune",
            "koel:podcasts:sync",
            "koel:clean-up-temp-files",
            "koel:clean-up-duplicate-uploads",
            "model:prune",
        ],
        "{tasks:?}"
    );
    assert!(
        tasks.iter().all(|(_, expression)| expression == "0 0 * * *"),
        "{tasks:?}"
    );

    assert!(!app::console::skip_scan().await, "local storage is scanned");
    assert!(!app::console::skip_podcast_sync().await, "podcasts are on by default");
}

#[laravel::test(app = scheduler_on_s3_without_podcasts)]
async fn the_scan_and_podcast_sync_skip_when_they_don_t_apply(_app: Application) {
    assert!(app::console::skip_scan().await, "only a local library is scanned");
    assert!(app::console::skip_podcast_sync().await, "podcasts are off");
}

#[laravel::test]
async fn the_schedule_is_empty_until_cutover(app: Application) {
    let listed = app.command("schedule:list --json").await;
    listed.assert_successful();

    assert_eq!(scheduled(listed.output()), Vec::<(String, String)>::new());
}

/// `command` run on this test's binary, as a process fake records it.
fn on_this_binary(command: &str) -> String {
    format!("{} {command}", std::env::current_exe().unwrap().display())
}

#[laravel::test]
async fn run_command_runs_the_command_on_this_binary(app: Application) {
    let processes = laravel::process::fake();

    app.job(app::jobs::RunCommand {
        command: "koel:prune".into(),
    })
    .await
    .assert_succeeded();

    processes.assert_ran_times(&on_this_binary("koel:prune"), 1);
}

#[laravel::test]
async fn run_command_drops_a_run_while_the_same_command_runs(app: Application) -> laravel::Result<()> {
    let processes = laravel::process::fake();
    let lock = laravel::cache::lock("koel:run-command:koel:scan", 1.minutes())?;
    assert!(lock.acquire().await?);

    app.job(app::jobs::RunCommand {
        command: "koel:scan".into(),
    })
    .await
    .assert_succeeded();
    processes.assert_not_ran(&on_this_binary("koel:scan"));

    lock.release().await?;
    Ok(())
}

/// A copy of the PHP fixture's SQLite database, which a PHP process can open too.
fn php_sqlite() -> PathBuf {
    std::env::temp_dir().join(format!("koel-queue-{}.sqlite", std::process::id()))
}

fn on_a_database_php_shares() -> Application {
    let database = php_sqlite();
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/php-final/koel.sqlite"),
        &database,
    )
    .expect("the fixture copies");

    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_ENV", "testing"),
            ("CACHE_DRIVER", "array"),
            ("QUEUE_CONNECTION", "database"),
            ("DB_CONNECTION", "sqlite"),
            ("DB_DATABASE", database.to_str().unwrap()),
            // A `DATABASE_URL` or `DB_URL` in rust/.env would replace the two keys above.
            ("DATABASE_URL", &format!("sqlite://{}", database.display())),
        ])
        .create()
}

/// Runs one `php artisan queue:work` pass over `queue` on the shared SQLite database, and
/// returns what it printed.
fn php_worker(legacy: &std::path::Path, queue: &str) -> String {
    let output = Command::new("php")
        .args(["artisan", "queue:work", "database", "--stop-when-empty", "--tries=1"])
        .arg(format!("--queue={queue}"))
        .current_dir(legacy)
        .env("DB_CONNECTION", "sqlite")
        .env("DB_DATABASE", php_sqlite())
        .env("QUEUE_CONNECTION", "database")
        .output()
        .expect("php runs");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));

    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[laravel::test(app = on_a_database_php_shares)]
async fn a_php_worker_on_its_queue_leaves_rust_jobs_alone(_app: Application) -> laravel::Result<()> {
    let Some(legacy) = app::testing::legacy_php() else {
        return Ok(());
    };
    let marker = marker("php");
    Remember { marker: marker.clone() }.dispatch().await?;
    let job = || async {
        db::table("jobs")
            .select(["attempts", "reserved_at"])
            .filter(col("payload").like(format!("%{marker}%")))
            .first::<(i64, Option<i64>)>()
            .await
    };

    let output = php_worker(&legacy, "default");
    assert_eq!(job().await?, Some((0, None)), "PHP's worker didn't touch it");
    assert!(!output.contains("Remember"), "{output}");

    // The control: on the Rust queue, the same PHP worker takes the job and can't run it.
    let output = php_worker(&legacy, RUST_QUEUE);
    assert_eq!(job().await?, None);
    assert!(output.contains("Remember") && output.contains("FAIL"), "{output}");

    std::fs::remove_file(php_sqlite()).ok();
    Ok(())
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .try_into()
        .unwrap()
}
