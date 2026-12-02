//! Commands print their messages to stdout, as PHP's artisan does (#239): the same bytes as
//! `php artisan` in the legacy worktree, where PHP is present, and nothing on stderr.

use std::process::Command;

use app::models::{Setting, User};
use laravel::model::create;
use laravel::testing::prelude::*;

/// `php artisan <args>` in the legacy worktree with `env`, as (exit code, stdout, stderr), or
/// `None` without PHP.
fn artisan(args: &[&str], env: &[(&str, &str)]) -> Option<(i32, String, String)> {
    let checkout = app::testing::legacy_php()?;
    let output = Command::new("php")
        .arg("artisan")
        .args(args)
        .envs(env.iter().copied())
        .current_dir(checkout)
        .output()
        .expect("php runs");

    Some((
        output.status.code().unwrap_or(-1),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    ))
}

fn podcasts_disabled() -> Application {
    app::testing::configure().with_env("PODCASTS_ENABLED", "false").create()
}

#[laravel::test(app = podcasts_disabled)]
async fn plain_messages_go_to_stdout(app: Application) {
    let result = app.command("koel:podcasts:sync").await;
    result.assert_successful();
    assert_eq!(result.output(), "Podcasts are disabled.\n");
    assert_eq!(result.error_output(), "");

    if let Some((code, stdout, stderr)) = artisan(&["koel:podcasts:sync"], &[("PODCASTS_ENABLED", "false")]) {
        assert_eq!((code, stdout.as_str(), stderr.as_str()), (0, result.output(), ""));
    }

    let quiet = app.command("koel:podcasts:sync -q").await;
    quiet.assert_successful().assert_no_output();
}

fn s3_storage() -> Application {
    app::testing::configure().with_env("STORAGE_DRIVER", "s3").create()
}

#[laravel::test(app = s3_storage)]
async fn component_blocks_go_to_stdout(app: Application) {
    let result = app.command("koel:scan").await;
    result.assert_exit_code(2);
    assert_eq!(
        result.output(),
        "\n   ERROR  This command only works with the local storage driver.  \n\n"
    );
    assert_eq!(result.error_output(), "");

    if let Some((code, stdout, stderr)) = artisan(&["koel:scan"], &[("STORAGE_DRIVER", "s3")]) {
        assert_eq!((code, stdout.as_str(), stderr.as_str()), (2, result.output(), ""));
    }
}

/// `php artisan koel:scan <args>` on a fresh SQLite database of its own whose media path is
/// `media`, or `None` without PHP.
fn php_scan(media: &str, args: &[&str]) -> Option<(i32, String, String)> {
    app::testing::legacy_php()?;
    let database = tempfile::NamedTempFile::new().unwrap();
    let path = database.path().to_string_lossy().into_owned();
    let env = [("DB_CONNECTION", "sqlite"), ("DB_DATABASE", path.as_str()), ("SCOUT_DRIVER", "null")];
    let set_media_path = format!("App\\Models\\Setting::set('media_path', '{media}');");

    for setup in [vec!["migrate", "--force"], vec!["tinker", "--execute", &set_media_path]] {
        assert_eq!(artisan(&setup, &env).unwrap().0, 0, "{setup:?}");
    }

    artisan(&[&["koel:scan"], args].concat(), &env)
}

/// Where PHP is present, the admin PHP creates is ID 1.
fn without_ids(output: &str) -> String {
    regex::Regex::new(r"ID \d+").unwrap().replace_all(output, "ID _").into_owned()
}

/// A two-file scan draws both frames of the progress bar on stdout (Symfony always draws the
/// first step and the last), each on its own line without a terminal, then one blank line.
#[laravel::test]
async fn the_scan_progress_bar_goes_to_stdout(app: Application) -> laravel::Result<()> {
    let media = tempfile::tempdir()?;
    for song in ["lorem.mp3", "compilation.mp3"] {
        std::fs::copy(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/songs").join(song),
            media.path().join(song),
        )?;
    }
    let path = media.path().to_string_lossy().into_owned();
    Setting::set("media_path", &path, None).await?;
    let admin = create!(User::factory().admin() { name: "Koel" }).await?;

    let result = app.command("koel:scan --jobs=4").await;
    result.assert_successful();
    assert_eq!(
        result.output(),
        format!(
            "\n   WARN  No song owner specified. Setting the first admin (Koel, ID {}) as owner.  \n\n   INFO  Scanning {path} with 4 parallel workers.  \n\n 1/2 [==============>-------------]  50%\n 2/2 [============================] 100%\n\n   INFO  Scanning completed!  \n\n  ⇂ 2 new or updated song(s)  \n  ⇂ 0 unchanged song(s)  \n  ⇂ 0 invalid file(s)  \n",
            admin.id
        )
    );
    assert_eq!(result.error_output(), "");

    // `-q` hides the bar with everything else.
    let quiet = app.command("koel:scan --jobs=4 --force -q").await;
    quiet.assert_successful().assert_no_output();

    if let Some((code, stdout, stderr)) = php_scan(&path, &["--jobs=4"]) {
        assert_eq!(
            (code, without_ids(&stdout), stderr.as_str()),
            (0, without_ids(result.output()), "")
        );
    }
    if let Some((code, stdout, stderr)) = php_scan(&path, &["--jobs=4", "-q"]) {
        assert_eq!((code, stdout.as_str(), stderr.as_str()), (0, "", ""));
    }

    Ok(())
}

/// What PHP prints scanning an empty directory: consecutive blocks share one blank line, a block
/// after `newLine(2)` adds none, and bullet items lose their punctuation.
#[laravel::test]
async fn blocks_are_spaced_as_artisan_spaces_them(app: Application) -> laravel::Result<()> {
    let media = tempfile::tempdir()?;
    let path = media.path().to_string_lossy().into_owned();
    Setting::set("media_path", &path, None).await?;
    let admin = create!(User::factory().admin() { name: "Koel" }).await?;

    let result = app.command("koel:scan --jobs=4").await;
    result.assert_successful();
    assert_eq!(
        result.output(),
        format!(
            "\n   WARN  No song owner specified. Setting the first admin (Koel, ID {}) as owner.  \n\n   INFO  Scanning {path} with 4 parallel workers.  \n\n\n\n   INFO  Scanning completed!  \n\n  ⇂ 0 new or updated song(s)  \n  ⇂ 0 unchanged song(s)  \n  ⇂ 0 invalid file(s)  \n",
            admin.id
        )
    );

    Ok(())
}
