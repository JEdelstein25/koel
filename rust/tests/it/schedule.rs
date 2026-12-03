//! The daily schedule (#243): a guard test that every scheduled command is one this binary
//! serves, and that the schedule holds exactly what routes/console.php schedules.

use app::config::queue::RUST_QUEUE;
use laravel::db;
use laravel::testing::prelude::*;
use regex::Regex;
use serde_json::Value;

/// routes/console.php, so the guard reads the scheduled commands from PHP's file instead of a
/// hand-written list, and neither side can drift.
const PHP_SCHEDULE: &str = include_str!("../../../routes/console.php");

/// The commands routes/console.php schedules: the argument of each `RunCommandJob`.
fn php_schedule_commands() -> Vec<String> {
    let job = Regex::new(r"RunCommandJob\('([^']+)'\)").expect("a valid pattern");

    job.captures_iter(PHP_SCHEDULE)
        .map(|captures| captures[1].to_owned())
        .collect()
}

/// What `schedule:list --json` lists: the command line and the cron expression of each task.
/// A scheduled job lists the string its `RunCommand` carries, since the task is named after it.
async fn listed_tasks(app: &Application) -> laravel::Result<Vec<(String, String)>> {
    let listed = app.command("schedule:list --json").await;
    listed.assert_successful();

    let tasks: Value = serde_json::from_str(listed.output()).expect("schedule:list --json prints JSON");
    Ok(tasks
        .as_array()
        .expect("a list of tasks")
        .iter()
        .map(|task| {
            (
                task["command"].as_str().expect("a task's command").to_owned(),
                task["expression"].as_str().expect("a task's expression").to_owned(),
            )
        })
        .collect())
}

/// The command on this binary, as a process fake records it.
fn on_this_binary(command: &str) -> String {
    format!("{} {command}", std::env::current_exe().unwrap().display())
}

#[laravel::test]
async fn the_schedule_holds_the_commands_php_schedules(app: Application) -> laravel::Result<()> {
    let tasks = listed_tasks(&app).await?;

    let mut scheduled = Vec::new();
    for (line, expression) in &tasks {
        assert_eq!(expression, "0 0 * * *", "routes/console.php schedules daily: {line}");
        // The command the job names is registered, and its options parse: `--help` stops the
        // command during parsing, before it runs, and an unknown command or option exits `2`.
        app.command(&format!("{line} --help")).await.assert_successful();
        scheduled.push(line.to_owned());
    }

    scheduled.sort();
    let mut expected = php_schedule_commands();
    expected.sort();
    assert_eq!(scheduled, expected, "the Rust schedule must match routes/console.php");

    Ok(())
}

#[laravel::test(app = on_database_queue)]
async fn schedule_run_queues_the_daily_tasks_on_the_rust_queue_and_a_worker_runs_them(
    app: Application,
) -> laravel::Result<()> {
    let processes = laravel::process::fake();
    // The tasks are daily: every one of them is due at midnight UTC.
    app.travel_to("2021-06-15T00:00:00Z".parse::<laravel::time::Timestamp>()?);

    app.command("schedule:run").await.assert_successful();

    let jobs: Vec<(String, String)> = db::table("jobs").select(["queue", "payload"]).get().await?;
    assert_eq!(jobs.len(), php_schedule_commands().len(), "{jobs:?}");
    assert!(
        jobs.iter().all(|(queue, _)| queue == RUST_QUEUE),
        "never PHP's `default` queue: {jobs:?}"
    );
    for command in php_schedule_commands() {
        assert!(
            jobs.iter().any(|(_, payload)| payload.contains(&command)),
            "`{command}` was not queued: {jobs:?}"
        );
    }

    app.command("queue:work database --stop-when-empty").await.assert_successful();

    for command in php_schedule_commands() {
        processes.assert_ran_times(&on_this_binary(&command), 1);
    }
    app.assert_database_count("jobs", 0).await;
    app.assert_database_count("failed_jobs", 0).await;

    Ok(())
}

#[laravel::test]
async fn schedule_run_does_nothing_outside_the_daily_minute(app: Application) -> laravel::Result<()> {
    app.travel_to("2021-06-15T00:01:00Z".parse::<laravel::time::Timestamp>()?);

    app.command("schedule:run").await.assert_successful();

    app.assert_database_count("jobs", 0).await;

    Ok(())
}

/// koel:scan skips everything but a local library, and koel:podcasts:sync runs only when podcasts
/// are enabled, as routes/console.php's `skip` calls do.
#[laravel::test(app = on_s3_without_podcasts)]
async fn the_scan_and_podcast_sync_skip_when_they_don_t_apply(_app: Application) {
    assert!(app::console::skip_scan().await, "only a local library is scanned");
    assert!(app::console::skip_podcast_sync().await, "podcasts are off");
}

#[laravel::test]
async fn the_scan_and_podcast_sync_run_by_default(_app: Application) {
    assert!(!app::console::skip_scan().await, "local storage is scanned");
    assert!(!app::console::skip_podcast_sync().await, "podcasts are on by default");
}

fn on_database_queue() -> Application {
    app::testing::configure()
        .with_env("QUEUE_CONNECTION", "database")
        .create()
}

fn on_s3_without_podcasts() -> Application {
    app::testing::configure()
        .with_envs([("STORAGE_DRIVER", "s3"), ("PODCASTS_ENABLED", "false")])
        .create()
}
