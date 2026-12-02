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
