//! The storage setup commands (`koel:storage` and `koel:storage:*`). Ports
//! tests/Feature/Commands/Storage/{SetupLocalStorageCommandTest,SetupS3StorageCommandTest}.php and
//! tests/Feature/KoelPlus/Commands/Storage/{SetupS3StorageCommandTest,SetupWebDAVStorageCommandTest}.php
//! plus the Dropbox command. PHP mocks the `.env` editor and fakes the disks; here each test gets
//! a base path of its own whose `.env` the command really writes, WebDAV and S3 run against the
//! orb's servers (rclone on 8300, which CI starts too, and versitygw on 9000; each test returns
//! early when its server isn't listening) and Dropbox's API is faked.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use app::enums::Edition;
use app::media::storage::{DROPBOX_ACCESS_TOKEN_CACHE_KEY, DROPBOX_TOKEN_URL};
use app::models::Setting;
use app::services::dotenv_editor::DotenvEditor;
use app::services::license::LicenseStatus;
use laravel::testing::prelude::*;
use laravel::cache;
use laravel::http::client;
use serde_json::json;
use tempfile::TempDir;

const ENV: &str = "APP_NAME=Koel\nAPP_KEY=base64:x\n\nSTORAGE_DRIVER=local\n";

/// An application based in `base`, whose `.env` holds [`ENV`], with `envs`; Plus when `plus`.
fn app_in(base: &TempDir, plus: bool, envs: &[(&str, &str)]) -> Application {
    std::fs::write(base.path().join(".env"), ENV).unwrap();
    let app = app::testing::configure()
        .with_env("APP_BASE_PATH", base.path().to_string_lossy())
        .with_envs(envs.iter().copied())
        .create();
    if plus {
        app.swap_as(Arc::new(Edition::Plus) as Arc<dyn LicenseStatus>);
    }

    app
}

fn dotenv(base: &TempDir) -> String {
    std::fs::read_to_string(base.path().join(".env")).unwrap()
}

fn listening(port: u16) -> bool {
    let up = std::net::TcpStream::connect(("127.0.0.1", port)).is_ok();
    if !up {
        eprintln!("skipped: nothing listens on 127.0.0.1:{port}");
    }

    up
}

/// The terminal decides how many dots join a two-column detail.
fn without_dot_runs(output: &str) -> String {
    regex::Regex::new(r" \.{3,} ").unwrap().replace_all(output, " … ").into_owned()
}

const INTRO: &str = "\n   WARN  Changing the storage configuration can cause irreversible data loss.  \n\n   WARN  Consider backing up your data before proceeding.  \n\n";

/// `php artisan <args>` in the legacy worktree on its own database, as (exit code, stdout,
/// stderr), or `None` without PHP.
fn artisan(args: &[&str]) -> Option<(i32, String, String)> {
    let checkout = app::testing::legacy_php()?;
    let mut command = Command::new("php");
    // The engine this suite runs on is set in the shell, not for PHP.
    for key in ["DB_CONNECTION", "DB_HOST", "DB_PORT", "DB_DATABASE", "DB_USERNAME", "DB_PASSWORD", "DB_URL", "DATABASE_URL"] {
        command.env_remove(key);
    }
    let output = command
        .arg("artisan")
        .args(args)
        .current_dir(checkout)
        .output()
        .expect("php runs");

    Some((
        output.status.code().unwrap_or(-1),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    ))
}

#[laravel::test]
async fn the_cloud_drivers_require_koel_plus() {
    for (command, name) in [
        ("koel:storage:s3", "S3"),
        ("koel:storage:dropbox", "Dropbox"),
        ("koel:storage:webdav", "WebDAV"),
    ] {
        let base = TempDir::new().unwrap();
        let app = app_in(&base, false, &[]);

        let result = app.command(command).await;
        result.assert_failed();
        let expected = format!("\n   ERROR  {name} as a storage driver is only available in Koel Plus.  \n\n");
        assert_eq!(result.output(), expected);
        assert_eq!(dotenv(&base), ENV);

        // The legacy app has no license, so this writes nothing either.
        if let Some((code, stdout, stderr)) = artisan(&[command]) {
            assert_eq!((code, stdout.as_str(), stderr.as_str()), (1, expected.as_str(), ""));
        }
    }
}

/// `storesCanonicalMediaPath`, after a path that can't be used.
#[laravel::test]
async fn local_storage_stores_the_canonical_media_path() -> laravel::Result<()> {
    let base = TempDir::new()?;
    let media = TempDir::new()?;
    let app = app_in(&base, false, &[("STORAGE_DRIVER", "s3")]);
    let entered = format!("{}//", media.path().display());

    let result = app
        .command("koel:storage:local")
        .expects_question("Enter the absolute path to your media files", "/nonexistent/koel-media")
        .expects_question("Enter the absolute path to your media files", entered.as_str())
        .expects_confirmation("Would you want to initialize a scan now?", false)
        .await;

    result.assert_successful();
    assert_eq!(
        result.output(),
        format!(
            "\n   INFO  Setting up local storage for Koel.  \n{INTRO}   ERROR  The path you entered is not read- and/or writeable. Please check and try again.  \n\n   INFO  Local storage has been set up.  \n\n"
        )
    );
    let stored = app
        .scope(async || { Setting::get("media_path", None).await })
        .await?
        .and_then(|value| value.as_str().map(str::to_owned));
    assert_eq!(
        stored.as_deref(),
        Some(std::fs::canonicalize(media.path())?.to_string_lossy().as_ref())
    );
    // An existing key is replaced in place.
    assert_eq!(dotenv(&base), ENV);

    Ok(())
}

/// Community offers only this server; the media path shows when the driver is local.
#[laravel::test]
async fn the_storage_command_sets_up_local_storage_on_community() -> laravel::Result<()> {
    let base = TempDir::new()?;
    let media = TempDir::new()?;
    let path = std::fs::canonicalize(media.path())?.to_string_lossy().into_owned();
    let app = app_in(&base, false, &[]);
    app.scope(async || { Setting::set("media_path", "", None).await }).await?;

    let result = app
        .command("koel:storage")
        .expects_question("Enter the absolute path to your media files", path.as_str())
        .expects_confirmation("Would you want to initialize a scan now?", false)
        .await;

    result.assert_successful();
    assert_eq!(
        without_dot_runs(result.output()),
        format!(
            "This command will set up and configure Koel’s storage.\nCurrent storage configuration:\n  Driver … local  \n  Media path … <not set>  \n\n   INFO  Setting up local storage for Koel.  \n{INTRO}   INFO  Local storage has been set up.  \n\n [OK] Storage has been set up.{}\n\n",
            // Symfony pads the block to the terminal's width.
            " ".repeat(result.output().lines().find(|line| line.starts_with(" [OK]")).unwrap().len() - 30)
        )
    );

    Ok(())
}

/// Plus asks where to store files, defaulting to the current driver, and runs its setup.
#[laravel::test]
async fn the_storage_command_offers_every_driver_on_plus() -> laravel::Result<()> {
    let base = TempDir::new()?;
    let app = app_in(&base, true, &[("STORAGE_DRIVER", "webdav")]);

    let result = app
        .command("koel:storage")
        .expects_choice("Where do you want to store your media files?", "s3".to_owned())
        .expects_question("Enter the access key ID", "key")
        .expects_password("Enter the secret access key", "secret")
        .expects_question("Enter the region", "us-east-1")
        .expects_question("Enter the endpoint", "http://127.0.0.1:1")
        .expects_question("Enter the bucket name", "koel")
        .await;

    // Nothing listens on port 1: the test upload fails, so `.env` is put back.
    result.assert_failed();
    let output = without_dot_runs(result.output());
    assert!(output.starts_with("This command will set up and configure Koel’s storage.\nCurrent storage configuration:\n  Driver … webdav  \n\n   INFO  Setting up S3 or an S3-compatible service as the storage driver for Koel.  \n"), "{output}");
    assert!(output.contains("Uploading a test file to make sure everything is working...\nFailed to upload a test file: "), "{output}");
    assert!(output.ends_with(".\nPlease check your configuration and try again.\n"), "{output}");
    assert!(!output.contains("[OK]"));
    assert_eq!(dotenv(&base), ENV);

    Ok(())
}

const WEBDAV_ENV: [(&str, &str); 3] = [
    ("WEBDAV_BASE_URL", "http://127.0.0.1:8300"),
    ("WEBDAV_USERNAME", "koel"),
    ("WEBDAV_PASSWORD", "koel-webdav"),
];

/// `setsUpWebDavStorage`, against the orb's WebDAV server: the base URL gains its slash and the
/// prefix loses its slashes; a blank password keeps the current one.
#[laravel::test]
async fn webdav_storage_is_set_up() {
    if !listening(8300) {
        return;
    }
    let base = TempDir::new().unwrap();
    let app = app_in(&base, true, &WEBDAV_ENV);

    let result = app
        .command("koel:storage:webdav")
        .expects_question("Enter your WebDAV base URL", " http://127.0.0.1:8300 ")
        .expects_question("Enter your WebDAV username", "koel")
        .expects_password("Enter your WebDAV password", "")
        .expects_question("Optional path prefix beneath the base URL", "/")
        .await;

    result.assert_successful();
    assert_eq!(
        result.output(),
        format!(
            "\n   INFO  Setting up WebDAV as the storage driver for Koel.  \n{INTRO}Uploading a test file to make sure everything is working...\n\n   INFO  All done!  \n\n"
        )
    );
    assert_eq!(
        dotenv(&base),
        "APP_NAME=Koel\nAPP_KEY=base64:x\n\nSTORAGE_DRIVER=webdav\n\nWEBDAV_BASE_URL=\"http://127.0.0.1:8300/\"\nWEBDAV_USERNAME=koel\nWEBDAV_PASSWORD=\"koel-webdav\"\nWEBDAV_PATH_PREFIX="
    );
    assert!(!Path::new("/home/user/workspace/storage-servers/webdav/test.txt").exists());
}

/// `restoresTheEnvironmentWhenTheTestUploadFails`.
#[laravel::test]
async fn webdav_setup_restores_the_environment_when_the_test_upload_fails() {
    if !listening(8300) {
        return;
    }
    let base = TempDir::new().unwrap();
    let app = app_in(&base, true, &WEBDAV_ENV);

    let result = app
        .command("koel:storage:webdav")
        .expects_question("Enter your WebDAV base URL", "http://127.0.0.1:8300")
        .expects_question("Enter your WebDAV username", "koel")
        .expects_password("Enter your WebDAV password", "wrong")
        .expects_question("Optional path prefix beneath the base URL", "")
        .await;

    result.assert_failed();
    let output = result.output();
    assert!(output.contains("Uploading a test file to make sure everything is working...\nFailed to upload a test file: "), "{output}");
    assert!(output.ends_with(".\nPlease check your configuration and run this command again.\n"), "{output}");
    assert_eq!(dotenv(&base), ENV);
}

const S3_ENV: [(&str, &str); 3] = [
    ("AWS_ACCESS_KEY_ID", "old-key"),
    ("AWS_SECRET_ACCESS_KEY", "koel-secret"),
    ("AWS_USE_PATH_STYLE_ENDPOINT", "true"),
];

/// `blankSecretKeepsTheCurrentOneEvenWithACachedConfig`, against versitygw: the upload succeeds
/// only with the current secret.
#[laravel::test]
async fn s3_setup_keeps_the_current_secret_when_left_blank() {
    if !listening(9000) {
        return;
    }
    let base = TempDir::new().unwrap();
    let app = app_in(&base, true, &S3_ENV);

    let result = app
        .command("koel:storage:s3")
        .expects_question("Enter the access key ID", "koel")
        .expects_password("Enter the secret access key", "")
        .expects_question("Enter the region", "us-east-1")
        .expects_question("Enter the endpoint", "http://127.0.0.1:9000")
        .expects_question("Enter the bucket name", "koel")
        .await;

    result.assert_successful();
    assert_eq!(
        result.output(),
        format!(
            "\n   INFO  Setting up S3 or an S3-compatible service as the storage driver for Koel.  \n{INTRO}Uploading a test file to make sure everything is working...\n\n   INFO  All done!  \n\n"
        )
    );
    assert_eq!(
        dotenv(&base),
        "APP_NAME=Koel\nAPP_KEY=base64:x\n\nSTORAGE_DRIVER=s3\n\nAWS_ACCESS_KEY_ID=koel\nAWS_SECRET_ACCESS_KEY=\"koel-secret\"\nAWS_REGION=\"us-east-1\"\nAWS_ENDPOINT=\"http://127.0.0.1:9000\"\nAWS_BUCKET=koel"
    );
}

#[laravel::test]
async fn s3_setup_restores_the_environment_when_the_test_upload_fails() {
    if !listening(9000) {
        return;
    }
    let base = TempDir::new().unwrap();
    let app = app_in(&base, true, &S3_ENV);

    let result = app
        .command("koel:storage:s3")
        .expects_question("Enter the access key ID", "koel")
        .expects_password("Enter the secret access key", "wrong-secret")
        .expects_question("Enter the region", "us-east-1")
        .expects_question("Enter the endpoint", "http://127.0.0.1:9000")
        .expects_question("Enter the bucket name", "koel")
        .await;

    result.assert_failed();
    assert!(result.output().contains("Failed to upload a test file: "));
    assert_eq!(dotenv(&base), ENV);
}

/// A refused access code asks again; the next one's refresh token gets an access token that
/// uploads the test file.
#[laravel::test]
async fn dropbox_setup_retries_until_dropbox_authorizes() {
    let base = TempDir::new().unwrap();
    let app = app_in(
        &base,
        true,
        &[
            ("APP_URL", "https://koel.test"),
            ("DROPBOX_APP_KEY", "old-key"),
            ("DROPBOX_APP_SECRET", "old-secret"),
        ],
    );
    app.scope(async || {
        let http = client::fake()
            .with(
                DROPBOX_TOKEN_URL,
                client::sequence()
                    .push(client::response().status(400).json(json!({
                        "error": "invalid_grant",
                        "error_description": "code doesn't exist or has expired",
                    })))
                    .push(client::response().json(json!({"refresh_token": "new-refresh-token"})))
                    .when_empty(client::response().json(json!({"access_token": "free-bird", "expires_in": 3600}))),
            )
            .with("content.dropboxapi.com/*", client::response().json(json!({})))
            .with("api.dropboxapi.com/2/*", client::response().json(json!({})))
            .prevent_stray_requests();

        let result = app
            .command("koel:storage:dropbox")
            .expects_question("Enter your Dropbox app key", "app-key")
            .expects_password("Enter your Dropbox app secret", "")
            .expects_question("Access code", "expired")
            .expects_question("Enter your Dropbox app key", "app-key")
            .expects_password("Enter your Dropbox app secret", "app-secret")
            .expects_question("Access code", "fresh")
            .await;

        result.assert_successful();
        assert_eq!(
            result.output(),
            format!(
                "\n   INFO  Setting up Dropbox as the storage driver for Koel.  \n{INTRO}Failed to authorize with Dropbox. The server said: code doesn't exist or has expired.\nPlease try again.\nUploading a test file to make sure everything is working...\n\n   INFO  All done!  \n\n"
            )
        );
        assert_eq!(
            dotenv(&base),
            "APP_NAME=Koel\nAPP_KEY=base64:x\n\nSTORAGE_DRIVER=dropbox\n\nDROPBOX_APP_KEY=\"app-key\"\nDROPBOX_APP_SECRET=\"app-secret\"\nDROPBOX_REFRESH_TOKEN=\"new-refresh-token\""
        );

        // The blank secret kept the current one for the first exchange.
        http.assert_sent(|request| {
            request.url().contains("oauth2/token")
                && request.header("authorization").is_some_and(|value| {
                    value
                        == format!(
                            "Basic {}",
                            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, "app-key:old-secret")
                        )
                })
                && request.data().get("code").and_then(|code| code.as_str()) == Some("expired")
        });
        http.assert_sent(|request| {
            request.data().get("grant_type").and_then(|grant| grant.as_str()) == Some("refresh_token")
                && request.data().get("refresh_token").and_then(|token| token.as_str()) == Some("new-refresh-token")
        });
        http.assert_sent(|request| request.url().contains("files/upload"));
        let cached = cache::get::<String>(DROPBOX_ACCESS_TOKEN_CACHE_KEY).await.unwrap();
        assert_eq!(cached.as_deref(), Some("free-bird"));
    })
    .await;
}

/// The `.env` editor writes what Laravel's `Env::writeVariables` writes, checked against PHP where
/// it's present.
#[test]
fn the_dotenv_editor_writes_what_laravel_writes() {
    let original = "APP_NAME=Koel\nAWS_REGION=us-east-1\nAWS_BUCKET=\n\nDB_HOST=127.0.0.1\nMAIL_FROM=\"old\"\n";
    let variables = [
        ("AWS_BUCKET", "koel"),
        ("AWS_ENDPOINT", "https://s3.example.com"),
        ("AWS_REGION", "us-east-1"),
        ("MAIL_FROM", "Koel's \"mail\" \\ box"),
        ("MAIL_NAME", "it's"),
        ("STORAGE_DRIVER", "dropbox"),
        ("WEBDAV_PATH_PREFIX", ""),
        ("DB_HOST", "127.0.0.2"),
    ];
    let expected = "APP_NAME=Koel\nAWS_REGION=us-east-1\nAWS_BUCKET=koel\nAWS_ENDPOINT=\"https://s3.example.com\"\n\nDB_HOST=\"127.0.0.2\"\nMAIL_FROM='Koel\\'s \"mail\" \\\\ box'\nMAIL_NAME=\"it's\"\n\nSTORAGE_DRIVER=dropbox\n\nWEBDAV_PATH_PREFIX=";

    let directory = TempDir::new().unwrap();
    let path = directory.path().join(".env");
    std::fs::write(&path, original).unwrap();
    let mut editor = DotenvEditor::new(&path);
    editor.backup().unwrap().set_keys(&variables).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    editor.restore().unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

    if let Some(checkout) = app::testing::legacy_php() {
        let php_path = directory.path().join(".env.php");
        std::fs::write(&php_path, original).unwrap();
        let script = "require 'vendor/autoload.php'; $variables = json_decode($argv[2], true); Illuminate\\Support\\Env::writeVariables($variables, $argv[1], true);";
        let variables: serde_json::Map<String, serde_json::Value> =
            variables.iter().map(|(key, value)| ((*key).to_owned(), json!(value))).collect();
        let status = Command::new("php")
            .args(["-r", script, &php_path.to_string_lossy(), &serde_json::Value::Object(variables).to_string()])
            .current_dir(checkout)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(std::fs::read_to_string(&php_path).unwrap(), expected);
    }
}
