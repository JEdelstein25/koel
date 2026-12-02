//! koel's log channels (config/logging.php) and the request context on every line, checked against
//! the lines PHP's Laravel writes.

use std::path::{Path, PathBuf};

use laravel::auth::{Authenticatable, Authenticate, RequestGuard};
use laravel::config::Env;
use laravel::hash::PasswordHash;
use laravel::queue::{Queueable, job};
use laravel::testing::prelude::*;
use regex::Regex;
use tracing::subscriber::DefaultGuard;
use tracing_subscriber::layer::SubscriberExt;

#[derive(Clone)]
struct Listener(u64);

impl Authenticatable for Listener {
    type Id = u64;

    fn auth_id(&self) -> u64 {
        self.0
    }

    fn auth_password(&self) -> Option<&PasswordHash> {
        None
    }

    fn remember_token(&self) -> Option<&str> {
        None
    }
}

/// Finds user 7 by the token `seven`, and records the user in the context the way koel's token
/// guard does.
struct Tokens;

impl RequestGuard for Tokens {
    type User = Listener;

    async fn user(&self, request: &Request) -> laravel::Result<Option<Listener>> {
        if request.bearer_token() != Some("seven") {
            return Ok(None);
        }
        laravel::context::add("user_id", 7);

        Ok(Some(Listener(7)))
    }
}

#[derive(Queueable)]
pub struct Scrobble;

#[job]
impl Scrobble {
    async fn handle(self) {
        tracing::info!(target: "app::jobs", "Scrobbled");
    }
}

fn test_routes(route: &mut Router) {
    route.prefix("/test").group(|route| {
        route
            .get("/scrobble", async || -> laravel::Result<StatusCode> {
                Scrobble.dispatch().await?;
                Ok(StatusCode::NO_CONTENT)
            })
            .middleware(Authenticate::via::<Tokens>());
        route
            .get("/played", async || {
                tracing::info!(song = "Sigur Rós/Hoppípolla", "Played");
                StatusCode::NO_CONTENT
            })
            .middleware(Authenticate::via::<Tokens>());
        route.get("/browsed", async || {
            tracing::error!("Browsed");
            StatusCode::NO_CONTENT
        });
        route.get("/levels", async || {
            tracing::debug!(target: "app::services", "koel debug");
            tracing::debug!(target: "sqlx::query", "framework debug");
            tracing::info!(target: "app::services", "koel info");
            tracing::warn!(target: "app::services", "koel warning");
            StatusCode::NO_CONTENT
        });
    });
}

/// An app whose PHP `storage/logs` is in a directory of its own, next to its `rust` base path.
fn app_in(root: &Path, env: &[(&str, &str)]) -> Application {
    std::fs::create_dir_all(root.join("rust")).unwrap();

    app::configure()
        .for_testing(root.join("rust"))
        .with_envs([("APP_ENV", "testing")])
        .with_envs(env.iter().copied())
        // As `main` does...
        .with_envs(app::logging::php_channel_env(&Env::from_iter(env.iter().copied())))
        .with_services(|app| {
            app.instance(Tokens);
        })
        .with_routing(|routing, _| {
            routing.api(test_routes);
        })
        .create()
}

/// An app on the database queue, which the PHP app's tables back, logging to `logs`.
fn on_database_queue(logs: &Path) -> Application {
    let logs = logs.to_owned();

    app::testing::configure()
        .with_envs([("QUEUE_CONNECTION", "database"), ("LOG_LEVEL", "info")])
        .with_envs(app::logging::php_channel_env(&Env::from_iter([(
            "LOG_CHANNEL",
            "single",
        )])))
        .with_config(move |config, _| config.logging.path = logs)
        .with_services(|app| {
            app.instance(Tokens);
        })
        .with_routing(|routing, _| {
            routing.api(test_routes);
        })
        .create()
}

/// Sends the thread's log lines to the app's file channel until the guard drops.
fn log_to_file(app: &Application) -> DefaultGuard {
    let layer = app::logging::file_layer(app.config()).expect("a file channel");

    tracing::subscriber::set_default(tracing_subscriber::registry().with(layer))
}

fn lines(path: PathBuf) -> Vec<String> {
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        .lines()
        .map(str::to_owned)
        .collect()
}

#[laravel::test]
async fn request_lines_carry_the_request_id_and_the_users_id() {
    let root = tempfile::tempdir().unwrap();
    let app = app_in(root.path(), &[]);
    let _logging = log_to_file(&app);

    let response = app.get("/api/test/played").token("seven").await;
    response.assert_no_content();
    let request_id = response.header("x-request-id").unwrap().to_owned();

    // `stack`, the default channel, is `single`: PHP's storage/logs/laravel.log...
    let lines = lines(root.path().join("storage/logs/laravel.log"));
    assert_eq!(lines.len(), 1, "{lines:?}");
    let line = Regex::new(r"^\[\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}\] (.*)$")
        .unwrap()
        .captures(&lines[0])
        .unwrap_or_else(|| panic!("{:?} starts with a date and time", lines[0]))[1]
        .to_owned();
    assert_eq!(
        line,
        format!(
            r#"testing.INFO: Played {{"song":"Sigur Rós/Hoppípolla"}} {{"request_id":"{request_id}","user_id":7}}"#
        )
    );
}

#[laravel::test]
async fn a_guests_lines_have_a_null_user_id_and_lines_without_fields_leave_them_out() {
    let root = tempfile::tempdir().unwrap();
    let app = app_in(root.path(), &[("LOG_CHANNEL", "single"), ("LOG_LEVEL", "error")]);
    let _logging = log_to_file(&app);

    let response = app.get("/api/test/browsed").await;
    response.assert_no_content();
    let request_id = response.header("x-request-id").unwrap();
    tracing::error!("Outside a request");

    let lines = lines(root.path().join("storage/logs/laravel.log"));
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].ends_with(&format!(
            r#"] testing.ERROR: Browsed  {{"request_id":"{request_id}","user_id":null}}"#
        )),
        "{:?}",
        lines[0]
    );
    // No field and no context: PHP still writes both spaces...
    assert!(
        lines[1].ends_with("] testing.ERROR: Outside a request  "),
        "{:?}",
        lines[1]
    );
}

#[laravel::test]
async fn log_level_filters_out_lower_levels() {
    let root = tempfile::tempdir().unwrap();
    let app = app_in(root.path(), &[("LOG_LEVEL", "warning")]);
    let _logging = log_to_file(&app);

    app.get("/api/test/levels").await.assert_no_content();

    let lines = lines(root.path().join("storage/logs/laravel.log"));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("] testing.WARNING: koel warning  {"),
        "{:?}",
        lines[0]
    );
}

/// config/logging.php logs `debug` and up, but PHP has no framework lines at that level.
#[laravel::test]
async fn without_a_log_level_koels_debug_lines_are_kept_and_the_frameworks_are_not() {
    let root = tempfile::tempdir().unwrap();
    let app = app_in(root.path(), &[]);
    let _logging = log_to_file(&app);

    app.get("/api/test/levels").await.assert_no_content();

    let messages: Vec<String> = lines(root.path().join("storage/logs/laravel.log"))
        .into_iter()
        .filter_map(|line| Some(line.split_once(": ")?.1.split("  ").next()?.to_owned()))
        .collect();
    assert_eq!(messages, ["koel debug", "koel info", "koel warning"]);
}

#[laravel::test]
async fn the_daily_channel_writes_a_file_per_day_and_keeps_seven() {
    let root = tempfile::tempdir().unwrap();
    let logs = root.path().join("storage/logs");
    std::fs::create_dir_all(&logs).unwrap();
    for day in 1..=8 {
        std::fs::write(logs.join(format!("laravel-2026-11-0{day}.log")), "").unwrap();
    }
    std::fs::write(logs.join("laravel.log"), "").unwrap();

    let app = app_in(root.path(), &[("LOG_CHANNEL", "daily")]);
    let _logging = log_to_file(&app);
    app.get("/api/test/levels").await.assert_no_content();

    let today = laravel::time::Timestamp::now().strftime("%Y-%m-%d").to_string();
    assert_eq!(lines(logs.join(format!("laravel-{today}.log"))).len(), 3);

    let mut files: Vec<String> = std::fs::read_dir(&logs)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    let mut expected: Vec<String> = (3..=8).map(|day| format!("laravel-2026-11-0{day}.log")).collect();
    expected.extend([format!("laravel-{today}.log"), "laravel.log".to_owned()]);
    expected.sort();
    assert_eq!(files, expected);
}

#[test]
fn stderr_has_no_file_and_channels_php_cant_build_fall_back_to_laravel_log() {
    let root = tempfile::tempdir().unwrap();

    for channel in ["stderr", "errorlog"] {
        let app = app_in(root.path(), &[("LOG_CHANNEL", channel)]);
        assert!(app::logging::file_layer(app.config()).is_none(), "{channel}");
    }

    let app = app_in(root.path(), &[("LOG_CHANNEL", "syslog")]);
    let _logging = log_to_file(&app);
    tracing::warn!("Fell back");
    assert_eq!(lines(root.path().join("storage/logs/laravel.log")).len(), 1);
}

#[laravel::test]
async fn a_queued_job_logs_with_the_context_of_the_request_that_dispatched_it() {
    let root = tempfile::tempdir().unwrap();
    let app = on_database_queue(root.path());
    let _logging = log_to_file(&app);

    let response = app.get("/api/test/scrobble").token("seven").await;
    response.assert_no_content();
    let request_id = response.header("x-request-id").unwrap().to_owned();
    app.command("queue:work database --stop-when-empty")
        .await
        .assert_successful();

    let scrobbled: Vec<String> = lines(root.path().join("laravel.log"))
        .into_iter()
        .filter(|line| line.contains(": Scrobbled "))
        .collect();
    assert_eq!(scrobbled.len(), 1, "{scrobbled:?}");
    assert!(
        scrobbled[0].ends_with(&format!(r#"{{"request_id":"{request_id}","user_id":7}}"#)),
        "{:?}",
        scrobbled[0]
    );
}
