//! `koel:doctor` (#201). PHP has no test for DoctorCommand, so these check the lines PHP prints
//! for each outcome (taken from `php artisan koel:doctor` on the legacy app), on a healthy setup
//! and with each check failing. `whoami` and the crontab are faked, and so is the API's ping.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use app::models::{License, Setting};
use app::testing::http_fixture;
use laravel::http::client;
use laravel::mail;
use laravel::process::{self, ProcessFake};
use laravel::testing::prelude::*;
use regex::Regex;

const PING: &str = "koel.test/api/ping";
const VALIDATE: &str = "127.0.0.1:9/v1/licenses/validate";
const PHP_SCHEDULER: &str = "* * * * * cd /var/www/koel && php artisan schedule:run >> /dev/null 2>&1\n";

/// A temporary directory with executable `ffmpeg` and `ffprobe` stand-ins, which also serves as
/// the artifacts, image and media directories.
fn workspace() -> PathBuf {
    let dir = tempfile::tempdir().unwrap().keep();
    for binary in ["ffmpeg", "ffprobe"] {
        let path = dir.join(binary);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    dir
}

fn app_with(dir: &Path, envs: &[(&str, &str)]) -> Application {
    let dir = dir.to_string_lossy().into_owned();
    let ffmpeg = format!("{dir}/ffmpeg");

    app::testing::configure()
        .with_envs([
            ("APP_URL", "http://koel.test"),
            ("ARTIFACTS_PATH", dir.as_str()),
            // Joined to the public directory, an absolute path stays itself.
            ("IMAGE_STORAGE_DIR", dir.as_str()),
            ("FFMPEG_PATH", ffmpeg.as_str()),
            ("STREAMING_METHOD", "x-sendfile"),
            ("MAIL_MAILER", "smtp"),
            ("STORAGE_DRIVER", "local"),
            ("LASTFM_API_KEY", ""),
            ("SPOTIFY_CLIENT_ID", ""),
            ("YOUTUBE_API_KEY", ""),
        ])
        .with_envs(envs.iter().copied())
        .create()
}

fn healthy_app() -> Application {
    app_with(&workspace(), &[])
}

fn no_ffmpeg_app() -> Application {
    app_with(&workspace(), &[("FFMPEG_PATH", "/nonexistent/ffmpeg")])
}

fn log_mailer_app() -> Application {
    app_with(&workspace(), &[("MAIL_MAILER", "log")])
}

fn unreachable_mailer_app() -> Application {
    app_with(&workspace(), &[("MAIL_HOST", "127.0.0.1"), ("MAIL_PORT", "9")])
}

fn read_only_artifacts_app() -> Application {
    let dir = workspace();
    let artifacts = dir.join("artifacts");
    std::fs::create_dir(&artifacts).unwrap();
    std::fs::set_permissions(&artifacts, std::fs::Permissions::from_mode(0o555)).unwrap();

    app_with(&dir, &[("ARTIFACTS_PATH", artifacts.to_string_lossy().as_ref())])
}

/// An app on an empty SQLite file: koel's tables aren't there, so every query fails.
fn bad_database_app() -> Application {
    let dir = workspace();
    let database = dir.join("koel.sqlite");
    std::fs::write(&database, "").unwrap();
    let database = database.to_string_lossy().into_owned();
    let path = dir.to_string_lossy().into_owned();
    let ffmpeg = format!("{path}/ffmpeg");

    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_ENV", "testing"),
            ("APP_URL", "http://koel.test"),
            ("CACHE_DRIVER", "array"),
            ("BROADCAST_CONNECTION", "null"),
            ("KOEL_LICENSE_API_URL", "http://127.0.0.1:9/v1/"),
            ("DB_CONNECTION", "sqlite"),
            ("DB_DATABASE", database.as_str()),
            ("DB_URL", ""),
            ("DATABASE_URL", ""),
            ("ARTIFACTS_PATH", path.as_str()),
            ("IMAGE_STORAGE_DIR", path.as_str()),
            ("FFMPEG_PATH", ffmpeg.as_str()),
            ("STREAMING_METHOD", "x-sendfile"),
            ("MAIL_MAILER", "log"),
            ("YOUTUBE_API_KEY", ""),
        ])
        .create()
}

fn system(user: &str, crontab: &str) -> ProcessFake {
    let listing = if crontab.is_empty() {
        process::result().error_output("no crontab for koel\n").exit_code(1)
    } else {
        process::result().output(crontab)
    };

    process::fake()
        .with("whoami", process::result().output(format!("{user}\n")))
        .with("crontab -l", listing)
        .prevent_stray_processes()
}

/// The workspace (the image directory) as the media path.
async fn set_media_path() -> laravel::Result<()> {
    let media = laravel::config().section::<app::config::koel::Koel>().image_storage_dir.clone();
    Setting::set("media_path", media, None).await
}

/// The terminal decides how many dots a line has; temporary paths change every run.
fn normalized(output: &str, dir: &Path) -> String {
    dots(&output.replace(&dir.to_string_lossy().into_owned(), "<dir>"))
}

fn dots(output: &str) -> String {
    Regex::new(r" \.+ ").unwrap().replace_all(output, " … ").into_owned()
}

fn workspace_dir() -> PathBuf {
    laravel::config().section::<app::config::koel::Koel>().artifacts_path.clone()
}

#[laravel::test(app = healthy_app)]
async fn a_healthy_setup_is_good_to_go(app: Application) -> laravel::Result<()> {
    set_media_path().await?;
    let _processes = system("koel", PHP_SCHEDULER);
    let http = client::fake().with(PING, "").prevent_stray_requests();
    let mail = mail::fake();

    let result = app.command("koel:doctor").await;

    result.assert_successful();
    let dir = workspace_dir();
    let profile = if cfg!(debug_assertions) { "debug" } else { "release" };
    let expected = format!(
        "
                                                                                
                             CHECKING KOEL SETUP...                             
                                                                                

  Artifacts directory <dir>/ is readable/writable … OK  
  Session directory storage/framework/sessions is readable/writable … OK  
  Cache directory storage/framework/cache is readable/writable … OK  
  Log directory storage/logs is readable/writable … OK  
  Image storage directory <dir> is readable/writable … OK  
  Checking database connection … OK  
  Media storage setup (local) … OK  
  Full-text search (using the database) … OK  
  API is healthy … OK  
  FFmpeg binary <dir>/ffmpeg is executable … OK  
  FFprobe binary <dir>/ffprobe is executable … OK  
  Image processing … avif  
  Koel version … {}  
  Binary build … {profile} ({}-{})  
  Streaming method … x-sendfile  
  Last.fm integration … Not available  
  YouTube integration … Not available  
  Spotify integration … Not available  
  Mailer configuration … OK  
  Koel scheduler status … Installed  
  Koel Plus license status … Not available  

 [OK] Your Koel setup should be good to go!                                     

",
        app::helpers::koel_version(),
        std::env::consts::ARCH,
        std::env::consts::OS,
    );
    assert_eq!(normalized(result.output(), &std::fs::canonicalize(&dir)?), expected);

    http.assert_sent(|request| app::testing::sent_path(request) == "http://koel.test/api/ping");
    mail.assert_sent_where::<laravel::mail::Message>(|sent| {
        sent.text().is_some_and(|text| text.contains("This is a test email."))
    });
    Ok(())
}

#[laravel::test(app = healthy_app)]
async fn refuse_to_run_as_root(app: Application) {
    let _processes = system("root", PHP_SCHEDULER);

    app.command("koel:doctor")
        .await
        .assert_failed()
        .assert_output_contains("   ERROR  This command cannot be run as root.  ");
}

/// A failed `assert` shows only on its line: PHP lists only the checks that threw.
#[laravel::test(app = read_only_artifacts_app)]
async fn report_a_directory_that_is_not_writable(app: Application) -> laravel::Result<()> {
    let artifacts = workspace_dir();
    if rustix::fs::access(&artifacts, rustix::fs::Access::WRITE_OK).is_ok() {
        return Ok(()); // root writes anywhere
    }
    set_media_path().await?;
    let _processes = system("koel", PHP_SCHEDULER);
    let _http = client::fake().with(PING, "").prevent_stray_requests();
    let _mail = mail::fake();

    let result = app.command("koel:doctor").await;

    result.assert_successful();
    let output = dots(result.output());
    assert!(output.contains("  Artifacts directory "), "{output}");
    assert!(output.contains("artifacts/ is not readable/writable  ERROR  \n"), "{output}");
    assert!(output.contains("[OK] Your Koel setup should be good to go!"), "{output}");
    Ok(())
}

#[laravel::test(app = bad_database_app)]
async fn report_a_database_that_cannot_be_queried(app: Application) {
    let _processes = system("koel", PHP_SCHEDULER);
    let _http = client::fake().with(PING, "").prevent_stray_requests();

    let result = app.command("koel:doctor").await;

    // PHP exits 0 whatever the checks find.
    result.assert_successful();
    let output = dots(result.output());
    for line in [
        "  Checking database connection … ERROR  \n",
        "  Storage type … UNKNOWN  \n",
        "  Full-text search (using the database) … ERROR  \n",
        "  YouTube integration … ERROR  \n",
        "  Cannot check for Koel Plus license status … WARNING  \n",
        "   ERROR  There are errors in your Koel setup. Koel will not work properly.  \n",
    ] {
        assert!(output.contains(line), "{line:?} missing from:\n{output}");
    }
    assert!(!output.contains("[OK]"), "{output}");
}

#[laravel::test(app = no_ffmpeg_app)]
async fn warn_about_a_missing_ffmpeg(app: Application) -> laravel::Result<()> {
    set_media_path().await?;
    let _processes = system("koel", PHP_SCHEDULER);
    let _http = client::fake().with(PING, "").prevent_stray_requests();
    let _mail = mail::fake();

    let result = app.command("koel:doctor").await;

    result.assert_successful().assert_output_contains(
        "  FFmpeg binary /nonexistent/ffmpeg does not exist or is not executable. Transcoding will not be available  WARNING  \n",
    );
    result.assert_output_contains("  FFprobe binary /nonexistent/ffprobe does not exist or is not executable.");
    result.assert_output_contains("[OK] Your Koel setup should be good to go!");
    Ok(())
}

#[laravel::test(app = log_mailer_app)]
async fn warn_about_the_log_mailer(app: Application) -> laravel::Result<()> {
    set_media_path().await?;
    let _processes = system("koel", PHP_SCHEDULER);
    let _http = client::fake().with(PING, "").prevent_stray_requests();
    let mail = mail::fake();

    let result = app.command("koel:doctor").await;

    let output = dots(result.output());
    assert!(output.contains("  Mailer configuration … Not available  \n"), "{output}");
    mail.assert_nothing_sent();
    Ok(())
}

/// A check that throws is listed in the closing summary, or logged when PHP's log file is
/// writable.
#[laravel::test(app = unreachable_mailer_app)]
async fn report_a_mailer_that_fails_and_an_api_that_does_not_answer(app: Application) -> laravel::Result<()> {
    set_media_path().await?;
    let _processes = system("koel", PHP_SCHEDULER);
    let _http = client::fake().prevent_stray_requests();

    let result = app.command("koel:doctor").await;

    result.assert_successful();
    let output = dots(result.output());
    assert!(output.contains("  API is healthy … ERROR  \n"), "{output}");
    assert!(output.contains("  Mailer configuration … ERROR  \n"), "{output}");
    assert!(
        output.contains("   ERROR  There are errors in your Koel setup. Koel will not work properly.  \n"),
        "{output}"
    );
    let log = std::fs::canonicalize(laravel::config().app.base_path.join(".."))?.join("storage/logs/laravel.log");
    if rustix::fs::access(&log, rustix::fs::Access::WRITE_OK).is_ok() {
        assert!(output.contains("   ERROR  You can find more details in storage/logs/laravel.log.  \n"), "{output}");
    } else {
        assert!(output.contains("   ERROR  The list of errors is as follows:  \n"), "{output}");
        assert!(output.contains("  [0] "), "{output}");
        assert!(output.contains("  [1] "), "{output}");
    }
    Ok(())
}

#[laravel::test(app = healthy_app)]
async fn warn_when_the_scheduler_is_not_installed(app: Application) -> laravel::Result<()> {
    set_media_path().await?;
    let _processes = system("koel", "MAILTO=ops@example.com\n# * * * * * cd /var/www/koel && php artisan schedule:run\n");
    let _http = client::fake().with(PING, "").prevent_stray_requests();
    let _mail = mail::fake();

    let result = app.command("koel:doctor").await;

    let output = dots(result.output());
    assert!(output.contains("  Koel scheduler status … Not installed  \n"), "{output}");
    Ok(())
}

#[laravel::test(app = healthy_app)]
async fn warn_when_the_media_path_is_not_set(app: Application) {
    let _processes = system("koel", PHP_SCHEDULER);
    let _http = client::fake().with(PING, "").prevent_stray_requests();
    let _mail = mail::fake();

    let result = app.command("koel:doctor").await;

    let output = dots(result.output());
    assert!(output.contains("  Media path … Not set  \n"), "{output}");
}

/// Without a license koel is Community ("Not available"); a license the API rejects is Invalid,
/// and one it validates is Active. The status is asked of the API, not the cache.
#[laravel::test(app = healthy_app)]
async fn report_the_plus_license_status(app: Application) -> laravel::Result<()> {
    set_media_path().await?;
    let _mail = mail::fake();
    License::factory().create().await?;

    for (fixture, line) in [
        ("license-invalid.json", "  Koel Plus license status … Invalid  \n"),
        ("license-validated-successful.json", "  Koel Plus license status … Active  \n"),
    ] {
        let _processes = system("koel", PHP_SCHEDULER);
        let response = http_fixture(&format!("lemonsqueezy/{fixture}"));
        let response = if fixture == "license-invalid.json" { response.status(404) } else { response };
        let _http = client::fake().with(PING, "").with(VALIDATE, response).prevent_stray_requests();

        let output = dots(app.command("koel:doctor").await.output());
        assert!(output.contains(line), "{line:?} missing from:\n{output}");
    }
    Ok(())
}
